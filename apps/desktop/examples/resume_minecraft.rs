use dub_core::{ProjectId, TaskState};
use dubd::{start_coordinator, DaemonConfig};
use serde_json::json;
use std::{path::PathBuf, time::Duration};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let data_dir = root.join(".dubstudio");
    let mut cfg = DaemonConfig::single_node(&data_dir, root.join("sidecars"));
    cfg.bind_addr = "127.0.0.1:0".into();
    cfg.advertise_addr = "127.0.0.1:0".into();
    cfg.enable_mdns = false;
    eprintln!("CUDA available: {}", dub_coord::local_cuda_available());
    let handle = start_coordinator(cfg).await?;
    let node_id = handle.coord.node_id;

    for id in ["piper-tr-dfki-medium", "qwen2.5-1.5b-instruct"] {
        let model = handle.coord.db.get_model(id)?.ok_or("catalog model missing")?;
        eprintln!("Downloading {}", model.name);
        let path = handle.models.download(&model, &node_id, |got, total| {
            if total > 0 && (got == total || got % (64 * 1024 * 1024) < 1024 * 1024) {
                eprintln!("{} / {} MiB", got / 1_048_576, total / 1_048_576);
            }
        }).await?;
        eprintln!("Installed {} at {}", id, path.display());
    }

    for (cap, id) in [("tts", "piper-tr-dfki-medium"), ("llm", "qwen2.5-1.5b-instruct")] {
        handle.coord.command("set_model", &json!({"node_id": node_id.to_string(), "capability": cap, "model_id": id}))?;
    }

    let project_id = ProjectId::parse("01a28e31-6fcc-728a-89df-67ef272383e6")?;
    let reset = handle.coord.command("rerun_from_stage", &json!({"project_id": project_id.to_string(), "stage": "asr"}))?;
    eprintln!("Resetting pipeline from ASR: {reset}");
    let mut last = String::new();
    loop {
        tokio::time::sleep(Duration::from_secs(15)).await;
        let tasks = handle.coord.db.list_tasks(Some(project_id))?;
        let mut counts = std::collections::BTreeMap::new();
        for task in &tasks {
            *counts.entry((task.stage.as_str().to_string(), task.state.as_str().to_string())).or_insert(0usize) += 1;
        }
        let summary = format!("{counts:?}");
        if summary != last {
            eprintln!("{summary}");
            last = summary;
        }
        if tasks.iter().all(|t| matches!(t.state, TaskState::Done | TaskState::Failed | TaskState::Cancelled | TaskState::Superseded)) {
            break;
        }
    }
    handle.shutdown();
    Ok(())
}
