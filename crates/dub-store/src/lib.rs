//! SQLite kalıcılık katmanı. Tüm SQL bu crate içinde kalır.

mod cluster;
mod content;
mod db;
mod sql;
mod tasks;

pub use db::Database;
pub use content::{parse_qc, parse_status, parse_translation_status};

#[cfg(test)]
mod tests {
    use super::*;
    use dub_core::{now_ms, Node, NodeId, Project, ProjectId, ProjectStatus, QcMode, Task, TaskId, TaskState};
    use serde_json::json;

    #[test]
    fn migrations_and_project_roundtrip() {
        let db = Database::in_memory().unwrap();
        assert!(db.integrity_check().unwrap());
        let p = Project {
            id: ProjectId::new(), title: "Test".into(), source_lang: "en".into(), target_lang: "tr".into(),
            status: ProjectStatus::Draft, qc_mode: QcMode::Balanced, settings: json!({}),
            created_at: now_ms(), updated_at: now_ms(),
        };
        db.create_project(&p).unwrap();
        let got = db.get_project(p.id).unwrap().unwrap();
        assert_eq!(got.title, "Test");
        assert_eq!(got.qc_mode, QcMode::Balanced);
        assert_eq!(db.list_projects().unwrap().len(), 1);
    }

    #[test]
    fn task_claim_is_exclusive() {
        let db = Database::in_memory().unwrap();
        let p = Project {
            id: ProjectId::new(), title: "T".into(), source_lang: "en".into(), target_lang: "tr".into(),
            status: ProjectStatus::Draft, qc_mode: QcMode::Strict, settings: json!({}),
            created_at: now_ms(), updated_at: now_ms(),
        };
        db.create_project(&p).unwrap();
        let t = Task {
            id: TaskId::new(), project_id: p.id, stage: dub_core::Stage::MediaProbe,
            unit_key: "project".into(), idempotency_key: "k1".into(), state: TaskState::Ready,
            priority: 0, required_caps: vec!["cpu".into()], min_vram_mb: 0, min_ram_mb: 0,
            input_artifacts: vec![], output_artifacts: vec![], params: json!({}),
            attempt_count: 0, max_attempts: 3, not_before: 0, result: None, error: None,
            created_at: now_ms(), updated_at: now_ms(),
        };
        db.insert_task(&t).unwrap();
        assert!(db.claim_task(t.id, "node-a", 1, 15_000).unwrap());
        assert!(!db.claim_task(t.id, "node-b", 2, 15_000).unwrap());
        let ready = db.list_ready_tasks(10).unwrap();
        assert!(ready.is_empty());
    }

    #[test]
    fn node_and_model_roundtrip() {
        let db = Database::in_memory().unwrap();
        let node = Node {
            id: NodeId::new(), display_name: "pc-1".into(), role: "worker".into(), status: "online".into(),
            address: Some("127.0.0.1:7750".into()), last_seen_at: Some(now_ms()), capabilities: vec![], epoch: 0,
        };
        db.upsert_node(&node).unwrap();
        assert_eq!(db.list_nodes().unwrap().len(), 1);
        let model = dub_core::ModelInfo {
            id: "m1".into(), name: "Whisper".into(), capability: "asr".into(), version: "v3".into(),
            source_url: None, sha256: "abc".into(), size_bytes: 10, license: "MIT".into(),
            turkish_support: dub_core::ModelTurkishSupport::Native, min_vram_mb: 100, min_ram_mb: 100,
            runtime: "python".into(), notes: None,
        };
        db.upsert_model(&model, &json!({})).unwrap();
        db.set_node_model(&node.id, "m1", "installed", Some("/models/m1")).unwrap();
        assert!(db.node_has_model(&node.id, "m1").unwrap());
    }
}
