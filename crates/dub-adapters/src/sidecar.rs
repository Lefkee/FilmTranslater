use dub_core::Stage;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use thiserror::Error;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    process::{Child, Command},
    sync::{Mutex, mpsc, oneshot},
    time::timeout,
};
use tracing::{debug, info, warn};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum EngineCapability {
    Asr,
    Diarize,
    Separate,
    Llm,
    Tts,
    Enhance,
    VideoGen,
}

impl EngineCapability {
    pub fn as_str(self) -> &'static str {
        match self {
            EngineCapability::Asr => "asr",
            EngineCapability::Diarize => "diarize",
            EngineCapability::Separate => "separate",
            EngineCapability::Llm => "llm",
            EngineCapability::Tts => "tts",
            EngineCapability::Enhance => "enhance",
            EngineCapability::VideoGen => "videogen",
        }
    }

    pub fn for_stage(stage: Stage) -> Option<Self> {
        Some(match stage {
            Stage::Asr => EngineCapability::Asr,
            Stage::Diarize => EngineCapability::Diarize,
            Stage::Separate => EngineCapability::Separate,
            Stage::Context | Stage::Translate | Stage::Qc => EngineCapability::Llm,
            Stage::Tts => EngineCapability::Tts,
            Stage::Enhance => EngineCapability::Enhance,
            Stage::VideoGen => EngineCapability::VideoGen,
            Stage::MediaProbe | Stage::SyncMix | Stage::Mux => return None,
        })
    }

    pub fn uses_heavy_vram(self) -> bool {
        matches!(
            self,
            EngineCapability::Asr
                | EngineCapability::Diarize
                | EngineCapability::Separate
                | EngineCapability::Tts
                | EngineCapability::VideoGen
        )
    }
}

#[derive(Debug, Error)]
pub enum SidecarError {
    #[error("motor başlatılamadı {0}: {1}")]
    Spawn(String, String),
    #[error("motor hazır olmadı {0}")]
    NotReady(String),
    #[error("motor bağlantısı: {0}")]
    Io(#[from] std::io::Error),
    #[error("motor yanıtı geçersiz: {0}")]
    BadResponse(String),
    #[error("motor hatası: {code}: {message}")]
    Engine { code: String, message: String },
    #[error("motor yanıt vermedi ({0})")]
    Timeout(String),
    #[error("motor kapandı")]
    Closed,
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
}

impl From<SidecarError> for dub_core::CoreError {
    fn from(e: SidecarError) -> Self {
        dub_core::CoreError::Engine(e.to_string())
    }
}

type Pending = HashMap<String, oneshot::Sender<Value>>;
type ProgressMap = HashMap<String, mpsc::UnboundedSender<Value>>;

#[derive(Debug)]
pub struct RunningSidecar {
    writer: Mutex<tokio::net::unix::OwnedWriteHalf>,
    child: Mutex<Child>,
    pending: Arc<Mutex<Pending>>,
    progress: Arc<Mutex<ProgressMap>>,
    alive: Arc<AtomicBool>,
    seq: AtomicU64,
}

impl RunningSidecar {
    pub fn is_alive(&self) -> bool {
        if !self.alive.load(Ordering::SeqCst) {
            return false;
        }
        if let Ok(mut child) = self.child.try_lock() {
            if let Ok(Some(_)) = child.try_wait() {
                self.alive.store(false, Ordering::SeqCst);
                return false;
            }
        }
        true
    }
    pub async fn call(
        &self,
        method: &str,
        params: Value,
        progress: Option<mpsc::UnboundedSender<Value>>,
    ) -> Result<Value, SidecarError> {
        let id = format!("r{}", self.seq.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id.clone(), tx);
        if let Some(p) = progress {
            let mut map = self.progress.lock().await;
            map.insert(id.clone(), p.clone());
            if let Some(job_id) = params.get("job_id").and_then(|v| v.as_str()) {
                map.insert(job_id.to_string(), p);
            }
        }
        let req = json!({"id": id, "method": method, "params": params});
        let mut line = serde_json::to_vec(&req)?;
        line.push(b'\n');
        let write_result = self.writer.lock().await.write_all(&line).await;
        if let Err(e) = write_result {
            self.pending.lock().await.remove(&id);
            self.progress.lock().await.remove(&id);
            return Err(e.into());
        }
        match timeout(Duration::from_secs(12 * 3600), rx).await {
            Ok(Ok(v)) => unwrap_response(v),
            Ok(Err(_)) => Err(SidecarError::Closed),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                self.progress.lock().await.remove(&id);
                Err(SidecarError::Timeout(id))
            }
        }
    }
}

