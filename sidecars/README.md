# Sidecar Motorları (Python)

Bu dizin, Rust daemon tarafından subprocess olarak başlatılan Python sidecar motorlarını içerir. Her motor Unix domain socket (UDS) üzerinden satır bazlı JSON (JSONL) ile haberleşir.

## Protokol

- Rust daemon motoru başlatır ve socket yolunu `argv[1]` olarak verir.
- Motor UDS üzerinde dinlemeye başlar ve stdout'a tek satır yazar (flush edilir):
  - `{"type":"ready","engine":"<name>"}`
- İstekler tek satırlık JSON nesneleridir:
  - `{"id":"<uuid>","method":"health|capabilities|load_model|unload_model|job|cancel","params":{...}}`
- Yanıtlar tek satırlık JSON nesneleridir:
  - Başarılı: `{"id":"<uuid>","ok":true,"result":{...}}`
  - Hatalı: `{"id":"<uuid>","ok":false,"error":{"code":"...","message":"..."}}`
- `job` istekleri için motor önce sıfır veya daha fazla ilerleme mesajı gönderebilir:
  - `{"id":"<uuid>","type":"progress","progress":{"done_units":1,"total_units":10,"note":"..."}}`
  - Ardından aynı `id` ile final `ok:true/false` yanıtı gelir.
- `cancel` params: `{"job_id":"..."}`. İşbirlikçi iptal eder; sonuç: `{"cancelled":true|false}`.
- `load_model` params: `{"model_id":"...","path":"...","device":"auto|cpu|cuda","options":{...}}`
- `unload_model` params: `{"model_id":"..."}`
- `capabilities` sonucu: `{"engine":"...","version":"1.0","models":[...],"languages":[...]}`

## Motorlar

- `asr/`: faster-whisper/whisperx ile konuşma tanıma. Çıktı: segmentler, kelime zamanlamaları.
- `diarize/`: pyannote.audio ile konuşmacı ayrımı.
- `separate/`: demucs ile diyalog/arka plan ayrıştırma, ffmpeg ile normalize.
- `llm/`: llama.cpp (llama_cpp Python) veya localhost Ollama HTTP. Çeviri ve QC için prompt şablonları `llm/prompts.py` içindedir.
- `tts/`: Coqui XTTS-v2. Referans sesten klonlama için `consent_confirmed=true` zorunludur.
- `enhance/`: ffmpeg filtreleri (loudnorm, EQ, de-esser, hafif reverb). AI modeli gerekmez.

## Manuel Çalıştırma (Test)

Socket yolu vererek motoru başlatabilirsiniz:

```bash
python3 sidecars/asr/main.py /tmp/asr.sock
python3 sidecars/diarize/main.py /tmp/diarize.sock
python3 sidecars/separate/main.py /tmp/separate.sock
python3 sidecars/llm/main.py /tmp/llm.sock
python3 sidecars/tts/main.py /tmp/tts.sock
python3 sidecars/enhance/main.py /tmp/enhance.sock
```

Başka bir terminalden basit bir istek göndermek için:

```bash
python3 - <<'PY'
import socket, json
s=socket.socket(socket.AF_UNIX)
s.connect('/tmp/enhance.sock')
s.sendall((json.dumps({"id":"1","method":"health","params":{}})+"\n").encode())
print(s.recv(4096).decode())
s.close()
PY
```

## Model Davranışı

- Modeller otomatik indirilmez.
- LLM işleri için `DUB_LLM_AGENT=auto` varsayılanıyla kurulu `codex` CLI'sı, ardından `opencode` CLI'sı aranır. Agent CLI bulunur ve çağrı başarılı olursa görevi o agent yapar; yoksa, kimlik doğrulaması başarısızsa veya çağrı hata verirse kurulu llama.cpp/Qwen modeli kullanılır.
- Agent seçimi `DUB_LLM_AGENT=codex`, `DUB_LLM_AGENT=opencode`, `DUB_LLM_AGENT=qwen` ya da `DUB_LLM_AGENT=none` ile sabitlenebilir. `DUB_LLM_AGENT_MODEL` agent'ın varsayılanı yerine kullanılacak model adını, `DUB_LLM_AGENT_TIMEOUT_SECONDS` görev zaman aşımını belirler (varsayılan 180 saniye).
- Codex ve OpenCode çağrıları etkileşimsiz CLI üzerinden, proje dosyalarına erişmeyen geçici bir çalışma dizininde yapılır. CLI'nin kendi hesabı/sağlayıcı ayarları kullanılır; bu uygulama API anahtarı saklamaz.
- Bu ayarları masaüstü uygulamasını başlatan ortama vermek gerekir. Örnek:

```bash
export DUB_LLM_AGENT=auto
./target/debug/dub-desktop
```

- Eksik model veya eksik AI kütüphanesi durumunda motor çökmez; yapılandırılmış hata döner:
  - `code: "MODEL_UNAVAILABLE"`
  - Açıklayıcı Türkçe mesaj
- Bu, Rust tarafının kullanıcıya net durum göstermesi için tasarlanmıştır.

## Testler

```bash
python3 -m unittest discover -s sidecars/tests -v
```

Testler yalnızca standart kütüphane kullanır, geçici UDS açar ve ağır AI bağımlılıklarını import etmez.
