//! Aşama grafı (DAG), idempotency anahtarları ve sonuç entegrasyonu.

use dub_core::{
    now_ms, Character, CoreError, ProjectId, QcMode, QcReview, Result, Scene, Segment,
    Speaker, Stage, Task, TaskId, TaskState, Translation, TranslationStatus, WordTiming,
};
use dub_store::Database;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use tracing::info;

pub const CHUNK_MS: i64 = 120_000;

pub fn idempotency_key(stage: Stage, unit_key: &str, params: &Value, inputs: &[String]) -> String {
    let mut h = Sha256::new();
    h.update(stage.as_str().as_bytes());
    h.update(b"|");
    h.update(unit_key.as_bytes());
    h.update(b"|");
    h.update(serde_json::to_string(params).unwrap_or_default().as_bytes());
    h.update(b"|");
    for sha in inputs {
        h.update(sha.as_bytes());
    }
    hex::encode(h.finalize())
}

pub struct PipelineEngine {
    pub db: Arc<Database>,
}

impl PipelineEngine {
    pub fn new(db: Arc<Database>) -> Self {
        Self { db }
    }

    fn make_task(
        &self,
        project_id: ProjectId,
        stage: Stage,
        unit_key: &str,
        params: Value,
        caps: &[&str],
        priority: i64,
        inputs: &[String],
    ) -> Result<Task> {
        let key = idempotency_key(stage, unit_key, &params, inputs);
        // Deterministic task id: re-finalization cannot create duplicate task graphs.
        let digest = Sha256::digest(key.as_bytes());
        let mut bytes = [0_u8; 16];
        bytes.copy_from_slice(&digest[..16]);
        bytes[6] = (bytes[6] & 0x0f) | 0x50; // UUID v5
        bytes[8] = (bytes[8] & 0x3f) | 0x80; // RFC 4122 variant
        let id = TaskId(uuid::Uuid::from_bytes(bytes));
        Ok(Task {
            id,
            project_id,
            stage,
            unit_key: unit_key.to_string(),
            idempotency_key: key,
            state: TaskState::Ready,
            priority,
            required_caps: caps.iter().map(|s| s.to_string()).collect(),
            min_vram_mb: if caps.contains(&"gpu") { 2048 } else { 0 },
            min_ram_mb: if caps.contains(&"llm") { 8192 } else { 1024 },
            input_artifacts: inputs.to_vec(),
            output_artifacts: vec![],
            params,
            attempt_count: 0,
            max_attempts: 3,
            not_before: 0,
            result: None,
            error: None,
            created_at: now_ms(),
            updated_at: now_ms(),
        })
    }

    pub fn add(&self, task: &Task, deps: &[TaskId]) -> Result<()> {
        self.db.insert_task(task)?;
        for d in deps {
            self.db.add_dependency(task.id, *d)?;
        }
        Ok(())
    }

