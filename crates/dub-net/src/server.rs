//! `ClusterService` gRPC sunucusu. Tüm durum değişiklikleri Coordinator üzerinden geçer.

use crate::{parse_node_id, parse_task_id};
use dub_coord::Coordinator;
use dub_core::{
    CapabilitySetting, Node, Result, TaskProgress, Telemetry, now_ms,
};
use dub_proto::dub::{
    ArtifactChunk, ArtifactInfo, ArtifactRequest, ClaimRequest, ClaimResponse, Command,
    CommandRequest, CommandResponse, Event, EventBatch, FetchRequest, Health, Heartbeat,
    ProgressReport, RegisterNodeRequest, RegisterNodeResponse, StateSnapshot, TaskFailure,
    TaskList, TaskMsg, TaskRequest, TaskResult, TelemetryFrame, WatchRequest,
    cluster_service_server::{ClusterService, ClusterServiceServer},
};
use futures::StreamExt;
use sha2::{Digest, Sha256};
use std::{path::{Path, PathBuf}, sync::Arc, time::Duration};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{
    Request, Response, Status, Streaming,
    service::Interceptor,
};
use tracing::{info, warn};

#[derive(Clone)]
pub struct AuthCheck {
    token: String,
}

impl Interceptor for AuthCheck {
    fn call(&mut self, req: Request<()>) -> std::result::Result<Request<()>, Status> {
        if self.token.is_empty() {
            return Ok(req);
        }
        let provided = req.metadata().get("x-dub-token")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if provided == self.token {
            Ok(req)
        } else {
            Err(Status::unauthenticated("geçersiz küme belirteci"))
        }
    }
}

impl AuthCheck {
    pub fn new(token: Option<String>) -> Self {
        Self { token: token.unwrap_or_default() }
    }
}

/// gRPC servisini isteğe bağlı belirteç doğrulayıcısıyla sarar.
pub fn authenticated_service(
    rpc: ClusterRpc,
    token: Option<String>,
) -> tonic::codegen::InterceptedService<ClusterServiceServer<ClusterRpc>, AuthCheck> {
    ClusterServiceServer::with_interceptor(rpc, AuthCheck::new(token))
}

fn invalid(msg: impl std::fmt::Display) -> Status {
    Status::invalid_argument(msg.to_string())
}

fn internal(e: impl std::fmt::Display) -> Status {
    Status::internal(e.to_string())
}

pub struct ClusterRpc {
    pub coord: Arc<Coordinator>,
    pub advertise_addr: String,
    pub artifact_dir: PathBuf,
}

impl ClusterRpc {
    pub fn new(coord: Arc<Coordinator>, advertise_addr: impl Into<String>, artifact_dir: impl AsRef<Path>) -> Result<Self> {
        let artifact_dir = artifact_dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&artifact_dir)?;
        Ok(Self { coord, advertise_addr: advertise_addr.into(), artifact_dir })
    }

    fn event_proto(
        lsn: i64,
        project_id: Option<String>,
        typ: String,
        payload: serde_json::Value,
        ts: i64,
        origin: String,
    ) -> Event {
        Event {
            lsn,
            project_id: project_id.unwrap_or_default(),
            event_type: typ,
            payload_json: serde_json::to_string(&payload).unwrap_or_else(|_| "{}".into()),
            ts_ms: ts,
            origin_node: origin,
        }
    }
}

#[tonic::async_trait]
impl ClusterService for ClusterRpc {
    type HeartbeatStreamStream = ReceiverStream<std::result::Result<Command, Status>>;
    type DownloadArtifactStream = ReceiverStream<std::result::Result<ArtifactChunk, Status>>;
    type StreamEventsStream = ReceiverStream<std::result::Result<Event, Status>>;
    type StreamTelemetryStream = ReceiverStream<std::result::Result<TelemetryFrame, Status>>;

