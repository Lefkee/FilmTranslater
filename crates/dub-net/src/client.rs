use crate::{ArtifactRef, CoordinatorApi, status_error};
use async_trait::async_trait;
use dub_core::{CoreError, Node, NodeId, Result, TaskId, TaskProgress, Telemetry, now_ms};
use dub_proto::dub::{
    ArtifactChunk, ArtifactInfo, ClaimRequest, Command, FetchRequest, Heartbeat,
    ProgressReport, RegisterNodeRequest, TaskRequest, TaskResult, TaskFailure,
    cluster_service_client::ClusterServiceClient,
};
use serde_json::{Value, json};
use std::path::Path;
use tokio::sync::{Mutex, mpsc};
use tokio_stream::wrappers::ReceiverStream;
use tonic::{
    Request,
    codegen::InterceptedService,
    metadata::MetadataValue,
    service::Interceptor,
    transport::{Channel, Endpoint},
};
use tracing::warn;

#[derive(Clone)]
pub struct Auth {
    token: String,
}

impl Interceptor for Auth {
    fn call(&mut self, mut req: Request<()>) -> std::result::Result<Request<()>, tonic::Status> {
        let value = MetadataValue::try_from(self.token.as_str())
            .map_err(|e| tonic::Status::unauthenticated(e.to_string()))?;
        req.metadata_mut().insert("x-dub-token", value);
        Ok(req)
    }
}

type Client = ClusterServiceClient<InterceptedService<Channel, Auth>>;

struct HeartbeatChannel {
    tx: mpsc::Sender<Heartbeat>,
    commands: mpsc::UnboundedReceiver<Command>,
}

pub struct GrpcCoordinator {
    pub node_id: NodeId,
    client: Client,
    heartbeats: Mutex<Option<HeartbeatChannel>>,
}

impl GrpcCoordinator {
    pub async fn connect(addr: &str, node_id: NodeId, token: Option<String>) -> Result<Self> {
        let uri = if addr.contains("://") {
            addr.to_string()
        } else {
            format!("http://{addr}")
        };
        let endpoint = Endpoint::from_shared(uri).map_err(|e| CoreError::InvalidValue(e.to_string()))?;
        let channel = endpoint.connect().await.map_err(|e| CoreError::Engine(format!("grpc bağlantısı: {e}")))?;
        let client = ClusterServiceClient::with_interceptor(channel, Auth {
            token: token.unwrap_or_default(),
        });
        Ok(Self {
            node_id,
            client,
            heartbeats: Mutex::new(None),
        })
    }

    pub fn client(&self) -> Client {
        self.client.clone()
    }

    pub async fn fetch_events(&self, after_lsn: i64, limit: i32) -> Result<Vec<Value>> {
        let out = self.client.clone()
            .fetch_events(FetchRequest { after_lsn, limit })
            .await
            .map_err(status_error)?
            .into_inner();
        let mut events = Vec::new();
        for e in out.events {
            let payload = serde_json::from_str(&e.payload_json).unwrap_or(json!({}));
            events.push(json!({
                "lsn": e.lsn, "project_id": e.project_id, "type": e.event_type,
                "payload": payload, "ts": e.ts_ms, "origin": e.origin_node,
            }));
        }
        Ok(events)
    }
}

#[async_trait]
impl CoordinatorApi for GrpcCoordinator {
    async fn register_node(&self, node: &Node) -> Result<Value> {
        let caps: Vec<String> = node.capabilities.iter().map(|c| c.capability.clone()).collect();
        let req = RegisterNodeRequest {
            node_id: node.id.to_string(),
            name: node.display_name.clone(),
            capabilities: caps,
            address: node.address.clone().unwrap_or_default(),
        };
        let out = self.client.clone().register_node(req).await.map_err(status_error)?.into_inner();
        Ok(json!({
            "accepted": out.accepted, "reason": out.reason,
            "epoch": out.epoch, "coordinator_address": out.coordinator_address,
        }))
    }

    async fn heartbeat(
        &self,
        telemetry: &Telemetry,
        active_leases: &[(TaskId, i64)],
    ) -> Result<Vec<Value>> {
        let mut guard = self.heartbeats.lock().await;
        if guard.is_none() {
            let (tx, rx) = mpsc::channel::<Heartbeat>(32);
            let mut client = self.client.clone();
            let stream = ReceiverStream::new(rx);
            let mut responses = client.heartbeat_stream(stream).await.map_err(status_error)?.into_inner();
            let (cmd_tx, cmd_rx) = mpsc::unbounded_channel::<Command>();
            tokio::spawn(async move {
                loop {
                    match responses.message().await {
                        Ok(Some(cmd)) => {
                            if cmd_tx.send(cmd).is_err() {
                                break;
                            }
                        }
                        Ok(None) => break,
                        Err(e) => {
                            warn!("heartbeat komut akışı kapandı: {e}");
                            break;
                        }
                    }
                }
            });
            *guard = Some(HeartbeatChannel { tx, commands: cmd_rx });
        }
        let ch = guard.as_mut().expect("heartbeat kanalı");
        let hb = Heartbeat {
            node_id: self.node_id.to_string(),
            telemetry_json: serde_json::to_string(telemetry)?,
            active_task_ids: active_leases.iter().map(|(id, _)| id.to_string()).collect(),
            ts_ms: now_ms(),
            epoch: 0,
            active_leases: active_leases.iter().map(|(id, t)| (id.to_string(), *t)).collect(),
        };
        ch.tx.send(hb).await.map_err(|_| CoreError::Engine("heartbeat kanalı kapandı".into()))?;
        let mut commands = Vec::new();
        while let Ok(cmd) = ch.commands.try_recv() {
            let payload = serde_json::from_str(&cmd.payload_json).unwrap_or(json!({}));
            commands.push(json!({"kind": cmd.kind, "payload": payload}));
        }
        Ok(commands)
    }

