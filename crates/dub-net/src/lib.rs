//! mDNS keşfi, gRPC taşıma ve koordinatör API'si.

mod client;
mod discovery;
mod server;

pub use client::GrpcCoordinator;
pub use discovery::{DiscoveredPeer, Discovery};
pub use server::{authenticated_service, AuthCheck, ClusterRpc};

use async_trait::async_trait;
use dub_core::{Node, NodeId, Result, TaskId, TaskProgress, Telemetry};
use serde_json::Value;
use std::path::Path;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct ArtifactRef {
    pub sha256: String,
    pub kind: String,
    pub size_bytes: u64,
    pub path: String,
}

/// Worker'ın koordinatöre ihtiyaç duyduğu işlemler. Taşıma bağımsızdır;
/// testlerde bellek içi sahte uygulama kullanılabilir.
#[async_trait]
pub trait CoordinatorApi: Send + Sync {
    async fn register_node(&self, node: &Node) -> Result<Value>;
    async fn heartbeat(
        &self,
        telemetry: &Telemetry,
        active_leases: &[(TaskId, i64)],
    ) -> Result<Vec<Value>>;
    async fn get_tasks(&self, limit: i64) -> Result<Vec<Value>>;
    async fn claim_task(&self, task_id: TaskId, fencing_token: i64) -> Result<bool>;
    async fn report_progress(
        &self,
        task_id: TaskId,
        fencing_token: i64,
        progress: &TaskProgress,
    ) -> Result<()>;
    async fn complete_task(
        &self,
        task_id: TaskId,
        fencing_token: i64,
        result: &Value,
        artifacts: &[ArtifactRef],
    ) -> Result<()>;
    async fn fail_task(
        &self,
        task_id: TaskId,
        fencing_token: i64,
        error: &str,
        permanent: bool,
    ) -> Result<()>;
    async fn upload_artifact(&self, path: &Path, sha256: &str, kind: &str) -> Result<ArtifactRef>;
}

pub fn status_error(e: tonic::Status) -> dub_core::CoreError {
    dub_core::CoreError::Engine(format!("grpc {}: {}", e.code(), e.message()))
}

pub fn parse_node_id(s: &str) -> Result<NodeId> {
    NodeId::parse(s).map_err(|_| dub_core::CoreError::InvalidValue("node_id".into()))
}

pub fn parse_task_id(s: &str) -> Result<TaskId> {
    TaskId::parse(s).map_err(|_| dub_core::CoreError::InvalidValue("task_id".into()))
}