    async fn get_health(
        &self,
        _request: Request<()>,
    ) -> std::result::Result<Response<Health>, Status> {
        Ok(Response::new(Health {
            node_id: self.coord.node_id.to_string(),
            role: "coordinator".into(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            epoch: self.coord.cluster_epoch().map_err(internal)?,
            coordinator_address: self.advertise_addr.clone(),
        }))
    }

    async fn register_node(
        &self,
        request: Request<RegisterNodeRequest>,
    ) -> std::result::Result<Response<RegisterNodeResponse>, Status> {
        let req = request.into_inner();
        let node_id = parse_node_id(&req.node_id).map_err(invalid)?;
        let capabilities: Vec<CapabilitySetting> = req.capabilities.into_iter().map(|c| CapabilitySetting {
            capability: c,
            enabled: true,
            max_concurrent: None,
            priority_offset: 0,
            model_overrides: Default::default(),
            disabled_until: None,
        }).collect();
        let node = Node {
            id: node_id,
            display_name: if req.name.is_empty() { node_id.to_string() } else { req.name },
            role: "worker".into(),
            status: "online".into(),
            address: if req.address.is_empty() { None } else { Some(req.address) },
            last_seen_at: Some(now_ms()),
            capabilities,
            epoch: self.coord.cluster_epoch().map_err(internal)?,
        };
        self.coord.register_node(&node).map_err(internal)?;
        info!("düğüm kaydedildi: {}", node_id);
        Ok(Response::new(RegisterNodeResponse {
            accepted: true,
            reason: String::new(),
            epoch: self.coord.cluster_epoch().map_err(internal)?,
            coordinator_address: self.advertise_addr.clone(),
        }))
    }

    async fn heartbeat_stream(
        &self,
        request: Request<Streaming<Heartbeat>>,
    ) -> std::result::Result<Response<Self::HeartbeatStreamStream>, Status> {
        let mut inbound = request.into_inner();
        let coord = self.coord.clone();
        let (tx, rx) = mpsc::channel::<std::result::Result<Command, Status>>(32);
        let mut events = coord.subscribe();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    msg = inbound.message() => {
                        let hb = match msg {
                            Ok(Some(h)) => h,
                            Ok(None) => break,
                            Err(e) => { warn!("heartbeat okuma hatası: {e}"); break; }
                        };
                        let Ok(node_id) = parse_node_id(&hb.node_id) else { continue };
                        if let Ok(t) = serde_json::from_str::<Telemetry>(&hb.telemetry_json) {
                            if let Err(e) = coord.heartbeat(node_id, &t) {
                                warn!("telemetri kaydı: {e}");
                            }
                        }
                        for (task_id, token) in hb.active_leases {
                            if let Ok(id) = parse_task_id(&task_id) {
                                let _ = coord.renew_lease(id, &node_id, token);
                            }
                        }
                    }
                    event = events.recv() => {
                        match event {
                            Ok(value) => {
                                let kind = value.get("type").and_then(|v| v.as_str()).unwrap_or("event").to_string();
                                let payload = serde_json::to_string(&value).unwrap_or_else(|_| "{}".into());
                                if tx.send(Ok(Command { kind, payload_json: payload })).await.is_err() {
                                    break;
                                }
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                                warn!("heartbeat olay akışı {n} olay atladı");
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }
            }
        });
        Ok(Response::new(ReceiverStream::new(rx)))
    }

    async fn get_tasks(
        &self,
        request: Request<TaskRequest>,
    ) -> std::result::Result<Response<TaskList>, Status> {
        let req = request.into_inner();
        let node_id = parse_node_id(&req.node_id).map_err(invalid)?;
        let limit = if req.limit > 0 { req.limit as i64 } else { 16 };
        let assigned = self.coord.assign_for_node(&node_id, limit).map_err(internal)?;
        let tasks = assigned.into_iter().filter_map(|v| {
            let id = v.get("id")?.as_str()?.to_string();
            let params = v.get("params").cloned().unwrap_or(serde_json::Value::Null);
            Some(TaskMsg {
                id,
                project_id: v.get("project_id")?.as_str()?.to_string(),
                stage: v.get("stage")?.as_str()?.to_string(),
                unit_key: v.get("unit_key")?.as_str()?.to_string(),
                params_json: serde_json::to_string(&params).ok()?,
                input_artifacts: v.get("input_artifacts")
                    .and_then(|x| serde_json::from_value::<Vec<String>>(x.clone()).ok())
                    .unwrap_or_default(),
                priority: v.get("priority").and_then(|x| x.as_i64()).unwrap_or(0),
                attempt: v.get("attempt").and_then(|x| x.as_i64()).unwrap_or(0),
                min_vram_mb: v.get("min_vram_mb").and_then(|x| x.as_i64()).unwrap_or(0),
                min_ram_mb: v.get("min_ram_mb").and_then(|x| x.as_i64()).unwrap_or(0),
            })
        }).collect();
        Ok(Response::new(TaskList { tasks }))
    }

    async fn claim_task(
        &self,
        request: Request<ClaimRequest>,
    ) -> std::result::Result<Response<ClaimResponse>, Status> {
        let req = request.into_inner();
        let task_id = parse_task_id(&req.task_id).map_err(invalid)?;
        let node_id = parse_node_id(&req.node_id).map_err(invalid)?;
        let granted = self.coord.claim_for_node(task_id, &node_id, req.fencing_token).map_err(internal)?;
        Ok(Response::new(ClaimResponse {
            granted,
            reason: if granted { String::new() } else { "görev zaten kiralandı veya uygun değil".into() },
        }))
    }

