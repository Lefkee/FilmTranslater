pub const MIGRATION_V1: &str = r#"
CREATE TABLE IF NOT EXISTS projects (
  id TEXT PRIMARY KEY, title TEXT NOT NULL, source_lang TEXT NOT NULL, target_lang TEXT NOT NULL,
  status TEXT NOT NULL, qc_mode TEXT NOT NULL, settings_json TEXT NOT NULL DEFAULT '{}',
  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS media_assets (
  id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  kind TEXT NOT NULL, path TEXT NOT NULL, sha256 TEXT NOT NULL, size_bytes INTEGER NOT NULL,
  duration_ms INTEGER NOT NULL DEFAULT 0, streams_json TEXT NOT NULL DEFAULT '{}', created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_media_project ON media_assets(project_id, kind);
CREATE TABLE IF NOT EXISTS scenes (
  id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  idx INTEGER NOT NULL, start_ms INTEGER NOT NULL, end_ms INTEGER NOT NULL,
  summary TEXT, context_json TEXT NOT NULL DEFAULT '{}', UNIQUE(project_id, idx)
);
CREATE TABLE IF NOT EXISTS speakers (
  id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  label TEXT NOT NULL, embedding_blob TEXT, character_id TEXT, UNIQUE(project_id, label)
);
CREATE TABLE IF NOT EXISTS segments (
  id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  scene_id TEXT, idx INTEGER NOT NULL, start_ms INTEGER NOT NULL, end_ms INTEGER NOT NULL,
  speaker_id TEXT, character_id TEXT, source_text TEXT NOT NULL, source_lang TEXT,
  confidence REAL, words_json TEXT NOT NULL DEFAULT '[]', audio_ref TEXT,
  status TEXT NOT NULL DEFAULT 'asr_done', UNIQUE(project_id, idx)
);
CREATE INDEX IF NOT EXISTS idx_segments_project ON segments(project_id, idx);
CREATE TABLE IF NOT EXISTS characters (
  id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  name TEXT NOT NULL, gender TEXT, estimated_traits_json TEXT NOT NULL DEFAULT '{}',
  speech_style TEXT, emotional_tone TEXT, voice_id TEXT, voice_params_json TEXT NOT NULL DEFAULT '{}',
  voice_sample_asset TEXT, consent_confirmed INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS character_voice_history (
  id TEXT PRIMARY KEY, character_id TEXT NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
  voice_id TEXT NOT NULL, params_json TEXT NOT NULL DEFAULT '{}', reason TEXT, created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS translations (
  id TEXT PRIMARY KEY, segment_id TEXT NOT NULL REFERENCES segments(id) ON DELETE CASCADE,
  target_lang TEXT NOT NULL, text TEXT NOT NULL, status TEXT NOT NULL,
  model_id TEXT, prompt_version TEXT NOT NULL, source_hash TEXT NOT NULL,
  is_current INTEGER NOT NULL DEFAULT 1, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_translation_segment ON translations(segment_id, is_current);
CREATE TABLE IF NOT EXISTS translation_versions (
  id TEXT PRIMARY KEY, translation_id TEXT NOT NULL REFERENCES translations(id) ON DELETE CASCADE,
  text TEXT NOT NULL, editor TEXT NOT NULL, note TEXT, created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS tm_entries (
  id TEXT PRIMARY KEY, project_id TEXT REFERENCES projects(id) ON DELETE CASCADE,
  source_lang TEXT NOT NULL, target_lang TEXT NOT NULL, source_text TEXT NOT NULL,
  source_hash TEXT NOT NULL, target_text TEXT NOT NULL, approved_by TEXT NOT NULL,
  context_hash TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL, last_used_at INTEGER
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_tm_lookup ON tm_entries(source_lang, target_lang, source_hash, context_hash);
CREATE TABLE IF NOT EXISTS glossary_terms (
  id TEXT PRIMARY KEY, project_id TEXT REFERENCES projects(id) ON DELETE CASCADE,
  source_term TEXT NOT NULL, target_term TEXT NOT NULL, target_lang TEXT NOT NULL DEFAULT 'tr',
  term_type TEXT, note TEXT, locked INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_glossary_term ON glossary_terms(COALESCE(project_id,''), source_term, target_lang);
CREATE TABLE IF NOT EXISTS qc_reviews (
  id TEXT PRIMARY KEY, translation_id TEXT NOT NULL REFERENCES translations(id) ON DELETE CASCADE,
  model_id TEXT, mode TEXT NOT NULL, verdict TEXT NOT NULL, score INTEGER NOT NULL,
  issues_json TEXT NOT NULL DEFAULT '[]', checked_against_json TEXT NOT NULL DEFAULT '{}', created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS tasks (
  id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  stage TEXT NOT NULL, unit_key TEXT NOT NULL, idempotency_key TEXT NOT NULL,
  state TEXT NOT NULL, priority INTEGER NOT NULL DEFAULT 0, required_caps_json TEXT NOT NULL DEFAULT '[]',
  min_vram_mb INTEGER NOT NULL DEFAULT 0, min_ram_mb INTEGER NOT NULL DEFAULT 0,
  input_artifacts_json TEXT NOT NULL DEFAULT '[]', output_artifacts_json TEXT NOT NULL DEFAULT '[]',
  params_json TEXT NOT NULL DEFAULT '{}', attempt_count INTEGER NOT NULL DEFAULT 0,
  max_attempts INTEGER NOT NULL DEFAULT 3, not_before INTEGER NOT NULL DEFAULT 0,
  result_json TEXT, error TEXT, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
  UNIQUE(project_id, idempotency_key), UNIQUE(project_id, stage, unit_key)
);
CREATE INDEX IF NOT EXISTS idx_tasks_state ON tasks(state, priority DESC, created_at);
CREATE TABLE IF NOT EXISTS task_dependencies (
  task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
  depends_on TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
  PRIMARY KEY(task_id, depends_on)
);
CREATE TABLE IF NOT EXISTS task_leases (
  id TEXT PRIMARY KEY, task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
  worker_id TEXT NOT NULL, fencing_token INTEGER NOT NULL,
  leased_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, last_heartbeat_at INTEGER,
  state TEXT NOT NULL DEFAULT 'active'
);
CREATE INDEX IF NOT EXISTS idx_lease_task ON task_leases(task_id, state);
CREATE TABLE IF NOT EXISTS task_attempts (
  id TEXT PRIMARY KEY, task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
  worker_id TEXT NOT NULL, attempt_no INTEGER NOT NULL, started_at INTEGER NOT NULL,
  finished_at INTEGER, outcome TEXT, error_json TEXT, metrics_json TEXT
);
CREATE TABLE IF NOT EXISTS artifacts (
  sha256 TEXT PRIMARY KEY, kind TEXT NOT NULL, size_bytes INTEGER NOT NULL, mime TEXT,
  path TEXT NOT NULL, created_at INTEGER NOT NULL, verified_at INTEGER
);
CREATE TABLE IF NOT EXISTS nodes (
  id TEXT PRIMARY KEY, display_name TEXT NOT NULL, public_key TEXT NOT NULL DEFAULT '',
  role TEXT NOT NULL, status TEXT NOT NULL, address TEXT, last_seen_at INTEGER,
  cert_fingerprint TEXT, epoch INTEGER NOT NULL DEFAULT 0, joined_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS node_capability_settings (
  node_id TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE, capability TEXT NOT NULL,
  enabled INTEGER NOT NULL DEFAULT 1, max_concurrent INTEGER, priority_offset INTEGER NOT NULL DEFAULT 0,
  model_overrides_json TEXT NOT NULL DEFAULT '{}', disabled_until INTEGER,
  PRIMARY KEY(node_id, capability)
);
CREATE TABLE IF NOT EXISTS model_catalog (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, capability TEXT NOT NULL, version TEXT NOT NULL,
  source_url TEXT, sha256 TEXT NOT NULL, size_bytes INTEGER NOT NULL, license TEXT NOT NULL,
  turkish_support TEXT NOT NULL, min_vram_mb INTEGER NOT NULL DEFAULT 0, min_ram_mb INTEGER NOT NULL DEFAULT 0,
  runtime TEXT NOT NULL, notes TEXT, manifest_json TEXT NOT NULL, installed_by_default INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS node_models (
  node_id TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
  model_id TEXT NOT NULL REFERENCES model_catalog(id) ON DELETE CASCADE,
  local_path TEXT, state TEXT NOT NULL, installed_at INTEGER, last_used_at INTEGER,
  PRIMARY KEY(node_id, model_id)
);
CREATE TABLE IF NOT EXISTS telemetry_samples (
  node_id TEXT NOT NULL, ts INTEGER NOT NULL, cpu_pct REAL, gpu_pct REAL,
  vram_used_mb INTEGER, vram_total_mb INTEGER, ram_used_mb INTEGER, ram_total_mb INTEGER,
  gpu_temp_c REAL, disk_read_bps INTEGER, disk_write_bps INTEGER, net_tx_bps INTEGER, net_rx_bps INTEGER,
  active_model TEXT, active_tasks INTEGER, PRIMARY KEY(node_id, ts)
);
CREATE TABLE IF NOT EXISTS outbox_events (
  lsn INTEGER PRIMARY KEY AUTOINCREMENT, project_id TEXT, event_type TEXT NOT NULL,
  payload_json TEXT NOT NULL, ts INTEGER NOT NULL, origin_node TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_outbox_project ON outbox_events(project_id, lsn);
CREATE TABLE IF NOT EXISTS progress_snapshots (
  project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
  snapshot_json TEXT NOT NULL, updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value_json TEXT NOT NULL, updated_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS schema_migrations (version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);
"#;
