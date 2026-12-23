use dub_core::{
    now_ms, Artifact, Character, MediaAsset, ProgressSnapshot, Project, ProjectId,
    ProjectStatus, QcIssue, QcMode, QcReview, Scene, Segment, Speaker, Translation,
    TranslationStatus, WordTiming,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

use crate::db::{json_str, parse_json, Database};

impl Database {
    // ---------- Projeler ----------
    pub fn create_project(&self, p: &Project) -> dub_core::Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO projects(id,title,source_lang,target_lang,status,qc_mode,settings_json,created_at,updated_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![
                    p.id.to_string(), p.title, p.source_lang, p.target_lang,
                    status_str(&p.status), qc_str(&p.qc_mode), json_str(&p.settings), p.created_at, p.updated_at
                ],
            )?;
            let snap = ProgressSnapshot::empty(p.id, 0);
            c.execute(
                "INSERT INTO progress_snapshots(project_id,snapshot_json,updated_at) VALUES(?1,?2,?3)",
                params![p.id.to_string(), json_str(&serde_json::to_value(&snap)?), snap.updated_at],
            )?;
            Ok(())
        })
    }

    pub fn get_project(&self, id: ProjectId) -> dub_core::Result<Option<Project>> {
        self.with(|c| {
            c.query_row("SELECT * FROM projects WHERE id=?1", params![id.to_string()], row_project)
                .optional()
                .map_err(Into::into)
        })
    }

    pub fn list_projects(&self) -> dub_core::Result<Vec<Project>> {
        self.with(|c| {
            let mut st = c.prepare("SELECT * FROM projects ORDER BY updated_at DESC")?;
            let rows = st.query_map([], row_project)?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
        })
    }

    pub fn update_project(&self, p: &Project) -> dub_core::Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE projects SET title=?2, source_lang=?3, target_lang=?4, status=?5, qc_mode=?6,
                 settings_json=?7, updated_at=?8 WHERE id=?1",
                params![
                    p.id.to_string(), p.title, p.source_lang, p.target_lang, status_str(&p.status),
                    qc_str(&p.qc_mode), json_str(&p.settings), now_ms()
                ],
            )?;
            Ok(())
        })
    }

    pub fn set_project_status(&self, id: ProjectId, status: ProjectStatus) -> dub_core::Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE projects SET status=?2, updated_at=?3 WHERE id=?1",
                params![id.to_string(), status_str(&status), now_ms()],
            )?;
            Ok(())
        })
    }

    pub fn delete_project(&self, id: ProjectId) -> dub_core::Result<()> {
        self.with(|c| {
            c.execute("DELETE FROM projects WHERE id=?1", params![id.to_string()])?;
            Ok(())
        })
    }

    // ---------- Medya ----------
    pub fn add_media(&self, m: &MediaAsset) -> dub_core::Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO media_assets(id,project_id,kind,path,sha256,size_bytes,duration_ms,streams_json,created_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)
                 ON CONFLICT(id) DO UPDATE SET path=excluded.path, sha256=excluded.sha256,
                 duration_ms=excluded.duration_ms, streams_json=excluded.streams_json",
                params![
                    m.id, m.project_id.to_string(), m.kind, m.path, m.sha256, m.size_bytes as i64,
                    m.duration_ms, json_str(&m.streams), now_ms()
                ],
            )?;
            Ok(())
        })
    }

    pub fn list_media(&self, project_id: ProjectId) -> dub_core::Result<Vec<MediaAsset>> {
        self.with(|c| {
            let mut st = c.prepare("SELECT * FROM media_assets WHERE project_id=?1 ORDER BY created_at")?;
            st.query_map(params![project_id.to_string()], row_media)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(Into::into)
        })
    }

    pub fn get_media_by_kind(&self, project_id: ProjectId, kind: &str) -> dub_core::Result<Option<MediaAsset>> {
        self.with(|c| {
            c.query_row(
                "SELECT * FROM media_assets WHERE project_id=?1 AND kind=?2 ORDER BY created_at DESC LIMIT 1",
                params![project_id.to_string(), kind],
                row_media,
            )
            .optional()
            .map_err(Into::into)
        })
    }

    // ---------- Sahne / konuşmacı / replik ----------
    pub fn add_scene(&self, s: &Scene) -> dub_core::Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO scenes(id,project_id,idx,start_ms,end_ms,summary,context_json)
                 VALUES(?1,?2,?3,?4,?5,?6,?7)
                 ON CONFLICT(project_id,idx) DO UPDATE SET start_ms=excluded.start_ms,end_ms=excluded.end_ms,
                 summary=excluded.summary,context_json=excluded.context_json",
                params![
                    s.id, s.project_id.to_string(), s.idx, s.start_ms, s.end_ms, s.summary, json_str(&s.context)
                ],
            )?;
            Ok(())
        })
    }

    pub fn list_scenes(&self, project_id: ProjectId) -> dub_core::Result<Vec<Scene>> {
        self.with(|c| {
            let mut st = c.prepare("SELECT * FROM scenes WHERE project_id=?1 ORDER BY idx")?;
            st.query_map(params![project_id.to_string()], row_scene)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(Into::into)
        })
    }

    pub fn add_speaker(&self, s: &Speaker) -> dub_core::Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO speakers(id,project_id,label,embedding_blob,character_id)
                 VALUES(?1,?2,?3,?4,?5)
                 ON CONFLICT(project_id,label) DO UPDATE SET embedding_blob=excluded.embedding_blob,
                 character_id=COALESCE(excluded.character_id,speakers.character_id)",
                params![
                    s.id, s.project_id.to_string(), s.label,
                    s.embedding.as_ref().map(|v| serde_json::to_string(v).unwrap_or_default()),
                    s.character_id
                ],
            )?;
            Ok(())
        })
    }

    pub fn list_speakers(&self, project_id: ProjectId) -> dub_core::Result<Vec<Speaker>> {
        self.with(|c| {
            let mut st = c.prepare("SELECT * FROM speakers WHERE project_id=?1 ORDER BY label")?;
            st.query_map(params![project_id.to_string()], row_speaker)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(Into::into)
        })
    }

    pub fn assign_speaker_character(&self, speaker_id: &str, character_id: Option<&str>) -> dub_core::Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE speakers SET character_id=?2 WHERE id=?1",
                params![speaker_id, character_id],
            )?;
            if let Some(cid) = character_id {
                c.execute(
                    "UPDATE segments SET character_id=?2 WHERE speaker_id=?1",
                    params![speaker_id, cid],
                )?;
            }
            Ok(())
        })
    }

    pub fn add_segments(&self, segments: &[Segment]) -> dub_core::Result<()> {
        self.transaction(|c| {
            for s in segments {
                c.execute(
                    "INSERT INTO segments(id,project_id,scene_id,idx,start_ms,end_ms,speaker_id,character_id,
                     source_text,source_lang,confidence,words_json,audio_ref,status)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)
                     ON CONFLICT(project_id,idx) DO UPDATE SET start_ms=excluded.start_ms,end_ms=excluded.end_ms,
                     source_text=excluded.source_text,speaker_id=excluded.speaker_id,
                     confidence=excluded.confidence,words_json=excluded.words_json,status=excluded.status",
                    params![
                        s.id, s.project_id.to_string(), s.scene_id, s.idx, s.start_ms, s.end_ms,
                        s.speaker_id, s.character_id, s.source_text, s.source_lang, s.confidence,
                        json_str(&serde_json::to_value(&s.words)?), s.audio_ref, s.status
                    ],
                )?;
            }
            Ok(())
        })
    }

    pub fn get_segment(&self, id: &str) -> dub_core::Result<Option<Segment>> {
        self.with(|c| {
            c.query_row("SELECT * FROM segments WHERE id=?1", params![id], row_segment)
                .optional()
                .map_err(Into::into)
        })
    }

    pub fn list_segments(&self, project_id: ProjectId) -> dub_core::Result<Vec<Segment>> {
        self.with(|c| {
            let mut st = c.prepare("SELECT * FROM segments WHERE project_id=?1 ORDER BY idx")?;
            st.query_map(params![project_id.to_string()], row_segment)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(Into::into)
        })
    }

    pub fn update_segment_status(&self, id: &str, status: &str) -> dub_core::Result<()> {
        self.with(|c| {
            c.execute("UPDATE segments SET status=?2 WHERE id=?1", params![id, status])?;
            Ok(())
        })
    }

    // ---------- Karakterler ----------
    pub fn upsert_character(&self, ch: &Character) -> dub_core::Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO characters(id,project_id,name,gender,estimated_traits_json,speech_style,
                 emotional_tone,voice_id,voice_params_json,voice_sample_asset,consent_confirmed,created_at,updated_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)
                 ON CONFLICT(id) DO UPDATE SET name=excluded.name,gender=excluded.gender,
                 estimated_traits_json=excluded.estimated_traits_json,speech_style=excluded.speech_style,
                 emotional_tone=excluded.emotional_tone,voice_id=excluded.voice_id,
                 voice_params_json=excluded.voice_params_json,voice_sample_asset=excluded.voice_sample_asset,
                 consent_confirmed=excluded.consent_confirmed,updated_at=excluded.updated_at",
                params![
                    ch.id, ch.project_id.to_string(), ch.name, ch.gender, json_str(&ch.estimated_traits),
                    ch.speech_style, ch.emotional_tone, ch.voice_id, json_str(&ch.voice_params),
                    ch.voice_sample_asset, ch.consent_confirmed as i64, ch.created_at, ch.updated_at
                ],
            )?;
            Ok(())
        })
    }

    pub fn list_characters(&self, project_id: ProjectId) -> dub_core::Result<Vec<Character>> {
        self.with(|c| {
            let mut st = c.prepare("SELECT * FROM characters WHERE project_id=?1 ORDER BY name")?;
            st.query_map(params![project_id.to_string()], row_character)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(Into::into)
        })
    }

    pub fn get_character(&self, id: &str) -> dub_core::Result<Option<Character>> {
        self.with(|c| {
            c.query_row("SELECT * FROM characters WHERE id=?1", params![id], row_character)
                .optional()
                .map_err(Into::into)
        })
    }

    // ---------- Çeviri / QC / TM / Sözlük ----------
    pub fn upsert_translation(&self, t: &Translation) -> dub_core::Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE translations SET is_current=0 WHERE segment_id=?1",
                params![t.segment_id],
            )?;
            c.execute(
                "INSERT INTO translations(id,segment_id,target_lang,text,status,model_id,prompt_version,
                 source_hash,is_current,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                params![
                    t.id, t.segment_id, t.target_lang, t.text, translation_str(&t.status), t.model_id,
                    t.prompt_version, t.source_hash, t.is_current as i64, t.created_at, t.updated_at
                ],
            )?;
            c.execute(
                "INSERT INTO translation_versions(id,translation_id,text,editor,note,created_at)
                 VALUES(?1,?2,?3,?4,?5,?6)",
                params![
                    format!("tver-{}", uuid::Uuid::now_v7()), t.id, t.text,
                    t.model_id.as_deref().unwrap_or("ai"), "initial", now_ms()
                ],
            )?;
            Ok(())
        })
    }

    pub fn current_translation(&self, segment_id: &str) -> dub_core::Result<Option<Translation>> {
        self.with(|c| {
            c.query_row(
                "SELECT * FROM translations WHERE segment_id=?1 AND is_current=1 ORDER BY updated_at DESC LIMIT 1",
                params![segment_id],
                row_translation,
            )
            .optional()
            .map_err(Into::into)
        })
    }

    pub fn list_current_translations(&self, project_id: ProjectId) -> dub_core::Result<Vec<(Segment, Option<Translation>)>> {
        let segs = self.list_segments(project_id)?;
        segs.into_iter()
            .map(|s| {
                let t = self.current_translation(&s.id)?;
                Ok((s, t))
            })
            .collect()
    }

    pub fn set_translation_status(&self, id: &str, status: TranslationStatus) -> dub_core::Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE translations SET status=?2, updated_at=?3 WHERE id=?1",
                params![id, translation_str(&status), now_ms()],
            )?;
            Ok(())
        })
    }

    pub fn add_translation_version(&self, translation_id: &str, text: &str, editor: &str, note: Option<&str>) -> dub_core::Result<()> {
        let now = now_ms();
        let version_id = format!("tver-{}", uuid::Uuid::now_v7());
        self.with(|c| {
            // İki ayrı deyim: çoklu SQL içinde paylaşılan ?N indeksleri
            // rusqlite'da yanlış parametre sayısına yol açıyordu.
            c.execute(
                "UPDATE translations SET text=?1, updated_at=?2 WHERE id=?3",
                params![text, now, translation_id],
            )?;
            c.execute(
                "INSERT INTO translation_versions(id,translation_id,text,editor,note,created_at)
                 VALUES(?1,?2,?3,?4,?5,?6)",
                params![version_id, translation_id, text, editor, note, now],
            )?;
            Ok(())
        })
    }

    pub fn add_qc_review(&self, r: &QcReview) -> dub_core::Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO qc_reviews(id,translation_id,model_id,mode,verdict,score,issues_json,checked_against_json,created_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![
                    r.id, r.translation_id, r.model_id, qc_str(&r.mode), r.verdict, r.score,
                    json_str(&serde_json::to_value(&r.issues)?), json_str(&r.checked_against), r.created_at
                ],
            )?;
            Ok(())
        })
    }

    pub fn add_tm_entry(
        &self,
        project_id: Option<ProjectId>,
        source_lang: &str,
        target_lang: &str,
        source_text: &str,
        source_hash: &str,
        target_text: &str,
        context_hash: &str,
        approved_by: &str,
    ) -> dub_core::Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO tm_entries(id,project_id,source_lang,target_lang,source_text,source_hash,
                 target_text,approved_by,context_hash,created_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
                 ON CONFLICT(source_lang,target_lang,source_hash,context_hash)
                 DO UPDATE SET target_text=excluded.target_text, last_used_at=excluded.created_at",
                params![
                    format!("tm-{}", uuid::Uuid::now_v7()), project_id.map(|p| p.to_string()),
                    source_lang, target_lang, source_text, source_hash, target_text, approved_by,
                    context_hash, now_ms()
                ],
            )?;
            Ok(())
        })
    }

    pub fn lookup_tm(&self, project_id: Option<ProjectId>, source_lang: &str, target_lang: &str, source_hash: &str, context_hash: &str) -> dub_core::Result<Option<String>> {
        self.with(|c| {
            let found = c.query_row(
                "SELECT target_text FROM tm_entries WHERE source_lang=?1 AND target_lang=?2 AND source_hash=?3
                 AND (project_id IS ?4 OR project_id IS NULL) ORDER BY (project_id IS ?4) DESC LIMIT 1",
                params![source_lang, target_lang, source_hash, project_id.map(|p| p.to_string())],
                |r| r.get::<_, String>(0),
            ).optional()?;
            if found.is_some() {
                let _ = context_hash;
            }
            Ok(found)
        })
    }

    pub fn add_glossary_term(
        &self,
        project_id: Option<ProjectId>,
        source_term: &str,
        target_term: &str,
        term_type: Option<&str>,
        locked: bool,
    ) -> dub_core::Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO glossary_terms(id,project_id,source_term,target_term,target_lang,term_type,locked,created_at,updated_at)
                 VALUES(?1,?2,?3,?4,'tr',?5,?6,?7,?7)
                 ON CONFLICT(COALESCE(project_id,''),source_term,target_lang)
                 DO UPDATE SET target_term=excluded.target_term, term_type=excluded.term_type,
                 locked=excluded.locked, updated_at=excluded.updated_at",
                params![
                    format!("gl-{}", uuid::Uuid::now_v7()), project_id.map(|p| p.to_string()),
                    source_term, target_term, term_type, locked as i64, now_ms()
                ],
            )?;
            Ok(())
        })
    }

    pub fn list_glossary(&self, project_id: ProjectId) -> dub_core::Result<Vec<(String, String, bool)>> {
        self.with(|c| {
            let mut st = c.prepare(
                "SELECT source_term,target_term,locked FROM glossary_terms
                 WHERE project_id=?1 OR project_id IS NULL ORDER BY source_term",
            )?;
            st.query_map(params![project_id.to_string()], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0))
            })?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(Into::into)
        })
    }

    // ---------- Artefaktlar ----------
    pub fn register_artifact(&self, sha256: &str, kind: &str, size_bytes: u64, mime: Option<&str>, path: &str) -> dub_core::Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO artifacts(sha256,kind,size_bytes,mime,path,created_at,verified_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?6)
                 ON CONFLICT(sha256) DO UPDATE SET path=excluded.path, verified_at=excluded.verified_at",
                params![sha256, kind, size_bytes as i64, mime, path, now_ms()],
            )?;
            Ok(())
        })
    }

    pub fn get_artifact(&self, sha256: &str) -> dub_core::Result<Option<Artifact>> {
        self.with(|c| {
            c.query_row("SELECT * FROM artifacts WHERE sha256=?1", params![sha256], |r| {
                Ok(Artifact {
                    sha256: r.get(0)?,
                    kind: r.get(1)?,
                    size_bytes: r.get::<_, i64>(2)? as u64,
                    mime: r.get(3)?,
                    path: r.get(4)?,
                })
            })
            .optional()
            .map_err(Into::into)
        })
    }

    // ---------- İlerleme ----------
    pub fn save_progress(&self, p: &ProgressSnapshot) -> dub_core::Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO progress_snapshots(project_id,snapshot_json,updated_at) VALUES(?1,?2,?3)
                 ON CONFLICT(project_id) DO UPDATE SET snapshot_json=excluded.snapshot_json, updated_at=excluded.updated_at",
                params![p.project_id.to_string(), json_str(&serde_json::to_value(p)?), p.updated_at],
            )?;
            Ok(())
        })
    }

    pub fn load_progress(&self, project_id: ProjectId) -> dub_core::Result<ProgressSnapshot> {
        self.with(|c| {
            let s: String = c.query_row(
                "SELECT snapshot_json FROM progress_snapshots WHERE project_id=?1",
                params![project_id.to_string()],
                |r| r.get(0),
            )?;
            parse_json(&s)
        })
    }
}

