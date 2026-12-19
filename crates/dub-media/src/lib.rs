//! FFmpeg/FFprobe tabanlı medya işlemleri. Harici kaynak indirmez.

use dub_core::{CoreError, Json, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;
use tracing::warn;

pub struct MediaInfo {
    pub duration_ms: i64,
    pub streams: Json,
    pub size_bytes: u64,
    pub sha256: String,
}

pub async fn probe_file(path: &Path) -> Result<MediaInfo> {
    if !path.exists() {
        return Err(CoreError::NotFound(format!("dosya yok: {}", path.display())));
    }
    let meta = std::fs::metadata(path)?;
    let out = Command::new("ffprobe")
        .args([
            "-v", "error", "-show_entries",
            "format=duration:stream=index,codec_type,codec_name,width,height,sample_rate,channels",
            "-of", "json",
        ])
        .arg(path)
        .output()
        .await?;
    if !out.status.success() {
        return Err(CoreError::Engine(format!(
            "ffprobe: {}", String::from_utf8_lossy(&out.stderr)
        )));
    }
    let parsed: Value = serde_json::from_slice(&out.stdout)?;
    let duration_s = parsed
        .get("format")
        .and_then(|f| f.get("duration"))
        .and_then(|d| d.as_str())
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);
    let sha = sha256_file(path)?;
    Ok(MediaInfo {
        duration_ms: (duration_s * 1000.0).round() as i64,
        streams: parsed.get("streams").cloned().unwrap_or(json!([])),
        size_bytes: meta.len(),
        sha256: sha,
    })
}

pub fn sha256_file(path: &Path) -> Result<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 1024 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 { break; }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

pub async fn extract_audio(video: &Path, out_wav: &Path, sample_rate: u32) -> Result<()> {
    extract_audio_with_progress(video, out_wav, sample_rate, |_| {}).await
}

pub async fn extract_audio_with_progress<F>(
    video: &Path,
    out_wav: &Path,
    sample_rate: u32,
    on_ms: F,
) -> Result<()>
where
    F: FnMut(i64) + Send,
{
    run_ffmpeg_with_progress(
        vec![
            "-y".into(), "-i".into(), video.to_string_lossy().to_string(),
            "-vn".into(), "-ac".into(), "2".into(), "-ar".into(), sample_rate.to_string(),
            "-c:a".into(), "pcm_s16le".into(), out_wav.to_string_lossy().to_string(),
        ],
        on_ms,
    )
    .await
}

pub async fn cut_audio(input: &Path, out_wav: &Path, start_ms: i64, end_ms: i64) -> Result<()> {
    run_ffmpeg(vec![
        "-y".into(), "-ss".into(), format!("{:.3}", start_ms as f64 / 1000.0),
        "-i".into(), input.to_string_lossy().to_string(),
        "-t".into(), format!("{:.3}", (end_ms - start_ms).max(1) as f64 / 1000.0),
        "-ac".into(), "2".into(), "-ar".into(), "48000".into(),
        "-c:a".into(), "pcm_s16le".into(), out_wav.to_string_lossy().to_string(),
    ])
    .await
}

/// Orijinal süreye uydurur, ses seviyesini standardize eder ve müzik kanalını duck eder.
pub async fn build_dub_mix(
    dialogue_wav: &Path,
    background_wav: Option<&Path>,
    out_wav: &Path,
    target_duration_ms: i64,
) -> Result<()> {
    build_dub_mix_with_progress(dialogue_wav, background_wav, out_wav, target_duration_ms, |_| {}).await
}

pub async fn build_dub_mix_with_progress<F>(
    dialogue_wav: &Path,
    background_wav: Option<&Path>,
    out_wav: &Path,
    target_duration_ms: i64,
    on_ms: F,
) -> Result<()>
where
    F: FnMut(i64) + Send,
{
    let target_s = target_duration_ms as f64 / 1000.0;
    let mut filter = format!(
        "[0:a]apad,atrim=duration={target_s:.3},loudnorm=I=-23:TP=-2:LRA=11,aresample=48000[dub]"
    );
    let mut args = vec![
        "-y".to_string(), "-i".to_string(), dialogue_wav.to_string_lossy().to_string(),
    ];
    if let Some(bg) = background_wav {
        args.push("-i".into());
        args.push(bg.to_string_lossy().to_string());
        filter.push_str(&format!(
            ";[1:a]apad,atrim=duration={target_s:.3},volume=0.55[bg];[dub][bg]amix=inputs=2:duration=first:dropout_transition=0,alimiter=limit=0.95[out]"
        ));
    } else {
        filter.push_str(";[dub]alimiter=limit=0.95[out]");
    }
    args.extend([
        "-filter_complex".into(), filter,
        "-map".into(), "[out]".into(),
        "-c:a".into(), "pcm_s16le".into(),
        "-t".into(), format!("{target_s:.3}"),
        out_wav.to_string_lossy().to_string(),
    ]);
    run_ffmpeg_with_progress(args, on_ms).await
}

pub async fn concat_wavs(inputs: &[PathBuf], out_wav: &Path) -> Result<()> {
    if inputs.is_empty() {
        return Err(CoreError::InvalidValue("birleştirilecek ses yok".into()));
    }
    let mut args = vec!["-y".to_string()];
    for p in inputs {
        args.push("-i".into());
        args.push(p.to_string_lossy().to_string());
    }
    let filter = format!(
        "{}concat=n={}:v=0:a=1[out]",
        inputs.iter().enumerate().map(|(i, _)| format!("[{i}:a]")).collect::<String>(),
        inputs.len()
    );
    args.extend([
        "-filter_complex".into(), filter,
        "-map".into(), "[out]".into(),
        "-c:a".into(), "pcm_s16le".into(),
        out_wav.to_string_lossy().to_string(),
    ]);
    run_ffmpeg(args).await
}

