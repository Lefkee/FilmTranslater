use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
 
use crate::{NodeId, ProjectId, TaskId};
 
pub type Json = serde_json::Value;
 
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProjectStatus {
    Draft,
    Processing,
    AwaitingReview,
    Completed,
    Failed,
    Archived,
}
 
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum QcMode {
    Strict,
    #[default]
    Balanced,
    Auto,
}
 
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub title: String,
    pub source_lang: String,
    pub target_lang: String,
    pub status: ProjectStatus,
    pub qc_mode: QcMode,
    pub settings: Json,
    pub created_at: i64,
    pub updated_at: i64,
}
 
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MediaAsset {
    pub id: String,
    pub project_id: ProjectId,
    pub kind: String,
    pub path: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub duration_ms: i64,
    pub streams: Json,
}
 
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Scene {
    pub id: String,
    pub project_id: ProjectId,
    pub idx: i64,
    pub start_ms: i64,
    pub end_ms: i64,
    pub summary: Option<String>,
    pub context: Json,
}
 
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Speaker {
    pub id: String,
    pub project_id: ProjectId,
    pub label: String,
    pub embedding: Option<Vec<f32>>,
    pub character_id: Option<String>,
}
 
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WordTiming {
    pub word: String,
    pub start_ms: i64,
    pub end_ms: i64,
}
 
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Segment {
    pub id: String,
    pub project_id: ProjectId,
    pub scene_id: Option<String>,
    pub idx: i64,
    pub start_ms: i64,
    pub end_ms: i64,
    pub speaker_id: Option<String>,
    pub character_id: Option<String>,
    pub source_text: String,
    pub source_lang: Option<String>,
    pub confidence: Option<f64>,
    pub words: Vec<WordTiming>,
    pub audio_ref: Option<String>,
    pub status: String,
}
 
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Character {
    pub id: String,
    pub project_id: ProjectId,
    pub name: String,
    pub gender: Option<String>,
    pub estimated_traits: Json,
    pub speech_style: Option<String>,
    pub emotional_tone: Option<String>,
    pub voice_id: Option<String>,
    pub voice_params: Json,
    pub voice_sample_asset: Option<String>,
    pub consent_confirmed: bool,
    pub created_at: i64,
    pub updated_at: i64,
}
 
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TranslationStatus {
    Draft,
    QcPending,
    QcPassed,
    QcFlagged,
    NeedsReview,
    Approved,
    Rejected,
}
 
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Translation {
    pub id: String,
    pub segment_id: String,
    pub target_lang: String,
    pub text: String,
    pub status: TranslationStatus,
    pub model_id: Option<String>,
    pub prompt_version: String,
    pub source_hash: String,
    pub is_current: bool,
    pub created_at: i64,
    pub updated_at: i64,
}
 
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct QcIssue {
    pub kind: String,
    pub severity: String,
    pub explanation: String,
    pub suggestion: Option<String>,
}
 
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct QcReview {
    pub id: String,
    pub translation_id: String,
    pub model_id: Option<String>,
    pub mode: QcMode,
    pub verdict: String,
    pub score: i64,
    pub issues: Vec<QcIssue>,
    pub checked_against: Json,
    pub created_at: i64,
}
 
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    MediaProbe,
    Separate,
    Asr,
    Diarize,
    Context,
    Translate,
    Qc,
    Tts,
    Enhance,
    VideoGen,
    SyncMix,
    Mux,
}
 
impl Stage {
    pub fn as_str(self) -> &'static str {
        match self {
            Stage::MediaProbe => "media_probe",
            Stage::Separate => "separate",
            Stage::Asr => "asr",
            Stage::Diarize => "diarize",
            Stage::Context => "context",
            Stage::Translate => "translate",
            Stage::Qc => "qc",
            Stage::Tts => "tts",
            Stage::Enhance => "enhance",
            Stage::VideoGen => "video_gen",
            Stage::SyncMix => "sync_mix",
            Stage::Mux => "mux",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "media_probe" => Stage::MediaProbe,
            "separate" => Stage::Separate,
            "asr" => Stage::Asr,
            "diarize" => Stage::Diarize,
            "context" => Stage::Context,
            "translate" => Stage::Translate,
            "qc" => Stage::Qc,
            "tts" => Stage::Tts,
            "enhance" => Stage::Enhance,
            "video_gen" | "videogen" => Stage::VideoGen,
            "sync_mix" => Stage::SyncMix,
            "mux" => Stage::Mux,
            _ => return None,
        })
    }
    /// Ana dublaj hattı. VideoGen bağımsız bir işlem olduğu için sıralı aşamalara dahil değildir.
    pub fn all() -> [Stage; 11] {
        [
            Stage::MediaProbe, Stage::Separate, Stage::Asr, Stage::Diarize,
            Stage::Context, Stage::Translate, Stage::Qc, Stage::Tts,
            Stage::Enhance, Stage::SyncMix, Stage::Mux,
        ]
    }
}
 
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Blocked,
    Ready,
    Leased,
    Running,
    Done,
    Failed,
    Retrying,
    Cancelled,
    Superseded,
}
 