// ---------- Satır dönüştürücüler ----------
fn status_str(s: &ProjectStatus) -> &'static str {
    match s {
        ProjectStatus::Draft => "draft",
        ProjectStatus::Processing => "processing",
        ProjectStatus::AwaitingReview => "awaiting_review",
        ProjectStatus::Completed => "completed",
        ProjectStatus::Failed => "failed",
        ProjectStatus::Archived => "archived",
    }
}

pub fn parse_status(s: &str) -> ProjectStatus {
    match s {
        "processing" => ProjectStatus::Processing,
        "awaiting_review" => ProjectStatus::AwaitingReview,
        "completed" => ProjectStatus::Completed,
        "failed" => ProjectStatus::Failed,
        "archived" => ProjectStatus::Archived,
        _ => ProjectStatus::Draft,
    }
}

pub fn qc_str(m: &QcMode) -> &'static str {
    match m {
        QcMode::Strict => "strict",
        QcMode::Balanced => "balanced",
        QcMode::Auto => "auto",
    }
}

pub fn parse_qc(s: &str) -> QcMode {
    match s {
        "strict" => QcMode::Strict,
        "auto" => QcMode::Auto,
        _ => QcMode::Balanced,
    }
}

fn translation_str(s: &TranslationStatus) -> &'static str {
    match s {
        TranslationStatus::Draft => "draft",
        TranslationStatus::QcPending => "qc_pending",
        TranslationStatus::QcPassed => "qc_passed",
        TranslationStatus::QcFlagged => "qc_flagged",
        TranslationStatus::NeedsReview => "needs_review",
        TranslationStatus::Approved => "approved",
        TranslationStatus::Rejected => "rejected",
    }
}

