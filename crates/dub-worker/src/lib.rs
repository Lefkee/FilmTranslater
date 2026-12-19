//! Worker: görev kirala, gerçek ilerleme bildir, artefakt yükle, sonucu koordine et.

mod local;

pub use local::LocalExecutor;

use async_trait::async_trait;
use dub_adapters::JobExecutor;
use dub_core::{
    CapabilitySetting, CoreError, Node, NodeId, Result, Stage, TaskId, TaskProgress, now_ms,
};
use dub_hw::HardwareProbe;
use dub_net::{ArtifactRef, CoordinatorApi};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Mutex, watch};
use tracing::{info, warn};

const LEASE_RENEW_MS: u64 = 15_000;

#[derive(Clone)]
pub struct CompositeExecutor {
    pub local: Arc<dyn JobExecutor>,
    pub remote: Arc<dyn JobExecutor>,
}

#[async_trait]
impl JobExecutor for CompositeExecutor {
    async fn execute(
        &self,
        stage: Stage,
        params: Value,
        task_id: TaskId,
        progress: tokio::sync::mpsc::UnboundedSender<TaskProgress>,
    ) -> Result<Value> {
        match stage {
            Stage::MediaProbe | Stage::SyncMix | Stage::Mux => {
                self.local.execute(stage, params, task_id, progress).await
            }
            _ => self.remote.execute(stage, params, task_id, progress).await,
        }
    }

    async fn cancel(&self, task_id: TaskId) -> Result<()> {
        self.local.cancel(task_id).await?;
        self.remote.cancel(task_id).await
    }
}

pub struct Worker {
    pub node: Node,
    api: Arc<dyn CoordinatorApi>,
    executor: Arc<dyn JobExecutor>,
    probe: Arc<dyn HardwareProbe>,
    work_dir: PathBuf,
    max_concurrent: usize,
    fence: AtomicI64,
    running: Arc<Mutex<HashMap<TaskId, i64>>>,
    cancelled: Arc<Mutex<HashSet<TaskId>>>,
    active_model: Arc<Mutex<Option<String>>>,
}

impl Worker {
    pub fn new(
        node_id: NodeId,
        name: String,
        api: Arc<dyn CoordinatorApi>,
        executor: Arc<dyn JobExecutor>,
        probe: Arc<dyn HardwareProbe>,
        work_dir: impl AsRef<Path>,
        max_concurrent: usize,
    ) -> Result<Self> {
        std::fs::create_dir_all(&work_dir)?;
        let caps = ["cpu", "ffmpeg", "asr", "diarize", "separate", "context", "translate", "qc", "llm", "tts", "enhance", "video_gen", "videogen", "sync_mix", "mux"]
            .into_iter()
            .map(|capability| CapabilitySetting {
                capability: capability.into(),
                enabled: true,
                max_concurrent: None,
                priority_offset: 0,
                model_overrides: Default::default(),
                disabled_until: None,
            })
            .collect();
        Ok(Self {
            node: Node {
                id: node_id,
                display_name: name,
                role: "worker".into(),
                status: "online".into(),
                address: None,
                last_seen_at: Some(now_ms()),
                capabilities: caps,
                epoch: 0,
            },
            api,
            executor,
            probe,
            work_dir: work_dir.as_ref().to_path_buf(),
            max_concurrent: max_concurrent.max(1),
            fence: AtomicI64::new(now_ms()),
            running: Arc::new(Mutex::new(HashMap::new())),
            cancelled: Arc::new(Mutex::new(HashSet::new())),
            active_model: Arc::new(Mutex::new(None)),
        })
    }

    pub fn set_address(&mut self, address: Option<String>) {
        self.node.address = address;
    }

    async fn next_fence(&self) -> i64 {
        self.fence.fetch_add(1, Ordering::SeqCst)
    }