impl TaskState {
    pub fn as_str(&self) -> &'static str {
        match self {
            TaskState::Blocked => "blocked",
            TaskState::Ready => "ready",
            TaskState::Leased => "leased",
            TaskState::Running => "running",
            TaskState::Done => "done",
            TaskState::Failed => "failed",
            TaskState::Retrying => "retrying",
            TaskState::Cancelled => "cancelled",
            TaskState::Superseded => "superseded",
        }
    }
    pub fn parse(s: &str) -> Self {
        match s {
            "ready" => TaskState::Ready,
            "leased" => TaskState::Leased,
            "running" => TaskState::Running,
            "done" => TaskState::Done,
            "failed" => TaskState::Failed,
            "retrying" => TaskState::Retrying,
            "cancelled" => TaskState::Cancelled,
            "superseded" => TaskState::Superseded,
            _ => TaskState::Blocked,
        }
    }
}
 
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Task {
    pub id: TaskId,
    pub project_id: ProjectId,
    pub stage: Stage,
    pub unit_key: String,
    pub idempotency_key: String,
    pub state: TaskState,
    pub priority: i64,
    pub required_caps: Vec<String>,
    pub min_vram_mb: i64,
    pub min_ram_mb: i64,
    pub input_artifacts: Vec<String>,
    pub output_artifacts: Vec<String>,
    pub params: Json,
    pub attempt_count: i64,
    pub max_attempts: i64,
    pub not_before: i64,
    pub result: Option<Json>,
    pub error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}
 
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaskProgress {
    pub task_id: TaskId,
    pub done_units: i64,
    pub total_units: i64,
    pub note: String,
}
 
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CapabilitySetting {
    pub capability: String,
    pub enabled: bool,
    pub max_concurrent: Option<i64>,
    pub priority_offset: i64,
    pub model_overrides: BTreeMap<String, String>,
    pub disabled_until: Option<i64>,
}
 
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Node {
    pub id: NodeId,
    pub display_name: String,
    pub role: String,
    pub status: String,
    pub address: Option<String>,
    pub last_seen_at: Option<i64>,
    pub capabilities: Vec<CapabilitySetting>,
    pub epoch: i64,
}
 
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Telemetry {
    pub node_id: NodeId,
    pub ts: i64,
    pub cpu_pct: f64,
    pub gpu_pct: f64,
    pub vram_used_mb: i64,
    pub vram_total_mb: i64,
    pub ram_used_mb: i64,
    pub ram_total_mb: i64,
    pub gpu_temp_c: f64,
    pub disk_read_bps: u64,
    pub disk_write_bps: u64,
    pub net_tx_bps: u64,
    pub net_rx_bps: u64,
    pub active_model: Option<String>,
    pub active_tasks: i64,
}
 
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelTurkishSupport {
    Native,
    Adapter,
    None,
    Unknown,
}
 
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub capability: String,
    pub version: String,
    pub source_url: Option<String>,
    pub sha256: String,
    pub size_bytes: u64,
    pub license: String,
    pub turkish_support: ModelTurkishSupport,
    pub min_vram_mb: i64,
    pub min_ram_mb: i64,
    pub runtime: String,
    pub notes: Option<String>,
}
 
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Artifact {
    pub sha256: String,
    pub kind: String,
    pub size_bytes: u64,
    pub mime: Option<String>,
    pub path: String,
}
 
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StageProgress {
    pub stage: Stage,
    pub done_units: i64,
    pub total_units: i64,
    pub active_units: i64,
    pub failed_units: i64,
    #[serde(default)]
    pub skipped: bool,
    #[serde(default)]
    pub sub_done: i64,
    #[serde(default)]
    pub sub_total: i64,
    #[serde(default)]
    pub sub_unit: String,
    #[serde(default)]
    pub active_note: Option<String>,
}
 
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProgressSnapshot {
    pub project_id: ProjectId,
    pub stages: Vec<StageProgress>,
    pub total_ms: i64,
    pub processed_ms: i64,
    pub recognized_segments: i64,
    pub translated_segments: i64,
    pub qc_passed_segments: i64,
    pub tts_segments: i64,
    pub mixed_ms: i64,
    pub eta_ms: Option<i64>,
    pub updated_at: i64,
}
 
impl ProgressSnapshot {
    pub fn empty(project_id: ProjectId, total_ms: i64) -> Self {
        Self {
            project_id,
            stages: Stage::all()
                .into_iter()
                .map(|s| StageProgress {
                    stage: s,
                    done_units: 0,
                    total_units: 0,
                    active_units: 0,
                    failed_units: 0,
                    skipped: false,
                    sub_done: 0,
                    sub_total: 0,
                    sub_unit: String::new(),
                    active_note: None,
                })
                .collect(),
            total_ms,
            processed_ms: 0,
            recognized_segments: 0,
            translated_segments: 0,
            qc_passed_segments: 0,
            tts_segments: 0,
            mixed_ms: 0,
            eta_ms: None,
            updated_at: crate::now_ms(),
        }
    }
}
 
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DomainEvent {
    ProjectCreated { project_id: ProjectId, title: String },
    TaskStateChanged { project_id: ProjectId, task_id: TaskId, stage: Stage, state: TaskState },
    TaskProgress { project_id: ProjectId, progress: TaskProgress },
    SegmentRecognized { project_id: ProjectId, count: i64 },
    TranslationUpdated { project_id: ProjectId, segment_id: String, status: TranslationStatus },
    QcCompleted { project_id: ProjectId, segment_id: String, verdict: String },
    CharacterUpdated { project_id: ProjectId, character_id: String },
    NodeChanged { node_id: NodeId, status: String },
    ModelChanged { model_id: String, status: String },
    Log { project_id: Option<ProjectId>, level: String, message: String },
}
 