pub fn parse_translation_status(s: &str) -> TranslationStatus {
    match s {
        "qc_pending" => TranslationStatus::QcPending,
        "qc_passed" => TranslationStatus::QcPassed,
        "qc_flagged" => TranslationStatus::QcFlagged,
        "needs_review" => TranslationStatus::NeedsReview,
        "approved" => TranslationStatus::Approved,
        "rejected" => TranslationStatus::Rejected,
        _ => TranslationStatus::Draft,
    }
}

fn row_project(r: &rusqlite::Row<'_>) -> rusqlite::Result<Project> {
    let id: String = r.get(0)?;
    Ok(Project {
        id: ProjectId::parse(&id).map_err(|_e| rusqlite::Error::InvalidQuery)?,
        title: r.get(1)?,
        source_lang: r.get(2)?,
        target_lang: r.get(3)?,
        status: parse_status(&r.get::<_, String>(4)?),
        qc_mode: parse_qc(&r.get::<_, String>(5)?),
        settings: parse_json(&r.get::<_, String>(6)?).unwrap_or(Value::Null),
        created_at: r.get(7)?,
        updated_at: r.get(8)?,
    })
}

fn row_media(r: &rusqlite::Row<'_>) -> rusqlite::Result<MediaAsset> {
    let pid: String = r.get(1)?;
    Ok(MediaAsset {
        id: r.get(0)?,
        project_id: ProjectId::parse(&pid).map_err(|_e| rusqlite::Error::InvalidQuery)?,
        kind: r.get(2)?,
        path: r.get(3)?,
        sha256: r.get(4)?,
        size_bytes: r.get::<_, i64>(5)? as u64,
        duration_ms: r.get(6)?,
        streams: parse_json(&r.get::<_, String>(7)?).unwrap_or(Value::Null),
    })
}