    pub async fn run(&self, mut shutdown: watch::Receiver<bool>) -> Result<()> {
        let reg = self.api.register_node(&self.node).await?;
        if reg.get("accepted").and_then(|v| v.as_bool()) != Some(true) {
            return Err(CoreError::Conflict(format!(
                "düğüm reddedildi: {}", reg.get("reason").and_then(|v| v.as_str()).unwrap_or("")
            )));
        }
        info!("worker hazır: {} ({})", self.node.display_name, self.node.id);

        let heartbeat = self.spawn_heartbeat(shutdown.clone());
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        loop {
            tokio::select! {
                _ = shutdown.changed() => break,
                _ = tick.tick() => {
                    let free = self.max_concurrent.saturating_sub(self.running.lock().await.len());
                    if free == 0 { continue; }
                    let tasks = match self.api.get_tasks(free as i64).await {
                        Ok(t) => t,
                        Err(e) => { warn!("görev alınamadı: {e}"); continue; }
                    };
                    for task in tasks {
                        let Some(id) = task.get("id").and_then(|v| v.as_str()).and_then(|s| TaskId::parse(s).ok()) else { continue };
                        if self.running.lock().await.contains_key(&id) { continue; }
                        let api = self.api.clone();
                        let executor = self.executor.clone();
                        let work_dir = self.work_dir.clone();
                        let running = self.running.clone();
                        let cancelled = self.cancelled.clone();
                        let probe = self.probe.clone();
                                        let fence = self.next_fence().await;
                        tokio::spawn(async move {
                            if let Err(e) = Self::run_task(
                                api, executor, probe, work_dir, running, cancelled,
                                id, fence, task,
                            ).await {
                                warn!("görev {id} hatası: {e}");
                            }
                        });
                    }
                }
            }
        }
        heartbeat.abort();
        Ok(())
    }

