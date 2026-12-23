//! Downloads klasöründeki Minecraft videosuyla tüm hattı sıfırdan test eder.

use dub_core::{QcMode, TaskState};
use dubd::{start_coordinator, DaemonConfig};
use serde_json::json;
use std::{path::PathBuf, time::Duration};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let data_dir = root.join(".dubstudio");
    let video = PathBuf::from("/home/lefkee/İndirilenler/Minecraft Speedrunner VS 5 Hunters REMATCH.mp4");
    if !video.is_file() {
        return Err(format!("Test videosu bulunamadı: {}", video.display()).into());
    }

    let mut cfg = DaemonConfig::single_node(&data_dir, root.join("sidecars"));
    cfg.bind_addr = "127.0.0.1:0".into();
    cfg.advertise_addr = "127.0.0.1:0".into();
    cfg.enable_mdns = false;
    let handle = start_coordinator(cfg).await?;
    let node_id = handle.coord.node_id;

    for (cap, id) in [
        ("tts", "piper-tr-dfki-medium"),
        ("llm", "qwen2.5-1.5b-instruct"),
    ] {
        handle.coord.command("set_model", &json!({
            "node_id": node_id.to_string(),
            "capability": cap,
            "model_id": id,
        }))?;
    }

    let resume_diarization = std::env::args().any(|a| a == "--resume-diarization");
    let project = if resume_diarization {
        let existing = handle.coord.db.list_projects()?
            .into_iter()
            .find(|p| p.title.contains("Minecraft"))
            .ok_or("Yeniden çalıştırılacak Minecraft projesi bulunamadı")?;
        eprintln!("Mevcut proje kullanılıyor: {}", existing.id);
        // Başlıktaki 5 hunter + speedrunner = 6 konuşmacı. Pyannote belirteci
        // olmadığı için fallback bu sayıyı kullanarak yaklaşık ayrım üretir.
        let result = handle.coord.command(
            "rerun_diarization",
            &json!({"project_id": existing.id.to_string(), "speaker_count": 6}),
        )?;
        eprintln!("Diyarizasyon yeniden planlandı: {result}");
        existing
    } else {
        // Önceki test projelerini tamamen kaldır; gerçek bir sıfırdan koşu olsun.
        for project in handle.coord.db.list_projects()? {
            if project.title.contains("Minecraft") {
                let _ = handle.coord.command(
                    "delete_project",
                    &json!({"project_id": project.id.to_string()}),
                )?;
                eprintln!("Önceki test projesi silindi: {}", project.id);
            }
        }
        let project = handle.coord.create_project(
            "Minecraft Speedrunner VS 5 Hunters — Tam Test",
            "en",
            "tr",
            QcMode::Auto,
        )?;
        eprintln!("Yeni proje: {}", project.id);
        let asset = handle.coord.ingest_media(project.id, &video).await?;
        eprintln!(
            "Medya alındı: {} ms, {} bayt, sha256={}",
            asset.duration_ms, asset.size_bytes, asset.sha256
        );
        project
    };

    let mut last = String::new();
    let mut tick = 0_u64;
    loop {
        tokio::time::sleep(Duration::from_secs(15)).await;
        tick += 1;
        let tasks = handle.coord.db.list_tasks(Some(project.id))?;
        let mut counts = std::collections::BTreeMap::new();
        for task in &tasks {
            *counts
                .entry((task.stage.as_str().to_string(), task.state.as_str().to_string()))
                .or_insert(0usize) += 1;
        }
        let summary = format!("{counts:?}");
        if summary != last {
            eprintln!("{summary}");
            last = summary;
        }
        let terminal = tasks.iter().all(|t| {
            matches!(
                t.state,
                TaskState::Done | TaskState::Failed | TaskState::Cancelled | TaskState::Superseded
            )
        });
        if terminal {
            break;
        }
        if tick > 1440 {
            eprintln!("Zaman aşımı (6 saat); son durum yukarıda.");
            break;
        }
    }

    let failed: Vec<_> = handle
        .coord
        .db
        .list_tasks(Some(project.id))?
        .into_iter()
        .filter(|t| t.state == TaskState::Failed)
        .map(|t| format!("{}/{}: {}", t.stage.as_str(), t.unit_key, t.error.unwrap_or_default()))
        .collect();
    let segments = handle.coord.db.list_segments(project.id)?.len();
    let translations = handle.coord.db.list_current_translations(project.id)?.len();
    let speakers = handle.coord.db.list_speakers(project.id)?.len();
    let scenes = handle.coord.db.list_scenes(project.id)?.len();
    let exported = handle.coord.db.get_media_by_kind(project.id, "export")?;

    eprintln!("SONUÇ proje={}", project.id);
    eprintln!("segment={segments}, çeviri={translations}, konuşmacı={speakers}, sahne={scenes}");
    eprintln!("failed={}", failed.len());
    for f in failed.iter().take(20) {
        eprintln!("  HATA: {f}");
    }
    if let Some(asset) = exported {
        eprintln!("ÇIKTI: {}", asset.path);
    } else {
        eprintln!("ÇIKTI: henüz yok");
    }

    handle.shutdown();
    Ok(())
}
