//! Koordinatör: proje API'si, DAG ilerlemesi, atama, sonuç entegrasyonu, çoğaltma olayları.

use dub_adapters::JobExecutor;
use dub_core::{
    now_ms, CoreError, DomainEvent, MediaAsset, ModelInfo, ModelTurkishSupport, Node, NodeId,
    ProgressSnapshot, Project, ProjectId, ProjectStatus, QcMode, Result, Stage, Task, TaskId,
    TaskProgress, TaskState, Telemetry,
};
use dub_models::ModelManager;
use dub_pipeline::{hash_text, PipelineEngine};
use dub_sched::{choose, Candidate, SchedulerWeights};
use dub_store::Database;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};
use tokio::sync::broadcast;
use tracing::{info, warn};

#[derive(Clone, Debug)]
struct LiveTaskProgress {
    done_units: i64,
    total_units: i64,
    note: String,
    updated_at: i64,
}

pub fn local_cuda_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        #[cfg(target_os = "linux")]
        {
            // Some Linux desktop installations have an NVIDIA utility on
            // PATH even though no driver/device is available to CUDA.
            return Path::new("/dev/nvidia0").exists() || Path::new("/dev/nvidiactl").exists();
        }
        #[cfg(not(target_os = "linux"))]
        std::process::Command::new("nvidia-smi")
            .arg("-L")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    })
}

pub struct Coordinator {
    pub db: Arc<Database>,
    pub pipeline: Arc<PipelineEngine>,
    pub models: Arc<ModelManager>,
    pub node_id: NodeId,
    pub work_dir: PathBuf,
    pub weights: SchedulerWeights,
    pub default_concurrency: i64,
    pub events: broadcast::Sender<Value>,
    pub executor: Arc<dyn JobExecutor>,
    live_progress: Mutex<HashMap<TaskId, LiveTaskProgress>>,
    last_progress_flush: Mutex<HashMap<ProjectId, i64>>,
    speed_samples: Mutex<HashMap<(ProjectId, Stage), VecDeque<(i64, i64)>>>,
}