pub fn unwrap_response(v: Value) -> Result<Value, SidecarError> {
    match v.get("ok").and_then(|b| b.as_bool()) {
        Some(true) => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
        Some(false) => {
            let err = v.get("error").unwrap_or(&Value::Null);
            let code = err
                .get("code")
                .and_then(|c| c.as_str())
                .unwrap_or("ENGINE_ERROR")
                .to_string();
            let message = err
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("Bilinmeyen motor hatası")
                .to_string();
            Err(SidecarError::Engine { code, message })
        }
        None => Ok(v),
    }
}

pub struct SidecarManager {
    root: PathBuf,
    runtime_dir: PathBuf,
    running: Mutex<HashMap<EngineCapability, Arc<RunningSidecar>>>,
}

impl SidecarManager {
    pub fn new(root: impl AsRef<Path>, runtime_dir: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
            runtime_dir: runtime_dir.as_ref().to_path_buf(),
            running: Mutex::new(HashMap::new()),
        }
    }

    pub async fn get(&self, cap: EngineCapability) -> Result<Arc<RunningSidecar>, SidecarError> {
        if let Some(r) = self.get_if_running(cap).await {
            return Ok(r);
        }
        let mut map = self.running.lock().await;
        if let Some(r) = map.get(&cap) {
            return Ok(r.clone());
        }
        let r = Arc::new(self.spawn(cap).await?);
        map.insert(cap, r.clone());
        Ok(r)
    }

    /// Yalnızca zaten başlamış ve hâlâ canlı motoru döndürür; ölü süreçleri temizler.
    pub async fn get_if_running(&self, cap: EngineCapability) -> Option<Arc<RunningSidecar>> {
        let mut map = self.running.lock().await;
        if let Some(r) = map.get(&cap) {
            if r.is_alive() {
                return Some(r.clone());
            }
            map.remove(&cap);
        }
        None
    }

    pub async fn loaded_models(&self) -> Vec<Value> {
        let caps = [
            EngineCapability::Asr,
            EngineCapability::Diarize,
            EngineCapability::Separate,
            EngineCapability::Llm,
            EngineCapability::Tts,
            EngineCapability::Enhance,
            EngineCapability::VideoGen,
        ];
        let mut loaded = Vec::new();
        for cap in caps {
            let Some(sidecar) = self.get_if_running(cap).await else { continue; };
            if let Ok(Value::Array(models)) = sidecar.call("loaded_models", json!({}), None).await {
                loaded.extend(models);
            }
        }
        loaded
    }

    pub async fn unload_model(&self, cap: EngineCapability, model_id: &str) -> Result<bool, SidecarError> {
        let Some(sidecar) = self.get_if_running(cap).await else { return Ok(false); };
        let response = sidecar.call("unload_model", json!({"model_id": model_id}), None).await?;
        Ok(response.get("unloaded").and_then(Value::as_bool).unwrap_or(false))
    }

    /// Çalışan bir motoru kapatır; bir sonraki çağrıda güncel venv ile yeniden başlatılır.
    pub async fn restart(&self, cap: EngineCapability) {
        if let Some(r) = self.running.lock().await.remove(&cap) {
            r.alive.store(false, Ordering::SeqCst);
            let mut c = r.child.lock().await;
            let _ = c.kill().await;
            let _ = c.wait().await;
        }
    }

    /// 6 GB gibi sınırlı VRAM'li cihazlarda çakışmayı önlemek için diğer ağır GPU motorlarını boşaltır.
    pub async fn unload_other_vram_engines(&self, keep: EngineCapability) {
        let to_stop: Vec<EngineCapability> = {
            let map = self.running.lock().await;
            map.keys()
                .copied()
                .filter(|&c| c != keep && c.uses_heavy_vram())
                .collect()
        };
        for cap in to_stop {
            info!(
                "VRAM boşaltılıyor: {} yan süreci durduruluyor",
                cap.as_str()
            );
            self.restart(cap).await;
        }
    }

    fn python_bin(&self, cap_name: &str) -> PathBuf {
        if let Some(data_dir) = self.runtime_dir.parent() {
            for py in ["python3", "python"] {
                let candidate = data_dir.join("venvs").join(cap_name).join("bin").join(py);
                if candidate.exists() {
                    return candidate;
                }
            }
        }
        PathBuf::from("python3")
    }

    async fn spawn(&self, cap: EngineCapability) -> Result<RunningSidecar, SidecarError> {
        std::fs::create_dir_all(&self.runtime_dir)?;
        let name = cap.as_str();
        let socket = self.runtime_dir.join(format!("{name}.sock"));
        if socket.exists() {
            let _ = std::fs::remove_file(&socket);
        }
        let script = self.root.join(name).join("main.py");
        if !script.exists() {
            return Err(SidecarError::Spawn(
                name.into(),
                format!("bulunamadı: {}", script.display()),
            ));
        }
        let python = self.python_bin(name);
        let mut command = Command::new(&python);
        // NVIDIA's pip wheels keep CUDA libraries inside the venv instead of
        // the system loader path. Expose them before Python imports CTranslate2.
        if name == "asr" {
            if let Some(venv) = python.parent().and_then(Path::parent) {
                let lib = venv.join("lib");
                let site = std::fs::read_dir(&lib).ok().and_then(|dirs| {
                    dirs.flatten()
                        .map(|entry| entry.path().join("site-packages"))
                        .find(|path| path.is_dir())
                });
                let cuda_libs = site.map(|site| {
                    let nvidia = site.join("nvidia");
                    [nvidia.join("cublas/lib"), nvidia.join("cudnn/lib")]
                });
                let existing = std::env::var_os("LD_LIBRARY_PATH").unwrap_or_default();
                let mut paths = std::env::split_paths(&existing).collect::<Vec<_>>();
                if let Some(cuda_libs) = cuda_libs {
                    for path in cuda_libs {
                        if path.exists() && !paths.contains(&path) {
                            paths.insert(0, path);
                        }
                    }
                }
                if let Ok(value) = std::env::join_paths(paths) {
                    command.env("LD_LIBRARY_PATH", value);
                }
            }
        }
        if let Some(data_dir) = self.runtime_dir.parent() {
            let hf_home = data_dir.join("models").join("huggingface");
            command
                .env("HF_HOME", &hf_home)
                .env("HF_HUB_CACHE", hf_home.join("hub"));
        }
        let mut child = command
            .arg(&script)
            .arg(&socket)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| SidecarError::Spawn(name.into(), e.to_string()))?;

        // Motorlar (özellikle llama.cpp) stderr'e çok fazla yazabilir. Boru
        // doldurulmazsa motor write() içinde bloke olur ve görev sonsuza kadar
        // "LLM isteği gönderiliyor" durumunda kalır. Bu yüzden stderr'i sürekli
        // boşaltıyoruz.
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                loop {
                    match lines.next_line().await {
                        Ok(Some(line)) if !line.trim().is_empty() => {
                            debug!("[{name}] {line}");
                        }
                        Ok(Some(_)) => {}
                        Ok(None) => break,
                        Err(err) => {
                            warn!("[{name}] stderr okunamadı: {err}");
                            break;
                        }
                    }
                }
            });
        }

        // Hazır sinyalini bekle (en fazla 20 sn).
        if let Some(stdout) = child.stdout.take() {
            let mut lines = BufReader::new(stdout).lines();
            let ready = timeout(Duration::from_secs(20), lines.next_line()).await;
            match ready {
                Ok(Ok(Some(line))) if line.contains("\"ready\"") => {}
                other => {
                    let mut c = child;
                    let _ = c.kill().await;
                    return Err(SidecarError::NotReady(format!("{name}: {other:?}")));
                }
            }
            // stdout da ileride kullanılabilir; hazır satırından sonra da
            // boşaltmaya devam et ki aynı tıkanma oluşmasın.
            tokio::spawn(async move {
                loop {
                    match lines.next_line().await {
                        Ok(Some(line)) if !line.trim().is_empty() => {
                            debug!("[{name}] {line}");
                        }
                        Ok(Some(_)) => {}
                        Ok(None) => break,
                        Err(err) => {
                            warn!("[{name}] stdout okunamadı: {err}");
                            break;
                        }
                    }
                }
            });
        }

        let mut stream = None;
        for _ in 0..50 {
            if let Ok(s) = UnixStream::connect(&socket).await {
                stream = Some(s);
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let stream = stream.ok_or_else(|| SidecarError::NotReady(name.into()))?;
        let (read, write) = stream.into_split();
        let pending: Arc<Mutex<Pending>> = Arc::new(Mutex::new(HashMap::new()));
        let progress: Arc<Mutex<ProgressMap>> = Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));
        let p2 = pending.clone();
        let pr2 = progress.clone();
        let alive2 = alive.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(read).lines();
            loop {
                match lines.next_line().await {
                    Ok(Some(line)) => match serde_json::from_str::<Value>(&line) {
                        Ok(msg) => dispatch(msg, &p2, &pr2).await,
                        Err(e) => warn!("sidecar geçersiz satır: {e}"),
                    },
                    Ok(None) => break,
                    Err(e) => {
                        warn!("sidecar okuma hatası: {e}");
                        break;
                    }
                }
            }
            alive2.store(false, Ordering::SeqCst);
            for (_, tx) in p2.lock().await.drain() {
                let _ = tx.send(
                    json!({"ok": false, "error": {"code": "CLOSED", "message": "motor kapandı"}}),
                );
            }
            pr2.lock().await.clear();
        });
        info!("sidecar hazır: {name}");
        Ok(RunningSidecar {
            writer: Mutex::new(write),
            child: Mutex::new(child),
            pending,
            progress,
            alive,
            seq: AtomicU64::new(1),
        })
    }

    pub async fn shutdown(&self) {
        let mut map = self.running.lock().await;
        for (cap, r) in map.drain() {
            r.alive.store(false, Ordering::SeqCst);
            let mut c = r.child.lock().await;
            if let Err(e) = c.kill().await {
                warn!("{:?} kapatılamadı: {e}", cap);
            }
            let _ = c.wait().await;
        }
    }
}

