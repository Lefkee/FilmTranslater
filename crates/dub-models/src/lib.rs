//! Model kataloğu, indirme, SHA-256 doğrulama ve düğüm atamaları.

use dub_core::{CoreError, ModelInfo, ModelTurkishSupport, NodeId, Result};
use dub_store::Database;
use futures::StreamExt;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use tracing::info;

pub const DEFAULT_CATALOG_JSON: &str = r#"[
 {"id":"whisper-large-v3","name":"Whisper large-v3 (faster-whisper)","capability":"asr","version":"2025","source_url":"https://huggingface.co/SYSTRAN/faster-whisper-large-v3/resolve/main/model.bin","sha256":"","size_bytes":3100000000,"license":"MIT","turkish_support":"native","min_vram_mb":4096,"min_ram_mb":4096,"runtime":"python/faster-whisper","notes":"Kelime düzeyi zaman damgası için WhisperX ile birlikte kullanılır."},
 {"id":"whisper-large-v3-turbo","name":"Whisper large-v3-turbo","capability":"asr","version":"2025","source_url":"https://huggingface.co/mobiuslabsgmbh/faster-whisper-large-v3-turbo/resolve/main/model.bin","sha256":"","size_bytes":1600000000,"license":"MIT","turkish_support":"native","min_vram_mb":2048,"min_ram_mb":3072,"runtime":"python/faster-whisper","notes":"Daha hızlı transkripsiyon için alternatif Whisper profili."},
 {"id":"whisper-medium","name":"Whisper medium (faster-whisper)","capability":"asr","version":"2025","source_url":"https://huggingface.co/Systran/faster-whisper-medium/resolve/main/model.bin","sha256":"","size_bytes":1500000000,"license":"MIT","turkish_support":"native","min_vram_mb":2048,"min_ram_mb":3072,"runtime":"python/faster-whisper","notes":"Orta VRAM bütçeli bilgisayarlar için dengeli ASR."},
 {"id":"pyannote-speaker-diarization-3.1","name":"pyannote Speaker Diarization 3.1","capability":"diarize","version":"3.1","source_url":"https://huggingface.co/pyannote/speaker-diarization-3.1","sha256":"","size_bytes":120000000,"license":"MIT (model koşullu erişimli)","turkish_support":"adapter","min_vram_mb":1024,"min_ram_mb":2048,"runtime":"python/pyannote","notes":"Hugging Face erişim belirteci kullanıcı tarafından sağlanır."},
 {"id":"local-ecapa-diarize","name":"Yerel ECAPA Konuşmacı Ayrımı (Tokensuz)","capability":"diarize","version":"1.0","source_url":"","sha256":"","size_bytes":90000000,"license":"Apache-2.0 / SpeechBrain","turkish_support":"adapter","min_vram_mb":0,"min_ram_mb":1024,"runtime":"python/speechbrain","notes":"ECAPA ses gömme vektörleri + WebRTC VAD + kümeleme; Hugging Face belirteci gerekmez. Varsayılan CPU, isteğe bağlı GPU."},
 {"id":"demucs-htdemucs","name":"Demucs htdemucs","capability":"separate","version":"4","source_url":"https://dl.fbaipublicfiles.com/demucs/htdemucs/th.zip","sha256":"","size_bytes":320000000,"license":"MIT","turkish_support":"adapter","min_vram_mb":2048,"min_ram_mb":4096,"runtime":"python/demucs","notes":"Diyalog/müzik ayrıştırma; kalite filme göre değişir."},
 {"id":"demucs-htdemucs-ft","name":"Demucs htdemucs_ft (Yüksek Kalite)","capability":"separate","version":"4","source_url":"","sha256":"","size_bytes":340000000,"license":"MIT","turkish_support":"adapter","min_vram_mb":3072,"min_ram_mb":4096,"runtime":"python/demucs","notes":"İnce ayarlı ayrıştırma; diyalog ve müzik ayrımında daha yüksek ayrım."},
 {"id":"llama-3.1-8b-tr","name":"Llama 3.1 8B (Türkçe ince ayarlı GGUF)","capability":"llm","version":"1","source_url":"https://huggingface.co/trendyol/llama-3.1-8b-turkish-gguf/resolve/main/model.gguf","sha256":"","size_bytes":4800000000,"license":"Llama 3.1 Community","turkish_support":"native","min_vram_mb":6144,"min_ram_mb":8192,"runtime":"llama.cpp","notes":"Çeviri ve bağlam analizi için birincil öneri."},
 {"id":"qwen2.5-7b-instruct","name":"Qwen2.5 7B Instruct GGUF","capability":"llm","version":"2.5","source_url":"https://huggingface.co/Qwen/Qwen2.5-7B-Instruct-GGUF/resolve/main/qwen2.5-7b-instruct-q4_k_m.gguf","sha256":"","size_bytes":4500000000,"license":"Apache-2.0 (Qwen license)","turkish_support":"adapter","min_vram_mb":6144,"min_ram_mb":8192,"runtime":"llama.cpp","notes":"Türkçe için alternatif; QC modeli olarak kullanılabilir."},
 {"id":"qwen2.5-1.5b-instruct","name":"Qwen2.5 1.5B Instruct (CPU uyumlu GGUF)","capability":"llm","version":"2.5","source_url":"https://huggingface.co/Qwen/Qwen2.5-1.5B-Instruct-GGUF/resolve/main/qwen2.5-1.5b-instruct-q4_k_m.gguf","sha256":"","size_bytes":1120000000,"license":"Apache-2.0","turkish_support":"adapter","min_vram_mb":0,"min_ram_mb":2048,"runtime":"llama.cpp","notes":"CPU'da yerel çeviri için hafif model (Q4_K_M)."},
 {"id":"ollama:qwen2.5:7b","name":"Ollama · qwen2.5:7b (Yerel Sunucu)","capability":"llm","version":"2.5","source_url":"","sha256":"","size_bytes":0,"license":"Apache-2.0","turkish_support":"adapter","min_vram_mb":6144,"min_ram_mb":8192,"runtime":"ollama","notes":"Yerel Ollama API (127.0.0.1:11434) üzerinden çalışır."},
 {"id":"xtts-v2","name":"Coqui XTTS-v2 (Çoklu Ses Klonlama)","capability":"tts","version":"2","source_url":"https://huggingface.co/coqui/XTTS-v2/resolve/main/model.pth","sha256":"","size_bytes":1870000000,"license":"CPML (ticari kullanımda kısıtlar var)","turkish_support":"native","min_vram_mb":6144,"min_ram_mb":8192,"runtime":"python/TTS","notes":"Karakter ses klonlama için kullanıcı izni zorunludur."},
 {"id":"piper-tr-fahrettin-medium","name":"Piper Türkçe · Fahrettin (Erkek Ses)","capability":"tts","version":"1.0","source_url":"https://huggingface.co/rhasspy/piper-voices/resolve/1af0d6b01d3dbe698a426f0c3424650ef77fc131/tr/tr_TR/fahrettin/medium/tr_TR-fahrettin-medium.onnx","sha256":"","size_bytes":63200000,"license":"MIT","turkish_support":"native","min_vram_mb":0,"min_ram_mb":512,"runtime":"python/piper-tts","notes":"Hafif, hızlı ve GPU gerektirmeyen Türkçe nöral ses modeli."},
 {"id":"piper-tr-dfki-medium","name":"Piper Türkçe · DFKI (Stüdyo Ses)","capability":"tts","version":"1.0","source_url":"https://huggingface.co/rhasspy/piper-voices/resolve/main/tr/tr_TR/dfki/medium/tr_TR-dfki-medium.onnx","sha256":"","size_bytes":63200000,"license":"MIT","turkish_support":"native","min_vram_mb":0,"min_ram_mb":512,"runtime":"python/piper-tts","notes":"Doğal telaffuzlu düşük kaynaklı Türkçe seslendirme modeli."},
 {"id":"piper-tr-fettah-medium","name":"Piper Türkçe · Fettah (Erkek Ses)","capability":"tts","version":"1.0","source_url":"https://huggingface.co/rhasspy/piper-voices/resolve/c943ef2ef718de2600086f77cb0b3b5353110efd/tr/tr_TR/fettah/medium/tr_TR-fettah-medium.onnx","sha256":"","size_bytes":63200000,"license":"MIT","turkish_support":"native","min_vram_mb":0,"min_ram_mb":512,"runtime":"python/piper-tts","notes":"Alternatif erkek Türkçe nöral ses modeli (CPU uyumlu)."},
 {"id":"piper-tr-ilkiz-medium","name":"Piper Türkçe · İlkiz (Kadın Ses)","capability":"tts","version":"1.0","source_url":"https://huggingface.co/ilkeraktuna/piper-tts-tr-ilkiz-medium/resolve/main/ilkiz.onnx","sha256":"","size_bytes":63500000,"license":"MIT","turkish_support":"native","min_vram_mb":0,"min_ram_mb":512,"runtime":"python/piper-tts","notes":"Topluluk tarafından yayımlanmış Türkçe Piper kadın sesi."},
 {"id":"piper-tr-cem-medium","name":"Piper Türkçe · Cem (Erkek Ses)","capability":"tts","version":"1.0","source_url":"https://huggingface.co/dcx514ai/piper_tts_turkish_high/resolve/main/last.onnx","sha256":"","size_bytes":84900000,"license":"MIT","turkish_support":"native","min_vram_mb":0,"min_ram_mb":512,"runtime":"python/piper-tts","notes":"CPU üzerinde çalışan Türkçe Piper erkek sesi."},
 {"id":"piper-tr-antalia-medium","name":"Piper Türkçe · Antalia (Kadın Ses)","capability":"tts","version":"1.0","source_url":"https://huggingface.co/ozgurguler/piper-tr-antalia-medium/resolve/main/tr_TR-antalia-medium.onnx","sha256":"","size_bytes":63500000,"license":"CC-BY-4.0","turkish_support":"native","min_vram_mb":0,"min_ram_mb":512,"runtime":"python/piper-tts","notes":"CC-BY-4.0: Antalia atfını koruyun; sentetik olduğunu belirtin ve bu sesi gerçek bir kişiyi taklit etmek için kullanmayın."},
 {"id":"ffmpeg-loudnorm","name":"FFmpeg loudnorm + EQ hattı","capability":"enhance","version":"1","source_url":"","sha256":"","size_bytes":0,"license":"LGPL/GPL (sistem FFmpeg)","turkish_support":"adapter","min_vram_mb":0,"min_ram_mb":256,"runtime":"ffmpeg","notes":"Model indirme gerektirmez; sistem FFmpeg kullanılır."},
 {"id":"videogen-cinematic-ffmpeg","name":"Sinematik Hareketli Sahne (FFmpeg · Sıfır VRAM)","capability":"videogen","version":"1.0","source_url":"","sha256":"","size_bytes":0,"license":"LGPL/GPL (sistem FFmpeg)","turkish_support":"native","min_vram_mb":0,"min_ram_mb":512,"runtime":"ffmpeg","notes":"Ek model indirmeden sahne başlığı, altyazı, dinamik arka plan/görsel ve kamera hareketiyle video üretir."},
 {"id":"videogen-diffusers-sdxl-turbo","name":"Diffusers SDXL-Turbo + Kamera Hareketi (6 GB VRAM)","capability":"videogen","version":"1.0","source_url":"","sha256":"","size_bytes":0,"license":"Stability AI Community / Open RAIL","turkish_support":"adapter","min_vram_mb":4096,"min_ram_mb":8192,"runtime":"python/diffusers","notes":"Her sahne için AI görseli üretip FFmpeg ile akıcı yakınlaştırma/kaydırma hareketi uygular (cpu_offload ile 6 GB VRAM uyumlu)."},
 {"id":"videogen-comfyui","name":"ComfyUI Yerel API (LTX-Video / Wan2.1 / SDXL)","capability":"videogen","version":"1.0","source_url":"","sha256":"","size_bytes":0,"license":"GPL-3.0 (yerel ComfyUI sunucusu)","turkish_support":"adapter","min_vram_mb":4096,"min_ram_mb":8192,"runtime":"comfyui","notes":"Yerel ComfyUI HTTP API (127.0.0.1:8188) üzerinden özel video iş akışlarını çalıştırır."}
]"#;