impl Coordinator {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        db: Arc<Database>,
        node_id: NodeId,
        work_dir: impl AsRef<Path>,
        executor: Arc<dyn JobExecutor>,
        models: Arc<ModelManager>,
    ) -> Result<Self> {
        std::fs::create_dir_all(&work_dir)?;
        let (events, _) = broadcast::channel(512);
        let pipeline = Arc::new(PipelineEngine::new(db.clone()));
        Ok(Self {
            db, pipeline, models, node_id,
            work_dir: work_dir.as_ref().to_path_buf(),
            weights: SchedulerWeights::default(),
            default_concurrency: 4,
            events,
            executor,
            live_progress: Mutex::new(HashMap::new()),
            last_progress_flush: Mutex::new(HashMap::new()),
            speed_samples: Mutex::new(HashMap::new()),
        })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.events.subscribe()
    }

    fn emit(&self, event: DomainEvent) {
        if let Ok(v) = serde_json::to_value(&event) {
            let _ = self.events.send(v);
        }
        if let Some(pid) = match &event {
            DomainEvent::ProjectCreated { project_id, .. } => Some(project_id.to_string()),
            DomainEvent::TaskStateChanged { project_id, .. } => Some(project_id.to_string()),
            DomainEvent::TaskProgress { project_id, .. } => Some(project_id.to_string()),
            DomainEvent::SegmentRecognized { project_id, .. } => Some(project_id.to_string()),
            DomainEvent::TranslationUpdated { project_id, .. } => Some(project_id.to_string()),
            DomainEvent::QcCompleted { project_id, .. } => Some(project_id.to_string()),
            DomainEvent::CharacterUpdated { project_id, .. } => Some(project_id.to_string()),
            DomainEvent::Log { project_id, .. } => project_id.map(|p| p.to_string()),
            DomainEvent::NodeChanged { .. } | DomainEvent::ModelChanged { .. } => None,
        } {
            let _ = self.db.append_event(Some(&pid), event_name(&event), &serde_json::to_value(&event).unwrap_or(json!({})), &self.node_id.to_string());
        }
    }

    // ---------- Proje ----------
    pub fn create_project(&self, title: &str, source_lang: &str, target_lang: &str, qc_mode: QcMode) -> Result<Project> {
        let p = Project {
            id: ProjectId::new(), title: title.to_string(), source_lang: source_lang.to_string(),
            target_lang: target_lang.to_string(), status: ProjectStatus::Draft, qc_mode,
            settings: json!({}), created_at: now_ms(), updated_at: now_ms(),
        };
        self.db.create_project(&p)?;
        self.emit(DomainEvent::ProjectCreated { project_id: p.id, title: p.title.clone() });
        Ok(p)
    }

    pub async fn ingest_media(&self, project_id: ProjectId, source: &Path) -> Result<MediaAsset> {
        let mut p = self.db.get_project(project_id)?.ok_or_else(|| CoreError::NotFound("proje".into()))?;
        let info = dub_media::probe_file(source).await?;
        let target_dir = self.work_dir.join(project_id.to_string());
        std::fs::create_dir_all(&target_dir)?;
        let stored = target_dir.join(format!("source{}", source.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default()));
        if source != stored {
            std::fs::copy(source, &stored)?;
        }
        let asset = MediaAsset {
            id: format!("media-{}", uuid::Uuid::now_v7()),
            project_id,
            kind: "source_video".into(),
            path: stored.to_string_lossy().to_string(),
            sha256: info.sha256,
            size_bytes: info.size_bytes,
            duration_ms: info.duration_ms,
            streams: info.streams,
        };
        self.db.add_media(&asset)?;
        self.pipeline.create_media_tasks(project_id, &asset.path, asset.duration_ms)?;
        p.status = ProjectStatus::Processing;
        self.db.update_project(&p)?;
        let mut progress = self.db.load_progress(project_id)?;
        progress.total_ms = asset.duration_ms;
        self.db.save_progress(&progress)?;
        self.update_progress(project_id)?;
        info!("{project_id} medya alındı: {} ms", asset.duration_ms);
        Ok(asset)
    }

    // ---------- Zamanlayıcı ----------
    pub fn tick(&self) -> Result<usize> {
        let expired = self.db.expire_leases()?;
        if expired > 0 {
            warn!("{expired} kira süresi doldu, yeniden planlandı");
        }
        Ok(expired as usize)
    }

    fn running_for(&self, node_id: &NodeId) -> i64 {
        self.db.list_running_tasks().unwrap_or_default().iter().filter(|t| {
            self.db.active_lease(t.id)
                .ok()
                .flatten()
                .map(|(w, _)| w == node_id.to_string())
                .unwrap_or(false)
        }).count() as i64
    }

    fn candidates(&self, task: &Task) -> Result<Vec<Candidate>> {
        let nodes = self.db.list_nodes()?;
        let mut out = Vec::new();
        for node in nodes {
            let telemetry = self.db.latest_telemetry(&node.id)?;
            let model_id = task.params.get("model_id").and_then(|v| v.as_str());
            let has_model = match model_id {
                Some(m) => self.db.node_has_model(&node.id, m).unwrap_or(false),
                None => true,
            };
            let input_sha = task.input_artifacts.first();
            let data_local = input_sha.map(|sha| self.db.get_artifact(sha).ok().flatten().is_some()).unwrap_or(false);
            let running_tasks = self.running_for(&node.id);
            out.push(Candidate {
                node, telemetry, has_model, data_local,
                transfer_mb: if data_local { 0.0 } else { task.input_artifacts.len() as f64 * 64.0 },
                running_tasks,
            });
        }
        Ok(out)
    }

    /// Belirli bir düğüme verilebilecek görevleri döndürür (seçim koordinatörde yapılır).
    pub fn assign_for_node(&self, node_id: &NodeId, limit: i64) -> Result<Vec<Value>> {
        self.tick()?;
        let mut assigned = Vec::new();
        let mut scan_limit = limit.saturating_mul(8).max(16);
        loop {
            let ready = self.db.list_ready_tasks(scan_limit)?;
            for task in &ready {
                if assigned.len() as i64 >= limit { break; }
                let task_id = task.id.to_string();
                if assigned.iter().any(|item: &Value| item.get("id").and_then(Value::as_str) == Some(task_id.as_str())) {
                    continue;
                }
                if !self.stage_prerequisites_complete(task)? { continue; }
                if !self.pipeline.is_operation_allowed(task)? { continue; }
                if matches!(task.stage, Stage::MediaProbe | Stage::SyncMix | Stage::Mux) && *node_id != self.node_id {
                    continue; // medya dosyaları koordinatörde
                }
                let cands = self.candidates(task)?;
                // ASR and diarization engines can run on CPU. On the local node,
                // don't leave their jobs queued forever when no NVIDIA GPU or VRAM
                // telemetry is available; the sidecars already select a CPU path.
                let local_gpu_missing = !local_cuda_available();
                let cpu_fallback_stage = *node_id == self.node_id
                    && local_gpu_missing
                    && matches!(task.stage, Stage::Asr | Stage::Diarize | Stage::Tts);
                if cpu_fallback_stage && !assigned.is_empty() {
                    break;
                }
                let mut schedulable_task = task.clone();
                if cpu_fallback_stage {
                    schedulable_task.required_caps.retain(|cap| cap != "gpu");
                    schedulable_task.min_vram_mb = 0;
                }
                let concurrency = if cpu_fallback_stage { 1 } else { self.default_concurrency };
                let Some(idx) = choose(&cands, &schedulable_task, &self.weights, concurrency) else { continue };
                if cands[idx].node.id != *node_id { continue; }
                assigned.push(self.enrich_params(schedulable_task, node_id)?);
            }
            if assigned.len() as i64 >= limit || (ready.len() as i64) < scan_limit || scan_limit >= 65_536 {
                break;
            }
            scan_limit = scan_limit.saturating_mul(2).min(65_536);
        }
        Ok(assigned)
    }

    /// Persisted eski görev grafikleri de aşama sırasını aşamasın.
    fn stage_prerequisites_complete(&self, task: &Task) -> Result<bool> {
        let tasks = self.db.list_tasks(Some(task.project_id))?;
        let order = Stage::all();
        let Some(index) = order.iter().position(|stage| *stage == task.stage) else {
            return Ok(true);
        };
        for prior_stage in order[..index].iter().rev() {
            let prior: Vec<_> = tasks.iter()
                .filter(|candidate| candidate.stage == *prior_stage
                    && !matches!(candidate.state, TaskState::Superseded | TaskState::Cancelled))
                .collect();
            if !prior.is_empty() {
                return Ok(prior.iter().all(|candidate| candidate.state == TaskState::Done));
            }
        }
        Ok(true)
    }

    fn enrich_params(&self, mut task: Task, node_id: &NodeId) -> Result<Value> {
        let pid = task.project_id;
        match task.stage {
            Stage::Separate => {
                if let Some(a) = self.db.get_media_by_kind(pid, "extracted_audio")? {
                    task.params.as_object_mut().unwrap().insert("audio_path".into(), json!(a.path));
                    task.params.as_object_mut().unwrap().insert("input_sha".into(), json!(a.sha256));
                }
            }
            Stage::Asr | Stage::Diarize => {
                if let Some(a) = self.db.get_media_by_kind(pid, "dialogue_stem")? {
                    task.params.as_object_mut().unwrap().insert("audio_path".into(), json!(a.path));
                    task.params.as_object_mut().unwrap().insert("input_sha".into(), json!(a.sha256));
                }
            }
            Stage::Tts => {
                if let Some(sid) = task.params.get("segment_id").and_then(|v| v.as_str()) {
                    if let Some(seg) = self.db.get_segment(sid)? {
                        let text = self.db.current_translation(sid)?.map(|t| t.text).unwrap_or(seg.source_text);
                        let (voice_id, sample, params, consent) = seg.character_id.as_deref()
                            .and_then(|cid| self.db.get_character(cid).ok().flatten())
                            .map(|c| (c.voice_id, c.voice_sample_asset, c.voice_params, c.consent_confirmed))
                            .unwrap_or((None, None, json!({}), false));
                        let o = task.params.as_object_mut().unwrap();
                        o.insert("text".into(), json!(text));
                        o.insert("language".into(), json!("tr"));
                        o.insert("speaker_wav".into(), json!(sample));
                        o.insert("voice_id".into(), json!(voice_id));
                        o.insert("consent_confirmed".into(), json!(consent));
                        // A character's voice is a concrete Piper model id.
                        // Use it only after its local ONNX file is installed.
                        if let Some(voice_model) = voice_id.as_deref() {
                            if let Some((_, state, Some(path))) = self.db.models_for_node(node_id)?
                                .into_iter()
                                .find(|(id, _, _)| id == voice_model)
                            {
                                if state == "installed" && Path::new(&path).is_file() {
                                    o.insert("model_id".into(), json!(voice_model));
                                    o.insert("model_path".into(), json!(path));
                                }
                            }
                        }
                        if let Some(obj) = params.as_object() {
                            for (k, v) in obj { o.insert(k.clone(), v.clone()); }
                        }
                    }
                }
            }
            Stage::Enhance => {
                if let Some(sid) = task.params.get("segment_id").and_then(|v| v.as_str()) {
                    let tts = self.db.find_task(pid, Stage::Tts, sid)?;
                    if let Some(path) = tts.and_then(|t| t.result).and_then(|r| {
                        r.get("audio_path").and_then(|v| v.as_str()).map(str::to_string)
                    }) {
                        task.params.as_object_mut().unwrap().insert("input_wav".into(), json!(path));
                    }
                }
            }
            Stage::Context => {
                let glossary: Vec<Value> = self.db.list_glossary(pid)?
                    .into_iter().map(|(s, t, locked)| json!({"source": s, "target": t, "locked": locked})).collect();
                let lines: Vec<Value> = self.db.list_segments(pid)?
                    .into_iter()
                    .filter(|s| s.scene_id.as_deref() == Some(&task.unit_key))
                    .map(|s| json!({"speaker": s.speaker_id, "text": s.source_text, "start_ms": s.start_ms, "end_ms": s.end_ms}))
                    .collect();
                let o = task.params.as_object_mut().unwrap();
                o.insert("glossary".into(), json!(glossary));
                o.insert("lines".into(), json!(lines));
            }
            Stage::Translate | Stage::Qc => {
                let glossary: Vec<Value> = self.db.list_glossary(pid)?
                    .into_iter().map(|(s, t, locked)| json!({"source": s, "target": t, "locked": locked})).collect();
                let seg_id = task.params.get("segment_id").and_then(|v| v.as_str()).map(str::to_string);
                let mut scene_summary = None;
                let mut src_text = None;
                let mut tr_text = None;
                if let Some(sid) = seg_id.as_deref() {
                    if let Some(seg) = self.db.get_segment(sid)? {
                        src_text = Some(seg.source_text.clone());
                        if let Some(sc_id) = seg.scene_id.as_deref() {
                            scene_summary = self.db.list_scenes(pid)?
                                .into_iter()
                                .find(|sc| sc.id == sc_id)
                                .and_then(|sc| sc.summary);
                        }
                    }
                    if task.stage == Stage::Qc {
                        tr_text = self.db.current_translation(sid)?.map(|t| t.text);
                    }
                }
                let o = task.params.as_object_mut().unwrap();
                o.insert("glossary".into(), json!(glossary));
                if let Some(summary) = scene_summary {
                    o.entry("scene_summary").or_insert_with(|| json!(summary));
                }
                if let Some(src) = src_text {
                    o.entry("source_text").or_insert_with(|| json!(src));
                }
                if let Some(tr) = tr_text {
                    o.entry("translated_text").or_insert_with(|| json!(tr));
                }
            }
            Stage::SyncMix => {
                let segs = self.db.list_segments(pid)?;
                let mut inputs = Vec::new();
                for seg in segs.iter().filter(|s| s.scene_id.as_deref() == Some(&task.unit_key)) {
                    if let Some(t) = self.db.find_task(pid, Stage::Enhance, &seg.id)? {
                        if let Some(p) = t.result.as_ref().and_then(|r| r.get("audio_path")).and_then(|v| v.as_str()) {
                            inputs.push(p.to_string());
                        }
                    }
                }
                let o = task.params.as_object_mut().unwrap();
                o.insert("inputs".into(), json!(inputs));
                if let Some(bg) = self.db.get_media_by_kind(pid, "background_stem")? {
                    o.insert("background_wav".into(), json!(bg.path));
                }
            }
            Stage::Mux => {
                let mut inputs = Vec::new();
                for scene in self.db.list_scenes(pid)? {
                    if let Some(t) = self.db.find_task(pid, Stage::SyncMix, &scene.id)? {
                        if let Some(p) = t.result.as_ref()
                            .and_then(|r| r.get("audio_path").or_else(|| r.get("mixed_wav")))
                            .and_then(|v| v.as_str()) {
                            inputs.push(p.to_string());
                        }
                    }
                }
                let o = task.params.as_object_mut().unwrap();
                o.insert("audio_inputs".into(), json!(inputs));
                if let Some(v) = self.db.get_media_by_kind(pid, "source_video")? {
                    o.insert("video_path".into(), json!(v.path));
                }
            }
            _ => {}
        }
        // Model seçimi: önce düğümün model ataması (aşama veya yetenek bazında), sonra katalog varsayılanı.
        let cap = match task.stage {
            Stage::Asr => "asr", Stage::Diarize => "diarize", Stage::Separate => "separate",
            Stage::Tts => "tts", Stage::Enhance => "enhance", Stage::VideoGen => "videogen",
            Stage::Context | Stage::Translate | Stage::Qc => "llm", _ => "",
        };
        let stage_key = task.stage.as_str();
        if task.params.get("model_id").is_none() && !cap.is_empty() {
            let caps = self.db.capabilities_for(node_id).unwrap_or_default();
            let stage_override = caps.iter()
                .find(|c| c.capability == stage_key)
                .and_then(|c| c.model_overrides.get(stage_key).or_else(|| c.model_overrides.get(cap)))
                .cloned();
            let cap_override = caps.iter()
                .find(|c| c.capability == cap)
                .and_then(|c| c.model_overrides.get(cap))
                .cloned();
            let models = self.db.list_models().unwrap_or_default();
            let node_models = self.db.models_for_node(node_id).unwrap_or_default();
            let available = |id: &str| {
                let Some(model) = models.iter().find(|model| model.id == id) else { return false; };
                if model.source_url.as_deref().unwrap_or("").is_empty() {
                    // Kaynak URL'si olmayan katalog kayıtları (ör. demucs-htdemucs-ft)
                    // düğümde kurulu değilse seçilmemeli; aksi halde motor bilinmeyen
                    // bir model adıyla çağrılır ve tüm hat durur.
                    return node_models.iter().any(|(installed_id, state, _)| {
                        installed_id == id && state == "installed"
                    });
                }
                node_models.iter().any(|(installed_id, state, path)| {
                    installed_id == id
                        && state == "installed"
                        && path.as_deref().is_some_and(|path| Path::new(path).is_file())
                })
            };
            let installed_default = models.iter().find(|model| {
                model.capability == cap && available(&model.id)
            }).map(|model| model.id.clone());
            let chosen_id = stage_override.filter(|id| available(id))
                .or_else(|| cap_override.filter(|id| available(id)))
                .or(installed_default)
                .or_else(|| {
                self.db.list_models().ok()?.into_iter()
                    .find(|m| m.capability == cap
                        && dub_models::ModelManager::is_trusted(m)
                        && m.min_vram_mb <= 4096)
                    .map(|m| m.id)
            });
            if let Some(mid) = chosen_id {
                task.params.as_object_mut().unwrap().insert("model_id".into(), json!(mid));
            }
        }
        // Düğümde yerel olarak indirilmiş bir model dosyası varsa model_path olarak ilet.
        if task.params.get("model_path").is_none() {
            if let Some(mid) = task.params.get("model_id").and_then(|v| v.as_str()) {
                if let Ok(node_models) = self.db.models_for_node(node_id) {
                    if let Some((_, state, Some(local_path))) = node_models.into_iter().find(|(id, _, _)| id == mid) {
                        if state == "installed" && Path::new(&local_path).exists() {
                            task.params.as_object_mut().unwrap().insert("model_path".into(), json!(local_path));
                        }
                    }
                }
            }
        }
        Ok(json!({
            "id": task.id.to_string(),
            "project_id": task.project_id.to_string(),
            "stage": task.stage.as_str(),
            "unit_key": task.unit_key,
            "params": task.params,
            "input_artifacts": task.input_artifacts,
            "priority": task.priority,
            "attempt": task.attempt_count,
            "min_vram_mb": task.min_vram_mb,
            "min_ram_mb": task.min_ram_mb,
        }))
    }

    pub fn claim_for_node(&self, task_id: TaskId, node_id: &NodeId, fencing_token: i64) -> Result<bool> {
        if let Some(task) = self.db.get_task(task_id)? {
            if !self.stage_prerequisites_complete(&task)? {
                return Ok(false);
            }
        }
        let ok = self.db.claim_task(task_id, &node_id.to_string(), fencing_token, 60_000)?;
        if ok {
            if let Some(t) = self.db.get_task(task_id)? {
                self.emit(DomainEvent::TaskStateChanged {
                    project_id: t.project_id, task_id, stage: t.stage, state: TaskState::Leased,
                });
                let _ = self.update_progress(t.project_id);
            }
        }
        Ok(ok)
    }

    pub fn renew_lease(&self, task_id: TaskId, node_id: &NodeId, fencing_token: i64) -> Result<bool> {
        self.db.renew_lease(task_id, &node_id.to_string(), fencing_token, 60_000)
    }

    pub fn report_progress(&self, task_id: TaskId, p: TaskProgress) -> Result<()> {
        let now = now_ms();
        {
            let mut map = self.live_progress.lock().unwrap();
            map.insert(
                task_id,
                LiveTaskProgress {
                    done_units: p.done_units,
                    total_units: p.total_units,
                    note: p.note.clone(),
                    updated_at: now,
                },
            );
        }
        if let Some(t) = self.db.get_task(task_id)? {
            let finished_unit = p.total_units > 0 && p.done_units >= p.total_units;
            let should_flush = {
                let mut flush = self.last_progress_flush.lock().unwrap();
                let last = flush.get(&t.project_id).copied().unwrap_or(0);
                if finished_unit || now - last >= 500 {
                    flush.insert(t.project_id, now);
                    true
                } else {
                    false
                }
            };
            if should_flush {
                self.emit(DomainEvent::TaskProgress { project_id: t.project_id, progress: p });
                let _ = self.update_progress(t.project_id);
            }
        }
        Ok(())
    }

    pub async fn complete_task(&self, task_id: TaskId, node_id: &NodeId, fencing_token: i64, result: Value) -> Result<()> {
        let Some(lease) = self.db.active_lease(task_id)? else {
            return Err(CoreError::Conflict("aktif kira yok".into()));
        };
        if lease.0 != node_id.to_string() || lease.1 != fencing_token {
            return Err(CoreError::Conflict("fencing token uyuşmadı".into()));
        }
        let Some(task) = self.db.get_task(task_id)? else { return Ok(()); };
        self.register_result_files(&task, &result)?;
        self.db.set_task_result(task_id, &result)?;
        self.db.release_lease(task_id, &node_id.to_string(), fencing_token, false)?;
        self.pipeline.apply_result(task.project_id, task.stage, &task.unit_key, &result)?;
        if task.stage == Stage::Mux || task.stage == Stage::VideoGen {
            if let Some(mut p) = self.db.get_project(task.project_id)? {
                let standalone_video = p.settings.get("standalone_video").and_then(Value::as_bool).unwrap_or(false);
                if task.stage == Stage::Mux || standalone_video {
                    p.status = ProjectStatus::Completed;
                    self.db.update_project(&p)?;
                }
            }
        }
        self.live_progress.lock().unwrap().remove(&task_id);
        self.last_progress_flush.lock().unwrap().remove(&task.project_id);
        self.emit(DomainEvent::TaskStateChanged {
            project_id: task.project_id, task_id, stage: task.stage, state: TaskState::Done,
        });
        self.update_progress(task.project_id)?;
        self.maybe_finalize(task.project_id)?;
        Ok(())
    }

    pub fn fail_task(&self, task_id: TaskId, node_id: &NodeId, fencing_token: i64, error: &str, permanent: bool) -> Result<()> {
        let Some(lease) = self.db.active_lease(task_id)? else { return Ok(()); };
        if lease.0 != node_id.to_string() || lease.1 != fencing_token {
            return Err(CoreError::Conflict("fencing token uyuşmadı".into()));
        }
        let Some(task) = self.db.get_task(task_id)? else { return Ok(()); };
        self.db.release_lease(task_id, &node_id.to_string(), fencing_token, true)?;
        let max = task.max_attempts;
        let state = self.db.set_task_error(task_id, error, permanent, max)?;
        self.live_progress.lock().unwrap().remove(&task_id);
        self.last_progress_flush.lock().unwrap().remove(&task.project_id);
        let _ = self.update_progress(task.project_id);
        self.emit(DomainEvent::Log {
            project_id: Some(task.project_id), level: "error".into(),
            message: format!("{} başarısız: {} ({})", task.stage.as_str(), error, state.as_str()),
        });
        Ok(())
    }

    fn register_result_files(&self, task: &Task, result: &Value) -> Result<()> {
        let Some(obj) = result.as_object() else { return Ok(()); };
        for (k, v) in obj {
            if !(k.ends_with("_wav") || k.ends_with("_path") || k == "path" || k == "audio_path") { continue; }
            let Some(s) = v.as_str() else { continue };
            let p = Path::new(s);
            if !p.exists() { continue; }
            let sha = dub_media::sha256_file(p)?;
            let size = std::fs::metadata(p)?.len();
            let kind = match task.stage {
                Stage::MediaProbe => "extracted_audio",
                Stage::Separate => if k.contains("background") { "background_stem" } else { "dialogue_stem" },
                Stage::Tts => "tts_raw",
                Stage::Enhance => "enhanced_audio",
                Stage::VideoGen => "generated_video",
                Stage::SyncMix => "scene_mix",
                Stage::Mux => "export",
                _ => "artifact",
            };
            let ext = p.extension()
                .and_then(|e| e.to_str())
                .filter(|e| !e.is_empty())
                .unwrap_or(if task.stage == Stage::Mux { "mkv" } else { "wav" });
            let mime = match ext {
                "mkv" => "video/x-matroska",
                "mp4" => "video/mp4",
                "flac" => "audio/flac",
                _ => "audio/wav",
            };
            let dest = self.work_dir
                .join(task.project_id.to_string())
                .join(format!("{}.{}", sha.chars().take(16).collect::<String>(), ext));
            if !dest.exists() {
                std::fs::copy(p, &dest)?;
            }
            self.db.register_artifact(&sha, kind, size, Some(mime), &dest.to_string_lossy())?;
            if matches!(task.stage, Stage::MediaProbe | Stage::Separate) {
                self.db.add_media(&MediaAsset {
                    id: format!("{kind}-{}", sha.chars().take(12).collect::<String>()),
                    project_id: task.project_id,
                    kind: kind.into(),
                    path: dest.to_string_lossy().to_string(),
                    sha256: sha.clone(),
                    size_bytes: size,
                    duration_ms: result.get("duration_ms").and_then(|v| v.as_i64())
                        .or_else(|| self.db.load_progress(task.project_id).ok().map(|pr| pr.total_ms))
                        .unwrap_or(0),
                    streams: json!({}),
                })?;
            } else if task.stage == Stage::Mux {
                self.db.add_media(&MediaAsset {
                    id: format!("export-{}", sha.chars().take(12).collect::<String>()),
                    project_id: task.project_id, kind: "export".into(),
                    path: dest.to_string_lossy().to_string(), sha256: sha.clone(), size_bytes: size,
                    duration_ms: self.db.load_progress(task.project_id).map(|pr| pr.total_ms).unwrap_or(0),
                    streams: json!({}),
                })?;
            } else if task.stage == Stage::SyncMix {
                self.db.add_media(&MediaAsset {
                    id: format!("mix-{}", sha.chars().take(12).collect::<String>()),
                    project_id: task.project_id, kind: "scene_mix".into(),
                    path: dest.to_string_lossy().to_string(), sha256: sha.clone(), size_bytes: size,
                    duration_ms: task.params.get("end_ms").and_then(|v| v.as_i64()).unwrap_or(0)
                        - task.params.get("start_ms").and_then(|v| v.as_i64()).unwrap_or(0),
                    streams: json!({}),
                })?;
            } else if task.stage == Stage::VideoGen {
                self.db.add_media(&MediaAsset {
                    id: format!("generated-video-{}", sha.chars().take(12).collect::<String>()),
                    project_id: task.project_id,
                    kind: "generated_video".into(),
                    path: dest.to_string_lossy().to_string(),
                    sha256: sha,
                    size_bytes: size,
                    duration_ms: result.get("duration_ms").and_then(|v| v.as_i64()).unwrap_or(0),
                    streams: json!({"scene_id": task.unit_key}),
                })?;
            }
        }
        Ok(())
    }

    fn maybe_finalize(&self, project_id: ProjectId) -> Result<()> {
        let tasks = self.db.list_tasks(Some(project_id))?;
        let asr_total = tasks.iter().filter(|t| t.stage == Stage::Asr && t.state != TaskState::Superseded).count();
        let dia_total = tasks.iter().filter(|t| t.stage == Stage::Diarize && t.state != TaskState::Superseded).count();
        let asr_done = tasks.iter().filter(|t| t.stage == Stage::Asr && t.state == TaskState::Done).count();
        let dia_done = tasks.iter().filter(|t| t.stage == Stage::Diarize && t.state == TaskState::Done).count();
        let context_exists = tasks.iter().any(|t| t.stage == Stage::Context);
        if asr_total > 0 && asr_total == asr_done && dia_total == dia_done && !context_exists {
            let p = self.db.get_project(project_id)?
                .ok_or_else(|| CoreError::NotFound("proje".into()))?;
            if let Err(e) = self.pipeline.finalize_recognition(project_id, &p.qc_mode) {
                self.emit(DomainEvent::Log {
                    project_id: Some(project_id),
                    level: "error".into(),
                    message: format!("Bağlam analizi başlatılamadı: {e}"),
                });
                return Err(e);
            }
            self.emit(DomainEvent::SegmentRecognized { project_id, count: self.db.list_segments(project_id)?.len() as i64 });
            self.update_progress(project_id)?;
        }
        Ok(())
    }

    pub fn update_progress(&self, project_id: ProjectId) -> Result<()> {
        let tasks = self.db.list_tasks(Some(project_id))?;
        let mut snap = self.db.load_progress(project_id).unwrap_or_else(|_| ProgressSnapshot::empty(project_id, 0));
        let live = self.live_progress.lock().unwrap().clone();
        let now = now_ms();

        let stage_order = Stage::all();
        let last_created_stage = stage_order.iter().rposition(|stage| tasks.iter().any(|task|
            task.stage == *stage && !matches!(task.state, TaskState::Superseded | TaskState::Cancelled)
        ));
        for (stage_index, sp) in snap.stages.iter_mut().enumerate() {
            let relevant: Vec<&Task> = tasks.iter().filter(|t| t.stage == sp.stage && t.state != TaskState::Superseded && t.state != TaskState::Cancelled).collect();
            sp.total_units = relevant.len() as i64;
            sp.done_units = relevant.iter().filter(|t| t.state == TaskState::Done).count() as i64;
            sp.active_units = relevant.iter().filter(|t| matches!(t.state, TaskState::Leased | TaskState::Running)).count() as i64;
            sp.failed_units = relevant.iter().filter(|t| t.state == TaskState::Failed).count() as i64;
            sp.skipped = relevant.is_empty() && last_created_stage.map(|last| stage_index < last).unwrap_or(false);

            sp.active_note = relevant
                .iter()
                .filter(|t| matches!(t.state, TaskState::Leased | TaskState::Running))
                .filter_map(|t| live.get(&t.id))
                .filter(|l| !l.note.is_empty() && l.note != "kira yenilendi")
                .max_by_key(|l| l.updated_at)
                .map(|l| l.note.clone());

            match sp.stage {
                Stage::Asr | Stage::Diarize => {
                    let mut total_ms = 0_i64;
                    let mut done_ms = 0_i64;
                    for t in &relevant {
                        let start = t.params.get("start_ms").and_then(|v| v.as_i64()).unwrap_or(0);
                        let end = t.params.get("end_ms").and_then(|v| v.as_i64()).unwrap_or(start);
                        let span = (end - start).max(0);
                        total_ms += span;
                        if t.state == TaskState::Done {
                            done_ms += span;
                        } else if matches!(t.state, TaskState::Leased | TaskState::Running) {
                            if let Some(l) = live.get(&t.id) {
                                if l.total_units > 0 {
                                    let frac = (l.done_units as f64 / l.total_units as f64).clamp(0.0, 1.0);
                                    done_ms += (span as f64 * frac).round() as i64;
                                }
                            }
                        }
                    }
                    sp.sub_done = done_ms;
                    sp.sub_total = total_ms.max(snap.total_ms);
                    sp.sub_unit = "ms".into();
                }
                Stage::MediaProbe | Stage::Separate | Stage::SyncMix | Stage::Mux | Stage::VideoGen => {
                    let active_live: Vec<&LiveTaskProgress> = relevant
                        .iter()
                        .filter(|t| matches!(t.state, TaskState::Leased | TaskState::Running))
                        .filter_map(|t| live.get(&t.id))
                        .filter(|l| l.total_units > 0)
                        .collect();
                    if sp.total_units > 0 && sp.done_units >= sp.total_units && snap.total_ms > 0 {
                        sp.sub_done = snap.total_ms;
                        sp.sub_total = snap.total_ms;
                        sp.sub_unit = "ms".into();
                    } else if !active_live.is_empty() {
                        let sum_done: i64 = active_live.iter().map(|l| l.done_units.max(0)).sum();
                        let sum_total: i64 = active_live.iter().map(|l| l.total_units.max(0)).sum();
                        sp.sub_done = sum_done;
                        sp.sub_total = sum_total;
                        sp.sub_unit = if sum_total >= 1000 { "ms".into() } else { "steps".into() };
                    } else {
                        sp.sub_done = 0;
                        sp.sub_total = 0;
                        sp.sub_unit.clear();
                    }
                }
                Stage::Context => {
                    sp.sub_done = sp.done_units;
                    sp.sub_total = sp.total_units;
                    sp.sub_unit = "scenes".into();
                }
                Stage::Translate | Stage::Qc | Stage::Tts | Stage::Enhance => {
                    sp.sub_done = sp.done_units;
                    sp.sub_total = sp.total_units;
                    sp.sub_unit = "segments".into();
                }
            }
        }

        snap.recognized_segments = self.db.list_segments(project_id).map(|v| v.len() as i64).unwrap_or(0);
        let translations = self.db.list_current_translations(project_id).unwrap_or_default();
        snap.translated_segments = translations.iter().filter(|(_, t)| t.as_ref().map(|t| t.text != "").unwrap_or(false)).count() as i64;
        snap.qc_passed_segments = translations.iter().filter(|(_, t)| t.as_ref().map(|t| matches!(t.status, dub_core::TranslationStatus::QcPassed | dub_core::TranslationStatus::Approved)).unwrap_or(false)).count() as i64;
        snap.tts_segments = tasks.iter().filter(|t| t.stage == Stage::Tts && t.state == TaskState::Done).count() as i64;
        let asr_stage_ms = snap.stages.iter().find(|s| s.stage == Stage::Asr).map(|s| s.sub_done).unwrap_or(0);
        let sep_stage_ms = snap.stages.iter()
            .find(|s| s.stage == Stage::Separate && s.sub_unit == "ms")
            .map(|s| s.sub_done)
            .unwrap_or(0);
        snap.processed_ms = if asr_stage_ms > 0 { asr_stage_ms } else { sep_stage_ms };
        snap.mixed_ms = tasks.iter()
            .filter(|t| t.stage == Stage::SyncMix && t.state == TaskState::Done)
            .map(|t| t.params.get("end_ms").and_then(|v| v.as_i64()).unwrap_or(0)
                - t.params.get("start_ms").and_then(|v| v.as_i64()).unwrap_or(0))
            .sum();

        // Gerçek ölçülen hıza göre aktif aşama için kalan süre (ETA) hesabı.
        snap.eta_ms = snap.stages.iter()
            .find(|s| s.active_units > 0 && s.sub_total > 0 && s.sub_done > 0 && s.sub_done < s.sub_total)
            .and_then(|s| {
                let mut map = self.speed_samples.lock().unwrap();
                let q = map.entry((project_id, s.stage)).or_default();
                if q.back().map(|(_, d)| *d != s.sub_done).unwrap_or(true) {
                    q.push_back((now, s.sub_done));
                }
                while let Some(&(ts, _)) = q.front() {
                    if now - ts > 120_000 || q.len() > 60 {
                        q.pop_front();
                    } else {
                        break;
                    }
                }
                let &(t0, d0) = q.front()?;
                let dt = now - t0;
                let dd = s.sub_done - d0;
                if dt >= 3_000 && dd > 0 {
                    let rem = (s.sub_total - s.sub_done).max(0);
                    Some(((rem as f64 / dd as f64) * dt as f64).round() as i64)
                } else {
                    None
                }
            });

        dub_core::progress::recompute_progress(&mut snap);
        self.db.save_progress(&snap)
    }

    // ---------- Düğümler / telemetri ----------
    pub fn register_node(&self, node: &Node) -> Result<()> {
        self.db.upsert_node(node)?;
        self.emit(DomainEvent::NodeChanged { node_id: node.id, status: node.status.clone() });
        Ok(())
    }

    pub fn heartbeat(&self, node_id: NodeId, t: &Telemetry) -> Result<()> {
        self.db.save_telemetry(t)?;
        self.db.set_node_status(&node_id, "online")?;
        Ok(())
    }

    pub fn set_node_status(&self, node_id: &NodeId, status: &str) -> Result<()> {
        self.db.set_node_status(node_id, status)?;
        self.emit(DomainEvent::NodeChanged { node_id: *node_id, status: status.into() });
        Ok(())
    }

    pub fn cluster_epoch(&self) -> Result<i64> {
        let val = self.db.get_json("cluster_epoch")?
            .and_then(|v| v.as_i64())
            .unwrap_or(1);
        Ok(val.max(1))
    }

    pub fn promote_to_coordinator(&self, node_id: NodeId) -> Result<i64> {
        let epoch = self.cluster_epoch()? + 1;
        self.db.set_json("cluster_epoch", &json!(epoch))?;
        self.db.set_node_role(&self.node_id, "worker", epoch)?;
        self.db.set_node_role(&node_id, "coordinator", epoch)?;
        self.emit(DomainEvent::NodeChanged { node_id, status: "coordinator".into() });
        Ok(epoch)
    }

    // ---------- Arayüz komutları ----------
    pub fn command(&self, kind: &str, payload: &Value) -> Result<Value> {
        match kind {
            "create_project" => {
                let p = self.create_project(
                    payload.get("title").and_then(|v| v.as_str()).unwrap_or("Yeni Film"),
                    payload.get("source_lang").and_then(|v| v.as_str()).unwrap_or("auto"),
                    payload.get("target_lang").and_then(|v| v.as_str()).unwrap_or("tr"),
                    dub_store::parse_qc(payload.get("qc_mode").and_then(|v| v.as_str()).unwrap_or("balanced")),
                )?;
                Ok(serde_json::to_value(p)?)
            }
            "generate_video" => {
                let scenario = payload.get("scenario").and_then(|v| v.as_str()).unwrap_or("");
                let scenario = scenario.trim();
                if scenario.is_empty() {
                    return Err(CoreError::InvalidValue("Video üretimi için senaryo gerekli.".into()));
                }
                if scenario.chars().count() > 12_000 {
                    return Err(CoreError::InvalidValue("Senaryo en fazla 12.000 karakter olabilir.".into()));
                }
                let model_id = payload.get("model_id").and_then(|v| v.as_str())
                    .unwrap_or("videogen-cinematic-ffmpeg");
                let model = self.db.get_model(model_id)?
                    .ok_or_else(|| CoreError::NotFound(format!("video modeli {model_id}")))?;
                if model.capability != "videogen" {
                    return Err(CoreError::InvalidValue("Seçilen model video üretimi için uygun değil.".into()));
                }
                let options = payload.get("options").filter(|value| value.is_object()).cloned().unwrap_or_else(|| json!({}));
                if model_id == "videogen-comfyui" {
                    let workflow = options.get("workflow_json").and_then(Value::as_object)
                        .ok_or_else(|| CoreError::InvalidValue("ComfyUI iş akışı JSON nesnesi olmalı.".into()))?;
                    if workflow.is_empty() || workflow.len() > 1000 {
                        return Err(CoreError::InvalidValue("ComfyUI iş akışı boş veya çok büyük.".into()));
                    }
                    let mut has_prompt = false;
                    let mut has_output = false;
                    for node in workflow.values() {
                        let class_type = node.get("class_type").and_then(Value::as_str)
                            .ok_or_else(|| CoreError::InvalidValue("ComfyUI düğümünde class_type eksik.".into()))?;
                        let inputs = node.get("inputs").and_then(Value::as_object)
                            .ok_or_else(|| CoreError::InvalidValue("ComfyUI düğümünde inputs eksik.".into()))?;
                        has_prompt |= class_type.contains("TextEncode") && inputs.contains_key("text");
                        has_output |= class_type.contains("SaveVideo")
                            || class_type.contains("VideoCombine")
                            || class_type.contains("SaveAnimated")
                            || class_type == "SaveImage";
                    }
                    if !has_prompt || !has_output {
                        return Err(CoreError::InvalidValue(
                            "ComfyUI iş akışı senaryo metni alan bir TextEncode ve video/görsel çıktı düğümü içermeli.".into(),
                        ));
                    }
                    if serde_json::to_vec(&options)?.len() > 2_000_000 {
                        return Err(CoreError::InvalidValue("ComfyUI iş akışı en fazla 2 MB olabilir.".into()));
                    }
                }
                let duration_seconds = payload.get("duration_seconds").and_then(|value| value.as_i64()).unwrap_or(30).clamp(1, 3600);
                let duration_ms = duration_seconds * 1000;
                let width = payload.get("width").and_then(|value| value.as_i64()).unwrap_or(1280);
                let height = payload.get("height").and_then(|value| value.as_i64()).unwrap_or(720);
                let title = format!("Senaryo Videosu · {}", now_ms());
                let mut project = self.create_project(&title, "und", "und", QcMode::Auto)?;
                project.status = ProjectStatus::Processing;
                project.settings = json!({
                    "standalone_video": true,
                    "video_generation": {
                        "scenario": scenario,
                        "model_id": model_id,
                        "duration_seconds": duration_seconds,
                        "width": width,
                        "height": height,
                        "options": options.clone(),
                    }
                });
                project.updated_at = now_ms();
                self.db.update_project(&project)?;
                let mut progress = self.db.load_progress(project.id)?;
                progress.total_ms = duration_ms;
                self.db.save_progress(&progress)?;
                self.pipeline.create_video_generation_task(project.id, scenario, model_id, &options, duration_ms, width, height)?;
                self.update_progress(project.id)?;
                Ok(json!({"queued": true, "project_id": project.id.to_string(), "project_title": title}))
            }
            "set_qc_mode" => {
                let mut p = self.db.get_project(ProjectId::parse(payload.get("project_id").and_then(|v| v.as_str()).unwrap_or("")) .map_err(|_| CoreError::InvalidValue("proje id".into()))?)?
                    .ok_or_else(|| CoreError::NotFound("proje".into()))?;
                p.qc_mode = dub_store::parse_qc(payload.get("mode").and_then(|v| v.as_str()).unwrap_or("balanced"));
                self.db.update_project(&p)?;
                Ok(json!({"ok": true}))
            }
            "update_translation" => {
                let segment_id = payload.get("segment_id").and_then(|v| v.as_str()).ok_or_else(|| CoreError::InvalidValue("segment_id".into()))?;
                let text = payload.get("text").and_then(|v| v.as_str()).ok_or_else(|| CoreError::InvalidValue("text".into()))?;
                let mut t = self.db.current_translation(segment_id)?.ok_or_else(|| CoreError::NotFound("çeviri".into()))?;
                self.db.add_translation_version(&t.id, text, "human", payload.get("note").and_then(|v| v.as_str()))?;
                t.text = text.to_string();
                t.status = if payload.get("approve").and_then(|v| v.as_bool()).unwrap_or(false) {
                    dub_core::TranslationStatus::Approved
                } else {
                    dub_core::TranslationStatus::NeedsReview
                };
                self.db.set_translation_status(&t.id, t.status.clone())?;
                let seg = self.db.get_segment(segment_id)?;
                let event_project = seg.as_ref().map(|s| s.project_id).unwrap_or_else(ProjectId::new);
                if let Some(seg) = seg {
                    let lang = seg.source_lang.clone().unwrap_or_else(|| "en".into());
                    self.db.add_tm_entry(Some(seg.project_id), &lang, "tr", &seg.source_text, &hash_text(&seg.source_text), text, "", "human")?;
                }
                self.emit(DomainEvent::TranslationUpdated {
                    project_id: event_project,
                    segment_id: segment_id.into(), status: t.status,
                });
                Ok(json!({"ok": true}))
            }
            "add_glossary" => {
                let pid = payload.get("project_id").and_then(|v| v.as_str()).and_then(|s| ProjectId::parse(s).ok());
                self.db.add_glossary_term(
                    pid,
                    payload.get("source").and_then(|v| v.as_str()).ok_or_else(|| CoreError::InvalidValue("source".into()))?,
                    payload.get("target").and_then(|v| v.as_str()).ok_or_else(|| CoreError::InvalidValue("target".into()))?,
                    payload.get("term_type").and_then(|v| v.as_str()),
                    payload.get("locked").and_then(|v| v.as_bool()).unwrap_or(false),
                )?;
                Ok(json!({"ok": true}))
            }
            "update_character" => self.update_character_command(payload),
            "assign_speaker_character" => {
                self.db.assign_speaker_character(
                    payload.get("speaker_id").and_then(|v| v.as_str()).ok_or_else(|| CoreError::InvalidValue("speaker_id".into()))?,
                    payload.get("character_id").and_then(|v| v.as_str()),
                )?;
                Ok(json!({"ok": true}))
            }
            "set_node_capability" => {
                let node_id = NodeId::parse(payload.get("node_id").and_then(|v| v.as_str()).unwrap_or(""))
                    .map_err(|_| CoreError::InvalidValue("node_id".into()))?;
                let mut caps = self.db.capabilities_for(&node_id)?;
                let cap_name = payload.get("capability").and_then(|v| v.as_str()).ok_or_else(|| CoreError::InvalidValue("capability".into()))?;
                let cap = caps.iter_mut().find(|c| c.capability == cap_name)
                    .ok_or_else(|| CoreError::NotFound("yetenek".into()))?;
                if let Some(v) = payload.get("enabled").and_then(|v| v.as_bool()) { cap.enabled = v; }
                if let Some(v) = payload.get("max_concurrent") { cap.max_concurrent = v.as_i64(); }
                if let Some(v) = payload.get("priority_offset").and_then(|v| v.as_i64()) { cap.priority_offset = v; }
                self.db.set_capability(&node_id, cap)?;
                Ok(json!({"ok": true}))
            }
            "set_node_status" => {
                let node_id = NodeId::parse(payload.get("node_id").and_then(|v| v.as_str()).unwrap_or(""))
                    .map_err(|_| CoreError::InvalidValue("node_id".into()))?;
                let status = payload.get("status").and_then(|v| v.as_str()).unwrap_or("disabled");
                self.set_node_status(&node_id, status)?;
                Ok(json!({"ok": true}))
            }
            "promote" => {
                let node_id = NodeId::parse(payload.get("node_id").and_then(|v| v.as_str()).unwrap_or(""))
                    .map_err(|_| CoreError::InvalidValue("node_id".into()))?;
                Ok(json!({"epoch": self.promote_to_coordinator(node_id)?}))
            }
            "set_model" => {
                let node_id = NodeId::parse(payload.get("node_id").and_then(|v| v.as_str()).unwrap_or(""))
                    .map_err(|_| CoreError::InvalidValue("node_id".into()))?;
                let model_id = payload.get("model_id").and_then(|v| v.as_str()).ok_or_else(|| CoreError::InvalidValue("model_id".into()))?;
                let mut caps = self.db.capabilities_for(&node_id)?;
                let cap = payload.get("capability").and_then(|v| v.as_str()).unwrap_or("llm");
                if let Some(c) = caps.iter_mut().find(|c| c.capability == cap) {
                    c.model_overrides.insert(cap.into(), model_id.into());
                    self.db.set_capability(&node_id, c)?;
                }
                self.emit(DomainEvent::ModelChanged { model_id: model_id.into(), status: format!("assigned:{cap}") });
                Ok(json!({"ok": true}))
            }
            "add_custom_model" => {
                let id = payload.get("id").and_then(|v| v.as_str()).map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| CoreError::InvalidValue("model id gerekli".into()))?;
                let name = payload.get("name").and_then(|v| v.as_str()).map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(id);
                let capability = payload.get("capability").and_then(|v| v.as_str()).unwrap_or("tts");
                let source_url = payload.get("source_url").and_then(|v| v.as_str()).map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let turkish_support = match payload.get("turkish_support").and_then(|v| v.as_str()).unwrap_or("native") {
                    "adapter" => ModelTurkishSupport::Adapter,
                    "none" => ModelTurkishSupport::None,
                    "unknown" => ModelTurkishSupport::Unknown,
                    _ => ModelTurkishSupport::Native,
                };
                let model = ModelInfo {
                    id: id.to_string(),
                    name: name.to_string(),
                    capability: capability.to_string(),
                    version: payload.get("version").and_then(|v| v.as_str()).unwrap_or("custom").into(),
                    source_url,
                    sha256: payload.get("sha256").and_then(|v| v.as_str()).unwrap_or("").into(),
                    size_bytes: payload.get("size_bytes").and_then(|v| v.as_u64()).unwrap_or(0),
                    license: payload.get("license").and_then(|v| v.as_str()).unwrap_or("Kullanıcı tanımlı").into(),
                    turkish_support,
                    min_vram_mb: payload.get("min_vram_mb").and_then(|v| v.as_i64()).unwrap_or(0),
                    min_ram_mb: payload.get("min_ram_mb").and_then(|v| v.as_i64()).unwrap_or(1024),
                    runtime: payload.get("runtime").and_then(|v| v.as_str()).unwrap_or("custom").into(),
                    notes: payload.get("notes").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string),
                };
                self.db.upsert_model(&model, &json!({"id": model.id, "custom": true}))?;
                self.emit(DomainEvent::ModelChanged { model_id: model.id.clone(), status: "added".into() });
                Ok(serde_json::to_value(model)?)
            }
            "update_project" => {
                let id = ProjectId::parse(payload.get("project_id").and_then(|v| v.as_str()).unwrap_or(""))
                    .map_err(|_| CoreError::InvalidValue("project_id".into()))?;
                let mut p = self.db.get_project(id)?.ok_or_else(|| CoreError::NotFound("proje".into()))?;
                if let Some(title) = payload.get("title").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
                    p.title = title.to_string();
                }
                if let Some(sl) = payload.get("source_lang").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
                    p.source_lang = sl.to_string();
                }
                if let Some(tl) = payload.get("target_lang").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
                    p.target_lang = tl.to_string();
                }
                if let Some(qc) = payload.get("qc_mode").and_then(|v| v.as_str()) {
                    p.qc_mode = dub_store::parse_qc(qc);
                }
                if let Some(st) = payload.get("status").and_then(|v| v.as_str()) {
                    p.status = dub_store::parse_status(st);
                }
                if !p.settings.is_object() {
                    p.settings = json!({});
                }
                if let Some(obj) = p.settings.as_object_mut() {
                    if let Some(notes) = payload.get("notes").and_then(|v| v.as_str()) {
                        obj.insert("notes".into(), json!(notes));
                    }
                    if let Some(preset) = payload.get("dub_preset").and_then(|v| v.as_str()) {
                        obj.insert("dub_preset".into(), json!(preset));
                    }
                }
                p.updated_at = now_ms();
                self.db.update_project(&p)?;
                Ok(serde_json::to_value(p)?)
            }
            "save_project_snapshot" => {
                let id = ProjectId::parse(payload.get("project_id").and_then(|v| v.as_str()).unwrap_or(""))
                    .map_err(|_| CoreError::InvalidValue("project_id".into()))?;
                let mut p = self.db.get_project(id)?.ok_or_else(|| CoreError::NotFound("proje".into()))?;
                let label = payload.get("label").and_then(|v| v.as_str()).map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Manuel Kayıt");
                let snap = self.db.load_progress(id).unwrap_or_else(|_| ProgressSnapshot::empty(id, 0));
                if !p.settings.is_object() {
                    p.settings = json!({});
                }
                let entry = json!({
                    "id": format!("snap-{}", uuid::Uuid::now_v7()),
                    "label": label,
                    "saved_at": now_ms(),
                    "title": p.title,
                    "source_lang": p.source_lang,
                    "target_lang": p.target_lang,
                    "qc_mode": p.qc_mode,
                    "status": p.status,
                    "notes": p.settings.get("notes").cloned().unwrap_or(json!("")),
                    "dub_preset": p.settings.get("dub_preset").cloned().unwrap_or(json!("Doğal Stüdyo")),
                    "recognized_segments": snap.recognized_segments,
                    "translated_segments": snap.translated_segments,
                    "tts_segments": snap.tts_segments,
                });
                let arr = p.settings.as_object_mut().unwrap()
                    .entry("saved_snapshots")
                    .or_insert_with(|| json!([]));
                if let Some(list) = arr.as_array_mut() {
                    list.push(entry.clone());
                }
                p.updated_at = now_ms();
                self.db.update_project(&p)?;
                Ok(entry)
            }
            "restore_project_snapshot" => {
                let id = ProjectId::parse(payload.get("project_id").and_then(|v| v.as_str()).unwrap_or(""))
                    .map_err(|_| CoreError::InvalidValue("project_id".into()))?;
                let snap_id = payload.get("snapshot_id").and_then(|v| v.as_str())
                    .ok_or_else(|| CoreError::InvalidValue("snapshot_id".into()))?;
                let mut p = self.db.get_project(id)?.ok_or_else(|| CoreError::NotFound("proje".into()))?;
                let found = p.settings.get("saved_snapshots")
                    .and_then(|v| v.as_array())
                    .and_then(|arr| arr.iter().find(|s| s.get("id").and_then(|x| x.as_str()) == Some(snap_id)))
                    .cloned()
                    .ok_or_else(|| CoreError::NotFound("kayıt noktası".into()))?;
                if let Some(t) = found.get("title").and_then(|v| v.as_str()) { p.title = t.into(); }
                if let Some(sl) = found.get("source_lang").and_then(|v| v.as_str()) { p.source_lang = sl.into(); }
                if let Some(tl) = found.get("target_lang").and_then(|v| v.as_str()) { p.target_lang = tl.into(); }
                if let Some(qc) = found.get("qc_mode").and_then(|v| v.as_str()) { p.qc_mode = dub_store::parse_qc(qc); }
                if let Some(obj) = p.settings.as_object_mut() {
                    if let Some(n) = found.get("notes") { obj.insert("notes".into(), n.clone()); }
                    if let Some(pr) = found.get("dub_preset") { obj.insert("dub_preset".into(), pr.clone()); }
                }
                p.updated_at = now_ms();
                self.db.update_project(&p)?;
                Ok(serde_json::to_value(p)?)
            }
            "delete_project_snapshot" => {
                let id = ProjectId::parse(payload.get("project_id").and_then(|v| v.as_str()).unwrap_or(""))
                    .map_err(|_| CoreError::InvalidValue("project_id".into()))?;
                let snap_id = payload.get("snapshot_id").and_then(|v| v.as_str())
                    .ok_or_else(|| CoreError::InvalidValue("snapshot_id".into()))?;
                let mut p = self.db.get_project(id)?.ok_or_else(|| CoreError::NotFound("proje".into()))?;
                if let Some(list) = p.settings.get_mut("saved_snapshots").and_then(|v| v.as_array_mut()) {
                    list.retain(|s| s.get("id").and_then(|x| x.as_str()) != Some(snap_id));
                }
                p.updated_at = now_ms();
                self.db.update_project(&p)?;
                Ok(json!({"ok": true}))
            }
            "rerun_from_stage" => {
                let id = ProjectId::parse(payload.get("project_id").and_then(|v| v.as_str()).unwrap_or(""))
                    .map_err(|_| CoreError::InvalidValue("project_id".into()))?;
                let stage_str = payload.get("stage").and_then(|v| v.as_str()).unwrap_or("translate");
                let stage = Stage::parse(stage_str)
                    .ok_or_else(|| CoreError::InvalidValue("stage".into()))?;
                let count = self.db.reset_tasks_from_stage(id, stage)?;
                self.db.set_project_status(id, ProjectStatus::Processing)?;
                self.update_progress(id)?;
                Ok(json!({"reset": count}))
            }
            "set_speaker_count" => {
                // Kullanıcı konuşmacı sayısını düzelttiğinde ayrıştırmayı yeni sayıyla yeniden planla.
                let id = ProjectId::parse(payload.get("project_id").and_then(|v| v.as_str()).unwrap_or(""))
                    .map_err(|_| CoreError::InvalidValue("project_id".into()))?;
                let count = payload.get("speaker_count").and_then(|v| v.as_i64())
                    .ok_or_else(|| CoreError::InvalidValue("speaker_count".into()))?;
                if !(0..=20).contains(&count) {
                    return Err(CoreError::InvalidValue("Konuşmacı sayısı 0-20 aralığında olmalı.".into()));
                }
                let mut p = self.db.get_project(id)?
                    .ok_or_else(|| CoreError::NotFound("proje".into()))?;
                if !p.settings.is_object() { p.settings = json!({}); }
                if count > 0 {
                    p.settings.as_object_mut().unwrap().insert("speaker_count".into(), json!(count));
                } else {
                    p.settings.as_object_mut().unwrap().remove("speaker_count");
                }
                self.db.update_project(&p)?;
                Ok(json!({"speaker_count": count}))
            }
            "rerun_diarization" => {
                // ASR sonuçlarını koru; kişi ayrımını ve ona bağlı her şeyi yeniden üret.
                let id = ProjectId::parse(payload.get("project_id").and_then(|v| v.as_str()).unwrap_or(""))
                    .map_err(|_| CoreError::InvalidValue("project_id".into()))?;
                if let Some(count) = payload.get("speaker_count").and_then(|v| v.as_i64()) {
                    if !(0..=20).contains(&count) {
                        return Err(CoreError::InvalidValue("Konuşmacı sayısı 0-20 aralığında olmalı.".into()));
                    }
                    let mut p = self.db.get_project(id)?
                        .ok_or_else(|| CoreError::NotFound("proje".into()))?;
                    if !p.settings.is_object() { p.settings = json!({}); }
                    if count > 0 {
                        p.settings.as_object_mut().unwrap().insert("speaker_count".into(), json!(count));
                    } else {
                        p.settings.as_object_mut().unwrap().remove("speaker_count");
                    }
                    self.db.update_project(&p)?;
                }
                let p = self.db.get_project(id)?.ok_or_else(|| CoreError::NotFound("proje".into()))?;
                // Bekleyen diyarizasyon görevlerine güncel konuşmacı sayısını yaz.
                for task in self.db.list_tasks(Some(id))? {
                    if task.stage != Stage::Diarize || matches!(task.state, TaskState::Superseded | TaskState::Cancelled) { continue; }
                    let mut params = task.params.clone();
                    let obj = params.as_object_mut().unwrap();
                    obj.remove("min_speakers");
                    obj.remove("max_speakers");
                    if let Some(count) = p.settings.get("speaker_count").and_then(|v| v.as_i64()) {
                        if count > 0 {
                            obj.insert("min_speakers".into(), json!(count));
                            obj.insert("max_speakers".into(), json!(count));
                        }
                    }
                    let key = dub_pipeline::idempotency_key(task.stage, &task.unit_key, &params, &task.input_artifacts);
                    self.db.update_task_params(task.id, &params, &key)?;
                }
                let reset = self.db.reset_tasks_from_stage(id, Stage::Diarize)?;
                self.db.clear_recognition_data(id)?;
                self.db.set_project_status(id, ProjectStatus::Processing)?;
                self.update_progress(id)?;
                Ok(json!({"reset": reset}))
            }
            "delete_project" => {
                let id = ProjectId::parse(payload.get("project_id").and_then(|v| v.as_str()).unwrap_or(""))
                    .map_err(|_| CoreError::InvalidValue("project_id".into()))?;
                self.db.delete_project(id)?;
                Ok(json!({"ok": true}))
            }
            "retry_failed_tasks" => {
                let id = ProjectId::parse(payload.get("project_id").and_then(|v| v.as_str()).unwrap_or(""))
                    .map_err(|_| CoreError::InvalidValue("project_id".into()))?;
                let retried = self.db.retry_failed_tasks(id)?;
                self.update_progress(id)?;
                Ok(json!({"retried": retried}))
            }
            _ => Err(CoreError::InvalidValue(format!("bilinmeyen komut: {kind}"))),
        }
    }

    fn update_character_command(&self, payload: &Value) -> Result<Value> {
        let id = payload.get("character_id").and_then(|v| v.as_str()).ok_or_else(|| CoreError::InvalidValue("character_id".into()))?;
        let mut ch = self.db.get_character(id)?.ok_or_else(|| CoreError::NotFound("karakter".into()))?;
        if let Some(v) = payload.get("name").and_then(|v| v.as_str()) { ch.name = v.into(); }
        if let Some(v) = payload.get("gender").and_then(|v| v.as_str()) { ch.gender = Some(v.into()); }
        if let Some(v) = payload.get("voice_id").and_then(|v| v.as_str()) { ch.voice_id = Some(v.into()); }
        if let Some(v) = payload.get("sample_path").and_then(|v| v.as_str()) { ch.voice_sample_asset = Some(v.into()); }
        if let Some(v) = payload.get("consent_confirmed").and_then(|v| v.as_bool()) { ch.consent_confirmed = v; }
        ch.updated_at = now_ms();
        self.db.upsert_character(&ch)?;
        self.emit(DomainEvent::CharacterUpdated { project_id: ch.project_id, character_id: id.into() });
        Ok(serde_json::to_value(ch)?)
    }

    pub fn state_json(&self) -> Result<Value> {
        let projects = self.db.list_projects()?;
        let mut project_list = Vec::new();
        for p in &projects {
            let tasks = self.db.list_tasks(Some(p.id)).unwrap_or_default();
            let mut progress = self.db.load_progress(p.id).unwrap_or_else(|_| ProgressSnapshot::empty(p.id, 0));
            if !tasks.is_empty() && progress.stages.iter().all(|s| s.total_units == 0) {
                let _ = self.update_progress(p.id);
                progress = self.db.load_progress(p.id).unwrap_or(progress);
            }
            project_list.push(json!({
                "project": p,
                "progress": progress,
                "media": self.db.list_media(p.id).unwrap_or_default(),
                "characters": self.db.list_characters(p.id).unwrap_or_default(),
                "segments": self.db.list_segments(p.id).unwrap_or_default(),
                "translations": self.db.list_current_translations(p.id).unwrap_or_default(),
                "scenes": self.db.list_scenes(p.id).unwrap_or_default(),
                "speakers": self.db.list_speakers(p.id).unwrap_or_default(),
                "tasks": tasks,
            }));
        }
        let mut telemetry = Vec::new();
        let mut node_models = serde_json::Map::new();
        for n in self.db.list_nodes()? {
            if let Some(t) = self.db.latest_telemetry(&n.id)? { telemetry.push(t); }
            let list: Vec<Value> = self.db.models_for_node(&n.id).unwrap_or_default()
                .into_iter()
                .map(|(model_id, state, local_path)| json!({"model_id": model_id, "state": state, "local_path": local_path}))
                .collect();
            node_models.insert(n.id.to_string(), Value::Array(list));
        }
        let recent_events: Vec<Value> = self.db.fetch_events(0, 50)?
            .into_iter().map(|(lsn, _, typ, payload, ts, origin)| json!({
                "lsn": lsn, "type": typ, "payload": payload, "ts": ts, "origin": origin
            })).collect();
        Ok(json!({
            "node_id": self.node_id.to_string(),
            "role": "coordinator",
            "projects": project_list,
            "nodes": self.db.list_nodes()?,
            "telemetry": telemetry,
            "models": self.db.list_models()?,
            "node_models": Value::Object(node_models),
            "events": recent_events,
            "epoch": self.cluster_epoch()?,
            "lsn": self.db.last_lsn()?,
        }))
    }

    pub fn last_lsn(&self) -> Result<i64> { self.db.last_lsn() }
}