pub async fn mux(video: &Path, audio: &Path, out: &Path, container: &str) -> Result<()> {
    mux_with_progress(video, audio, out, container, |_| {}).await
}

pub async fn mux_with_progress<F>(
    video: &Path,
    audio: &Path,
    out: &Path,
    container: &str,
    on_ms: F,
) -> Result<()>
where
    F: FnMut(i64) + Send,
{
    let audio_codec = match container {
        "mkv" => "aac",
        "mp4" => "aac",
        other => return Err(CoreError::InvalidValue(format!("desteklenmeyen kapsayıcı: {other}"))),
    };
    let extra = if container == "mp4" {
        vec!["-movflags", "+faststart"]
    } else {
        vec![]
    };
    let mut args: Vec<String> = vec![
        "-y".into(), "-i".into(), video.to_string_lossy().to_string(),
        "-i".into(), audio.to_string_lossy().to_string(),
        "-map".into(), "0:v:0".into(), "-map".into(), "1:a:0".into(),
        "-c:v".into(), "copy".into(), "-c:a".into(), audio_codec.into(),
        "-b:a".into(), "192k".into(), "-shortest".into(),
    ];
    args.extend(extra.into_iter().map(str::to_string));
    args.push(out.to_string_lossy().to_string());
    run_ffmpeg_with_progress(args, on_ms).await
}

pub async fn measure_lufs(path: &Path) -> Result<f64> {
    let out = Command::new("ffmpeg")
        .args(["-hide_banner", "-nostats", "-i"])
        .arg(path)
        .args(["-af", "ebur128=peak=true", "-f", "null", "-"])
        .output()
        .await?;
    let text = String::from_utf8_lossy(&out.stderr);
    let mut lufs = 0.0;
    for line in text.lines().rev() {
        if line.contains("I:") && line.contains("LUFS") {
            let part = line.split("I:").nth(1).unwrap_or("");
            let token = part.split_whitespace().next().unwrap_or("");
            if let Ok(v) = token.parse::<f64>() {
                lufs = v;
                break;
            }
        }
    }
    Ok(lufs)
}

async fn run_ffmpeg(args: Vec<String>) -> Result<()> {
    let program = args.first().cloned().unwrap_or_default();
    let out = Command::new("ffmpeg").args(&args[1..]).output().await?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        warn!("ffmpeg hatası ({program}): {err}");
        return Err(CoreError::Engine(format!("ffmpeg: {}", err.trim().chars().rev().take(600).collect::<String>().chars().rev().collect::<String>())));
    }
    Ok(())
}

async fn run_ffmpeg_with_progress<F>(args: Vec<String>, mut on_ms: F) -> Result<()>
where
    F: FnMut(i64) + Send,
{
    let mut cmd_args = vec!["-nostats".to_string(), "-progress".to_string(), "pipe:1".to_string()];
    cmd_args.extend(args);
    let mut child = Command::new("ffmpeg")
        .args(&cmd_args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let stderr_task = child.stderr.take().map(|mut stderr| {
        tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = stderr.read_to_end(&mut buf).await;
            String::from_utf8_lossy(&buf).to_string()
        })
    });

    if let Some(stdout) = child.stdout.take() {
        let mut lines = BufReader::new(stdout).lines();
        let mut last_emit = Instant::now() - Duration::from_secs(1);
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(val) = line.strip_prefix("out_time_us=") {
                if let Ok(us) = val.trim().parse::<i64>() {
                    if last_emit.elapsed() >= Duration::from_millis(350) {
                        on_ms((us / 1000).max(0));
                        last_emit = Instant::now();
                    }
                }
            } else if let Some(val) = line.strip_prefix("out_time_ms=") {
                if let Ok(us) = val.trim().parse::<i64>() {
                    if last_emit.elapsed() >= Duration::from_millis(350) {
                        on_ms((us / 1000).max(0));
                        last_emit = Instant::now();
                    }
                }
            }
        }
    }

    let status = child.wait().await?;
    let err_str = match stderr_task {
        Some(t) => t.await.unwrap_or_default(),
        None => String::new(),
    };
    if !status.success() {
        warn!("ffmpeg hatası: {err_str}");
        return Err(CoreError::Engine(format!(
            "ffmpeg: {}",
            err_str.trim().chars().rev().take(600).collect::<String>().chars().rev().collect::<String>()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn probe_and_sine_mix() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("tone.wav");
        let status = std::process::Command::new("ffmpeg")
            .args(["-y", "-f", "lavfi", "-i", "sine=frequency=440:duration=1", "-ar", "48000"])
            .arg(&wav)
            .status()
            .unwrap();
        if !status.success() {
            eprintln!("ffmpeg testi atlanıyor");
            return;
        }
        let info = probe_file(&wav).await.unwrap();
        assert!((info.duration_ms - 1000).abs() < 200);
        assert_eq!(info.sha256.len(), 64);
        let mixed = dir.path().join("mixed.wav");
        build_dub_mix(&wav, Some(&wav), &mixed, 1000).await.unwrap();
        let m = probe_file(&mixed).await.unwrap();
        assert!(m.duration_ms > 800 && m.duration_ms < 1200);
    }
}