    async fn get_tasks(&self, limit: i64) -> Result<Vec<Value>> {
        let req = TaskRequest {
            node_id: self.node_id.to_string(),
            capabilities: vec![],
            limit: limit as i32,
        };
        let list = self.client.clone().get_tasks(req).await.map_err(status_error)?.into_inner();
        let mut out = Vec::new();
        for t in list.tasks.into_iter().take(limit.max(0) as usize) {
            out.push(json!({
                "id": t.id, "project_id": t.project_id, "stage": t.stage,
                "unit_key": t.unit_key, "params": serde_json::from_str::<Value>(&t.params_json)?,
                "input_artifacts": t.input_artifacts, "priority": t.priority,
                "attempt": t.attempt, "min_vram_mb": t.min_vram_mb, "min_ram_mb": t.min_ram_mb,
            }));
        }
        Ok(out)
    }

    async fn claim_task(&self, task_id: TaskId, fencing_token: i64) -> Result<bool> {
        let req = ClaimRequest {
            task_id: task_id.to_string(),
            node_id: self.node_id.to_string(),
            fencing_token,
        };
        let out = self.client.clone().claim_task(req).await.map_err(status_error)?.into_inner();
        if out.granted {
            Ok(true)
        } else {
            warn!("kira reddedildi: {} ({})", task_id, out.reason);
            Ok(false)
        }
    }

    async fn report_progress(
        &self,
        task_id: TaskId,
        fencing_token: i64,
        p: &TaskProgress,
    ) -> Result<()> {
        let req = ProgressReport {
            task_id: task_id.to_string(),
            node_id: self.node_id.to_string(),
            done_units: p.done_units,
            total_units: p.total_units,
            note: p.note.clone(),
            fencing_token,
        };
        self.client.clone().report_progress(req).await.map_err(status_error)?;
        Ok(())
    }

    async fn complete_task(
        &self,
        task_id: TaskId,
        fencing_token: i64,
        result: &Value,
        artifacts: &[ArtifactRef],
    ) -> Result<()> {
        let artifacts = artifacts.iter().map(|a| ArtifactInfo {
            sha256: a.sha256.clone(),
            kind: a.kind.clone(),
            size_bytes: a.size_bytes,
            path: a.path.clone(),
        }).collect();
        let req = TaskResult {
            task_id: task_id.to_string(),
            node_id: self.node_id.to_string(),
            result_json: serde_json::to_string(result)?,
            artifacts,
            fencing_token,
        };
        self.client.clone().complete_task(req).await.map_err(status_error)?;
        Ok(())
    }

    async fn fail_task(
        &self,
        task_id: TaskId,
        fencing_token: i64,
        error: &str,
        permanent: bool,
    ) -> Result<()> {
        let req = TaskFailure {
            task_id: task_id.to_string(),
            node_id: self.node_id.to_string(),
            error: error.to_string(),
            permanent,
            fencing_token,
        };
        self.client.clone().fail_task(req).await.map_err(status_error)?;
        Ok(())
    }

    async fn upload_artifact(&self, path: &Path, sha256: &str, kind: &str) -> Result<ArtifactRef> {
        use tokio::io::AsyncReadExt;
        let mut file = tokio::fs::File::open(path).await?;
        let size = file.metadata().await?.len();
        let mut buf = vec![0_u8; 256 * 1024];
        let (tx, rx) = mpsc::channel::<ArtifactChunk>(8);
        let sha = sha256.to_string();
        let k = kind.to_string();
        tokio::spawn(async move {
            let mut offset = 0_u64;
            loop {
                let n = match file.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) => {
                        warn!("artefakt okuma hatası: {e}");
                        break;
                    }
                };
                let chunk = ArtifactChunk {
                    sha256: sha.clone(),
                    offset,
                    data: buf[..n].to_vec(),
                    total_size: size,
                    kind: k.clone(),
                };
                if tx.send(chunk).await.is_err() {
                    break;
                }
                offset += n as u64;
            }
        });
        let out = self.client.clone()
            .upload_artifact(ReceiverStream::new(rx))
            .await
            .map_err(status_error)?
            .into_inner();
        Ok(ArtifactRef {
            sha256: out.sha256,
            kind: out.kind,
            size_bytes: out.size_bytes,
            path: out.path,
        })
    }
}