    /// Proje eklendiğinde medya aşamalarını ve chunk bazlı ASR/diarization görevlerini üretir.
    pub fn create_media_tasks(&self, project_id: ProjectId, media_path: &str, duration_ms: i64) -> Result<()> {
        let probe = self.make_task(
            project_id, Stage::MediaProbe, "project",
            json!({"project_id": project_id.to_string(), "media_path": media_path}),
            &["ffmpeg"], 200, &[],
        )?;
        self.add(&probe, &[])?;

        let separate = self.make_task(
            project_id, Stage::Separate, "project",
            json!({"project_id": project_id.to_string()}),
            &["separate", "gpu"], 150, &[],
        )?;
        self.add(&separate, &[probe.id])?;

        let chunks = ((duration_ms.max(1) + CHUNK_MS - 1) / CHUNK_MS) as i64;
        let mut asr_task_ids = Vec::with_capacity(chunks as usize);
        for i in 0..chunks {
            let start = i * CHUNK_MS;
            let end = ((i + 1) * CHUNK_MS).min(duration_ms);
            let unit = format!("chunk:{i}");
            let asr = self.make_task(
                project_id, Stage::Asr, &unit,
                json!({"project_id": project_id.to_string(), "chunk": i, "start_ms": start, "end_ms": end}),
                &["asr", "gpu"], 100, &[],
            )?;
            self.add(&asr, &[separate.id])?;
            asr_task_ids.push(asr.id);
        }
        // Konuşmacı tespiti: tek görev olarak tüm ses üzerinde çalışır.
        // Chunk bazlı çalıştırma, her chunk'ta bağımsız etiket ürettiği için
        // konuşmacı kimliklerini karıştırıyordu.
        // Varsayılan olarak token'suz yerel ECAPA ayrıştırma kullanılır. CPU
        // yeterli olduğu için GPU/VREAM gereksinimi yok; kullanıcı isterse
        // options.device=auto|cuda ile GPU'ya geçebilir.
        let mut diarize_params = json!({
            "project_id": project_id.to_string(),
            "chunk": 0,
            "start_ms": 0,
            "end_ms": duration_ms,
            "model_id": "local-ecapa-diarize",
            "options": {"engine": "local", "device": "cpu"},
        });
        if let Ok(Some(project)) = self.db.get_project(project_id) {
            if let Some(n) = project.settings.get("speaker_count").and_then(|v| v.as_i64()) {
                if n > 0 {
                    if let Some(obj) = diarize_params.as_object_mut() {
                        obj.insert("min_speakers".into(), json!(n));
                        obj.insert("max_speakers".into(), json!(n));
                    }
                }
            } else {
                if let Some(n) = project.settings.get("min_speakers").and_then(|v| v.as_i64()) {
                    if n > 0 { diarize_params.as_object_mut().unwrap().insert("min_speakers".into(), json!(n)); }
                }
                if let Some(n) = project.settings.get("max_speakers").and_then(|v| v.as_i64()) {
                    if n > 0 { diarize_params.as_object_mut().unwrap().insert("max_speakers".into(), json!(n)); }
                }
            }
        }
        let diarize = self.make_task(
            project_id, Stage::Diarize, "project",
            diarize_params,
            &["diarize"], 0, &[],
        )?;
        self.add(&diarize, &asr_task_ids)?;
        info!("{project_id} için {} chunk, {} görev oluşturuldu", chunks, chunks + 3);
        Ok(())
    }