async fn dispatch(msg: Value, pending: &Arc<Mutex<Pending>>, progress: &Arc<Mutex<ProgressMap>>) {
    if msg.get("type").and_then(|v| v.as_str()) == Some("progress") {
        let key = msg
            .get("job_id")
            .and_then(|v| v.as_str())
            .or_else(|| msg.get("id").and_then(|v| v.as_str()))
            .map(str::to_string);
        if let Some(key) = key {
            if let Some(tx) = progress.lock().await.get(&key) {
                let _ = tx.send(msg);
            }
        }
        return;
    }
    let Some(id) = msg.get("id").and_then(|v| v.as_str()).map(str::to_string) else {
        return;
    };
    if let Some(tx) = pending.lock().await.remove(&id) {
        let _ = tx.send(msg.clone());
    }
    if msg.get("ok").is_some() {
        let mut map = progress.lock().await;
        map.remove(&id);
        if let Some(job_id) = msg.get("job_id").and_then(|v| v.as_str()) {
            map.remove(job_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_mapping_covers_all_engines() {
        assert_eq!(
            EngineCapability::for_stage(Stage::Asr),
            Some(EngineCapability::Asr)
        );
        assert_eq!(
            EngineCapability::for_stage(Stage::Qc),
            Some(EngineCapability::Llm)
        );
        assert_eq!(
            EngineCapability::for_stage(Stage::Tts),
            Some(EngineCapability::Tts)
        );
        assert_eq!(EngineCapability::for_stage(Stage::Mux), None);
    }

    #[tokio::test]
    async fn missing_sidecar_reports_clear_error() {
        let m = SidecarManager::new("/tmp/dub-nonexistent", "/tmp/opencode/dub-test-runtime");
        let err = m.get(EngineCapability::Asr).await.unwrap_err();
        assert!(err.to_string().contains("bulunamadı"));
    }

    #[test]
    fn unwrap_response_turns_ok_false_into_engine_error() {
        let err = unwrap_response(json!({
            "id": "r1",
            "ok": false,
            "error": {"code": "MODEL_UNAVAILABLE", "message": "demucs kurulu değil"}
        }))
        .unwrap_err();
        assert!(matches!(err, SidecarError::Engine { .. }));
        assert!(err.to_string().contains("MODEL_UNAVAILABLE"));
        assert!(err.to_string().contains("demucs kurulu değil"));

        let ok = unwrap_response(json!({"id": "r2", "ok": true, "result": {"n": 42}})).unwrap();
        assert_eq!(ok["n"], 42);
    }
}
