# Komut satırı (CLI)

## 1. Kurulum (bir kez)

Yerel ECAPA modeli zaten `.dubstudio/models/...` içinde. Modeli veritabanına
kayıt etmek ve mevcut projeyi otomatik konuşmacı sayısına geçirmek için:

```bash
python3 scripts/setup_local_diarize.py --auto-project
```

Bu komut Hugging Face belirteci **kullanmaz**, modeli tüm düğümlere `installed`
olarak işaretler ve `speaker_count` ayarını siler (`0` = otomatik).

## 2. Tek dosya üzerinde ayrıştırma

```bash
chmod +x scripts/diarize-cli.sh
scripts/diarize-cli.sh "/home/lefkee/İndirilenler/Minecraft Speedrunner VS 5 Hunters REMATCH.mp4" \
  --speakers 0 --device cpu --pretty --out /tmp/opencode/diarize.json
```

Seçenekler:

- `--speakers 0` : konuşmacı sayısını sistem tahmin eder (varsayılan).
- `--speakers 6` : sayıyı sabitlersin; VAD + ECAPA kümelemesi 6 küme üretir.
- `--device cpu` : **VRAM kullanmaz** (önerilen). ECAPA küçük olduğu için yeterli.
- `--device auto` : yalnızca ~3 GB boş VRAM varsa GPU'ya geçer.
- `--device cuda` : GPU'yu zorlar.
- `--engine pyannote` : eski, HF belirteci gerektiren yola döner.

Çıktı JSON örneği:

```json
{
  "engine": "local-ecapa",
  "device": "cpu",
  "speaker_count": 6,
  "estimate": "otomatik tahmin: 6",
  "speakers": [
    {"label": "SPEAKER_00", "segments": [...], "embedding": [...]}
  ]
}
```

## 3. Tüm çeviri hattını CLI ile çalıştırma

Mevcut örnek, baştan veya kaldığın yerden devam ederek tüm hattı yönetir:

```bash
# Sıfırdan (Minecraft videosu)
cargo run -p dub-desktop --example full_test_from_scratch

# Mevcut projeyi kaldığı yerden bitir
cargo run -p dub-desktop --example full_test_from_scratch -- --resume-diarization
```

Örnek, bitince `segment / çeviri / konuşmacı / sahne` sayılarını ve varsa
`ÇIKTI: ...` yolunu yazdırır.

## VRAM notları

- Yerel diyarizasyon görevi `required_caps=["diarize"]`, `min_vram_mb=0` ile
  planlanır; GPU kapasitesi aranmaz.
- Varsayılan aygıt `cpu`'dur. `auto` modunda boş VRAM eşiği 3072 MB'tır
  (`DUB_DIARIZE_MIN_FREE_VRAM_MB` ile değiştirilebilir).
- GPU'yu zorlamak için `--device cuda` veya `DUB_DIARIZE_DEVICE=cuda` kullan.