    /// ASR + diyarizasyon tamamlandığında segment/sahne/karakterleri ve dil görevlerini üretir.
    pub fn finalize_recognition(&self, project_id: ProjectId, qc_mode: &QcMode) -> Result<()> {
        let tasks = self.db.list_tasks(Some(project_id))?;
        let mut asr_results: Vec<(i64, Value)> = tasks.iter()
            .filter(|t| t.stage == Stage::Asr && t.state == TaskState::Done)
            .filter_map(|t| {
                let chunk = t.params.get("chunk")?.as_i64()?;
                Some((chunk, t.result.clone().unwrap_or(Value::Null)))
            })
            .collect();
        asr_results.sort_by_key(|(chunk, _)| *chunk);
        let mut diarize_results: Vec<(i64, Value)> = tasks.iter()
            .filter(|t| t.stage == Stage::Diarize && t.state == TaskState::Done)
            .filter_map(|t| {
                let chunk = t.params.get("chunk").and_then(|v| v.as_i64()).unwrap_or(0);
                Some((chunk, t.result.clone().unwrap_or(Value::Null)))
            })
            .collect();
        diarize_results.sort_by_key(|(chunk, _)| *chunk);

        let mut segments: Vec<Segment> = Vec::new();
        let mut speakers: Vec<Speaker> = Vec::new();
        let mut seen_speakers = std::collections::BTreeSet::new();
        let existing_speakers = self.db.list_speakers(project_id).unwrap_or_default();
        let diarize_all: Vec<&Value> = diarize_results.iter().map(|(_, r)| r).collect();
        for (chunk, result) in &asr_results {
            let speaker_result = diarize_results.iter().find(|(c, _)| c == chunk).map(|(_, r)| r);
            let segs = result.get("segments").and_then(|v| v.as_array()).cloned().unwrap_or_default();
            for (_i, s) in segs.iter().enumerate() {
                let start_ms = s.get("start_ms").and_then(|v| v.as_i64()).unwrap_or(0);
                let end_ms = s.get("end_ms").and_then(|v| v.as_i64()).unwrap_or(start_ms + 1);
                let text = s.get("text").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
                if text.is_empty() { continue; }
                let words: Vec<WordTiming> = s.get("words").and_then(|v| v.as_array())
                    .and_then(|v| serde_json::from_value(Value::Array(v.clone())).ok())
                    .unwrap_or_default();
                let label = find_speaker_at(speaker_result, start_ms, end_ms)
                    .or_else(|| find_speaker_at_any(&diarize_all, start_ms, end_ms))
                    .unwrap_or_else(|| "SPEAKER_00".to_string());
                if seen_speakers.insert(label.clone()) {
                    let id = existing_speakers.iter()
                        .find(|sp| sp.label == label)
                        .map(|sp| sp.id.clone())
                        .unwrap_or_else(|| format!("spk-{}", uuid::Uuid::now_v7()));
                    speakers.push(Speaker {
                        id,
                        project_id,
                        label: label.clone(),
                        embedding: None,
                        character_id: None,
                    });
                }
                let speaker_id = speakers.iter().find(|sp| sp.label == label)
                    .map(|sp| sp.id.clone());
                segments.push(Segment {
                    id: format!("seg-{:06}", segments.len()),
                    project_id,
                    scene_id: None,
                    idx: segments.len() as i64,
                    start_ms,
                    end_ms,
                    speaker_id,
                    character_id: None,
                    source_text: text,
                    source_lang: result.get("language").and_then(|v| v.as_str()).map(str::to_string),
                    confidence: s.get("confidence").and_then(|v| v.as_f64()),
                    words,
                    audio_ref: None,
                    status: "asr_done".into(),
                });
            }
        }
        if segments.is_empty() {
            return Err(CoreError::InvalidValue("konuşma bulunamadı".into()));
        }
        for sp in &speakers {
            self.db.add_speaker(sp)?;
        }

        // Sahne bölütleme: 2 saniyeden uzun boşluk yeni sahne.
        let mut scenes: Vec<Scene> = Vec::new();
        let mut scene_idx = 0_i64;
        let mut current_start = segments[0].start_ms;
        let mut prev_end = segments[0].end_ms;
        for seg in &segments {
            if seg.start_ms - prev_end > 2000 {
                scenes.push(Scene {
                    id: format!("scene-{scene_idx}"), project_id, idx: scene_idx,
                    start_ms: current_start, end_ms: prev_end, summary: None, context: json!({}),
                });
                scene_idx += 1;
                current_start = seg.start_ms;
            }
            prev_end = seg.end_ms;
        }
        scenes.push(Scene {
            id: format!("scene-{scene_idx}"), project_id, idx: scene_idx,
            start_ms: current_start, end_ms: prev_end, summary: None, context: json!({}),
        });
        for s in &scenes {
            self.db.add_scene(s)?;
        }
        for seg in &mut segments {
            seg.scene_id = scenes.iter()
                .find(|s| seg.start_ms >= s.start_ms && seg.start_ms <= s.end_ms)
                .map(|s| s.id.clone());
        }
        self.db.add_segments(&segments)?;

        // Varsayılan karakterler: konuşmacı başına bir karakter (kullanıcı düzenleyebilir/birleştirebilir).
        const DEFAULT_VOICES: [&str; 6] = [
            "piper-tr-dfki-medium",
            "piper-tr-fahrettin-medium",
            "piper-tr-fettah-medium",
            "piper-tr-ilkiz-medium",
            "piper-tr-cem-medium",
            "piper-tr-antalia-medium",
        ];
        const VOICE_SPEEDS: [f64; 6] = [0.92, 1.0, 1.08, 0.96, 1.04, 1.12];
        let existing_characters = self.db.list_characters(project_id).unwrap_or_default();
        for (speaker_index, sp) in speakers.iter().enumerate() {
            let character_id = existing_characters.iter()
                .find(|c| c.name == sp.label)
                .map(|c| c.id.clone())
                .unwrap_or_else(|| format!("char-{}", uuid::Uuid::now_v7()));
            let ch = Character {
                id: character_id,
                project_id,
                name: sp.label.clone(),
                gender: None,
                estimated_traits: json!({}),
                speech_style: None,
                emotional_tone: None,
                // A speaker keeps the same voice in every later TTS job.
                // The coordinator installs these small Piper voices on startup.
                voice_id: Some(DEFAULT_VOICES[speaker_index % DEFAULT_VOICES.len()].into()),
                voice_params: json!({
                    "speed": VOICE_SPEEDS[speaker_index % VOICE_SPEEDS.len()],
                    "noise_scale": 0.58 + (speaker_index % 3) as f64 * 0.08,
                    "pitch": 0.0,
                    "emotion": 0.5
                }),
                voice_sample_asset: None,
                consent_confirmed: false,
                created_at: now_ms(),
                updated_at: now_ms(),
            };
            self.db.upsert_character(&ch)?;
            self.db.assign_speaker_character(&sp.id, Some(&ch.id))?;
        }

        let mut context_tasks: Vec<TaskId> = Vec::new();
        for scene in &scenes {
            let ids: Vec<&str> = segments.iter().filter(|s| s.scene_id.as_deref() == Some(&scene.id))
                .map(|s| s.id.as_str()).collect();
            let t = self.make_task(
                project_id, Stage::Context, &scene.id,
                json!({"project_id": project_id.to_string(), "scene_id": scene.id,
                       "segment_ids": ids, "mode": "context_analysis"}),
                &["context", "llm"], 80, &[],
            )?;
            self.add(&t, &[])?;
            context_tasks.push(t.id);
        }

        let mut enhance_by_scene: std::collections::HashMap<String, Vec<TaskId>> = std::collections::HashMap::new();
        for (_i, seg) in segments.iter().enumerate() {
            let neighbors: Vec<serde_json::Value> = segments.iter()
                .filter(|s| s.idx >= seg.idx.saturating_sub(2) && s.idx <= seg.idx + 2 && s.id != seg.id)
                .take(4)
                .map(|s| json!({"speaker": s.speaker_id, "text": s.source_text}))
                .collect();
            let tr = self.make_task(
                project_id, Stage::Translate, &seg.id,
                json!({"project_id": project_id.to_string(), "segment_id": seg.id,
                       "mode": "translate", "source_text": seg.source_text,
                       "source_lang": seg.source_lang, "target_lang": "tr",
                       "neighbors": neighbors, "scene_id": seg.scene_id,
                       "qc_mode": qc_str(qc_mode)}),
                &["translate", "llm"], 70, &[],
            )?;
            self.add(&tr, &context_tasks)?;
            let qc = self.make_task(
                project_id, Stage::Qc, &seg.id,
                json!({"project_id": project_id.to_string(), "segment_id": seg.id,
                       "mode": "qc", "qc_mode": qc_str(qc_mode)}),
                &["qc", "llm"], 65, &[],
            )?;
            self.add(&qc, &[tr.id])?;
            let tts = self.make_task(
                project_id, Stage::Tts, &seg.id,
                json!({"project_id": project_id.to_string(), "segment_id": seg.id,
                       "duration_ms": seg.end_ms - seg.start_ms}),
                &["tts", "gpu"], 60, &[],
            )?;
            self.add(&tts, &[qc.id])?;
            let enh = self.make_task(
                project_id, Stage::Enhance, &seg.id,
                json!({"project_id": project_id.to_string(), "segment_id": seg.id,
                       "target_duration_ms": seg.end_ms - seg.start_ms}),
                &["enhance"], 55, &[],
            )?;
            self.add(&enh, &[tts.id])?;
            if let Some(scene_id) = &seg.scene_id {
                enhance_by_scene.entry(scene_id.clone()).or_default().push(enh.id);
            }
        }

        let mut mix_tasks = Vec::new();
        for scene in &scenes {
            let deps = enhance_by_scene.get(&scene.id).cloned().unwrap_or_default();
            let t = self.make_task(
                project_id, Stage::SyncMix, &scene.id,
                json!({"project_id": project_id.to_string(), "scene_id": scene.id,
                       "start_ms": scene.start_ms, "end_ms": scene.end_ms}),
                &["sync_mix", "ffmpeg"], 40, &[],
            )?;
            self.add(&t, &deps)?;
            mix_tasks.push(t.id);
        }
        let mux = self.make_task(
            project_id, Stage::Mux, "project",
            json!({"project_id": project_id.to_string(), "container": "mkv"}),
            &["mux", "ffmpeg"], 20, &[],
        )?;
        self.add(&mux, &mix_tasks)?;
        info!("{project_id}: {} replik, {} sahne, dil görevleri oluşturuldu", segments.len(), scenes.len());
        Ok(())
    }