    async fn report_progress(
        &self,
        request: Request<ProgressReport>,
    ) -> std::result::Result<Response<()>, Status> {
        let req = request.into_inner();
        let task_id = parse_task_id(&req.task_id).map_err(invalid)?;
        let node_id = parse_node_id(&req.node_id).map_err(invalid)?;
        let p = TaskProgress {
            task_id,
            done_units: req.done_units,
            total_units: req.total_units,
            note: req.note,
        };
        let renewed = self.coord.renew_lease(task_id, &node_id, req.fencing_token).map_err(internal)?;
        if !renewed {
            return Err(Status::failed_precondition("kira yenilenemedi"));
        }
        self.coord.report_progress(task_id, p).map_err(internal)?;
        Ok(Response::new(()))
    }

    async fn complete_task(
        &self,
        request: Request<TaskResult>,
    ) -> std::result::Result<Response<()>, Status> {
        let req = request.into_inner();
        let task_id = parse_task_id(&req.task_id).map_err(invalid)?;
        let node_id = parse_node_id(&req.node_id).map_err(invalid)?;
        let result: serde_json::Value = serde_json::from_str(&req.result_json).map_err(|e| invalid(&e.to_string()))?;
        self.coord.complete_task(task_id, &node_id, req.fencing_token, result).await.map_err(internal)?;
        Ok(Response::new(()))
    }

    async fn fail_task(
        &self,
        request: Request<TaskFailure>,
    ) -> std::result::Result<Response<()>, Status> {
        let req = request.into_inner();
        let task_id = parse_task_id(&req.task_id).map_err(invalid)?;
        let node_id = parse_node_id(&req.node_id).map_err(invalid)?;
        self.coord.fail_task(task_id, &node_id, req.fencing_token, &req.error, req.permanent).map_err(internal)?;
        Ok(Response::new(()))
    }

    async fn upload_artifact(
        &self,
        request: Request<Streaming<ArtifactChunk>>,
    ) -> std::result::Result<Response<ArtifactInfo>, Status> {
        let mut stream = request.into_inner();
        let first = stream.next().await.ok_or_else(|| invalid("boş artefakt"))?.map_err(|e| internal(e))?;
        let sha = first.sha256;
        if sha.is_empty() || sha.len() != 64 {
            return Err(invalid("geçersiz sha256"));
        }
        let kind = if first.kind.is_empty() { "artifact".into() } else { first.kind };
        let total = first.total_size;
        let tmp = self.artifact_dir.join(format!("{sha}.part"));
        let final_path = self.artifact_dir.join(format!("{sha}.bin"));
        let mut file = tokio::fs::File::create(&tmp).await.map_err(internal)?;
        let mut hasher = Sha256::new();
        use tokio::io::AsyncWriteExt;
        let mut written = 0_u64;
        let mut chunks = vec![first.data];
        while let Some(chunk) = stream.next().await {
            chunks.push(chunk.map_err(|e| internal(e))?.data);
        }
        for data in chunks {
            file.write_all(&data).await.map_err(internal)?;
            hasher.update(&data);
            written += data.len() as u64;
        }
        file.flush().await.map_err(internal)?;
        drop(file);
        if total > 0 && written != total {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(invalid("artefakt boyutu uyuşmadı"));
        }
        let digest = hex::encode(hasher.finalize());
        if digest != sha {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(invalid("artefakt checksum uyuşmadı"));
        }
        tokio::fs::rename(&tmp, &final_path).await.map_err(internal)?;
        self.coord.db.register_artifact(&sha, &kind, written, None, &final_path.to_string_lossy()).map_err(internal)?;
        Ok(Response::new(ArtifactInfo {
            sha256: sha,
            kind,
            size_bytes: written,
            path: final_path.to_string_lossy().to_string(),
        }))
    }

    async fn download_artifact(
        &self,
        request: Request<ArtifactRequest>,
    ) -> std::result::Result<Response<Self::DownloadArtifactStream>, Status> {
        let req = request.into_inner();
        let artifact = self.coord.db.get_artifact(&req.sha256).map_err(internal)?
            .ok_or_else(|| Status::not_found("artefakt bulunamadı"))?;
        let path = PathBuf::from(&artifact.path);
        let offset = req.offset as usize;
        let data = tokio::fs::read(&path).await.map_err(internal)?;
        if offset >= data.len() {
            return Err(Status::out_of_range("offset dosya sınırında"));
        }
        let chunk = ArtifactChunk {
            sha256: artifact.sha256,
            offset: req.offset,
            data: data[offset..].to_vec(),
            total_size: artifact.size_bytes,
            kind: artifact.kind,
        };
        let (tx, rx) = mpsc::channel(2);
        let _ = tx.send(Ok(chunk)).await;
        drop(tx);
        Ok(Response::new(ReceiverStream::new(rx)))
    }