#[derive(Clone)]
pub struct ModelManager {
    db: std::sync::Arc<Database>,
    models_dir: PathBuf,
    client: reqwest::Client,
    download_lock: std::sync::Arc<tokio::sync::Mutex<()>>,
}

impl ModelManager {
    pub fn new(db: std::sync::Arc<Database>, models_dir: impl AsRef<Path>) -> Result<Self> {
        std::fs::create_dir_all(&models_dir)?;
        Ok(Self {
            db,
            models_dir: models_dir.as_ref().to_path_buf(),
            client: reqwest::Client::builder()
                .user_agent("local-dub-studio/0.1")
                .connect_timeout(std::time::Duration::from_secs(20))
                .build()
                .map_err(|e| CoreError::Engine(format!("http: {e}")))?,
            download_lock: std::sync::Arc::new(tokio::sync::Mutex::new(())),
        })
    }

    pub fn seed_catalog(&self) -> Result<()> {
        let models: Vec<ModelInfo> = serde_json::from_str(DEFAULT_CATALOG_JSON)?;
        for m in &models {
            self.db
                .upsert_model(m, &json!({"id": m.id, "version": m.version}))?;
        }
        // ffmpeg-loudnorm yerel olarak kurulu kabul edilir.
        Ok(())
    }

    pub fn path_for(&self, model_id: &str) -> PathBuf {
        self.models_dir
            .join(format!("{}.bin", model_id.replace(['/', ':'], "_")))
    }