    /// Kullanıcının senaryosuna göre, dublaj hattından bağımsız tek video görevi oluşturur.
    pub fn create_video_generation_task(
        &self,
        project_id: ProjectId,
        scenario: &str,
        model_id: &str,
        options: &Value,
        duration_ms: i64,
        width: i64,
        height: i64,
    ) -> Result<()> {
        let scenario = scenario.trim();
        if scenario.is_empty() {
            return Err(CoreError::InvalidValue("Video üretimi için senaryo gerekli.".into()));
        }
        if duration_ms <= 0 {
            return Err(CoreError::InvalidValue("Video süresi sıfırdan büyük olmalı.".into()));
        }
        let generation_id = uuid::Uuid::now_v7().to_string();
        let width = (width.clamp(320, 3840) / 2) * 2;
        let height = (height.clamp(240, 2160) / 2) * 2;
        let params = json!({
            "project_id": project_id.to_string(),
            "generation_id": generation_id,
            "model_id": model_id,
            "duration_ms": duration_ms,
            "visual_prompt": scenario,
            "width": width,
            "height": height,
            "options": options,
            "title": "",
            "narration_text": "",
            "burn_subtitles": false,
        });
        let task = self.make_task(
            project_id,
            Stage::VideoGen,
            &format!("scenario:{generation_id}"),
            params,
            &["videogen", "ffmpeg"],
            45,
            &[],
        )?;
        self.add(&task, &[])
    }