fn row_scene(r: &rusqlite::Row<'_>) -> rusqlite::Result<Scene> {
    let pid: String = r.get(1)?;
    Ok(Scene {
        id: r.get(0)?,
        project_id: ProjectId::parse(&pid).map_err(|_e| rusqlite::Error::InvalidQuery)?,
        idx: r.get(2)?,
        start_ms: r.get(3)?,
        end_ms: r.get(4)?,
        summary: r.get(5)?,
        context: parse_json(&r.get::<_, String>(6)?).unwrap_or(Value::Null),
    })
}

fn row_speaker(r: &rusqlite::Row<'_>) -> rusqlite::Result<Speaker> {
    let pid: String = r.get(1)?;
    let emb: Option<String> = r.get(3)?;
    Ok(Speaker {
        id: r.get(0)?,
        project_id: ProjectId::parse(&pid).map_err(|_e| rusqlite::Error::InvalidQuery)?,
        label: r.get(2)?,
        embedding: emb.and_then(|s| serde_json::from_str(&s).ok()),
        character_id: r.get(4)?,
    })
}

fn row_segment(r: &rusqlite::Row<'_>) -> rusqlite::Result<Segment> {
    let pid: String = r.get(1)?;
    Ok(Segment {
        id: r.get(0)?,
        project_id: ProjectId::parse(&pid).map_err(|_e| rusqlite::Error::InvalidQuery)?,
        scene_id: r.get(2)?,
        idx: r.get(3)?,
        start_ms: r.get(4)?,
        end_ms: r.get(5)?,
        speaker_id: r.get(6)?,
        character_id: r.get(7)?,
        source_text: r.get(8)?,
        source_lang: r.get(9)?,
        confidence: r.get(10)?,
        words: parse_json(&r.get::<_, String>(11)?).unwrap_or(Value::Null).as_array()
            .cloned().and_then(|v| serde_json::from_value::<Vec<WordTiming>>(Value::Array(v)).ok())
            .unwrap_or_default(),
        audio_ref: r.get(12)?,
        status: r.get(13)?,
    })
}

