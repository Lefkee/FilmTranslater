//! Rust tarafındaki AI motor adaptörleri ve Python yan süreç yöneticisi.

mod sidecar;

pub use sidecar::{EngineCapability, SidecarError, SidecarManager};

use async_trait::async_trait;
use dub_core::{CoreError, Json, Result, Stage, TaskProgress, TaskId};
use serde_json::json;
use std::sync::Arc;
use tokio::sync::mpsc;

#[async_trait]
pub trait JobExecutor: Send + Sync {
    async fn execute(
        &self,
        stage: Stage,
        params: Json,
        task_id: TaskId,
        progress: mpsc::UnboundedSender<TaskProgress>,
    ) -> Result<Json>;

    /// İşin ortasında kullanıcı/koordinatör iptali. Motor desteklemiyorsa no-op.
    async fn cancel(&self, _task_id: TaskId) -> Result<()> {
        Ok(())
    }
}

pub struct AdapterExecutor {
    sidecars: Arc<SidecarManager>,
}

impl AdapterExecutor {
    pub fn new(sidecars: Arc<SidecarManager>) -> Self {
        Self { sidecars }
    }
}

#[async_trait]
impl JobExecutor for AdapterExecutor {
    async fn execute(
        &self,
        stage: Stage,
        mut params: Json,
        task_id: TaskId,
        progress: mpsc::UnboundedSender<TaskProgress>,
    ) -> Result<Json> {
        let cap = EngineCapability::for_stage(stage).ok_or_else(|| {
            CoreError::InvalidValue(format!("{stage:?} için motor eşlemesi yok"))
        })?;
        if cap == EngineCapability::VideoGen || cap.uses_heavy_vram() {
            self.sidecars.unload_other_vram_engines(cap).await;
        }
        let obj = params.as_object_mut().ok_or_else(|| CoreError::InvalidValue("params nesne değil".into()))?;
        obj.insert("job_id".into(), json!(task_id.to_string()));

        let model_id = obj.get("model_id").and_then(|v| v.as_str()).map(str::to_string);
        let sidecar = self.sidecars.get(cap).await?;
        let (tx, mut rx) = mpsc::unbounded_channel::<Json>();
        tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                let p = msg.get("progress").unwrap_or(&msg);
                let done = p.get("done_units").and_then(|v| v.as_i64()).unwrap_or(0);
                let total = p.get("total_units").and_then(|v| v.as_i64()).unwrap_or(0);
                let note = p.get("note").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let _ = progress.send(TaskProgress { task_id, done_units: done, total_units: total, note });
            }
        });
        let result = sidecar.call("job", params, Some(tx)).await?;
        if let Some(m) = model_id {
            let _ = m; // model_id zaten job params içinde
        }
        Ok(result)
    }

    async fn cancel(&self, task_id: TaskId) -> Result<()> {
        let caps = [
            EngineCapability::Asr,
            EngineCapability::Diarize,
            EngineCapability::Separate,
            EngineCapability::Llm,
            EngineCapability::Tts,
            EngineCapability::Enhance,
            EngineCapability::VideoGen,
        ];
        for cap in caps {
            if let Some(sidecar) = self.sidecars.get_if_running(cap).await {
                let params = json!({"job_id": task_id.to_string()});
                let _ = sidecar.call("cancel", params, None).await;
            }
        }
        Ok(())
    }
}

/// Testler için deterministik sahte motor. Gerçek ilerleme üretir, tahmin üretmez.
pub struct MockExecutor;

#[async_trait]
impl JobExecutor for MockExecutor {
    async fn execute(
        &self,
        stage: Stage,
        params: Json,
        task_id: TaskId,
        progress: mpsc::UnboundedSender<TaskProgress>,
    ) -> Result<Json> {
        let total = params.get("units").and_then(|v| v.as_u64()).unwrap_or(1) as i64;
        for i in 1..=total {
            let _ = progress.send(TaskProgress {
                task_id,
                done_units: i,
                total_units: total,
                note: format!("{stage:?} birimi {i}/{total}"),
            });
        }
        Ok(json!({"stage": stage.as_str(), "units": total, "mock": true}))
    }
}