    /// Motor sonucunu alan tiplere yazar. Görev tekrar çalıştırılsa bile aynı sonuç üretilir.
    pub fn apply_result(&self, project_id: ProjectId, stage: Stage, unit_key: &str, result: &Value) -> Result<()> {
        match stage {
            Stage::MediaProbe | Stage::SyncMix | Stage::Mux | Stage::VideoGen => Ok(()),
            Stage::Separate => Ok(()),
            Stage::Context => {
                let scene_id = unit_key;
                let summary = result.get("summary").and_then(|v| v.as_str());
                self.db.with(|c| {
                    c.execute(
                        "UPDATE scenes SET summary=COALESCE(?2,summary), context_json=?3
                         WHERE id=?1 AND project_id=?4",
                        rusqlite::params![scene_id, summary, serde_json::to_string(result)?, project_id.to_string()],
                    )?;
                    Ok(())
                })
            }
            Stage::Asr | Stage::Diarize => Ok(()), // finalize_recognition toplu işler
            Stage::Translate => {
                let seg = self.db.get_segment(unit_key)?
                    .ok_or_else(|| CoreError::NotFound(format!("replik {unit_key}")))?;
                let text = result.get("text").and_then(|v| v.as_str())
                    .ok_or_else(|| CoreError::InvalidValue("çeviri boş".into()))?;
                let source_hash = hash_text(&seg.source_text);
                let t = Translation {
                    id: format!("tr-{}", uuid::Uuid::now_v7()),
                    segment_id: seg.id.clone(),
                    target_lang: "tr".into(),
                    text: text.to_string(),
                    status: TranslationStatus::QcPending,
                    model_id: result.get("model_id").and_then(|v| v.as_str()).map(str::to_string),
                    prompt_version: "v1".into(),
                    source_hash,
                    is_current: true,
                    created_at: now_ms(),
                    updated_at: now_ms(),
                };
                self.db.upsert_translation(&t)
            }
            Stage::Qc => {
                let Some(t) = self.db.current_translation(unit_key)? else { return Ok(()); };
                let verdict = result.get("verdict").and_then(|v| v.as_str()).unwrap_or("flag");
                let issues = result.get("issues").cloned().unwrap_or(json!([]));
                let mode = dub_store::parse_qc(result.get("mode").and_then(|v| v.as_str()).unwrap_or("balanced"));
                // Otomatik QC düzeltmesini gerçek çeviriye yaz; aksi hâlde
                // model önerisi yalnızca raporda kalır ve TTS eski metni okur.
                if verdict == "fixed" {
                    if let Some(fixed) = result.get("suggested_text").and_then(|v| v.as_str())
                        .map(str::trim).filter(|s| !s.is_empty())
                    {
                        // add_translation_version yeni çeviriyi yazar ve sürüm geçmişini tutar.
                        self.db.add_translation_version(&t.id, fixed, "model:qc", Some("QC otomatik düzeltmesi"))?;
                    }
                }
                let review = QcReview {
                    id: format!("qc-{}", uuid::Uuid::now_v7()),
                    translation_id: t.id.clone(),
                    model_id: result.get("model_id").and_then(|v| v.as_str()).map(str::to_string),
                    mode: mode.clone(),
                    verdict: verdict.to_string(),
                    score: result.get("score").and_then(|v| v.as_i64()).unwrap_or(0),
                    issues: serde_json::from_value(issues).unwrap_or_default(),
                    checked_against: result.clone(),
                    created_at: now_ms(),
                };
                self.db.add_qc_review(&review)?;
                let status = match (&mode, verdict) {
                    (QcMode::Strict, "pass") => TranslationStatus::QcPassed,
                    (QcMode::Strict, _) => TranslationStatus::QcFlagged,
                    (QcMode::Balanced, "pass") => TranslationStatus::QcPassed,
                    (QcMode::Balanced, _) => TranslationStatus::QcFlagged,
                    (QcMode::Auto, "pass" | "fixed") => TranslationStatus::QcPassed,
                    (QcMode::Auto, _) => TranslationStatus::QcFlagged,
                };
                self.db.set_translation_status(&t.id, status.clone())?;
                if matches!(status, TranslationStatus::QcPassed) {
                    self.db.update_segment_status(unit_key, "qc_passed")?;
                }
                Ok(())
            }
            Stage::Tts => {
                self.db.update_segment_status(unit_key, "tts_done")?;
                Ok(())
            }
            Stage::Enhance => {
                self.db.update_segment_status(unit_key, "audio_ready")?;
                Ok(())
            }
        }
    }

