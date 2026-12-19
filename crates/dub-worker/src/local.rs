//! Koordinatörde çalışan FFmpeg aşamaları (medya okuma, sahne miksi, dışa aktarma).

use async_trait::async_trait;
use dub_adapters::JobExecutor;
use dub_core::{CoreError, Json, Result, Stage, TaskId, TaskProgress};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tokio::sync::mpsc;

#[derive(Default)]
pub struct LocalExecutor;

fn strings(v: Option<&Value>) -> Vec<PathBuf> {
    v.and_then(|x| x.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str()).map(PathBuf::from).collect())
        .unwrap_or_default()
}

#[async_trait]
impl JobExecutor for LocalExecutor {
    async fn execute(
        &self,
        stage: Stage,
        params: Json,
        task_id: TaskId,
        progress: mpsc::UnboundedSender<TaskProgress>,
    ) -> Result<Json> {
        let out_dir = params.get("output_dir").and_then(|v| v.as_str())
            .map(PathBuf::from)
            .ok_or_else(|| CoreError::InvalidValue("output_dir".into()))?;
        std::fs::create_dir_all(&out_dir)?;
        let send = |done: i64, total: i64, note: &str| {
            let _ = progress.send(TaskProgress {
                task_id, done_units: done, total_units: total, note: note.to_string(),
            });
        };
        match stage {
            Stage::MediaProbe => {
                send(0, 100, "Medya dosyası okunuyor");
                let path = params.get("media_path").and_then(|v| v.as_str())
                    .ok_or_else(|| CoreError::InvalidValue("media_path".into()))?;
                let info = dub_media::probe_file(Path::new(path)).await?;
                let total_ms = info.duration_ms.max(1);
                send(0, total_ms, "Ses kanalı çıkarılıyor");
                let extracted_wav = out_dir.join("extracted.wav");
                dub_media::extract_audio_with_progress(Path::new(path), &extracted_wav, 44_100, |ms| {
                    send(ms.min(total_ms), total_ms, "Ses kanalı çıkarılıyor");
                }).await?;
                send(total_ms, total_ms, "Medya analizi tamamlandı");
                Ok(json!({
                    "duration_ms": info.duration_ms,
                    "size_bytes": info.size_bytes,
                    "sha256": info.sha256,
                    "streams": info.streams,
                    "extracted_wav": extracted_wav.to_string_lossy(),
                }))
            }
            Stage::SyncMix => {
                let inputs = strings(params.get("inputs"));
                if inputs.is_empty() {
                    return Err(CoreError::InvalidValue("sahne için ses bulunamadı".into()));
                }
                let target = params.get("end_ms").and_then(|v| v.as_i64()).unwrap_or(0)
                    - params.get("start_ms").and_then(|v| v.as_i64()).unwrap_or(0);
                if target <= 0 {
                    return Err(CoreError::InvalidValue("sahne süresi geçersiz".into()));
                }
                send(0, target, "Replikler birleştiriliyor");
                let concat = out_dir.join("dialogue.wav");
                dub_media::concat_wavs(&inputs, &concat).await?;
                send(target / 4, target, "Müzik ve diyalog karıştırılıyor");
                let background = params.get("background_wav").and_then(|v| v.as_str()).map(Path::new);
                let mixed = out_dir.join("scene.wav");
                dub_media::build_dub_mix_with_progress(&concat, background, &mixed, target, |ms| {
                    send((target / 4 + (ms * 3) / 4).min(target), target, "Müzik ve diyalog karıştırılıyor");
                }).await?;
                send(target, target, "Sahne miksi tamamlandı");
                Ok(json!({
                    "audio_path": mixed.to_string_lossy(),
                    "duration_ms": target,
                    "inputs": inputs.len(),
                }))
            }
            Stage::Mux => {
                let audio_inputs = strings(params.get("audio_inputs"));
                if audio_inputs.is_empty() {
                    return Err(CoreError::InvalidValue("miks lengi yok".into()));
                }
                let video = params.get("video_path").and_then(|v| v.as_str())
                    .ok_or_else(|| CoreError::InvalidValue("video_path".into()))?;
                let container = params.get("container").and_then(|v| v.as_str()).unwrap_or("mkv");
                let vinfo = dub_media::probe_file(Path::new(video)).await?;
                let total_ms = vinfo.duration_ms.max(1);
                send(0, total_ms, "Sahneler birleştiriliyor");
                dub_media::concat_wavs(&audio_inputs, &out_dir.join("full_dub.wav")).await?;
                send(total_ms / 10, total_ms, "Video ile birleştiriliyor");
                let out = out_dir.join(format!("dubbed.{container}"));
                dub_media::mux_with_progress(Path::new(video), &out_dir.join("full_dub.wav"), &out, container, |ms| {
                    send(ms.min(total_ms), total_ms, "Video ile birleştiriliyor");
                }).await?;
                send(total_ms, total_ms, "Dışa aktarma tamamlandı");
                let info = dub_media::probe_file(&out).await?;
                Ok(json!({
                    "output_path": out.to_string_lossy(),
                    "duration_ms": info.duration_ms,
                    "size_bytes": info.size_bytes,
                    "container": container,
                }))
            }
            other => Err(CoreError::InvalidValue(format!("{other:?} yerel aşama değil"))),
        }
    }
}