fn row_character(r: &rusqlite::Row<'_>) -> rusqlite::Result<Character> {
    let pid: String = r.get(1)?;
    Ok(Character {
        id: r.get(0)?,
        project_id: ProjectId::parse(&pid).map_err(|_e| rusqlite::Error::InvalidQuery)?,
        name: r.get(2)?,
        gender: r.get(3)?,
        estimated_traits: parse_json(&r.get::<_, String>(4)?).unwrap_or(Value::Null),
        speech_style: r.get(5)?,
        emotional_tone: r.get(6)?,
        voice_id: r.get(7)?,
        voice_params: parse_json(&r.get::<_, String>(8)?).unwrap_or(Value::Null),
        voice_sample_asset: r.get(9)?,
        consent_confirmed: r.get::<_, i64>(10)? != 0,
        created_at: r.get(11)?,
        updated_at: r.get(12)?,
    })
}

fn row_translation(r: &rusqlite::Row<'_>) -> rusqlite::Result<Translation> {
    Ok(Translation {
        id: r.get(0)?,
        segment_id: r.get(1)?,
        target_lang: r.get(2)?,
        text: r.get(3)?,
        status: parse_translation_status(&r.get::<_, String>(4)?),
        model_id: r.get(5)?,
        prompt_version: r.get(6)?,
        source_hash: r.get(7)?,
        is_current: r.get::<_, i64>(8)? != 0,
        created_at: r.get(9)?,
        updated_at: r.get(10)?,
    })
}

#[allow(dead_code)]
fn parse_issues(s: &str) -> Vec<QcIssue> {
    serde_json::from_str(s).unwrap_or_default()
}

#[allow(dead_code)]
fn _unused(_c: &Connection) {}