    pub fn is_operation_allowed(&self, task: &Task) -> Result<bool> {
        if task.stage != Stage::Tts { return Ok(true); }
        let Some(seg_id) = task.params.get("segment_id").and_then(|v| v.as_str()) else { return Ok(false) };
        let Some(tr) = self.db.current_translation(seg_id)? else { return Ok(false) };
        Ok(matches!(tr.status, TranslationStatus::Approved | TranslationStatus::QcPassed))
    }
}

fn qc_str(m: &QcMode) -> &'static str {
    match m {
        QcMode::Strict => "strict",
        QcMode::Balanced => "balanced",
        QcMode::Auto => "auto",
    }
}

pub fn hash_text(text: &str) -> String {
    let mut h = Sha256::new();
    h.update(text.as_bytes());
    hex::encode(h.finalize())
}

fn speaker_label(raw: &str) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    if let Some(n) = raw.strip_prefix("SPEAKER_").and_then(|s| s.parse::<i64>().ok()) {
        return Some(format!("SPEAKER_{n:02}"));
    }
    // Pyannote kimi sürümlerde farklı etiket döndürebilir; benzersiz/istikrarlı bir etikete normalize et.
    let mut h = Sha256::new();
    h.update(raw.as_bytes());
    let hex = hex::encode(h.finalize());
    let short = u16::from_str_radix(&hex[..4], 16).unwrap_or(0) % 100;
    Some(format!("SPEAKER_{short:02}"))
}

fn find_speaker_at(result: Option<&Value>, start_ms: i64, end_ms: i64) -> Option<String> {
    let speakers = result?.get("speakers")?.as_array()?;
    let mut best: Option<(String, f64)> = None;
    for sp in speakers {
        let raw = sp.get("label").and_then(|v| v.as_str()).unwrap_or("");
        let Some(label) = speaker_label(raw) else { continue };
        for seg in sp.get("segments").and_then(|v| v.as_array()).map_or(&Vec::new(), |v| v) {
            let a = seg.get("start_ms").and_then(|v| v.as_i64()).unwrap_or(0);
            let b = seg.get("end_ms").and_then(|v| v.as_i64()).unwrap_or(0);
            let overlap = (end_ms.min(b) - start_ms.max(a)).max(0) as f64;
            if overlap > 0.0 && best.as_ref().map(|(_, o)| overlap > *o).unwrap_or(true) {
                best = Some((label.clone(), overlap));
            }
        }
    }
    best.map(|(label, _)| label)
}

