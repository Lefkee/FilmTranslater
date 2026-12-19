# LOCAL DUB STUDIO — Teknik Mimari

Sürüm: 0.2 (geliştirme aşamasında — onaylı kararlar uygulandı)
Kapsam: Uygulamanın tamamı (tek bilgisayar + yerel ağda çoklu bilgisayar)
Durum: **Aktif geliştirme.** Rust workspace (`dub-core`..`dubd`), Python sidecar iskeleti ve `eframe`/`egui` masaüstü arayüzü derlenmekte ve testlerden geçmektedir.

---

## 1. Yönetici Özeti ve Tasarım İlkeleri

Local Dub Studio, her bilgisayarda aynı ikiliyi (`dubd` arka plan servisi + Tauri masaüstü arayüzü) çalıştıran, yerel ağ üzerinden kendi kendine örgütlenen bir dublaj platformudur. Tek bilgisayarda eksiksiz çalışır; ek bilgisayarlar bağlandıkça kapasite havuzuna katılır.

Temel ilkeler:

1. **Tek doğruluk kaynağı (coordinator) + çoğaltılmış günlük (log):** Proje durumu koordinatörün SQLite veritabanında tutulur; her durum değişikliği aynı işlem içinde bir olay günlüğüne yazılır ve güvenilir eşlere çoğaltılır. Koordinatör düşerse en güncel eş koordinatörlüğü devralabilir.
2. **İçerik adresli, idempotent işlemler:** Her görev çıktısı girdi/model/parametre hash'inden türetilen bir anahtarla adreslenir. Aynı görev iki kez çalıştırılsa bile ikinci sonuç aynı artefaktı üretir; yarım kalan işler güvenle yeniden planlanır.
3. **Rust orkestrasyon, Python yan süreç (sidecar) adaptörleri:** İş akışı, zamanlama, ağ, kalıcılık, güvenlik ve medya orkestrasyonu Rust'tadır. Hazır AI ekosistemi (WhisperX, pyannote, Demucs, XTTS-v2, LLM'ler) izole Python yan süreçleri olarak, sürümlenmiş bir sözleşme üzerinden bağlanır.
4. **Gerçek ölçüme dayalı zamanlama:** Donanım sabitleri yoktur. Düğümler saniyede bir telemetri yayınlar; zamanlayıcı uygunluk + kaynak yeterliliği + anlık yük + öncelik + adalet puanına göre karar verir.
5. **Kademeli iyileştirme:** Her aşamanın çıktısı kalıcıdır; bir aşama yeniden çalıştırıldığında yalnızca etkilenen bağımlı aşamalar geçersiz olur.
6. **Çevrimdışı öncelikli:** Model kataloğu ve indirme dışında hiçbir ağ erişimi yoktur. Tüm işlemler yerel ağ ve yerel diskte tamamlanır.
7. **Kullanıcı egemenliği:** Hangi düğümün hangi iş türünü yapacağı, model seçimi, eşzamanlılık, öncelik ve devre dışı bırakma kullanıcı kontrolündedir; otomatik kararlar bu sınırların dışına çıkamaz.

---

## 2. Teknoloji Seçimleri ve Gerekçeleri

