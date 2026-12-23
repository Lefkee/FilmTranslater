//! `dubd`: Yerel ağda koordinatör veya çalışan rolünde çalışan ana daemon servisi.

use async_trait::async_trait;
use dub_adapters::{AdapterExecutor, JobExecutor, SidecarManager};
use dub_coord::Coordinator;
use dub_core::{CoreError, Node, NodeId, Result, Stage, TaskId, TaskProgress, Telemetry, now_ms};
use dub_hw::{HardwareProbe, SystemProbe};
use dub_models::ModelManager;
use dub_net::{
    ArtifactRef, ClusterRpc, CoordinatorApi, Discovery, GrpcCoordinator, authenticated_service,
};
use dub_store::Database;
use dub_worker::{CompositeExecutor, LocalExecutor, Worker};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio::sync::watch;
use tonic::transport::Server;
use tracing::{info, warn};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DaemonRole {
    Coordinator,
    Worker,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DaemonConfig {
    pub node_id: NodeId,
    pub name: String,
    pub role: DaemonRole,
    pub data_dir: PathBuf,
    pub sidecars_dir: PathBuf,
    pub bind_addr: String,
    pub advertise_addr: String,
    pub coordinator_addr: Option<String>,
    pub cluster_token: Option<String>,
    pub max_concurrent: usize,
    pub enable_mdns: bool,
}

impl DaemonConfig {
    pub fn single_node(data_dir: impl AsRef<Path>, sidecars_dir: impl AsRef<Path>) -> Self {
        let data_dir = data_dir.as_ref().to_path_buf();
        let node_id = load_or_create_node_id(&data_dir);
        let name = std::env::var("HOSTNAME").unwrap_or_else(|_| "Local Dub Node".into());
        Self {
            node_id,
            name,
            role: DaemonRole::Coordinator,
            data_dir,
            sidecars_dir: sidecars_dir.as_ref().to_path_buf(),
            bind_addr: "0.0.0.0:50051".into(),
            advertise_addr: "127.0.0.1:50051".into(),
            coordinator_addr: None,
            cluster_token: None,
            max_concurrent: 4,
            enable_mdns: true,
        }
    }
}

pub fn load_or_create_node_id(data_dir: &Path) -> NodeId {
    let _ = std::fs::create_dir_all(data_dir);
    let path = data_dir.join("node_id");
    if let Ok(raw) = std::fs::read_to_string(&path) {
        if let Ok(id) = NodeId::parse(raw.trim()) {
            return id;
        }
    }
    let id = NodeId::new();
    let _ = std::fs::write(&path, id.to_string());
    id
}

pub fn load_or_create_token(data_dir: &Path) -> String {
    let _ = std::fs::create_dir_all(data_dir);
    let path = data_dir.join("cluster.token");
    if let Ok(raw) = std::fs::read_to_string(&path) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    let token = uuid::Uuid::new_v4().simple().to_string();
    let _ = std::fs::write(&path, &token);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    token
}

/// Tek kullanımlık, kısa ömürlü (5 dk) 6 haneli eşleştirme kodu yöneticisi.
#[derive(Clone, Debug)]
pub struct PairingCode {
    pub code: String,
    pub expires_at: i64,
    pub used: bool,
    pub attempts: u32,
}

#[derive(Default)]
pub struct PairingManager {
    current: Mutex<Option<PairingCode>>,
}

impl PairingManager {
    pub fn issue(&self, ttl_ms: i64) -> PairingCode {
        let raw = uuid::Uuid::now_v7().as_u128();
        let num = (raw % 1_000_000) as u32;
        let entry = PairingCode {
            code: format!("{num:06}"),
            expires_at: now_ms() + ttl_ms.max(1_000),
            used: false,
            attempts: 0,
        };
        *self.current.lock().unwrap() = Some(entry.clone());
        entry
    }

    pub fn verify(&self, candidate: &str) -> Result<()> {
        let mut guard = self.current.lock().unwrap();
        let entry = guard
            .as_mut()
            .ok_or_else(|| CoreError::Conflict("aktif eşleştirme kodu yok".into()))?;
        if entry.used {
            return Err(CoreError::Conflict(
                "eşleştirme kodu zaten kullanıldı".into(),
            ));
        }
        if now_ms() > entry.expires_at {
            return Err(CoreError::Conflict(
                "eşleştirme kodunun süresi doldu".into(),
            ));
        }
        entry.attempts += 1;
        if entry.attempts > 5 {
            entry.used = true;
            return Err(CoreError::Conflict("çok fazla hatalı deneme".into()));
        }
        if entry.code == candidate.trim() {
            entry.used = true;
            Ok(())
        } else {
            Err(CoreError::InvalidValue("geçersiz eşleştirme kodu".into()))
        }
    }

    pub fn active(&self) -> Option<PairingCode> {
        let guard = self.current.lock().unwrap();
        guard
            .as_ref()
            .filter(|c| !c.used && c.expires_at > now_ms())
            .cloned()
    }
}

/// Tek bilgisayar modunda yerel worker'ın koordinatörle aynı trait üzerinden konuşması.
pub struct LocalCoordinatorApi {
    pub node_id: NodeId,
    pub coord: Arc<Coordinator>,
    pub artifact_dir: PathBuf,
}

#[async_trait]
impl CoordinatorApi for LocalCoordinatorApi {
    async fn register_node(&self, node: &Node) -> Result<Value> {
        self.coord.register_node(node)?;
        Ok(json!({
            "accepted": true,
            "epoch": self.coord.cluster_epoch()?,
        }))
    }

    async fn heartbeat(
        &self,
        telemetry: &Telemetry,
        active_leases: &[(TaskId, i64)],
    ) -> Result<Vec<Value>> {
        self.coord.heartbeat(self.node_id, telemetry)?;
        for (task_id, token) in active_leases {
            let _ = self.coord.renew_lease(*task_id, &self.node_id, *token);
        }
        Ok(vec![])
    }

    async fn get_tasks(&self, limit: i64) -> Result<Vec<Value>> {
        self.coord.assign_for_node(&self.node_id, limit)
    }

    async fn claim_task(&self, task_id: TaskId, fencing_token: i64) -> Result<bool> {
        self.coord
            .claim_for_node(task_id, &self.node_id, fencing_token)
    }

    async fn report_progress(
        &self,
        task_id: TaskId,
        _fencing_token: i64,
        progress: &TaskProgress,
    ) -> Result<()> {
        self.coord.report_progress(task_id, progress.clone())
    }

    async fn complete_task(
        &self,
        task_id: TaskId,
        fencing_token: i64,
        result: &Value,
        _artifacts: &[ArtifactRef],
    ) -> Result<()> {
        self.coord
            .complete_task(task_id, &self.node_id, fencing_token, result.clone())
            .await
    }

    async fn fail_task(
        &self,
        task_id: TaskId,
        fencing_token: i64,
        error: &str,
        permanent: bool,
    ) -> Result<()> {
        self.coord
            .fail_task(task_id, &self.node_id, fencing_token, error, permanent)
    }

    async fn upload_artifact(&self, path: &Path, sha256: &str, kind: &str) -> Result<ArtifactRef> {
        let prefix = sha256.get(..2).unwrap_or("00");
        let dir = self.artifact_dir.join(prefix);
        std::fs::create_dir_all(&dir)?;
        let dest = dir.join(sha256);
        if path != dest && !dest.exists() {
            std::fs::copy(path, &dest)?;
        }
        let size_bytes = std::fs::metadata(&dest)?.len();
        self.coord
            .db
            .register_artifact(sha256, kind, size_bytes, None, &dest.to_string_lossy())?;
        Ok(ArtifactRef {
            sha256: sha256.to_string(),
            kind: kind.to_string(),
            size_bytes,
            path: dest.to_string_lossy().to_string(),
        })
    }
}

pub struct CoordinatorHandle {
    pub coord: Arc<Coordinator>,
    pub models: Arc<ModelManager>,
    pub pairing: Arc<PairingManager>,
    pub sidecars: Arc<SidecarManager>,
    pub data_dir: PathBuf,
    pub sidecars_dir: PathBuf,
    pub cluster_token: String,
    pub grpc_addr: SocketAddr,
    pub probe: Arc<dyn HardwareProbe>,
    _discovery: Option<Discovery>,
    shutdown: watch::Sender<bool>,
}

impl CoordinatorHandle {
    pub fn shutdown(&self) {
        let _ = self.shutdown.send(true);
    }

    pub fn issue_pairing_code(&self) -> PairingCode {
        self.pairing.issue(300_000)
    }

    pub fn verify_pairing(&self, code: &str) -> Result<String> {
        self.pairing.verify(code)?;
        Ok(self.cluster_token.clone())
    }
}

/// Uygulama açılmadan veritabanını onarmak için kullanılır (worker/sidecar başlatmaz).
pub fn repair_coordinator_data(data_dir: &Path) -> Result<Vec<dub_core::ProjectId>> {
    let db_path = data_dir.join("dubstudio.db");
    let db = Database::open(&db_path)?;
    let _ = db.recover_erroneous_done_tasks()?;
    repair_needs_recognition(&db)
}

/// Eski sürümlerde konuşmacı atanmadan kalmış projeleri yeni tanıma hattıyla yeniden üretir.
fn repair_needs_recognition(db: &Database) -> Result<Vec<dub_core::ProjectId>> {
    let projects = db.projects_needing_recognition_repair()?;
    for project_id in &projects {
        let tasks = db.list_tasks(Some(*project_id)).unwrap_or_default();
        if !tasks.iter().any(|t| t.stage == Stage::Asr && t.state == dub_core::TaskState::Done) {
            continue;
        }
        // ASR + diarization yeniden çalışsın; eski aşağı akış görevleri ve tanıma verileri silinsin.
        let _ = db.delete_tasks_from_stage(*project_id, Stage::Context)?;
        let _ = db.reset_tasks_from_stage(*project_id, Stage::Asr)?;
        db.clear_recognition_data(*project_id)?;
        info!("{project_id}: bozuk tanıma verisi temizlendi, ASR/diarizasyon yeniden planlandı");
    }
    Ok(projects)
}

pub fn build_executor(sidecars_dir: &Path, runtime_dir: &Path) -> Arc<dyn JobExecutor> {
    let sidecars = Arc::new(SidecarManager::new(sidecars_dir, runtime_dir));
    build_executor_with_sidecars(sidecars)
}

pub fn build_executor_with_sidecars(sidecars: Arc<SidecarManager>) -> Arc<dyn JobExecutor> {
    Arc::new(CompositeExecutor {
        local: Arc::new(LocalExecutor),
        remote: Arc::new(AdapterExecutor::new(sidecars)),
    })
}

pub async fn start_coordinator(cfg: DaemonConfig) -> Result<CoordinatorHandle> {
    std::fs::create_dir_all(&cfg.data_dir)?;
    let db_path = cfg.data_dir.join("dubstudio.db");
    let work_dir = cfg.data_dir.join("work");
    let models_dir = cfg.data_dir.join("models");
    let artifact_dir = cfg.data_dir.join("artifacts");
    let runtime_dir = cfg.data_dir.join("runtime");
    std::fs::create_dir_all(&artifact_dir)?;

    let db = Arc::new(Database::open(&db_path)?);
    let models = Arc::new(ModelManager::new(db.clone(), &models_dir)?);
    let _ = models.seed_catalog();
    models.reconcile_node_models(&cfg.node_id)?;
    let _ = models.attach_builtin(&cfg.node_id);

    let sidecars = Arc::new(SidecarManager::new(&cfg.sidecars_dir, &runtime_dir));
    let executor = build_executor_with_sidecars(sidecars.clone());
    let coord = Arc::new(Coordinator::new(
        db.clone(),
        cfg.node_id,
        &work_dir,
        executor.clone(),
        models.clone(),
    )?);

    // Açılışta süresi dolmuş kiraları ve yarım/hatalı görev durumlarını kurtar.
    if let Ok(affected) = db.recover_erroneous_done_tasks() {
        for pid in affected {
            let _ = coord.update_progress(pid);
        }
    }
    if let Ok(affected) = repair_needs_recognition(&db) {
        for pid in affected {
            let _ = coord.update_progress(pid);
        }
    }
    if let Ok(expired) = coord.tick() {
        if expired > 0 {
            info!("başlangıç kurtarması: {expired} yarım kalmış görev yeniden planlandı");
        }
    }

    let cluster_token = cfg
        .cluster_token
        .clone()
        .unwrap_or_else(|| load_or_create_token(&cfg.data_dir));
    let addr: SocketAddr = cfg
        .bind_addr
        .parse()
        .map_err(|e| CoreError::InvalidValue(format!("bind_addr: {e}")))?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let grpc_addr = listener.local_addr()?;
    let advertise = if cfg.advertise_addr.ends_with(":0") {
        format!(
            "{}:{}",
            cfg.advertise_addr.trim_end_matches(":0"),
            grpc_addr.port()
        )
    } else {
        cfg.advertise_addr.clone()
    };

    let rpc = ClusterRpc::new(coord.clone(), &advertise, &artifact_dir)?;
    let service = authenticated_service(rpc, Some(cluster_token.clone()));

    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let incoming = tokio_stream::wrappers::TcpListenerStream::new(listener);
    tokio::spawn(async move {
        let serve = Server::builder()
            .add_service(service)
            .serve_with_incoming_shutdown(incoming, async move {
                let _ = shutdown_rx.changed().await;
            });
        if let Err(e) = serve.await {
            warn!("gRPC sunucu hatası: {e}");
        }
    });

    let discovery = if cfg.enable_mdns {
        match Discovery::publish(
            cfg.node_id,
            "coordinator",
            &cfg.name,
            grpc_addr.port(),
            &cluster_token[..cluster_token.len().min(12)],
        ) {
            Ok(d) => Some(d),
            Err(e) => {
                warn!("mDNS yayınlanamadı (yerel çalışma devam ediyor): {e}");
                None
            }
        }
    } else {
        None
    };

    // Koordinatörün kendi yerel çalışan ajanı (aynı CoordinatorApi trait'i üzerinden).
    let probe: Arc<dyn HardwareProbe> = Arc::new(SystemProbe::new());
    let local_api = Arc::new(LocalCoordinatorApi {
        node_id: cfg.node_id,
        coord: coord.clone(),
        artifact_dir,
    });
    let mut worker = Worker::new(
        cfg.node_id,
        cfg.name.clone(),
        local_api,
        executor,
        probe.clone(),
        &work_dir,
        // The ASR model and diarization stack share a 6 GB laptop GPU here.
        // Run one local inference task at a time to avoid loading duplicate
        // model copies and exhausting system or video memory.
        1,
    )?;
    worker.set_address(Some(advertise));
    let worker_shutdown = shutdown_tx.subscribe();
    tokio::spawn(async move {
        if let Err(e) = worker.run(worker_shutdown).await {
            warn!("yerel çalışan durdu: {e}");
        }
    });

    // Keep a small set of Turkish Piper voices ready so recognition can map
    // each detected speaker to a distinct voice without a setup dialog.
    let voice_models = [
        "piper-tr-dfki-medium",
        "piper-tr-fahrettin-medium",
        "piper-tr-fettah-medium",
    ];
    let voice_db = db.clone();
    let voice_manager = models.clone();
    let voice_node = cfg.node_id;
    tokio::spawn(async move {
        for model_id in voice_models {
            let Ok(Some(model)) = voice_db.get_model(model_id) else {
                warn!("varsayılan ses modeli katalogda yok: {model_id}");
                continue;
            };
            if let Err(error) = voice_manager.download(&model, &voice_node, |_, _| {}).await {
                warn!("varsayılan Türkçe ses indirilemedi ({model_id}): {error}");
            }
        }
    });

    info!("dubd koordinatör hazır: {} ({grpc_addr})", cfg.node_id);
    Ok(CoordinatorHandle {
        coord,
        models,
        pairing: Arc::new(PairingManager::default()),
        sidecars,
        data_dir: cfg.data_dir,
        sidecars_dir: cfg.sidecars_dir,
        cluster_token,
        grpc_addr,
        probe,
        _discovery: discovery,
        shutdown: shutdown_tx,
    })
}

pub async fn start_worker(cfg: DaemonConfig, shutdown: watch::Receiver<bool>) -> Result<()> {
    let coord_addr = cfg
        .coordinator_addr
        .as_deref()
        .ok_or_else(|| CoreError::InvalidValue("coordinator_addr gerekli".into()))?;
    std::fs::create_dir_all(&cfg.data_dir)?;
    let work_dir = cfg.data_dir.join("work");
    let runtime_dir = cfg.data_dir.join("runtime");

    let api = Arc::new(
        GrpcCoordinator::connect(coord_addr, cfg.node_id, cfg.cluster_token.clone()).await?,
    );
    let executor = build_executor(&cfg.sidecars_dir, &runtime_dir);
    let probe: Arc<dyn HardwareProbe> = Arc::new(SystemProbe::new());
    let mut worker = Worker::new(
        cfg.node_id,
        cfg.name.clone(),
        api,
        executor,
        probe,
        &work_dir,
        cfg.max_concurrent,
    )?;
    worker.set_address(Some(cfg.advertise_addr));
    worker.run(shutdown).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use dub_core::QcMode;

    #[test]
    fn pairing_code_is_single_use_and_rate_limited() {
        let pm = PairingManager::default();
        let code = pm.issue(60_000);
        assert_eq!(code.code.len(), 6);
        assert!(pm.verify("000000").is_err() || code.code == "000000");
        let fresh = pm.issue(60_000);
        assert!(pm.verify(&fresh.code).is_ok());
        assert!(pm.verify(&fresh.code).is_err());
    }

    #[tokio::test]
    async fn single_node_coordinator_starts_and_recovers() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg =
            DaemonConfig::single_node(dir.path().join("data"), dir.path().join("sidecars"));
        cfg.bind_addr = "127.0.0.1:0".into();
        cfg.advertise_addr = "127.0.0.1:0".into();
        cfg.enable_mdns = false;

        let handle = start_coordinator(cfg).await.unwrap();
        let p = handle
            .coord
            .create_project("Test Film", "en", "tr", QcMode::Balanced)
            .unwrap();
        assert_eq!(p.title, "Test Film");

        let pair = handle.issue_pairing_code();
        let token = handle.verify_pairing(&pair.code).unwrap();
        assert_eq!(token, handle.cluster_token);

        let state = handle.coord.state_json().unwrap();
        assert_eq!(state["epoch"].as_i64().unwrap(), 1);
        assert_eq!(state["projects"].as_array().unwrap().len(), 1);

        handle.shutdown();
    }
}