    fn spawn_heartbeat(&self, mut shutdown: watch::Receiver<bool>) -> tokio::task::JoinHandle<()> {
        let api = self.api.clone();
        let probe = self.probe.clone();
        let running = self.running.clone();
        let cancelled = self.cancelled.clone();
        let active_model = self.active_model.clone();
        let node_id = self.node.id;
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            loop {
                tokio::select! {
                    _ = shutdown.changed() => break,
                    _ = tick.tick() => {
                        let leases: Vec<(TaskId, i64)> = running.lock().await.iter()
                            .map(|(id, token)| (*id, *token)).collect();
                        let t = probe.sample(node_id, active_model.lock().await.clone(), leases.len() as i64);
                        match api.heartbeat(&t, &leases).await {
                            Ok(commands) => {
                                for cmd in commands {
                                    if cmd.get("kind").and_then(|v| v.as_str()) == Some("cancel_task") {
                                        if let Some(id) = cmd.get("payload").and_then(|v| v.get("task_id"))
                                            .and_then(|v| v.as_str()).and_then(|s| TaskId::parse(s).ok()) {
                                            cancelled.lock().await.insert(id);
                                        }
                                    }
                                }
                            }
                            Err(e) => warn!("heartbeat: {e}"),
                        }
                    }
                }
            }
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_task(
        api: Arc<dyn CoordinatorApi>,
        executor: Arc<dyn JobExecutor>,
        _probe: Arc<dyn HardwareProbe>,
        work_dir: PathBuf,
        running: Arc<Mutex<HashMap<TaskId, i64>>>,
        cancelled: Arc<Mutex<HashSet<TaskId>>>,
        task_id: TaskId,
        fencing_token: i64,
        task: Value,
    ) -> Result<()> {
        let project_id = task.get("project_id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let stage = Stage::parse(task.get("stage").and_then(|v| v.as_str()).unwrap_or(""))
            .ok_or_else(|| CoreError::InvalidValue("stage".into()))?;
        let unit = task.get("unit_key").and_then(|v| v.as_str()).unwrap_or("unit").to_string();
        let safe_unit: String = unit.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
        let out_dir = work_dir.join(&project_id).join(stage.as_str()).join(&safe_unit);
        std::fs::create_dir_all(&out_dir)?;
        let out_dir_str = out_dir.to_string_lossy().to_string();

        if !api.claim_task(task_id, fencing_token).await? {
            return Ok(());
        }
        running.lock().await.insert(task_id, fencing_token);
        info!("görev alındı: {} {} (token {})", stage.as_str(), unit, fencing_token);

        let mut params = task.get("params").cloned().unwrap_or(json!({}));
        if let Some(obj) = params.as_object_mut() {
            obj.entry("output_dir").or_insert_with(|| json!(out_dir_str.clone()));
            obj.entry("out_dir").or_insert_with(|| json!(out_dir_str.clone()));
            if stage == Stage::Tts {
                obj.entry("out_path")
                    .or_insert_with(|| json!(out_dir.join("tts.wav").to_string_lossy().to_string()));
            } else if stage == Stage::Enhance {
                obj.entry("out_wav")
                    .or_insert_with(|| json!(out_dir.join("enhanced.wav").to_string_lossy().to_string()));
            } else if stage == Stage::VideoGen {
                obj.entry("out_path")
                    .or_insert_with(|| json!(out_dir.join("scene.mp4").to_string_lossy().to_string()));
            }
        }
        let (progress_tx, progress_rx) = tokio::sync::mpsc::unbounded_channel::<TaskProgress>();
        let renew_api = api.clone();
        let renew_cancelled = cancelled.clone();
        let mut last = TaskProgress { task_id, done_units: 0, total_units: 0, note: String::new() };
        let reporter = tokio::spawn(async move {
            let mut rx = progress_rx;
            let mut renew = tokio::time::interval(Duration::from_millis(LEASE_RENEW_MS));
            loop {
                tokio::select! {
                    Some(p) = rx.recv() => {
                        last = p.clone();
                        if let Err(e) = renew_api.report_progress(task_id, fencing_token, &p).await {
                            warn!("ilerleme bildirimi: {e}");
                        }
                    }
                    _ = renew.tick() => {
                        if renew_cancelled.lock().await.contains(&task_id) { break; }
                        let msg = TaskProgress {
                            note: if last.note.is_empty() { "kira yenilendi".into() } else { last.note.clone() },
                            ..last.clone()
                        };
                        if let Err(e) = renew_api.report_progress(task_id, fencing_token, &msg).await {
                            warn!("kira yenileme: {e}");
                        }
                    }
                }
            }
        });

        let result = executor.execute(stage, params, task_id, progress_tx).await;
        reporter.abort();
        let cancelled_task = cancelled.lock().await.remove(&task_id);
        running.lock().await.remove(&task_id);

        match result {
            Ok(mut value) => {
                if cancelled_task {
                    let err = "kullanıcı tarafından iptal edildi";
                    api.fail_task(task_id, fencing_token, err, true).await?;
                    return Ok(());
                }
                let artifacts = Self::upload_result_files(&api, &value).await?;
                Self::rewrite_paths(&mut value, &artifacts);
                api.complete_task(task_id, fencing_token, &value, &artifacts).await?;
                info!("görev tamamlandı: {} {}", stage.as_str(), unit);
                Ok(())
            }
            Err(e) => {
                let msg = e.to_string();
                let permanent = msg.contains("MODEL_UNAVAILABLE")
                    || msg.contains("LICENSE")
                    || msg.contains("BAD_REQUEST")
                    || msg.contains("CONSENT_REQUIRED")
                    || cancelled_task;
                api.fail_task(task_id, fencing_token, &msg, permanent).await?;
                Err(e)
            }
        }
    }

    async fn upload_result_files(api: &Arc<dyn CoordinatorApi>, value: &Value) -> Result<Vec<ArtifactRef>> {
        let mut artifacts = Vec::new();
        let Some(obj) = value.as_object() else { return Ok(artifacts) };
        for (k, v) in obj {
            if !(k.ends_with("_wav") || k.ends_with("_path") || k == "path" || k == "audio_path") { continue; }
            let Some(path) = v.as_str().map(Path::new) else { continue };
            if !path.exists() { continue; }
            let sha = dub_media::sha256_file(path)?;
            let kind = match k.as_str() {
                "extracted_wav" => "extracted_audio",
                "dialogue_wav" => "dialogue_stem",
                "background_wav" => "background_stem",
                "audio_path" if path.to_string_lossy().contains("tts") => "tts_raw",
                "audio_path" if path.to_string_lossy().contains("enhanced") => "enhanced_audio",
                "output_path" => "export",
                _ => "artifact",
            };
            let artifact = api.upload_artifact(path, &sha, kind).await?;
            artifacts.push(artifact);
        }
        Ok(artifacts)
    }

    fn rewrite_paths(value: &mut Value, artifacts: &[ArtifactRef]) {
        let Some(obj) = value.as_object_mut() else { return };
        for (_, v) in obj.iter_mut() {
            let Some(local) = v.as_str().map(Path::new) else { continue };
            if let Some(remote) = artifacts.iter().find(|a| {
                Path::new(&a.path).file_name() == local.file_name()
                    || a.sha256.chars().take(16).collect::<String>() == local.file_name().and_then(|x| x.to_str()).unwrap_or("")
            }) {
                *v = json!(remote.path);
            }
        }
    }
}