    pub fn path_for_model(&self, model: &ModelInfo) -> PathBuf {
        let source_url = model.source_url.as_deref().unwrap_or("").trim();
        let safe = if source_url.is_empty() {
            model.id.replace(['/', ':'], "_")
        } else {
            let mut hasher = Sha256::new();
            hasher.update(source_url.as_bytes());
            format!("remote-{}", hex::encode(hasher.finalize()))
        };
        let ext = model
            .source_url
            .as_deref()
            .and_then(|u| u.split('?').next())
            .and_then(|u| Path::new(u).extension())
            .and_then(|e| e.to_str())
            .filter(|e| {
                matches!(
                    *e,
                    "onnx" | "gguf" | "bin" | "pth" | "zip" | "pt" | "safetensors"
                )
            })
            .unwrap_or("bin");
        self.models_dir.join(format!("{safe}.{ext}"))
    }

    pub fn sha256_file(path: &Path) -> Result<String> {
        use std::io::Read;
        let mut f = std::fs::File::open(path)?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 1024 * 1024];
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Ok(hex::encode(hasher.finalize()))
    }

    /// İlk kurulumda kullanılır. İnternet yoksa anlaşılır hata döner; sonraki işlemler çevrimdışıdır.
    pub async fn download(
        &self,
        model: &ModelInfo,
        node_id: &NodeId,
        on_bytes: impl Fn(u64, u64) + Send + Sync,
    ) -> Result<PathBuf> {
        let _guard = self.download_lock.lock().await;
        if model
            .source_url
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
        {
            let path = self.path_for_model(model);
            self.db.set_node_model(
                node_id,
                &model.id,
                "installed",
                Some(path.to_string_lossy().as_ref()),
            )?;
            return Ok(path);
        }
        let url = model.source_url.as_deref().ok_or_else(|| {
            CoreError::InvalidValue(format!("{} için indirme adresi yok", model.id))
        })?;
        let target = self.path_for_model(model);
        if target.is_file()
            && std::fs::metadata(&target)
                .map(|m| m.len() > 0)
                .unwrap_or(false)
        {
            let valid = model.sha256.is_empty()
                || Self::sha256_file(&target)
                    .map(|hash| hash == model.sha256)
                    .unwrap_or(false);
            if valid {
                self.db.set_node_model(
                    node_id,
                    &model.id,
                    "installed",
                    Some(target.to_string_lossy().as_ref()),
                )?;
                info!("model önbellekten kullanılıyor: {}", model.id);
                return Ok(target);
            }
            let _ = tokio::fs::remove_file(&target).await;
        }
        let partial = target.with_extension("part");
        let response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|e| CoreError::Engine(format!("model indirilemedi ({url}): {e}")))?;
        if !response.status().is_success() {
            return Err(CoreError::Engine(format!(
                "model HTTP {} ({url})",
                response.status(),
            )));
        }
        let mut file = tokio::fs::File::create(&partial).await?;
        let total = response.content_length().unwrap_or(model.size_bytes);
        let mut stream = response.bytes_stream();
        let mut got = 0_u64;
        let mut hasher = Sha256::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| CoreError::Engine(format!("indirme: {e}")))?;
            tokio::io::AsyncWriteExt::write_all(&mut file, &chunk).await?;
            hasher.update(&chunk);
            got += chunk.len() as u64;
            on_bytes(got, total);
        }
        tokio::io::AsyncWriteExt::flush(&mut file).await?;
        let digest = hex::encode(hasher.finalize());
        if !model.sha256.is_empty() && digest != model.sha256 {
            let _ = tokio::fs::remove_file(&partial).await;
            return Err(CoreError::Engine(format!(
                "model checksum uyuşmadı: {} != {}",
                digest, model.sha256
            )));
        }
        tokio::fs::rename(&partial, &target).await?;
        // Piper .onnx modelleri yanında .onnx.json yapılandırma dosyası gerektirir.
        if url.ends_with(".onnx") {
            let json_url = format!("{url}.json");
            if let Ok(resp) = self.client.get(&json_url).send().await {
                if resp.status().is_success() {
                    if let Ok(bytes) = resp.bytes().await {
                        let json_target = PathBuf::from(format!("{}.json", target.display()));
                        let _ = tokio::fs::write(json_target, bytes).await;
                    }
                }
            }
        }
        self.db.set_node_model(
            node_id,
            &model.id,
            "installed",
            Some(target.to_string_lossy().as_ref()),
        )?;
        info!("model kuruldu: {}", model.id);
        Ok(target)
    }

    pub fn remove(&self, node_id: &NodeId, model_id: &str) -> Result<()> {
        let model = self.db.get_model(model_id)?;
        let candidates = [
            self.path_for(model_id),
            model
                .as_ref()
                .map(|m| self.path_for_model(m))
                .unwrap_or_else(|| self.path_for(model_id)),
        ];
        let shared_in_use = if let Some(model) = &model {
            if let Some(url) = model.source_url.as_deref().filter(|url| !url.is_empty()) {
                self.db
                    .list_models()?
                    .into_iter()
                    .filter(|other| {
                        other.id != model_id && other.source_url.as_deref() == Some(url)
                    })
                    .any(|other| self.path_for_model(&other).is_file())
            } else {
                false
            }
        } else {
            false
        };
        if !shared_in_use {
            for candidate in candidates {
                if candidate.exists() {
                    let _ = std::fs::remove_file(&candidate);
                }
                let sidecar_json = PathBuf::from(format!("{}.json", candidate.display()));
                if sidecar_json.exists() {
                    let _ = std::fs::remove_file(sidecar_json);
                }
            }
        }
        self.db.set_node_model(node_id, model_id, "removed", None)
    }

    /// Rebuild per-node installed state from persistent model files on startup.
    pub fn reconcile_node_models(&self, node_id: &NodeId) -> Result<()> {
        for model in self.db.list_models()? {
            if model
                .source_url
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
            {
                continue;
            }
            let target = self.path_for_model(&model);
            let valid_file = |path: &Path| {
                path.is_file()
                    && std::fs::metadata(path).map(|m| m.len() > 0).unwrap_or(false)
                    && (model.sha256.is_empty()
                        || Self::sha256_file(path).map(|hash| hash == model.sha256).unwrap_or(false))
            };
            if valid_file(&target) {
                self.db.set_node_model(
                    node_id,
                    &model.id,
                    "installed",
                    Some(target.to_string_lossy().as_ref()),
                )?;
                continue;
            }
            let old_path = self.models_dir.join(format!(
                "{}.{}",
                model.id.replace(['/', ':'], "_"),
                target
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .unwrap_or("bin")
            ));
            if valid_file(&old_path) {
                if std::fs::hard_link(&old_path, &target)
                    .or_else(|_| std::fs::copy(&old_path, &target).map(|_| ()))
                    .is_ok()
                {
                    self.db.set_node_model(
                        node_id,
                        &model.id,
                        "installed",
                        Some(target.to_string_lossy().as_ref()),
                    )?;
                    continue;
                }
            }
            if self.db.node_has_model(node_id, &model.id)? {
                self.db
                    .set_node_model(node_id, &model.id, "missing", None)?;
            }
        }
        Ok(())
    }

    pub fn attach_builtin(&self, node_id: &NodeId) -> Result<()> {
        self.db
            .set_node_model(node_id, "ffmpeg-loudnorm", "installed", None)?;
        self.db
            .set_node_model(node_id, "videogen-cinematic-ffmpeg", "installed", None)
    }

    pub fn is_trusted(model: &ModelInfo) -> bool {
        !matches!(
            model.turkish_support,
            ModelTurkishSupport::None | ModelTurkishSupport::Unknown
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_is_valid_and_models_are_tagged() {
        let models: Vec<ModelInfo> = serde_json::from_str(DEFAULT_CATALOG_JSON).unwrap();
        assert!(models.len() >= 8);
        for m in &models {
            assert!(!m.id.is_empty());
            assert!(!m.license.is_empty());
        }
        assert!(
            models.iter().any(|m| m.capability == "tts"
                && matches!(m.turkish_support, ModelTurkishSupport::Native))
        );
        assert!(models.iter().any(|m| m.id == "piper-tr-fahrettin-medium"));
    }

    #[test]
    fn path_for_model_preserves_onnx_and_gguf_extensions() {
        let db = std::sync::Arc::new(Database::in_memory().unwrap());
        let mgr = ModelManager::new(db, "/tmp/opencode/dub-models-ext").unwrap();
        let onnx = ModelInfo {
            id: "piper-tr-fahrettin-medium".into(),
            name: "Piper".into(),
            capability: "tts".into(),
            version: "1".into(),
            source_url: Some("https://example.com/tr_TR-fahrettin-medium.onnx".into()),
            sha256: String::new(),
            size_bytes: 100,
            license: "MIT".into(),
            turkish_support: ModelTurkishSupport::Native,
            min_vram_mb: 0,
            min_ram_mb: 512,
            runtime: "python/piper-tts".into(),
            notes: None,
        };
        assert!(
            mgr.path_for_model(&onnx)
                .to_string_lossy()
                .ends_with(".onnx")
        );
    }

    #[test]
    fn models_with_the_same_source_share_one_cache_path() {
        let db = std::sync::Arc::new(Database::in_memory().unwrap());
        let mgr = ModelManager::new(db, "/tmp/opencode/dub-models-shared").unwrap();
        let first: ModelInfo = serde_json::from_str(
            r#"{"id":"translate-model","name":"first","capability":"llm","version":"1","source_url":"https://example.com/shared.gguf","sha256":"","size_bytes":1,"license":"MIT","turkish_support":"native","min_vram_mb":0,"min_ram_mb":0,"runtime":"llama.cpp","notes":null}"#,
        ).unwrap();
        let mut second = first.clone();
        second.id = "video-model".into();
        assert_eq!(mgr.path_for_model(&first), mgr.path_for_model(&second));
    }

    #[tokio::test]
    async fn download_reuses_persistent_cache_and_repairs_node_state() {
        let db = std::sync::Arc::new(Database::in_memory().unwrap());
        let temp = tempfile::tempdir().unwrap();
        let mgr = ModelManager::new(db.clone(), temp.path()).unwrap();
        let node_id = NodeId::new();
        db.upsert_node(&dub_core::Node {
            id: node_id,
            display_name: "test-node".into(),
            role: "worker".into(),
            status: "online".into(),
            address: None,
            last_seen_at: None,
            capabilities: vec![],
            epoch: 0,
        })
        .unwrap();
        let model: ModelInfo = serde_json::from_str(
            r#"{"id":"cached-model","name":"cached","capability":"llm","version":"1","source_url":"https://example.com/cached.gguf","sha256":"","size_bytes":1,"license":"MIT","turkish_support":"native","min_vram_mb":0,"min_ram_mb":0,"runtime":"llama.cpp","notes":null}"#,
        ).unwrap();
        db.upsert_model(&model, &serde_json::json!({})).unwrap();
        let target = mgr.path_for_model(&model);
        std::fs::write(&target, b"already downloaded").unwrap();
        let progress_called = std::sync::atomic::AtomicBool::new(false);
        let result = mgr
            .download(&model, &node_id, |_, _| {
                progress_called.store(true, std::sync::atomic::Ordering::Relaxed)
            })
            .await
            .unwrap();
        assert_eq!(result, target);
        assert!(!progress_called.load(std::sync::atomic::Ordering::Relaxed));
        let installed = db.models_for_node(&node_id).unwrap();
        assert!(
            installed
                .iter()
                .any(|(id, state, path)| id == "cached-model"
                    && state == "installed"
                    && path.is_some())
        );
    }

    #[test]
    fn seed_populates_database() {
        let db = std::sync::Arc::new(Database::in_memory().unwrap());
        let mgr = ModelManager::new(db.clone(), "/tmp/opencode/dub-models-test").unwrap();
        mgr.seed_catalog().unwrap();
        assert!(db.list_models().unwrap().len() >= 8);
    }
}