fn event_name(e: &DomainEvent) -> &'static str {
    match e {
        DomainEvent::ProjectCreated { .. } => "project_created",
        DomainEvent::TaskStateChanged { .. } => "task_state_changed",
        DomainEvent::TaskProgress { .. } => "task_progress",
        DomainEvent::SegmentRecognized { .. } => "segment_recognized",
        DomainEvent::TranslationUpdated { .. } => "translation_updated",
        DomainEvent::QcCompleted { .. } => "qc_completed",
        DomainEvent::CharacterUpdated { .. } => "character_updated",
        DomainEvent::NodeChanged { .. } => "node_changed",
        DomainEvent::ModelChanged { .. } => "model_changed",
        DomainEvent::Log { .. } => "log",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dub_adapters::MockExecutor;

    #[test]
    fn saved_project_editing_snapshots_and_custom_models_work() {
        let dir = std::env::temp_dir().join(format!("dub-coord-test-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Arc::new(Database::in_memory().unwrap());
        let models = Arc::new(ModelManager::new(db.clone(), dir.join("models")).unwrap());
        models.seed_catalog().unwrap();
        let coord = Coordinator::new(
            db.clone(),
            NodeId::new(),
            dir.join("work"),
            Arc::new(MockExecutor),
            models,
        )
        .unwrap();

        let p = coord.create_project("İlk Ad", "en", "tr", QcMode::Balanced).unwrap();
        let snap = coord
            .command("save_project_snapshot", &json!({"project_id": p.id.to_string(), "label": "v1"}))
            .unwrap();
        let snap_id = snap["id"].as_str().unwrap().to_string();

        coord
            .command(
                "update_project",
                &json!({
                    "project_id": p.id.to_string(),
                    "title": "Düzenlenmiş Ad",
                    "qc_mode": "strict",
                    "notes": "Belgesel tonu",
                }),
            )
            .unwrap();
        let edited = db.get_project(p.id).unwrap().unwrap();
        assert_eq!(edited.title, "Düzenlenmiş Ad");
        assert_eq!(edited.qc_mode, QcMode::Strict);
        assert_eq!(edited.settings["notes"], "Belgesel tonu");

        coord
            .command(
                "restore_project_snapshot",
                &json!({"project_id": p.id.to_string(), "snapshot_id": snap_id}),
            )
            .unwrap();
        let restored = db.get_project(p.id).unwrap().unwrap();
        assert_eq!(restored.title, "İlk Ad");
        assert_eq!(restored.qc_mode, QcMode::Balanced);

        coord
            .command(
                "add_custom_model",
                &json!({
                    "id": "piper-tr-custom",
                    "name": "Özel Türkçe Ses",
                    "capability": "tts",
                    "turkish_support": "native"
                }),
            )
            .unwrap();
        assert!(db.get_model("piper-tr-custom").unwrap().is_some());
    }

    #[test]
    fn live_task_progress_updates_stage_sub_progress_and_note() {
        let dir = std::env::temp_dir().join(format!("dub-coord-live-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Arc::new(Database::in_memory().unwrap());
        let models = Arc::new(ModelManager::new(db.clone(), dir.join("models")).unwrap());
        let node_id = NodeId::new();
        let coord = Coordinator::new(
            db.clone(),
            node_id,
            dir.join("work"),
            Arc::new(MockExecutor),
            models,
        )
        .unwrap();

        let p = coord.create_project("Canlı İzleme", "en", "tr", QcMode::Balanced).unwrap();
        coord.pipeline.create_media_tasks(p.id, "/tmp/fake.mp4", 600_000).unwrap();
        let mut snap = db.load_progress(p.id).unwrap();
        snap.total_ms = 600_000;
        db.save_progress(&snap).unwrap();

        let probe = db.find_task(p.id, Stage::MediaProbe, "project").unwrap().unwrap();
        db.set_task_result(probe.id, &json!({"ok": true})).unwrap();
        let sep = db.find_task(p.id, Stage::Separate, "project").unwrap().unwrap();
        assert!(coord.claim_for_node(sep.id, &node_id, 1).unwrap());

        coord
            .report_progress(
                sep.id,
                TaskProgress {
                    task_id: sep.id,
                    done_units: 180_000,
                    total_units: 600_000,
                    note: "Demucs (1/4): 03:00 / 10:00".into(),
                },
            )
            .unwrap();

        let live_snap = db.load_progress(p.id).unwrap();
        let sep_stage = live_snap.stages.iter().find(|s| s.stage == Stage::Separate).unwrap();
        assert_eq!(sep_stage.active_units, 1);
        assert_eq!(sep_stage.sub_done, 180_000);
        assert_eq!(sep_stage.sub_total, 600_000);
        assert_eq!(sep_stage.sub_unit, "ms");
        assert_eq!(sep_stage.active_note.as_deref(), Some("Demucs (1/4): 03:00 / 10:00"));
        assert_eq!(live_snap.processed_ms, 180_000);
    }
}