fn find_speaker_at_any(results: &[&Value], start_ms: i64, end_ms: i64) -> Option<String> {
    let mut best: Option<(String, f64)> = None;
    for result in results {
        let Some(label) = find_speaker_at(Some(*result), start_ms, end_ms) else { continue };
        // find_speaker_at zaten en iyi overlap'i seçti; burada sadece ilk bulunanı değil,
        // tekrar ölçerek global en iyiyi bul.
        if let Some(speakers) = result.get("speakers").and_then(|v| v.as_array()) {
            for sp in speakers {
                let raw = sp.get("label").and_then(|v| v.as_str()).unwrap_or("");
                let Some(l) = speaker_label(raw) else { continue };
                if l != label { continue; }
                for seg in sp.get("segments").and_then(|v| v.as_array()).map_or(&Vec::new(), |v| v) {
                    let a = seg.get("start_ms").and_then(|v| v.as_i64()).unwrap_or(0);
                    let b = seg.get("end_ms").and_then(|v| v.as_i64()).unwrap_or(0);
                    let overlap = (end_ms.min(b) - start_ms.max(a)).max(0) as f64;
                    if overlap > 0.0 && best.as_ref().map(|(_, o)| overlap > *o).unwrap_or(true) {
                        best = Some((label.clone(), overlap));
                    }
                }
            }
        }
    }
    best.map(|(label, _)| label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dub_core::{Project, ProjectStatus};

    fn project(db: &Database) -> ProjectId {
        let id = ProjectId::new();
        let p = Project {
            id, title: "t".into(), source_lang: "en".into(), target_lang: "tr".into(),
            status: ProjectStatus::Draft, qc_mode: QcMode::Balanced, settings: json!({}),
            created_at: now_ms(), updated_at: now_ms(),
        };
        db.create_project(&p).unwrap();
        id
    }

    #[test]
    fn idempotency_is_stable() {
        let a = idempotency_key(Stage::Asr, "chunk:0", &json!({"a": 1, "b": 2}), &["sha".into()]);
        let b = idempotency_key(Stage::Asr, "chunk:0", &json!({"b": 2, "a": 1}), &["sha".into()]);
        assert_eq!(a, b);
        let c = idempotency_key(Stage::Asr, "chunk:1", &json!({"a": 1, "b": 2}), &["sha".into()]);
        assert_ne!(a, c);
    }

    #[test]
    fn creates_chunk_tasks_with_dependencies() {
        let db = Arc::new(Database::in_memory().unwrap());
        let id = project(&db);
        let p = PipelineEngine { db };
        p.create_media_tasks(id, "/tmp/movie.mkv", 250_000).unwrap();
        let tasks = p.db.list_tasks(Some(id)).unwrap();
        assert_eq!(tasks.iter().filter(|t| t.stage == Stage::Asr).count(), 3);
        let diarize: Vec<_> = tasks.iter().filter(|t| t.stage == Stage::Diarize).collect();
        assert_eq!(diarize.len(), 1);
        assert_eq!(diarize[0].params.get("start_ms").and_then(|v| v.as_i64()), Some(0));
        assert_eq!(diarize[0].params.get("end_ms").and_then(|v| v.as_i64()), Some(250_000));
        assert!(tasks.iter().any(|t| t.stage == Stage::Separate));
    }

    #[test]
    fn recognition_creates_translation_tasks() {
        let db = Arc::new(Database::in_memory().unwrap());
        let id = project(&db);
        let p = PipelineEngine { db: db.clone() };
        p.create_media_tasks(id, "/tmp/movie.mkv", 60_000).unwrap();
        let tasks = db.list_tasks(Some(id)).unwrap();
        for t in tasks.iter().filter(|t| t.stage == Stage::Asr || t.stage == Stage::Diarize) {
            let result = if t.stage == Stage::Asr {
                json!({"language": "en", "segments": [
                    {"start_ms": 100, "end_ms": 1000, "text": "Hello", "confidence": 0.9,
                     "words": [{"word":"Hello","start_ms":100,"end_ms":1000}]},
                    {"start_ms": 6000, "end_ms": 7000, "text": "Bye", "confidence": 0.9, "words": []}
                ]})
            } else {
                json!({"speakers": [{"label": "SPEAKER_00", "segments": [{"start_ms": 0, "end_ms": 8000}], "embedding": []}]})
            };
            db.set_task_result(t.id, &result).unwrap();
        }
        p.finalize_recognition(id, &QcMode::Balanced).unwrap();
        assert_eq!(db.list_segments(id).unwrap().len(), 2);
        assert_eq!(db.list_scenes(id).unwrap().len(), 2);
        let tasks = db.list_tasks(Some(id)).unwrap();
        assert_eq!(tasks.iter().filter(|t| t.stage == Stage::Translate).count(), 2);
        assert_eq!(tasks.iter().filter(|t| t.stage == Stage::Tts).count(), 2);
        assert_eq!(tasks.iter().filter(|t| t.stage == Stage::SyncMix).count(), 2);
        // SyncMix görevleri Enhance tamamlanmadan ready listesinde görünmemeli.
        let ready = db.list_ready_tasks(50).unwrap();
        assert!(ready.iter().all(|t| t.stage != Stage::SyncMix));
        assert!(ready.iter().all(|t| t.stage != Stage::Mux));
    }

    #[test]
    fn auto_qc_mode_accepts_pass_and_fixed() {
        let db = Arc::new(Database::in_memory().unwrap());
        let id = project(&db);
        let p = PipelineEngine { db: db.clone() };
        p.create_media_tasks(id, "/tmp/movie.mkv", 30_000).unwrap();
        let tasks = db.list_tasks(Some(id)).unwrap();
        for t in tasks.iter().filter(|t| t.stage == Stage::Asr || t.stage == Stage::Diarize) {
            let result = if t.stage == Stage::Asr {
                json!({"language": "en", "segments": [
                    {"start_ms": 100, "end_ms": 1000, "text": "Hello", "confidence": 0.9, "words": []}
                ]})
            } else {
                json!({"speakers": [{"label": "SPEAKER_00", "segments": [{"start_ms": 0, "end_ms": 2000}], "embedding": []}]})
            };
            db.set_task_result(t.id, &result).unwrap();
        }
        p.finalize_recognition(id, &QcMode::Auto).unwrap();
        let seg = &db.list_segments(id).unwrap()[0];
        p.apply_result(id, Stage::Translate, &seg.id, &json!({"text": "Merhaba"})).unwrap();
        p.apply_result(id, Stage::Qc, &seg.id, &json!({"verdict": "pass", "mode": "auto", "score": 950, "issues": []})).unwrap();
        let tr = db.current_translation(&seg.id).unwrap().unwrap();
        assert_eq!(tr.status, TranslationStatus::QcPassed);
    }

    #[test]
    fn auto_qc_applies_suggested_text() {
        let db = Arc::new(Database::in_memory().unwrap());
        let id = project(&db);
        let p = PipelineEngine { db: db.clone() };
        p.create_media_tasks(id, "/tmp/movie.mkv", 30_000).unwrap();
        let tasks = db.list_tasks(Some(id)).unwrap();
        for t in tasks.iter().filter(|t| t.stage == Stage::Asr || t.stage == Stage::Diarize) {
            let result = if t.stage == Stage::Asr {
                json!({"language": "en", "segments": [
                    {"start_ms": 100, "end_ms": 1000, "text": "Hello", "confidence": 0.9, "words": []}
                ]})
            } else {
                json!({"speakers": [{"label": "SPEAKER_00", "segments": [{"start_ms": 0, "end_ms": 2000}], "embedding": []}]})
            };
            db.set_task_result(t.id, &result).unwrap();
        }
        p.finalize_recognition(id, &QcMode::Auto).unwrap();
        let seg = &db.list_segments(id).unwrap()[0];
        p.apply_result(id, Stage::Translate, &seg.id, &json!({"text": "Merhaba"})).unwrap();
        p.apply_result(id, Stage::Qc, &seg.id, &json!({
            "verdict": "fixed",
            "mode": "auto",
            "score": 850,
            "issues": [{"code": "tone", "severity": "minor", "message": "doğal değil"}],
            "suggested_text": "Selam"
        })).unwrap();
        let tr = db.current_translation(&seg.id).unwrap().unwrap();
        assert_eq!(tr.text, "Selam");
        assert_eq!(tr.status, TranslationStatus::QcPassed);
    }

    #[test]
    fn asr_chunks_are_ordered_by_chunk_index() {
        let db = Arc::new(Database::in_memory().unwrap());
        let id = project(&db);
        let p = PipelineEngine { db: db.clone() };
        p.create_media_tasks(id, "/tmp/movie.mkv", 200_000).unwrap();
        let mut tasks = db.list_tasks(Some(id)).unwrap();
        // Ters sırada tamamla: chunk:1 önce, chunk:0 sonra.
        tasks.sort_by(|a, b| b.unit_key.cmp(&a.unit_key));
        for t in tasks.iter().filter(|t| t.stage == Stage::Asr || t.stage == Stage::Diarize) {
            let chunk = t.params.get("chunk").and_then(|v| v.as_i64()).unwrap();
            let result = if t.stage == Stage::Asr {
                json!({"language": "en", "segments": [
                    {"start_ms": chunk * 120_000 + 100, "end_ms": chunk * 120_000 + 1000,
                     "text": format!("Chunk {chunk}"), "confidence": 0.9, "words": []}
                ]})
            } else {
                json!({"speakers": []})
            };
            db.set_task_result(t.id, &result).unwrap();
        }
        p.finalize_recognition(id, &QcMode::Balanced).unwrap();
        let segs = db.list_segments(id).unwrap();
        assert_eq!(segs[0].source_text, "Chunk 0");
        assert_eq!(segs[1].source_text, "Chunk 1");
    }
}