| Katman | Seçim | Gerekçe |
|---|---|---|
| Dil (çekirdek) | Rust (edition 2024), Cargo workspace | Güvenlik, performans, tek ikili dağıtımı |
| Asenkron çalışma zamanı | Tokio | Orkestrasyon, ağ, sidecar yönetimi için olgun ekosistem |
| RPC | Tonic + Protobuf (gRPC) | Tiplenmiş sözleşme, streaming (telemetri, ilerleme, artefakt aktarımı), HTTP/2 multiplexing |
| Kimlik doğrulama | rustls (mTLS) + pairing kodu / QR | Harici sistem sertifikası gerektirmez, yerel ağda güvenli eşleştirme |
| Keşif | mDNS (`mdns-sd`), yedek olarak UDP broadcast | Sıfır yapılandırma; mDNS engellenen ağlarda yedek keşif |
| Kalıcılık | SQLite (WAL, `rusqlite` bundled) | Gömülü, çevrimdışı uyumlu, tek dosya yedeklenebilir; düşük bakım |
| Olay günlüğü / çoğaltma | Coordinator DB + `outbox_events` + LSN + snapshot | Sıfır ek altyapı; koordinatör devri için yeterli tutarlılık |
| Artefakt deposu | İçerik adresli dosya deposu (SHA-256), çalışma alanı önbelleği | Tekrar kullanım, bütünlük doğrulaması, kolay çoğaltma |
| Medya işleme | FFmpeg / FFprobe (CLI süreç, `ffmpeg-sidecar` benzeri sarmalayıcı) | Endüstri standardı; ses/video mux, dönüştürme, loudness |
| Konuşma tanıma | Whisper large-v3 / faster-whisper (Python sidecar: WhisperX) | Kelime düzeyi zaman damgası + diarization hizalaması |
| Konuşmacı ayrıştırma | pyannote.audio (ve alternatif adapter) | Konuşmacı segmentasyonu ve gömme tabanlı kümeleme |
| Diyalog/müzik ayrıştırma | Demucs / benzeri kaynak ayrıştırma modelleri (adapter) | Konuşma kanalını ayırıp müzik/efekti koruma |
| Çeviri + bağlam + QC | Yerel LLM'ler (llama.cpp / Ollama / vLLM adapter) | Çevrimdışı, model seçilebilir, ikinci model ile QC |
| Ses üretimi | XTTS-v2 (Türkçe doğrulanmış) + adapter arayüzü | Karakter bazlı klonlama, çoklu dil; alternatif TTS adapter'ları |
| Ses iyileştirme | DSP hattı (FFmpeg filtreleri + isteğe bağlı model tabanlı adapter) | Loudness, EQ, gürültü azaltma, ortam eşleme |
| Masaüstü arayüzü | `eframe` / `egui` 0.38 (saf Rust) | Wayland/Linux üzerinde sıfır JS/WebView bağımlılığı ile doğrudan çalışır |
| UI tasarım sistemi | `apple-design` skill token'ları (HIG açık/koyu tema, 4.5:1+ kontrast) | Yüksek okunabilirlik, açık/koyu tema, tutarlı boşluk ve bileşen dili |
| Python yan süreçleri | Python 3.11+ venv (uv/pip), her motor izole ortam | Bağımlılık çakışmalarını önler; motor güncellemesi bağımsız |
| Dosya formatı | MKV (birincil, çoklu ses kanalı) ve MP4 (yalnızca uyumlu codec'ler) | FFmpeg mux, orijinal video stream copy |

> Not: Her AI motoru bir **adapter** arkasındadır. Model adı, lisansı ve Türkçe desteği Model Kataloğu'nda açıkça belirtilir; Türkçe desteği doğrulanmamış bir model ana motor olarak işaretlenemez.

---

## 3. Sistem Mimarisi

### 3.1 Düğüm (Node) kavramı

Her bilgisayarda aynı paket çalışır:

```
┌──────────────────────── Bir Düğüm (her bilgisayarda aynı ikili) ────────────────────────┐
│                                                                                        │
│  Tauri UI (opsiyonel; sadece arayüzü açılan düğümde)                                    │
│        │  yerel UDS/HTTP (token'lı)                                                     │
│        ▼                                                                                │
│  dubd (Rust daemon)                                                                     │
│  ├── RoleManager      : koordinatör / çalışan rolü, devir, kira (lease)                  │
│  ├── NetServer/Client : gRPC + mTLS, mDNS keşif, pairing                               │
│  ├── Coordinator     : proje API'si, DAG üretimi, scheduler, çoğaltma günlüğü           │
│  ├── WorkerAgent     : kira alma, görev yürütme, checkpoint, ilerleme                   │
│  ├── Store           : SQLite (WAL) + artefakt deposu + yerel önbellek                  │
│  ├── Telemetry       : CPU/GPU/VRAM/RAM/sıcaklık/disk/ağ örnekleme                      │
│  ├── ModelManager    : katalog, indirme, doğrulama, atama, yükleme politikası           │
│  ├── SidecarSup.     : Python motor süreçleri yaşam döngüsü, sağlık, kaldırma           │
│  └── PipelineEngine  : aşama tanımları, bağımlılık, geçersizleştirme, durum makinesi    │
│        │  yerel gRPC/JSON-RPC (UDS)                                                     │
│        ▼                                                                                │
│  Python Sidecar'lar: asr, diarize, separate, llm, tts, enhance                          │
│  FFmpeg/FFprobe süreçleri                                                               │
└────────────────────────────────────────────────────────────────────────────────────────┘
```

- **Tek bilgisayar modu:** Aynı süreç hem koordinatör hem çalışandır. Dış ağ gerekmez; UI yerel daemon'a bağlanır.
- **Çoklu bilgisayar:** Kullanıcı bir düğümü koordinatör seçer (ilk açılan varsayılan önerilir). Diğerleri mDNS veya elle IP girerek bulur, eşleştirme kodu ile güvenilir kümeye katılır ve çalışan olur.
- **Koordinatör devri:** Koordinatör düşünce çalışanlar kiralarını dondurur, en güncel günlük LSN'ine sahip güvenilir düğüm aday olur; kullanıcı onayı veya otomatik politika ile koordinatörlüğü devralır. Tamamlanan artefaktlar ve proje verileri korunur.

### 3.2 Bileşen etkileşimi (üst düzey)

```
UI ──► dubd (yerel) ──► Coordinator ──► Scheduler ──► Worker kayıt defteri / telemetri
                          │  │                              ▲
                          │  └── outbox / replikasyon ─────┘ (gRPC stream)
                          ▼
                     SQLite + Artefakt Deposu
                          ▲
WorkerAgent ──► görev kirala ──► Sidecar/FFmpeg ──► artefakt yükle ──► Coordinator
     │
     └──► Telemetry ──► heartbeat/stream (1 sn)
```

- UI yalnızca **kendi makinesindeki** daemon ile konuşur; tüm küme işlemleri daemon üzerinden yürür (UI hiçbir zaman doğrudan uzak düğüme bağlanmaz).
- Koordinatör, çalışanlardan gelen ilerleme/telemetri akışlarını tüketir ve proje ilerlemesini gerçek olaylardan hesaplar (tahmini yüzde yok).
- Koordinatör olmayan bir makinede UI açılırsa yerel daemon küme API'sini koordinatöre proxy eder; kullanıcı tek arayüzden tüm kümeyi yönetir.

### 3.3 Ana veri akışı (film işleme hattı)

```
Medya → [1 Analiz] → [2 Ayrıştırma] → [3 ASR] → [4 Diarizasyon]
      → [5 Bağlam Analizi] → [6 Çeviri] → [7 QC] → [8 TTS]
      → [9 Ses İyileştirme] → [10 Senkron/Miks] → [11 Mux/Export]
```

Aşamalar arası bağımlılıklar ve birim (unit) granülaritesi Bölüm 7'de tanımlanmıştır. Karakter yönetimi 4–8 arasında kullanıcı etkileşimli bir yan hattır.

---

## 4. Crate / Modül Yapısı ve Sorumluluklar

```
crates/
  dub-core        # Alan tipleri (Project, Segment, Character, Task...), hata tipleri, ortak enumlar
  dub-proto       # Protobuf tanımları + tonic üretilmiş kod
  dub-store       # SQLite migrasyonları, repository'ler, outbox, artefakt deposu, checkpoint
  dub-net         # mDNS keşif, TLS/mTLS, pairing, gRPC sunucu/istemci, replikasyon
  dub-hw          # Donanım örnekleme (sysinfo, NVML/ROCm/sysfs), kaynak profili
  dub-sched       # Uygunluk, puanlama, kira yönetimi, yeniden deneme, adalet, öncelik
  dub-pipeline    # Aşama tanımları, DAG, idempotency, geçersizleştirme, durum makineleri
  dub-adapters    # Rust adapter trait'leri + sidecar süreç yöneticisi + motor istemcileri
  dub-media       # FFmpeg/FFprobe sarmalayıcıları, miks, loudness, senkron, mux
  dub-models      # Model kataloğu, indirme, doğrulama, depolama, atama
  dub-coord       # Koordinatör servisleri, telemetri toplama, ilerleme projeksiyonu, replikasyon
  dub-worker      # Çalışan ajanı, kira döngüsü, checkpoint, artefakt yükleme
  dubd            # İkili: yapılandırma, rol yöneticisi, servis başlatma, yerel IPC
  dub-ui-bridge   # Tauri komutları ve olay yayını (dubd ile köprü)
apps/
  desktop/        # Tauri uygulaması + React/TS arayüzü
sidecars/
  dub_engine/     # Python ortak sidecar çerçevesi (protokol, sağlık, model yükleme)
  asr/ diarize/ separate/ llm/ tts/ enhance/   # Motor başlatıcıları (ince sarmalayıcılar)
docs/
  ARCHITECTURE.md, PROTOCOL.md, DB_SCHEMA.md, ROADMAP.md ...
```

**Sorumluluk sınırları:**
- `dub-core` hiçbir G/Ç yapmaz; yalnızca tipler ve kurallar.
- `dub-store` dışındaki modüller SQL'e doğrudan erişmez.
- `dub-coord` ile `dub-worker` birbirini doğrudan çağırmaz; ağ protokolü veya yerel trait arayüzü üzerinden konuşur (tek süreçte de aynı arayüz kullanılır; dağıtık davranış test edilebilir olur).
- UI, Rust servislerini Tauri komutları yerine `dubd` yerel IPC'si üzerinden çağırır; böylece daemon arayüz olmadan da çalışır (başsız düğüm, sunucu modu).

---

## 5. Modüller Arası İletişim Şeması

### 5.1 Süreç içi

- **Olay veriyolu:** Tokio `broadcast`/`mpsc` kanalları üzerinden `DomainEvent` yayını (task durum değişimi, telemetry, proje güncellemesi). UI'ya Tauri event olarak, ağ eşlerine replikasyon akışı olarak, ilerleme projeksiyonuna girdi olarak tüketilir.
- **Repository katmanı:** Her modül `dub-store` trait'leri üzerinden okuma/yazma yapar; yazma işlemleri transaction + outbox kaydı ile atomiktir.

### 5.2 Yerel IPC (UI ↔ dubd)

- Unix domain socket (Linux) / named pipe (Windows) üzerinden HTTP/JSON + SSE (veya gRPC-Web). Token, kullanıcı dizinindeki `0600` izinli dosyada; ilk açılışta üretilir.
- Arayüz sürümü ile daemon protokol sürümü uyumluluğu el sıkışmada kontrol edilir.

### 5.3 Yerel ağ (düğümler arası)

- **Taşıma:** gRPC over HTTP/2, TLS 1.3 + mTLS (küme CA'sı pairing sırasında dağıtılır).
- **Keşif:** mDNS servis tipi `_dubstudio._tcp.local`; TXT kayıtları: `node_id`, `proto_ver`, `role`, `cert_fp`, `name`. mDNS başarısızsa UDP broadcast + elle adres ekleme.
- **Kimlik:** Her düğümün kalıcı `node_id` (UUIDv7) ve Ed25519 anahtar çifti vardır; sertifika parmak izi kullanıcıya kısa kod olarak gösterilir.
- **Yetkilendirme:** Küme üyelik belgesi + rol (coordinator / worker) + istek bazlı yetki; eşleşmemiş düğümler yalnızca `Join` çağırabilir.
- **Telemetri ve ilerleme:** Uzun ömürlü sunucu-akışlı (server-streaming) gRPC; 1 sn telemetri, olay bazlı ilerleme.
- **Artefakt aktarımı:** Chunk'lı streaming upload/download; SHA-256 doğrulaması; kaldığı yerden devam (offset).
- **Replikasyon:** Koordinatör → güvenilir eşler; `ReplicationService.Stream(snapshot_lsn'den itibaren)` ile sıralı olay akışı + periyodik tam snapshot.

---

## 6. Veritabanı Şeması (SQLite)

Genel kurallar: Tüm tablolarda `id TEXT PRIMARY KEY` (UUIDv7), `created_at`/`updated_at` (UTC ms). `PRAGMA foreign_keys=ON; journal_mode=WAL; synchronous=NORMAL`. Para/ölçü birimleri tamsayı ms / byte / 0..1000 bazında. Her yazma işlemi `outbox_events`'e bir kayıt ekler.

### 6.1 Çekirdek proje ve medya

```sql
CREATE TABLE projects (
  id TEXT PRIMARY KEY,
  title TEXT NOT NULL,
  source_lang TEXT NOT NULL,           -- 'auto' veya ISO-639-1
  target_lang TEXT NOT NULL DEFAULT 'tr',
  status TEXT NOT NULL,                -- draft, processing, awaiting_review, completed, failed, archived
  qc_mode TEXT NOT NULL DEFAULT 'balanced', -- strict, balanced, auto
  settings_json TEXT NOT NULL DEFAULT '{}',
  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);

CREATE TABLE media_assets (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  kind TEXT NOT NULL,                  -- source_video, extracted_audio, dialogue_stem, background_stem, dub_mix, export
  path TEXT NOT NULL,                  -- göreli yol (proje çalışma alanı)
  sha256 TEXT NOT NULL,
  size_bytes INTEGER NOT NULL,
  duration_ms INTEGER,
  streams_json TEXT,                   -- ffprobe özeti
  created_at INTEGER NOT NULL
);
CREATE INDEX idx_media_project ON media_assets(project_id, kind);
```

### 6.2 Konuşma, konuşmacı, karakter

```sql
CREATE TABLE speakers (                -- diarizasyon kümeleri (ham konuşmacı kimlikleri)
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  label TEXT NOT NULL,                 -- SPEAKER_00 ...
  embedding_blob BLOB,                 -- konuşmacı gömme vektörü
  character_id TEXT REFERENCES characters(id) ON DELETE SET NULL
);

CREATE TABLE scenes (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  idx INTEGER NOT NULL,
  start_ms INTEGER NOT NULL, end_ms INTEGER NOT NULL,
  summary TEXT, context_json TEXT,
  UNIQUE(project_id, idx)
);

CREATE TABLE segments (               -- bir replik / konuşma birimi
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  scene_id TEXT REFERENCES scenes(id) ON DELETE SET NULL,
  idx INTEGER NOT NULL,
  start_ms INTEGER NOT NULL, end_ms INTEGER NOT NULL,
  speaker_id TEXT REFERENCES speakers(id) ON DELETE SET NULL,
  character_id TEXT REFERENCES characters(id) ON DELETE SET NULL,
  source_text TEXT NOT NULL,
  source_lang TEXT,
  confidence REAL,
  words_json TEXT,                     -- kelime zaman damgaları
  audio_ref TEXT,                      -- ilgili ses parçası (sha256 veya asset id)
  status TEXT NOT NULL,               -- asr_done, translated, qc_passed, approved, tts_done...
  UNIQUE(project_id, idx)
);

CREATE TABLE characters (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  gender TEXT,                         -- female, male, neutral, unknown (kullanıcı düzenleyebilir)
  estimated_traits_json TEXT,          -- yaş, ton, enerji, aksan vb.
  speech_style TEXT,
  emotional_tone TEXT,
  voice_id TEXT,                       -- atanmış Türkçe AI ses profili
  voice_params_json TEXT,              -- hız, pitch, duygu yoğunluğu, loudness
  voice_sample_asset TEXT,             -- onaylı ses örneği / referans klip
  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);

CREATE TABLE character_voice_history (
  id TEXT PRIMARY KEY,
  character_id TEXT NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
  voice_id TEXT NOT NULL, params_json TEXT, reason TEXT, created_at INTEGER NOT NULL
);
```

### 6.3 Çeviri, bellek, sözlük, kalite

```sql
CREATE TABLE translations (
  id TEXT PRIMARY KEY,
  segment_id TEXT NOT NULL REFERENCES segments(id) ON DELETE CASCADE,
  target_lang TEXT NOT NULL,
  text TEXT NOT NULL,
  status TEXT NOT NULL,                -- draft, qc_pending, qc_passed, qc_flagged, needs_review, approved, rejected
  model_id TEXT, prompt_version TEXT,
  source_hash TEXT NOT NULL,
  is_current INTEGER NOT NULL DEFAULT 1,
  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);
CREATE TABLE translation_versions (
  id TEXT PRIMARY KEY, translation_id TEXT NOT NULL REFERENCES translations(id) ON DELETE CASCADE,
  text TEXT NOT NULL, editor TEXT NOT NULL,  -- ai, qc_model, human
  note TEXT, created_at INTEGER NOT NULL
);
CREATE INDEX idx_translation_segment ON translations(segment_id, is_current);

CREATE TABLE tm_entries (             -- onaylanmış çeviri belleği
  id TEXT PRIMARY KEY, project_id TEXT REFERENCES projects(id) ON DELETE CASCADE,
  source_lang TEXT NOT NULL, target_lang TEXT NOT NULL,
  source_text TEXT NOT NULL, source_hash TEXT NOT NULL,
  target_text TEXT NOT NULL,
  approved_by TEXT NOT NULL, context_hash TEXT,
  created_at INTEGER NOT NULL, last_used_at INTEGER
);
CREATE UNIQUE INDEX idx_tm_lookup ON tm_entries(source_lang, target_lang, source_hash, COALESCE(context_hash,''));

CREATE TABLE glossary_terms (
  id TEXT PRIMARY KEY, project_id TEXT REFERENCES projects(id) ON DELETE CASCADE,
  source_term TEXT NOT NULL, target_term TEXT NOT NULL,
  term_type TEXT,                      -- proper_name, idiom, jargon, title, place
  note TEXT, locked INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);
CREATE UNIQUE INDEX idx_glossary_term ON glossary_terms(COALESCE(project_id,''), source_term, target_lang);

CREATE TABLE qc_reviews (
  id TEXT PRIMARY KEY, translation_id TEXT NOT NULL REFERENCES translations(id) ON DELETE CASCADE,
  model_id TEXT, mode TEXT NOT NULL,
  verdict TEXT NOT NULL,               -- pass, flag, fixed, reject
  score INTEGER,                       -- 0..1000 (tek başına karar değil)
  issues_json TEXT NOT NULL,           -- [{type, severity, explanation, suggestion}]
  checked_against_json TEXT NOT NULL,  -- kaynak metin + bağlam + sözlük referansları
  created_at INTEGER NOT NULL
);
```

### 6.4 Görev, zamanlama, artefakt, düğüm, model

```sql
CREATE TABLE tasks (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  stage TEXT NOT NULL,                 -- media_probe, separate, asr, diarize, context, translate, qc, tts, enhance, sync_mix, mux
  unit_key TEXT NOT NULL,              -- örn. segment:<id>, chunk:<n>, project
  idempotency_key TEXT NOT NULL,       -- sha256(stage|unit|input hashes|model|params|prompt_ver)
  state TEXT NOT NULL,                 -- blocked, ready, leased, running, done, failed, retrying, cancelled, superseded
  priority INTEGER NOT NULL DEFAULT 0,
  required_caps_json TEXT NOT NULL,    -- ["asr","gpu"], min_vram_mb, min_ram_mb...
  input_artifacts_json TEXT NOT NULL,
  output_artifacts_json TEXT,
  params_json TEXT NOT NULL,
  attempt_count INTEGER NOT NULL DEFAULT 0,
  max_attempts INTEGER NOT NULL DEFAULT 3,
  not_before INTEGER,                  -- geri çekilme (backoff)
  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
  UNIQUE(project_id, idempotency_key),
  UNIQUE(project_id, stage, unit_key)
);
CREATE INDEX idx_tasks_state ON tasks(state, priority DESC, created_at);

CREATE TABLE task_dependencies (
  task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
  depends_on TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
  PRIMARY KEY(task_id, depends_on)
);

CREATE TABLE task_leases (
  id TEXT PRIMARY KEY, task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
  worker_id TEXT NOT NULL REFERENCES nodes(id),
  fencing_token INTEGER NOT NULL,
  leased_at INTEGER NOT NULL, expires_at INTEGER NOT NULL,
  last_heartbeat_at INTEGER, state TEXT NOT NULL  -- active, released, expired, completed
);
CREATE INDEX idx_lease_task ON task_leases(task_id, state);

CREATE TABLE task_attempts (
  id TEXT PRIMARY KEY, task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
  worker_id TEXT NOT NULL, attempt_no INTEGER NOT NULL,
  started_at INTEGER NOT NULL, finished_at INTEGER,
  outcome TEXT, error_json TEXT, metrics_json TEXT
);

CREATE TABLE artifacts (
  sha256 TEXT PRIMARY KEY,
  kind TEXT NOT NULL, size_bytes INTEGER NOT NULL, mime TEXT,
  path TEXT NOT NULL,                  -- merkezi depoda göreli yol
  created_at INTEGER NOT NULL,
  verified_at INTEGER
);

CREATE TABLE nodes (
  id TEXT PRIMARY KEY,                  -- node_id
  display_name TEXT NOT NULL,
  public_key TEXT NOT NULL,
  role TEXT NOT NULL,                   -- coordinator, worker, candidate
  status TEXT NOT NULL,                 -- online, offline, disabled, pending_pairing
  address TEXT, last_seen_at INTEGER,
  cert_fingerprint TEXT,
  joined_at INTEGER NOT NULL
);

CREATE TABLE node_capability_settings ( -- kullanıcının düğüm başına açtığı işler + sınırlar
  node_id TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
  capability TEXT NOT NULL,             -- asr, diarize, translate, context, qc, tts, enhance, mux
  enabled INTEGER NOT NULL DEFAULT 1,
  max_concurrent INTEGER,               -- NULL = yalnızca donanım sınırına göre
  priority_offset INTEGER NOT NULL DEFAULT 0,
  model_overrides_json TEXT,            -- capability -> model_id
  disabled_until INTEGER,
  PRIMARY KEY(node_id, capability)
);

CREATE TABLE model_catalog (             -- uzaktan/yerel manifestten gelen tanımlar
  id TEXT PRIMARY KEY, name TEXT NOT NULL, capability TEXT NOT NULL,
  version TEXT, source_url TEXT, sha256 TEXT NOT NULL, size_bytes INTEGER,
  license TEXT, turkish_support TEXT NOT NULL, -- native, adapter, none, unknown
  min_vram_mb INTEGER, min_ram_mb INTEGER, required_runtime TEXT,
  params_schema_json TEXT, installed_by_default INTEGER DEFAULT 0,
  manifest_json TEXT NOT NULL
);

CREATE TABLE node_models (               -- hangi model hangi düğümde kurulu/atanmış
  node_id TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
  model_id TEXT NOT NULL REFERENCES model_catalog(id) ON DELETE CASCADE,
  local_path TEXT, state TEXT NOT NULL,  -- downloading, verifying, installed, error
  installed_at INTEGER, last_used_at INTEGER,
  PRIMARY KEY(node_id, model_id)
);

CREATE TABLE telemetry_samples (
  node_id TEXT NOT NULL, ts INTEGER NOT NULL,
  cpu_pct REAL, gpu_pct REAL, vram_used_mb INTEGER, vram_total_mb INTEGER,
  ram_used_mb INTEGER, ram_total_mb INTEGER, gpu_temp_c REAL,
  disk_read_bps INTEGER, disk_write_bps INTEGER,
  net_tx_bps INTEGER, net_rx_bps INTEGER,
  active_model TEXT, active_tasks INTEGER,
  PRIMARY KEY(node_id, ts)
);  -- hızlı sorgu için son N dakika; eski örnekler periyodik temizlenir

CREATE TABLE outbox_events (
  lsn INTEGER PRIMARY KEY AUTOINCREMENT,
  project_id TEXT, event_type TEXT NOT NULL,
  payload_json TEXT NOT NULL, ts INTEGER NOT NULL
);
CREATE INDEX idx_outbox_project ON outbox_events(project_id, lsn);

CREATE TABLE progress_snapshots (        -- gerçek olaylardan türetilen ilerleme
  project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
  stage_progress_json TEXT NOT NULL,     -- aşama -> {done_units, total_units, known}
  counts_json TEXT NOT NULL,             -- konuşma, çeviri, qc, tts sayıları
  processed_ms INTEGER NOT NULL DEFAULT 0,
  total_ms INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE settings (key TEXT PRIMARY KEY, value_json TEXT NOT NULL, updated_at INTEGER NOT NULL);
CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);
```

**Artefakt deposu:** `data_dir/artifacts/<sha256[0..2]>/<sha256>` biçiminde içerik adresli dosyalar; DB yalnızca meta veri tutar. Proje çalışma alanı (`data_dir/projects/<id>/work/`) geçici ara çıktılar içindir; kalıcı çıktılar artefakt deposuna alınır. Silme yalnızca referans sayımı sıfırsa yapılır.

---

## 7. İş Akışı (Pipeline) ve Görev Modeli

### 7.1 Aşamalar, birimler ve gereksinimler

| # | Aşama | Birim (task) | Giriş | Çıkış | Önerilen yetenek |
|---|---|---|---|---|---|
| 1 | Medya analizi | proje | kaynak video | ffprobe meta, ses PCM | cpu |
| 2 | Ses ayrıştırma | proje/chunk (ör. 5 dk) | extracted audio | dialogue stem + background stem | separate + gpu tercih |
| 3 | Konuşma tanıma | chunk (ör. 60 sn, VAD sınırına hizalı) | dialogue stem | kelime/zaman + metin | asr + gpu/vram |
| 4 | Konuşmacı ayrıştırma | chunk + global kümeleme | dialogue stem | speaker segmentleri + embeddings | diarize + gpu |
| 5 | Bağlam analizi | sahne | segmentler | sahne özeti, ilişkiler, terim adayları | context + llm |
| 6 | Türkçe çeviri | replik grubu (bağlam penceresi) | segment + komşular + sözlük + TM + karakter | translation | translate + llm |
| 7 | Kalite kontrol | replik veya grup | kaynak + çeviri + bağlam + sözlük | qc review + düzeltme | qc + llm (ikinci model) |
| 8 | Ses üretimi | replik | onaylı çeviri + karakter sesi | ham TTS wav | tts + gpu |
| 9 | Ses iyileştirme | replik | ham wav | normalize/EQ/ortam eşlemeli wav | enhance + cpu/gpu |
| 10 | Senkronizasyon & miks | sahne/parça | Türkçe wav + background stem | dub mix audio | cpu + ffmpeg |
| 11 | Video oluşturma | proje | kaynak video + dub mix | MKV/MP4 | mux |

- **Kısmi başarı:** Chunk bazlı aşamalar (ASR, TTS) tamamlanan birimlerini korur; kalan birimler yeniden planlanır.
- **Geçersizleştirme:** Bir repliğin kaynak metni, karakteri veya çevirisi değişirse yalnızca o repliğin `translate/qc/tts/enhance` ve bağımlı miks/mux görevleri `superseded` olur ve yeniden üretilir. Diğer replikler etkilenmez.
- **Kullanıcı düzenlemeleri** insan kaynaklı artefaktlardır; AI yeniden çalıştırma kullanıcı onayı olmadan bunları ezmez.

### 7.2 Durum makinesi

```
blocked ──(bağımlılıklar tamam)──► ready ──(kira)──► leased ──► running
   ▲                                                       │  │
   │                                              ┌────────┘  └────(hata)────┐
   │                                              ▼                           ▼
   │                                            done                     retrying ──► ready
   │                                                                          │
   └───────────────────── superseded ◄── (girdi değişti)                      └──► failed (max deneme / kalıcı hata)
```

- Kira süresi dolunca (kalp atışı yok) `leased/running → ready`, `attempt_count` artırılır (veya çalışanın kurtarılabilir checkpoint'i varsa devam ettirilir).
- `done` görevler asla tekrar çalıştırılmaz; aynı `idempotency_key` ile istek gelirse mevcut artefakt döndürülür.

### 7.3 Idempotency anahtarı

```
idempotency_key = sha256(
  stage || unit_key ||
  sıralı(giriş artefakt sha256'ları) ||
  model_id + model_version ||
  normalize(params_json) ||
  (çeviri/QC için prompt_version + glossary_revision + context_hash)
)
```

Çıktı artefaktı da bu anahtarla ilişkilendirilir; iki farklı düğüm aynı görevi bitirse bile tek geçerli artefakt oluşur (ilk tamamlanan kazanır, diğeri atılır).

---

## 8. Ağ Protokolü, Keşif, Güvenlik ve Koordinatör Devri

### 8.1 Protobuf servis taslağı (`dub.v1`)

```proto
service DiscoveryService {           // yalnızca eşleşme öncesi sınırlı
  rpc GetInfo(Empty) returns (NodeInfo);
  rpc RequestPairing(PairingRequest) returns (PairingChallenge);
  rpc CompletePairing(PairingResponse) returns (PairingResult);
  rpc Join(JoinRequest) returns (JoinResult);           // mTLS sonrası
}

service CoordinatorService {         // UI proxy'si ve çalışanlar için
  rpc SubmitProject(SubmitProjectRequest) returns (Project);
  rpc GetProject(ProjectRef) returns (Project);
  rpc ListProjects(Empty) returns (ProjectList);
  rpc UpdateProjectSettings(...) returns (Project);
  rpc WatchProjectEvents(WatchRequest) returns (stream ProjectEvent);
  rpc UpdateCharacter(...) returns (Character);
  rpc UpdateTranslation(...) returns (Translation);
  rpc SetQcMode(...) returns (Project);
  rpc ExportProject(...) returns (OperationId);
  rpc GetNodes(Empty) returns (NodeList);
  rpc UpdateNodeSettings(...) returns (Node);
  rpc DisableNode(...) returns (Node);
  rpc ReconnectNode(...) returns (Node);
  rpc ManageModels(...) returns (stream ModelOpEvent);
  rpc GetSystemTelemetry(Empty) returns (stream TelemetryFrame);
}

service WorkerService {              // koordinatör → çalışan
  rpc Register(RegisterRequest) returns (RegisterResult);
  rpc RequestTasks(TaskRequest) returns (TaskAssignment); // ya da pull: Poll
  rpc Heartbeat(stream WorkerHeartbeat) returns (stream CoordinatorCommand);
  rpc ReportProgress(TaskProgress) returns (Ack);
  rpc CompleteTask(TaskResult) returns (Ack);
  rpc FailTask(TaskFailure) returns (Ack);
  rpc RenewLease(LeaseRenew) returns (LeaseGrant);
  rpc ReleaseLease(LeaseRelease) returns (Ack);
}

service ArtifactService {
  rpc Upload(stream ArtifactChunk) returns (ArtifactRef);
  rpc Download(ArtifactRef) returns (stream ArtifactChunk);
  rpc HasArtifact(ArtifactRef) returns (ArtifactStatus);
}

service TelemetryService {
  rpc StreamTelemetry(stream TelemetryFrame) returns (Ack);
  rpc GetHistory(TelemetryQuery) returns (TelemetryHistory);
}

service ReplicationService {         // koordinatör → yedek eşler
  rpc Replicate(stream ReplicationMessage) returns (ReplicationAck);
  rpc FetchSnapshot(LsnRange) returns (stream SnapshotChunk);
  rpc Promote(PromoteRequest) returns (PromoteResult);
}
```

### 8.2 Keşif ve eşleştirme akışı

1. Her düğüm açılışta mDNS'e `_dubstudio._tcp.local` yayınlar (node_id, ad, rol, protokol sürümü, sertifika parmak izi).
2. Yeni düğüm aynı ağdaki koordinatör adaylarını listeler; kullanıcı birini seçer veya ilk bulunanı önerir.
3. **Eşleştirme:** Koordinatör ekranında 6 haneli kod + QR (adres + token + parmak izi) gösterilir. Yeni düğüm kod/QR ile TLS bağlantısı kurar, karşılıklı parmak izi doğrulanır, küme CA'sından imzalı düğüm sertifikası + üyelik belgesi alır.
4. Eşleşmemiş düğümler yalnızca `DiscoveryService` çağırabilir; diğer tüm RPC'ler mTLS + üyelik doğrulaması ister.
5. Kullanıcı düğümü devre dışı bırakabilir (çalışan yeni görev almaz, mevcut kiraları iptal edilir/yenilenmez) veya yeniden bağlayabilir.

### 8.3 Koordinatör devri ve çoğaltma

- Koordinatör her durum değişikliğini `outbox_events`'e artan `lsn` ile yazar ve `ReplicationService` üzerinden çoğaltma yetkisi verilmiş eşlere akıtır. Eşler olayları kendi SQLite'larında uygular; periyodik olarak (ör. 60 sn veya N olayda) tam snapshot alır.
- **Koordinatör kaybı:** Çalışanlar kalp atışı kesilince yeni kira almaz; çalışan görevler yerel checkpoint'leriyle duraklatılır (devam eden sidecar işi tamamlanabilir, sonuç kuyruğa alınır).
- **Yeniden katılım:** Eski koordinatör geri dönerse en güncel LSN'e sahip olanla uzlaştırılır; daha eski olan artık koordinatör değilse yerel farkları atar/çeker.
- **Devir:** Kullanıcı bir düğümü "Koordinatör Yap" seçer (veya otomatik devir politikası açıksa en yüksek LSN + sağlıklı düğüm aday gösterilir, kullanıcı onaylar). Eski koordinatör erişilebilir değilse kalan düğümler arasında en yüksek LSN kazanır; split-brain'i önlemek için küme `term`/`epoch` damgası kullanılır ve eski koordinatör farklı epoch ile yazmayı reddeder.
- **Garantiler:** Tamamlanmış görevler ve artefaktlar kaybolmaz. Koordinatör kaybı anında henüz çoğaltılmamış son birkaç saniyelik olay kaybolabilir; etkilenen görevler `ready` durumuna döner ve yeniden çalıştırılır (idempotent). Bu, mimarinin bilinçli bir tercihidir (tam konsensüs/Raft yerine pratik günlük çoğaltma).

### 8.4 Güvenlik özeti

- mTLS zorunlu; düz metin RPC yok.
- Sertifikalar küme CA'sı tarafından imzalanır; CA özel anahtarı yalnızca koordinatörde ve korumalı diskte (`0600`) tutulur.
- Pairing kodu tek kullanımlık, kısa ömürlü (ör. 5 dk) ve deneme sınırlı.
- Yetkilendirme: yalnızca koordinatör proje durumunu değiştirebilir; çalışanlar yalnızca kendi kiraladıkları görevlerin sonuçlarını ve telemetrilerini yazabilir (fencing token doğrulaması).
- UI yerel sokete yalnızca aynı kullanıcı erişebilir; token dosyası korumalıdır.
- Model indirmeleri yalnızca HTTPS + SHA-256 doğrulamalı; imzasız/checksum'sız model çalıştırılmaz.

---

## 9. Çalışan Düğüm ve Donanım İzleme

### 9.1 Telemetri

- Örnekleme aralığı: 1 sn (ağ üzerinden 1 sn'de bir toplu gönderim).
- Kaynaklar: `sysinfo` (CPU/RAM/disk/ağ), GPU için NVML (NVIDIA), `rocm-smi`/sysfs (AMD), `i915`/`xe` sysfs (Intel) — hepsi tek `HardwareProbe` trait'i arkasında; GPU yoksa CPU modu.
- Ölçülenler: CPU %, GPU %, VRAM kullanım/toplam, RAM kullanım/toplam, GPU sıcaklığı, disk okuma/yazma hızı, ağ tx/rx hızı, aktif model, aktif görev sayısı, yüklü modeller ve bellek rezervasyonu.
- Koordinatör son örneği düğüm kaydında önbellekler, geçmişi `telemetry_samples`'a yazar (son 1 saat / ayarlanabilir).

### 9.2 Kaynak rezervasyonu

- Çalışan bir görevi kabul etmeden önce yerel olarak kaynak uygunluğunu doğrular (ör. model için gereken VRAM + marj). Yetersizse görevi reddeder (koordinatör başka düğüme yönlendirir).
- Model yükleme politikası: LRU ile bellekte tutma, gerektiğinde boşaltma; aynı anda aynı modeli iki kez yüklememe; VRAM sıkışınca düşük öncelikli modeli boşaltma.
- Kullanıcı `max_concurrent` ile sınır koyabilir; varsayılan `NULL` = dinamik (donanım + kuyruk durumuna göre, sabit sayı yok).

---

## 10. Adaptive Scheduler

### 10.1 Kavramlar

- **Uygunluk (eligibility):** Görev, düğümde kullanıcı tarafından etkinleştirilmiş bir yetenek mi? Düğüm `disabled` değil mi? Gerekli model düğümde kurulu/atanmış mı? Çevrimiçi mi? Gerekli kaynak (min VRAM/RAM/CPU) karşılanıyor mu?
- **Kira (lease):** Zamanlayıcı bir görevi bir düğüme kiralar; aynı görev başka düğüme verilmez. Kira TTL'i (ör. 15 sn) düğümden gelen heartbeats ile yenilenir.

### 10.2 Puanlama

Her uygun düğüm için:

```
score(node, task) =
    w_fit      * resource_fit(node, task)       # VRAM/RAM/CPU uygunluğu ve marj
  + w_idle     * idle_capacity(node)            # boşta olan daha yüksek puan
  - w_load     * current_load(node)             # cpu/gpu/ram kullanımı
  - w_thermal  * thermal_penalty(node)          # sıcaklık eşiğine yaklaşma
  - w_queue    * (node.running / concurrency)   # eşzamanlılık doluluğu
  + w_data     * data_locality(node, task)      # girdi artefaktı zaten bu düğümde mi
  + w_priority * effective_priority(node, task) # görev + düğüm öncelik ofseti
  - w_cost     * estimated_transfer_cost(task)  # ağ üzerinden büyük dosya taşıma maliyeti
```

- Sabit ağırlıklar yapılandırılabilir; **donanım modeline göre sabit kural yoktur**; tüm girdiler anlık telemetridir.
- `resource_fit`: görevin gerektirdiği VRAM + güvenlik marjı ≤ boş VRAM ise 1, değilse uygun değil (sert filtre). VRAM yetersizse düğüm elenir; uygun başka düğüm yoksa görev, bir düğümde yer açılana kadar `ready` kalır (veya kullanıcıya "yetersiz kaynak" uyarısı gider).
- `idle_capacity`: son telemetri penceresinde ortalama boşta kalma oranı. Boş düğümler daha çok görev alır.
- **Adalet / açlık önleme:** Aynı proje/görev türü için düğümler arasında yaşlanma (aging) terimi; uzun süre bekleyen yüksek öncelikli görev puan bonusu alır.
- **Öncelik:** Proje önceliği + aşama önceliği + düğüm `priority_offset`; yüksek öncelikli görevler önce kiralanır.

### 10.3 Çalışma döngüsü (koordinatör)

1. Her 200–500 ms'de veya yeni görev/telemetri olayında tetiklenir.
2. `ready` görevleri öncelik sırasına göre alır; her görev için uygun düğümleri filtreler ve puanlar.
3. En yüksek puanlı düğüme kira teklifi gönderir (push); düğüm 2 sn içinde kabul etmezse/reddederse sıradaki aday denenir. Alternatif olarak düğümler `PollTasks` ile kendi kapasitelerine göre iş çeker; tasarımda **hibrit**: koordinatör teklif eder, çalışan yerel doğrulama ile kabul/red eder.
4. Kira yenilenmezse süresi dolunca görev `ready`'ye döner; `attempt_count` artar; üstel geri çekilme (2/8/30 sn) uygulanır. Kalıcı hatalar (bozuk dosya, desteklenmeyen codec, model yok) yeniden denenmez, `failed` + kullanıcı bildirimi.
5. Aynı anda hem koordinatör hem çalışan olan düğüm kendi görevlerini de aynı mekanizmayla alır (kendine ayrıcalık yok).
6. Yeni düğüm katıldığında yetenekleri/telemetrisi kaydedilir ve bir sonraki döngüde otomatik değerlendirilir.

### 10.4 Kurtarma

- Çalışan düğüm bağlantısı kesilirse: koordinatör kiralarını iptal eder, görevleri `ready` yapar; düğüm yeniden bağlandığında yarım kalan işlerin checkpoint'leri (tamamlanmış chunk'lar) yeniden kullanılır.
- Görev çıktıları yüklenmeden düğüm çökerse yeniden çalıştırılır; yükleme tamamlandıysa idempotency sayesinde ikinci çalıştırma atlanır.

---

## 11. AI Adaptör Çerçevesi

### 11.1 Katmanlar

1. **Rust adapter trait'i (`dub-adapters`):** Her yetenek için tiplenmiş arayüz:
   ```rust
   #[async_trait]
   pub trait AsrEngine: Send + Sync {
       async fn transcribe(&self, req: AsrRequest, ctx: &JobContext) -> Result<AsrResult>;
       fn capabilities(&self) -> EngineCapabilities; // diller, model boyutu, GPU ihtiyacı
   }
   ```
   Benzer trait'ler: `DiarizationEngine`, `TranslationEngine`, `QcEngine`, `TtsEngine`, `EnhanceEngine`, `SeparationEngine`, `MediaEngine` (FFmpeg).
2. **Sidecar süreç yöneticisi:** Python motorlarını başlatır, sağlık kontrolü yapar, iş isteklerini iletir, iptal/ zaman aşımı yönetir, çökünce yeniden başlatır, model yükleme/boşaltma komutlarını gönderir.
3. **Sidecar protokolü:** Yerel Unix domain socket üzerinden gRPC (`EngineService`: `LoadModel`, `UnloadModel`, `Health`, `Capabilities`, `RunJob(stream JobEvent)`, `CancelJob`). Her motor bağımsız venv'de çalışır; ortak `dub_engine` çerçevesi protokolü, log formatını ve ilerleme raporlamayı standartlaştırır.
4. **İlerleme:** Sidecar iş sırasında gerçek birim ilerlemesi bildirir (ör. işlenen saniye / toplam süre, tamamlanan chunk); koordinatöre stream edilir. Sahte yüzde üretilmez; bilinmeyen aşamalarda "belirsiz" durumu gösterilir.

### 11.2 Motorlar ve sorumluluklar

| Yetenek | Birincil motor | Alternatifler | Notlar |
|---|---|---|---|
| ASR | faster-whisper / WhisperX (large-v3) | Whisper.cpp, diğer Whisper boyutları | VAD ile sessizlik atlama; kelime damgaları; dil tespiti |
| Diarizasyon | pyannote.audio pipeline | benzeri gömme tabanlı diarizasyon | Model erişimi/lisans kullanıcı sorumluluğunda; indirme sırasında onay |
| Ayrıştırma | Demucs (dialog odaklı ayar) | diğer kaynak ayrıştırma modelleri | Müzik+efekt kanalı korunur; diyalog kanalı ASR'ye gider |
| Çeviri / Bağlam / QC | llama.cpp veya Ollama adapter'ı | vLLM, herhangi bir yerel LLM | Model seçimi katalogdan; QC için ayrı model atanabilir |
| TTS | XTTS-v2 (Türkçe doğrulanmış) | Türkçe destekli diğer açık modeller | Karakter başına referans ses; duygu/hız parametreleri; süre uyumu |
| İyileştirme | FFmpeg DSP (loudnorm, EQ, de-noise) | isteğe bağlı model tabanlı enhancer | Loudness standardı (ör. -23 LUFS) ve ortam eşleme |
| Medya | FFmpeg/FFprobe | — | Stream copy ile hızlı mux; MKV birincil |

### 11.3 Yeni model ekleme

1. Katalog manifestine model tanımı eklenir (yetenek, lisans, Türkçe desteği, donanım gereksinimleri, SHA-256, çalışma zamanı).
2. Gerekliyse mevcut adaptör sözleşmesini uygulayan yeni bir Python sidecar başlatıcısı yazılır.
3. Model Manager indirir/doğrular; kullanıcı düğümlere atar.
4. Çekirdek kodda değişiklik gerekmez.

### 11.4 Model lisansları ve etik

- Katalog her modelin lisansını ve ticari kullanım kısıtını gösterir (ör. XTTS-v2 lisansı ticari kullanımda ek şartlar içerir; pyannote modelleri koşullu erişimlidir).
- Ses klonlama yalnızca kullanıcının hak sahibi olduğu veya açıkça izin verdiği ses örnekleriyle yapılır; uygulama bu onayı kayıt altına alır ve uyarı gösterir.
- Proje yalnızca kişisel kullanım amaçlıdır; bu kısıt arayüzde ve dokümantasyonda belirtilir.

---

## 12. Bağlam Odaklı Çeviri, Bellek, Sözlük ve Kalite Kontrolü

### 12.1 Bağlam oluşturma

- **Sahne bölütleme:** Zaman boşlukları (>2 sn), VAD, sahne değişimi sezgileri ve LLM ile sahne sınırları/özetleri çıkarılır.
- **Karakter profili:** Her karakterin adı, cinsiyeti, konuşma tarzı, ilişkileri (kardeş, patron, düşman...), tipik hitap biçimleri ve önceki replikleri bir bağlam kartında toplanır.
- **Çeviri girdisi:** Hedef replik + önceki/sonraki N replik (konuşmacı etiketli) + sahne özeti + ilgili sözlük terimleri + TM eşleşmeleri + karakter bağlam kartı + üslup talimatı.
- **Bağlam belleği:** Proje boyunca onaylanmış özel isimler, terimler, espriler, tekrar eden kalıplar ve karakter ses tonu kararları `glossary_terms` + `tm_entries` + sahne özetlerinde kalıcıdır. Yeni çeviri bu belleği referans alır; bellek büyüdükçe vektör benzerlik (SQLite içinde gömme tablosu) ile ilgili kısım seçilir.
- **Parçalı çalışma:** Çeviri replik grupları halinde yapılır ama bağlam penceresi komşu grupları kapsar; tutarlılık için bir sahnenin çevirisi aynı bağlam anlık görüntüsüyle üretilir.

### 12.2 Translation Memory ve Glossary

- Kullanıcı bir çeviriyi onayladığında (veya düzenleyip kaydettiğinde) `tm_entries`'e kaynak-hedef çifti yazılır (bağlam hash'i ile).
- Sözlük terimleri kullanıcı tarafından eklenir/düzenlenir/kilitlenir; LLM promptuna zorunlu terimler olarak girer; çeviri sonrası terim tutarlılığı otomatik kontrol edilir.
- Film bazlı sözlük genel kullanıcı sözlüğünü ezer; kilitli terimler değiştirilemez.

### 12.3 İki modelli kalite kontrolü

- **Birincil model:** Çeviriyi üretir.
- **İkinci model (QC):** Farklı bir model/konfigürasyon olarak atanabilir. Girdi olarak yalnızca çeviri değil; **kaynak metin + komşu bağlam + karakter kartı + sözlük + TM** verilir. Yapılandırılmış çıktı üretir: `verdict`, `issues[{type, severity, explanation, suggestion}]`, `score`.
- **Kontroller:** anlam kayması, eksik/fazla bilgi, yanlış karakter ifadesi/hitap, terim tutarsızlığı, anlamsız cümle, dil bilgisi, bağlam hatası. Kural tabanlı ek kontroller (boş çeviri, kaynakla uzunluk oranı aşırı sapma, sözlük ihlali, tekrar eden cümle) modelden bağımsız çalışır.
- **Modlar:**
  - **Katı:** QC `pass` değilse veya herhangi bir `issue` varsa çeviri `qc_flagged` → kullanıcı onayı bekler; TTS'e gitmez.
  - **Dengeli:** Yüksek güvenli (issue yok + skor eşiği üstü + kural kontrolleri temiz) otomatik `qc_passed`; diğerleri işaretlenir, kullanıcı onayı bekler.
  - **Otomatik:** QC modeli önerilen düzeltmeyi uygular (yeni sürüm, `editor=qc_model`), yeniden QC edilir; yine sorunluysa kullanıcıya işaretlenir (sonsuz döngü engeli: en fazla 2 düzeltme turu). Kullanıcı her zaman manuel düzenleyebilir.
- **Onay:** Kullanıcı düzenleyiciden onayladığında `approved` olur ve TTS kuyruğuna girer. Onaysız/şüpheli çeviri asla otomatik seslendirilmez (Otomatik modda dahi düzeltme başarısızsa durur).

---

## 13. Ses Ayrıştırma, Senkronizasyon ve Miks

1. **Ayrıştırma:** Kaynak ses PCM'e çözülür; Demucs ile `dialogue` ve `background` (müzik+efekt) kanallarına ayrılır. Ayrıştırma kalitesi düşükse kullanıcıya uyarı ve "orijinal sesi tamamen koru / kısmen düşür" seçeneği sunulur.
2. **Diyalog kanalı** ASR + diarizasyon için kullanılır.
3. **Miks:** Her Türkçe replik için hedef süre orijinal repliğin süresidir. TTS hızı süreye göre ayarlanır (makul sınırlar içinde, ör. ±%15); yine sığmazsa hafif zaman germe (WSOLA/atempo) uygulanır; taşma durumunda komşu replikle çakışma kontrolü ve isteğe bağlı çeviri kısaltma önerisi yapılır.
4. **Ses iyileştirme:** Loudness standardizasyonu, EQ, de-esser, hafif ortam ekleme (orijinal sahnenin oda tonu/impulse özelliklerinden türetilen hafif yankı) — abartılı efekt yok.
5. **Ducking:** Background kanalı, Türkçe diyalog aktifken hafifçe kısılır (sidechain/otomasyon), diyalog olmayan yerlerde tam seviyede kalır.
6. **Senkron:** Her replik orijinal zaman damgasına yerleştirilir; kelime düzeyinde hizalama opsiyonel ileri aşama. Final miks, orijinal süreyle örnek-hassas hizalanır; A/V drift kontrolü yapılır.
7. **Mux:** FFmpeg ile video stream copy; ses AAC/Opus (MKV) veya AAC (MP4). MKV çıktısında orijinal ses, Türkçe dub ve (varsa) altyazı ayrı ses/altyazı track'leri olarak korunur; MP4'te uyumluluk için varsayılan ses Türkçe olur.

---

## 14. Model Yönetimi

- **Katalog:** Yerel `catalog.json` (uygulamayla gelir) + kullanıcı tarafından içe aktarılabilir manifest. Her giriş: kimlik, sürüm, yetenek, kaynak URL'leri, SHA-256, boyut, lisans, Türkçe desteği (`native`/`adapter`/`none`), min VRAM/RAM, çalışma zamanı sürümü, parametre şeması.
- **İndirme:** İlk kurulumda kullanıcı seçer; arka planda parça parça, devam ettirilebilir indirme; SHA-256 doğrulaması; başarısız parça yeniden denenir.
- **Depolama:** Düğüm başına model dizini; aynı model birden fazla düğüme dağıtılabilir; yerel ağda bir düğümden diğerine aktarım (ArtifactService üzerinden) desteklenir.
- **Atama:** Kullanıcı her yetenek için modeli ve hangi düğüm(ler)de çalışacağını seçer; bir düğümde birden fazla model kurulu olabilir, görev bazında seçim `model_overrides_json` ile yapılır.
- **Silme:** Kullanıcı modeli silebilir; çalışan görev varsa önce durdurulur/uyarılır.
- **Bakım:** Kullanılmayan modeller LRU ile bellekten boşaltılır; disk alanı ve bütünlük periyodik kontrol edilir.

---

## 15. Arayüz Mimarisi ve Sayfa Taslakları

### 15.1 Teknik yapı

- **Tauri 2 + React + TypeScript + Vite.** Durum yönetimi: küçük, tipli store (Zustand veya benzeri). `dubd` ile yerel IPC üzerinden tipli istemci; olaylar SSE/stream ile canlı akar.
- **Tasarım sistemi:** CSS değişkenleriyle token'lar (renk, tipografi, boşluk, yarıçap, gölge, hareket). Açık/koyu tema sistem tercihini izler, kullanıcı override edebilir. Bileşenler: kart, kenar çubuğu, toolbar, tablo, ilerleme çubuğu, modal/sheet, toast, form alanları. Apple HIG ilkeleri (netlik, tutarlılık, geri bildirim, erişilebilirlik) esas alınır; macOS birebir kopyalanmaz. `apple-design` skill'i tasarım incelemesi için kullanılabilir.
- **Wayland/Arch:** WebKitGTK 4.1 (Tauri 2 varsayılanı), yerel dosya seçici diyalogları, yüksek DPI, klavye kısayolları, erişilebilirlik (odak halkaları, ARIA, kontrast).
- **Navigasyon:** Sol kenar çubuğu (bölümler) + üst bağlam çubuğu (aktif proje, küme durumu). Çevrimdışı/bağlantı kesildi gibi durumlar belirgin gösterilir.

### 15.2 Sayfalar

1. **Dashboard:** Küme özeti (aktif düğümler, toplam/boş kapasite), aktif projeler ve ilerlemeleri, son olaylar, hızlı eylemler (Yeni Film, Modeller).
2. **Film Projeleri:** Proje kartları/listesi (başlık, durum, ilerleme, dil, tarih), arama/filtre, arşivleme, silme, devam ettirme.
3. **Yeni Film Yükle:** Dosya seçici/sürükle-bırak, ffprobe özeti, kaynak/hedef dil, QC modu, karakter tespiti tercihi, kaynak seçimi, başlatma ve otomatik DAG oluşturma.
4. **İşlem Takibi:** 11 aşamalı gerçek ilerleme çubukları, toplam/işlenen süre, konuşma/çeviri/QC/TTS/ses parçası/birleştirilen süre sayaçları, ETA (geçmiş hızdan hesaplanan, belirsizse "—"), aktif düğümler ve görev dağılımı; canlı görev kuyruğu; hata/uyarı günlüğü.
5. **Karakter Yönetimi:** Karakter listesi, konuşmacı eşleme, cinsiyet/tarz/ton düzenleme, Türkçe ses seçimi, ses önizleme (metin yaz → sentezle → dinle), konuşma geçmişi, konuşmacıları birleştirme/ayırma (yanlış eşlemeyi düzeltme), ses örneği yükleme ve izin onayı.
6. **Çeviri Düzenleyicisi:** Sahne/replik listesi; kaynak metin ve Türkçe çeviri yan yana; oynatıcı ile senkron dinleme; QC işaretleri ve açıklamaları; düzenleme, sürüm geçmişi, onaylama/reddetme; sözlük terimlerini vurgulama ve hızlı ekleme; toplu onay; filtre (işaretli, onay bekleyen, tümü).
7. **AI Modelleri:** Katalog, kurulu modeller, indirme/silme, model kartları (boyut, lisans, Türkçe desteği, donanım gereksinimi), düğüm bazında atama.
8. **Çalışan Bilgisayarlar:** Düğüm tablosu (ad, durum, CPU/GPU/VRAM/RAM/sıcaklık, aktif model, aktif görev, görev geçmişi); düğüm ekleme/eşleştirme (kod/QR), devre dışı bırakma, yeniden bağlama, koordinatör yapma; düğüm ayarlarına geçiş; canlı telemetri grafikleri.
9. **İstemci Ayarları:** Seçili düğüm için 8 yeteneğin bağımsız açma/kapama anahtarları, eşzamanlı görev sınırı, öncelik ofseti, model seçimi, geçici devre dışı bırakma, yeniden bağlama; değişikliklerin anında uygulanması.
10. **Sistem İzleme:** Küme genelinde zaman serisi grafikleri (CPU/GPU/VRAM/RAM/sıcaklık/disk/ağ), düğüm bazında karşılaştırma, olay/hata günlükleri, ağ topolojisi görünümü.
11. **Genel Ayarlar:** Dil, tema, çalışma dizini, eşzamanlılık varsayılanları, QC varsayılan modu, ses standardı, küme güvenliği (CA, eşleşmiş düğümler), otomatik devir politikası, veri yedekleme/dışa aktarma, günlük seviyesi.

### 15.3 İlerleme verisi

Tüm ilerlemeler gerçek olaylardan türetilir: tamamlanan görev birimleri / toplam birimler, işlenen medya süresi, üretilen artefakt sayıları. Herhangi bir sayı henüz hesaplanamıyorsa "bilinmiyor" olarak gösterilir; tahmini yüzde üretilmez. ETA, son W dakikadaki gerçek işlem hızına göre hesaplanır ve hız bilinmiyorsa gösterilmez.

---

## 16. Güvenilirlik, Performans ve Veri Bütünlüğü

- **Checkpoint:** Uzun aşamalar (ASR, TTS, ayrıştırma) chunk bazında tamamlanan sonuçları kaydeder; uygulama/düğüm çökse bile tamamlanmış chunk'lar yeniden yapılmaz.
- **Yeniden başlatma:** `dubd` açılışta yarım kalan `running/leased` görevlerden süresi dolmuş olanları `ready`'ye çeker, kalan kiraları sahiplenir/iptal eder; kullanıcıya kaldığı yerden devam seçeneği sunulur.
- **Otomatik yeniden deneme:** Geçici hatalar (ağ, OOM, süreç çökmesi) üstel geri çekilmeyle; kalıcı hatalar (bozuk medya, desteklenmeyen biçim, eksik model) tekrar denenmeden işaretlenir.
- **Ağ kurtarma:** gRPC yeniden bağlanma + üstel geri çekilme; çevrimdışı düğüm "bağlantı kesildi" olarak işaretlenir, döndüğünde durum senkronize edilir.
- **Veri bütünlüğü:** Artefaktlar SHA-256 doğrulanır; SQLite `integrity_check` bakımda; replikasyon LSN tutarlılığı; fencing token ile eski koordinatörün yazması engellenir.
- **Loglama:** Yapılandırılmış (JSON) loglar, döngüsel dosyalar, düğüm başına; hata kayıtları proje bazında görülebilir.
- **Kaynak disiplini:** Model LRU boşaltma, görev başına bellek limiti, büyük dosyalarda streaming, gereksiz yeniden kodlamadan kaçınma (stream copy).

---

## 17. Geliştirme Aşamaları ve Test Planı

Her aşama sonunda çalışan özellik + test + dokümantasyon teslim edilir; sonraki aşamaya geçilmeden önceki aşama doğrulanır.

### Aşama 0 — Mimari ve iskelet
- Cargo workspace, crate iskeletleri, protobuf tanımları, SQLite migrasyonları, CI (fmt, clippy, test).
- Test: derleme, migration, temel tip serileştirme.

### Aşama 1 — Tek düğüm dikey dilim
- `dubd` tek süreç; proje oluşturma, medya ekleme, ffprobe, ses çıkarma, FFmpeg ile sadece zaman damgalı transkript stub'ı; görev durum makinesi + kalıcılık + kurtarma.
- Test: örnek kısa kliplerle uçtan uca (medya → görev → artefakt), çökme sonrası devam, idempotency.

### Aşama 2 — AI çekirdeği (yerel, tek düğüm)
- Sidecar çerçevesi; ASR (WhisperX), diarizasyon, bağlam + çeviri, QC, TM/sözlük; model kataloğu/indirme.
- Test: İngilizce küçük klip → Türkçe altyazı; çeviri birim testleri (glossary, TM, QC modları), sidecar hata/çökme testleri.

### Aşama 3 — Ses üretimi ve miks
- Demucs ayrıştırma, TTS adaptörü (XTTS-v2), ses iyileştirme, süre uyumu, ducking, senkron miks, FFmpeg mux (MKV/MP4).
- Test: sentetik/izinli kliplerle tam dublaj çıktısı; loudness/süre/senkron toleransları; stream copy doğrulaması.

### Aşama 4 — Dağıtık sistem
- gRPC servisleri, mDNS keşif, pairing/mTLS, telemetri, scheduler, kira/retry/kurtarma, replikasyon ve koordinatör devri, düğüm ayarları.
- Test: çoklu yerel süreç simülasyonu (4–5 düğüm), ağ kesintisi, düğüm çökmesi, koordinatör devri, yetersiz VRAM senaryosu, yetki testleri, scheduler özellik testleri (tek kira, adalet, öncelik).

### Aşama 5 — Masaüstü arayüzü
- Tauri + React; 11 sayfa, tasarım token'ları, açık/koyu tema, canlı ilerleme, çeviri düzenleyicisi, karakter/ses önizleme, düğüm yönetimi, sistem izleme.
- Test: bileşen testleri, IPC sözleşme testleri, Wayland/Arch üzerinde manuel E2E, klavye/erişilebilirlik kontrolleri.

### Aşama 6 — Sertleştirme ve paketleme
- Hata senaryoları, performans (büyük dosya, uzun film), veri yedekleme, model lisans/uyarı akışları, paketleme (Arch paketi / AppImage benzeri), kullanıcı dokümantasyonu.
- Test: uzun süreli dayanıklılık, bellek sızıntısı, tekrarlanabilir kurulum, çevrimdışı doğrulama.

### Test stratejisi özeti
- Birim testleri (Rust modülleri, Python adaptörleri), entegrasyon testleri (SQLite + artefakt + sidecar), protokol testleri (tonic test sunucuları), kaos/hataya enjeksiyon (düğüm/koordinatör kaybı), medya altın testleri (kısa, hak sahibi kliplerle kalite metrikleri: WER, TER, süre uyumu, LUFS, drift), UI testleri (vitest + Playwright/Tauri sürücüsü), performans testleri.

---

## 18. Riskler, Varsayımlar ve Onay Gerektiren Kararlar

### Riskler ve azaltma
| Risk | Etki | Azaltma |
|---|---|---|
| Film diyaloğu/müzik ayrıştırma mükemmel değil | Ses kalitesi | Kullanıcıya seçenek + uyarı; background stem'i koruma; alternatif modeller |
| Diarizasyonun çok konuşmacılı sahnelerde hata yapması | Yanlış ses ataması | Manuel birleştirme/ayırma, güven göstergesi, isteğe bağlı insan doğrulama aşaması |
| Türkçe TTS/LLM kalitesi modele bağlı | Çeviri/ses kalitesi | Türkçe desteği doğrulanmış modeller; QC ikinci model; kullanıcı düzenlemesi |
| Model lisansları (XTTS-v2, pyannote) | Yasal | Katalogda açık lisans/uyarı; kullanıcı onayı; kişisel kullanım kapsamı |
| Koordinatör kaybında son birkaç saniyelik veri kaybı | Küçük yeniden işlem | replikasyon + idempotent yeniden çalıştırma; istenirse ileride Raft'a yükseltme |
| Donanım çeşitliliği (NVIDIA/AMD/Intel/CPU) | Uyumluluk | Tek `HardwareProbe` soyutlaması; GPU yoksa CPU yolu; motor başına cihaz seçimi |
| Wayland/WebKitGTK sürüm farkları | UI sorunları | Arch üzerinde erken test; Tauri 2 güncel sürüm; yedek pencere ayarları |

### Onayınızı bekleyen kararlar
1. **Teknoloji yığını** (Rust + Tauri 2 + React/TS, gRPC/Tonic, SQLite, mDNS) onaylanıyor mu? (Alternatif: UI için Svelte; RPC için düz HTTP/JSON.)
2. **Koordinatör devri modeli:** pratik günlük çoğaltma + kullanıcı onaylı/otomatik aday devri yeterli mi, yoksa tam konsensüs (Raft benzeri) isteniyor mu?
3. **Arayüz önceliği:** İlk sürümde salt işlevsel Tauri arayüzü mü yoksa tasarım cilalı arayüz mü? (Plan: mimari doğrulandıktan sonra arayüz Aşama 5'te ama erken prototip Aşama 1'de olabilir.)
4. **İlk hedef platform:** Arch Linux + Wayland birincil, diğer dağıtımlar ikincil mi?
5. **Python motor yönetimi:** Her motor ayrı venv (önerilen, izole) mi, tek paylaşımlı venv mi?
6. **AI model varsayılanları:** İlk çalışan seti için Whisper large-v3 (veya hız için large-v3-turbo/faster-whisper), pyannote, Demucs, XTTS-v2, çeviri için belirli bir yerel LLM önerisi (kullanıcı seçer) kabul mü?
7. **Model lisans/erişim onayı:** pyannote gated model ve XTTS-v2 lisans şartları kullanıcı tarafından indirme sırasında kabul edilsin mi?

---

## 19. Onay Sonrası İlk Adım

Onaydan sonra Aşama 0 ile başlanır: workspace iskeleti, protobuf sözleşmeleri, SQLite migrasyonları, `dubd` temel servis iskeleti ve CI. Her aşamada çalışan çıktı, testler ve güncellenmiş dokümantasyon teslim edilir.