    async fn stream_events(
        &self,
        request: Request<WatchRequest>,
    ) -> std::result::Result<Response<Self::StreamEventsStream>, Status> {
        let req = request.into_inner();
        let coord = self.coord.clone();
        let project_filter = if req.project_id.is_empty() { None } else { Some(req.project_id) };
        let (tx, rx) = mpsc::channel::<std::result::Result<Event, Status>>(64);
        tokio::spawn(async move {
            let mut after = req.after_lsn;
            let mut tick = tokio::time::interval(Duration::from_millis(500));
            loop {
                tick.tick().await;
                let batch = match coord.db.fetch_events(after, 100) {
                    Ok(v) => v,
                    Err(e) => { warn!("olay okuma: {e}"); continue; }
                };
                for (lsn, pid, typ, payload, ts, origin) in batch {
                    after = after.max(lsn);
                    if let Some(filter) = &project_filter {
                        if pid.as_deref() != Some(filter.as_str()) { continue; }
                    }
                    let ev = Self::event_proto(lsn, pid, typ.clone(), payload, ts, origin);
                    if tx.send(Ok(ev)).await.is_err() { return; }
                }
            }
        });
        Ok(Response::new(ReceiverStream::new(rx)))
    }

    async fn stream_telemetry(
        &self,
        _request: Request<WatchRequest>,
    ) -> std::result::Result<Response<Self::StreamTelemetryStream>, Status> {
        let coord = self.coord.clone();
        let (tx, rx) = mpsc::channel::<std::result::Result<TelemetryFrame, Status>>(32);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            loop {
                tick.tick().await;
                let Ok(nodes) = coord.db.list_nodes() else { continue };
                for node in nodes {
                    if let Ok(Some(t)) = coord.db.latest_telemetry(&node.id) {
                        let frame = TelemetryFrame {
                            node_id: t.node_id.to_string(),
                            telemetry_json: serde_json::to_string(&t).unwrap_or_else(|_| "{}".into()),
                            ts_ms: t.ts,
                        };
                        if tx.send(Ok(frame)).await.is_err() { return; }
                    }
                }
            }
        });
        Ok(Response::new(ReceiverStream::new(rx)))
    }

    async fn get_state(
        &self,
        _request: Request<()>,
    ) -> std::result::Result<Response<StateSnapshot>, Status> {
        let state = self.coord.state_json().map_err(internal)?;
        Ok(Response::new(StateSnapshot {
            state_json: serde_json::to_string(&state).map_err(internal)?,
            epoch: self.coord.cluster_epoch().map_err(internal)?,
            coordinator_address: self.advertise_addr.clone(),
        }))
    }

    async fn send_command(
        &self,
        request: Request<CommandRequest>,
    ) -> std::result::Result<Response<CommandResponse>, Status> {
        let req = request.into_inner();
        let payload: serde_json::Value = serde_json::from_str(&req.payload_json).unwrap_or(serde_json::Value::Null);
        match self.coord.command(&req.kind, &payload) {
            Ok(result) => Ok(Response::new(CommandResponse {
                ok: true,
                result_json: serde_json::to_string(&result).map_err(internal)?,
                error: String::new(),
            })),
            Err(e) => Ok(Response::new(CommandResponse {
                ok: false,
                result_json: "{}".into(),
                error: e.to_string(),
            })),
        }
    }

    async fn push_event(
        &self,
        request: Request<Event>,
    ) -> std::result::Result<Response<()>, Status> {
        let e = request.into_inner();
        let payload: serde_json::Value = serde_json::from_str(&e.payload_json).unwrap_or(serde_json::Value::Null);
        let pid = if e.project_id.is_empty() { None } else { Some(e.project_id.as_str()) };
        self.coord.db.apply_replicated_event(e.lsn, pid, &e.event_type, &payload, e.ts_ms, &e.origin_node).map_err(internal)?;
        Ok(Response::new(()))
    }

    async fn fetch_events(
        &self,
        request: Request<FetchRequest>,
    ) -> std::result::Result<Response<EventBatch>, Status> {
        let req = request.into_inner();
        let rows = self.coord.db.fetch_events(req.after_lsn, req.limit as i64).map_err(internal)?;
        let events = rows.into_iter().map(|(lsn, pid, typ, payload, ts, origin)| {
            Self::event_proto(lsn, pid, typ, payload, ts, origin)
        }).collect();
        Ok(Response::new(EventBatch { events }))
    }
}
