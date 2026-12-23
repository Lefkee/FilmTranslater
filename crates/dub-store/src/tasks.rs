use dub_core::{
    now_ms, CoreError, ProjectId, Result, Stage, Task, TaskId, TaskState, Telemetry,
};
use rusqlite::{params, OptionalExtension};
use serde_json::Value;

use crate::{
    content::{parse_qc, parse_status, parse_translation_status},
    db::{json_str, parse_json, Database},
};

impl Database {
    pub fn insert_task(&self, t: &Task) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO tasks(id,project_id,stage,unit_key,idempotency_key,state,priority,
                 required_caps_json,min_vram_mb,min_ram_mb,input_artifacts_json,output_artifacts_json,
                 params_json,attempt_count,max_attempts,not_before,result_json,error,created_at,updated_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20)
                 ON CONFLICT(project_id,idempotency_key) DO NOTHING",
                params![
                    t.id.to_string(), t.project_id.to_string(), t.stage.as_str(), t.unit_key,
                    t.idempotency_key, t.state.as_str(), t.priority,
                    json_str(&serde_json::to_value(&t.required_caps)?), t.min_vram_mb, t.min_ram_mb,
                    json_str(&serde_json::to_value(&t.input_artifacts)?),
                    json_str(&serde_json::to_value(&t.output_artifacts)?), json_str(&t.params),
                    t.attempt_count, t.max_attempts, t.not_before,
                    t.result.as_ref().map(json_str), t.error, t.created_at, t.updated_at
                ],
            )?;
            Ok(())
        })
    }

    pub fn add_dependency(&self, task_id: TaskId, depends_on: TaskId) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT OR IGNORE INTO task_dependencies(task_id,depends_on) VALUES(?1,?2)",
                params![task_id.to_string(), depends_on.to_string()],
            )?;
            Ok(())
        })
    }

    pub fn get_task(&self, id: TaskId) -> dub_core::Result<Option<Task>> {
        self.with(|c| {
            c.query_row("SELECT * FROM tasks WHERE id=?1", params![id.to_string()], row_task)
                .optional()
                .map_err(Into::into)
        })
    }

    pub fn find_task(&self, project_id: ProjectId, stage: Stage, unit_key: &str) -> dub_core::Result<Option<Task>> {
        self.with(|c| {
            c.query_row(
                "SELECT * FROM tasks WHERE project_id=?1 AND stage=?2 AND unit_key=?3",
                params![project_id.to_string(), stage.as_str(), unit_key],
                row_task,
            )
            .optional()
            .map_err(Into::into)
        })
    }

    pub fn list_tasks(&self, project_id: Option<ProjectId>) -> dub_core::Result<Vec<Task>> {
        self.with(|c| {
            let sql = match project_id {
                Some(_) => "SELECT * FROM tasks WHERE project_id=?1 ORDER BY priority DESC, created_at",
                None => "SELECT * FROM tasks ORDER BY priority DESC, created_at",
            };
            let mut st = c.prepare(sql)?;
            let rows = match project_id {
                Some(p) => st.query_map(params![p.to_string()], row_task)?,
                None => st.query_map([], row_task)?,
            };
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(Into::into)
        })
    }

    pub fn list_ready_tasks(&self, limit: i64) -> dub_core::Result<Vec<Task>> {
        self.with(|c| {
            let mut st = c.prepare(
                "SELECT * FROM tasks WHERE state IN ('ready','retrying') AND not_before<=?1
                 AND NOT EXISTS (SELECT 1 FROM task_dependencies d JOIN tasks p ON p.id=d.depends_on
                                 WHERE d.task_id=tasks.id AND p.state NOT IN ('done','superseded','cancelled'))
                 ORDER BY priority DESC, created_at LIMIT ?2",
            )?;
            st.query_map(params![now_ms(), limit], row_task)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(Into::into)
        })
    }

    pub fn list_running_tasks(&self) -> dub_core::Result<Vec<Task>> {
        self.with(|c| {
            let mut st = c.prepare("SELECT * FROM tasks WHERE state IN ('leased','running')")?;
            st.query_map([], row_task)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(Into::into)
        })
    }

    pub fn set_task_state(&self, id: TaskId, state: TaskState) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE tasks SET state=?2, updated_at=?3 WHERE id=?1",
                params![id.to_string(), state.as_str(), now_ms()],
            )?;
            Ok(())
        })
    }

    pub fn set_task_error(&self, id: TaskId, error: &str, permanent: bool, max_attempts: i64) -> Result<TaskState> {
        self.with(|c| {
            let attempts: i64 = c.query_row(
                "SELECT attempt_count FROM tasks WHERE id=?1",
                params![id.to_string()],
                |r| r.get(0),
            )?;
            let next_attempt = attempts + 1;
            let state = if permanent || next_attempt >= max_attempts {
                TaskState::Failed
            } else {
                TaskState::Retrying
            };
            let backoff_ms = [2000_i64, 8000, 30_000][(next_attempt.saturating_sub(1) as usize).min(2)];
            c.execute(
                "UPDATE tasks SET state=?2, error=?3, attempt_count=?4, not_before=?5, updated_at=?6 WHERE id=?1",
                params![
                    id.to_string(), state.as_str(), error, next_attempt,
                    now_ms() + backoff_ms, now_ms()
                ],
            )?;
            Ok(state)
        })
    }

    /// Görev parametrelerini ve idempotency anahtarını günceller.
    pub fn update_task_params(&self, id: TaskId, params: &Value, idempotency_key: &str) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE tasks SET params_json=?2, idempotency_key=?3, updated_at=?4 WHERE id=?1",
                params![id.to_string(), serde_json::to_string(params)?, idempotency_key, now_ms()],
            )?;
            Ok(())
        })
    }

    pub fn set_task_result(&self, id: TaskId, result: &Value) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE tasks SET state='done', result_json=?2, error=NULL, updated_at=?3 WHERE id=?1",
                params![id.to_string(), json_str(result), now_ms()],
            )?;
            Ok(())
        })
    }

    pub fn supersede_downstream(&self, project_id: ProjectId, from_stage: Stage) -> Result<i64> {
        let order = [
            Stage::MediaProbe, Stage::Separate, Stage::Asr, Stage::Diarize, Stage::Context,
            Stage::Translate, Stage::Qc, Stage::Tts, Stage::Enhance, Stage::VideoGen, Stage::SyncMix, Stage::Mux,
        ];
        let start = order.iter().position(|s| *s == from_stage).unwrap_or(0);
        let stages: Vec<&str> = order[start..].iter().map(|s| s.as_str()).collect();
        self.with(|c| {
            let placeholders = vec!["?"; stages.len()].join(",");
            let sql = format!(
                "UPDATE tasks SET state='superseded', updated_at=?1 WHERE project_id=?2
                 AND stage IN ({placeholders}) AND state NOT IN ('done','superseded','cancelled')"
            );
            let mut stmt = c.prepare(&sql)?;
            let mut p = vec![now_ms().to_string(), project_id.to_string()];
            p.extend(stages.iter().map(|s| s.to_string()));
            let mut idx = 1;
            // rusqlite parametrelerini elle bağlamak yerine params_from_iter kullanıyoruz.
            let params_vec: Vec<&dyn rusqlite::ToSql> = std::iter::once(&p[0] as &dyn rusqlite::ToSql)
                .chain(p[1..].iter().map(|s| s as &dyn rusqlite::ToSql))
                .collect();
            let n = stmt.execute(rusqlite::params_from_iter(params_vec))?;
            idx += 1;
            let _ = idx;
            Ok(n as i64)
        })
    }

    pub fn delete_project_tasks(&self, project_id: ProjectId) -> Result<()> {
        self.with(|c| {
            c.execute("DELETE FROM tasks WHERE project_id=?1", params![project_id.to_string()])?;
            Ok(())
        })
    }

    /// Belirtilen aşamadan sonraki (dahil) görevleri siler; yeniden üretim için kullanılır.
    pub fn delete_tasks_from_stage(&self, project_id: ProjectId, from_stage: Stage) -> Result<usize> {
        let order = [
            Stage::MediaProbe, Stage::Separate, Stage::Asr, Stage::Diarize, Stage::Context,
            Stage::Translate, Stage::Qc, Stage::Tts, Stage::Enhance, Stage::VideoGen, Stage::SyncMix, Stage::Mux,
        ];
        let start = order.iter().position(|s| *s == from_stage).unwrap_or(0);
        let stages: Vec<&str> = order[start..].iter().map(|s| s.as_str()).collect();
        self.with(|c| {
            let placeholders = vec!["?"; stages.len()].join(",");
            let sql = format!(
                "DELETE FROM tasks WHERE project_id=?1 AND stage IN ({placeholders})"
            );
            let mut stmt = c.prepare(&sql)?;
            let pid = project_id.to_string();
            let mut params_vec: Vec<&dyn rusqlite::ToSql> = vec![&pid as &dyn rusqlite::ToSql];
            for s in &stages {
                params_vec.push(s);
            }
            let n = stmt.execute(rusqlite::params_from_iter(params_vec))?;
            Ok(n)
        })
    }

    /// Aynı idempotency anahtarına sahip eski görevi bulur (tekrar finalizasyonda çoğaltma yapmaz).
    pub fn find_task_by_idempotency(&self, project_id: ProjectId, key: &str) -> Result<Option<Task>> {
        self.with(|c| {
            let mut st = c.prepare(
                "SELECT * FROM tasks WHERE project_id=?1 AND idempotency_key=?2 LIMIT 1",
            )?;
            st.query_row(params![project_id.to_string(), key], row_task).optional().map_err(Into::into)
        })
    }

    /// Tanıma çıktılarını (segment/sahne/konuşmacı/karakter/çeviri) temizler.
    pub fn clear_recognition_data(&self, project_id: ProjectId) -> Result<()> {
        self.with(|c| {
            c.execute(
                "DELETE FROM qc_reviews WHERE translation_id IN (
                    SELECT t.id FROM translations t JOIN segments s ON s.id=t.segment_id
                    WHERE s.project_id=?1
                 )",
                params![project_id.to_string()],
            )?;
            c.execute(
                "DELETE FROM character_voice_history WHERE character_id IN (
                    SELECT id FROM characters WHERE project_id=?1
                 )",
                params![project_id.to_string()],
            )?;
            c.execute("DELETE FROM translations WHERE segment_id IN (SELECT id FROM segments WHERE project_id=?1)", params![project_id.to_string()])?;
            c.execute("DELETE FROM segments WHERE project_id=?1", params![project_id.to_string()])?;
            c.execute("DELETE FROM scenes WHERE project_id=?1", params![project_id.to_string()])?;
            c.execute("DELETE FROM characters WHERE project_id=?1", params![project_id.to_string()])?;
            c.execute("DELETE FROM speakers WHERE project_id=?1", params![project_id.to_string()])?;
            Ok(())
        })
    }

    /// Eski/bozuk tanıma sonuçlarını tespit eder: segment var ama konuşmacı atanmamış.
    pub fn projects_needing_recognition_repair(&self) -> Result<Vec<ProjectId>> {
        self.with(|c| {
            let mut st = c.prepare(
                "SELECT DISTINCT s.project_id FROM segments s
                 WHERE s.speaker_id IS NULL OR s.character_id IS NULL",
            )?;
            let rows: Vec<String> = st.query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            drop(st);
            let mut out: Vec<ProjectId> = rows.iter().filter_map(|p| ProjectId::parse(p).ok()).collect();
            let mut st2 = c.prepare(
                "SELECT p.id FROM projects p
                 WHERE EXISTS (SELECT 1 FROM segments s WHERE s.project_id=p.id)
                   AND NOT EXISTS (SELECT 1 FROM speakers sp WHERE sp.project_id=p.id)",
            )?;
            let rows2: Vec<String> = st2.query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for p in rows2 {
                if let Some(id) = ProjectId::parse(&p).ok() {
                    if !out.contains(&id) { out.push(id); }
                }
            }
            Ok(out)
        })
    }

    pub fn retry_failed_tasks(&self, project_id: ProjectId) -> Result<usize> {
        self.with(|c| {
            let n = c.execute(
                "UPDATE tasks SET state='ready', attempt_count=0, not_before=0, error=NULL, updated_at=?2
                 WHERE project_id=?1 AND state='failed'",
                params![project_id.to_string(), now_ms()],
            )?;
            Ok(n)
        })
    }

    /// Seçilen aşamadan sonraki tüm görevleri yeniden çalıştırılmak üzere `ready` durumuna döndürür.
    pub fn reset_tasks_from_stage(&self, project_id: ProjectId, from_stage: Stage) -> Result<usize> {
        let order = [
            Stage::MediaProbe, Stage::Separate, Stage::Asr, Stage::Diarize, Stage::Context,
            Stage::Translate, Stage::Qc, Stage::Tts, Stage::Enhance, Stage::VideoGen, Stage::SyncMix, Stage::Mux,
        ];
        let start = order.iter().position(|s| *s == from_stage).unwrap_or(0);
        let stages: Vec<&str> = order[start..].iter().map(|s| s.as_str()).collect();
        self.with(|c| {
            let placeholders = vec!["?"; stages.len()].join(",");
            let sql = format!(
                "UPDATE tasks SET state='ready', attempt_count=0, not_before=0, result_json=NULL, error=NULL, updated_at=?1
                 WHERE project_id=?2 AND stage IN ({placeholders}) AND state NOT IN ('superseded','cancelled')"
            );
            let mut stmt = c.prepare(&sql)?;
            let now = now_ms().to_string();
            let pid = project_id.to_string();
            let mut params_vec: Vec<&dyn rusqlite::ToSql> = vec![&now, &pid];
            for s in &stages {
                params_vec.push(s);
            }
            let n = stmt.execute(rusqlite::params_from_iter(params_vec))?;
            Ok(n)
        })
    }

    /// Önceki sürümlerde sidecar `"ok": false` zarfı yüzünden yanlışlıkla `done` işaretlenmiş
    /// görevleri temizler: hatayı taşır ve bağımlı görevleri yeniden `ready` yapar.
    pub fn recover_erroneous_done_tasks(&self) -> Result<Vec<ProjectId>> {
        self.transaction(|c| {
            let mut st = c.prepare(
                "SELECT id, project_id, stage, result_json FROM tasks
                 WHERE state='done' AND result_json LIKE '%\"ok\":false%'",
            )?;
            let rows: Vec<(String, String, String, String)> = st
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            drop(st);

            let mut affected = std::collections::BTreeSet::new();
            let now = now_ms();
            for (id, pid, stage, raw) in rows {
                if let Ok(pid_parsed) = ProjectId::parse(&pid) {
                    affected.insert(pid_parsed);
                }
                let parsed: Value = parse_json(&raw).unwrap_or(Value::Null);
                let msg = parsed
                    .get("error")
                    .map(|e| {
                        let code = e.get("code").and_then(|v| v.as_str()).unwrap_or("ENGINE");
                        let m = e.get("message").and_then(|v| v.as_str()).unwrap_or("Bilinmeyen hata");
                        format!("{code}: {m}")
                    })
                    .unwrap_or_else(|| "Motor hatası".into());

                // Kök neden aşamasını failed yap, ona bağımlı olanları ready'ye çek.
                let has_incomplete_dep: i64 = c.query_row(
                    "SELECT COUNT(*) FROM task_dependencies d JOIN tasks p ON p.id=d.depends_on
                     WHERE d.task_id=?1 AND (p.state!='done' OR p.result_json LIKE '%\"ok\":false%')",
                    params![id],
                    |r| r.get(0),
                )?;
                let _ = stage;
                if has_incomplete_dep > 0 {
                    c.execute(
                        "UPDATE tasks SET state='ready', attempt_count=0, not_before=0, result_json=NULL, error=NULL, updated_at=?2 WHERE id=?1",
                        params![id, now],
                    )?;
                } else {
                    c.execute(
                        "UPDATE tasks SET state='failed', result_json=NULL, error=?2, updated_at=?3 WHERE id=?1",
                        params![id, msg, now],
                    )?;
                }
            }
            Ok(affected.into_iter().collect())
        })
    }

    // ---------- Kiralar ----------
    pub fn claim_task(&self, task_id: TaskId, worker_id: &str, fencing_token: i64, ttl_ms: i64) -> Result<bool> {
        self.transaction(|c| {
            let state: Option<String> = c.query_row(
                "SELECT state FROM tasks WHERE id=?1",
                params![task_id.to_string()],
                |r| r.get(0),
            )
            .optional()?;
            if state.as_deref() != Some("ready") && state.as_deref() != Some("retrying") {
                return Ok(false);
            }
            let now = now_ms();
            c.execute(
                "INSERT INTO task_leases(id,task_id,worker_id,fencing_token,leased_at,expires_at,last_heartbeat_at,state)
                 VALUES(?1,?2,?3,?4,?5,?6,?5,'active')",
                params![
                    format!("lease-{}", uuid::Uuid::now_v7()), task_id.to_string(), worker_id,
                    fencing_token, now, now + ttl_ms
                ],
            )?;
            c.execute(
                "UPDATE tasks SET state='leased', updated_at=?2 WHERE id=?1",
                params![task_id.to_string(), now],
            )?;
            Ok(true)
        })
    }

    pub fn active_lease(&self, task_id: TaskId) -> dub_core::Result<Option<(String, i64)>> {
        self.with(|c| {
            c.query_row(
                "SELECT worker_id, fencing_token FROM task_leases WHERE task_id=?1 AND state='active'
                 ORDER BY leased_at DESC LIMIT 1",
                params![task_id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(Into::into)
        })
    }

    pub fn renew_lease(&self, task_id: TaskId, worker_id: &str, fencing_token: i64, ttl_ms: i64) -> Result<bool> {
        self.with(|c| {
            let n = c.execute(
                "UPDATE task_leases SET expires_at=?4, last_heartbeat_at=?5
                 WHERE task_id=?1 AND worker_id=?2 AND fencing_token=?3 AND state='active'",
                params![task_id.to_string(), worker_id, fencing_token, now_ms() + ttl_ms, now_ms()],
            )?;
            if n > 0 {
                c.execute(
                    "UPDATE tasks SET state='running', updated_at=?2 WHERE id=?1 AND state IN ('leased','running')",
                    params![task_id.to_string(), now_ms()],
                )?;
            }
            Ok(n > 0)
        })
    }

    pub fn release_lease(&self, task_id: TaskId, worker_id: &str, fencing_token: i64, failed: bool) -> Result<()> {
        self.transaction(|c| {
            c.execute(
                "UPDATE task_leases SET state='released' WHERE task_id=?1 AND worker_id=?2
                 AND fencing_token=?3 AND state='active'",
                params![task_id.to_string(), worker_id, fencing_token],
            )?;
            if !failed {
                c.execute(
                    "UPDATE tasks SET state='done', updated_at=?2 WHERE id=?1",
                    params![task_id.to_string(), now_ms()],
                )?;
            }
            Ok(())
        })
    }

    pub fn expire_leases(&self) -> Result<i64> {
        self.transaction(|c| {
            let now = now_ms();
            let ids: Vec<String> = c.prepare(
                "SELECT task_id FROM task_leases WHERE state='active' AND expires_at<?1",
            )?
                .query_map(params![now], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            c.execute(
                "UPDATE task_leases SET state='expired' WHERE state='active' AND expires_at<?1",
                params![now],
            )?;
            let mut count = 0;
            for id in ids {
                let task_id = TaskId::parse(&id).map_err(|_| CoreError::Engine("geçersiz task id".into()))?;
                let attempts: i64 = c.query_row(
                    "SELECT attempt_count FROM tasks WHERE id=?1", params![&id], |r| r.get(0),
                )?;
                let max: i64 = c.query_row(
                    "SELECT max_attempts FROM tasks WHERE id=?1", params![&id], |r| r.get(0),
                )?;
                let state = if attempts + 1 >= max { "failed" } else { "ready" };
                c.execute(
                    "UPDATE tasks SET state=?2, attempt_count=attempt_count+1, not_before=?3,
                     error='kira süresi doldu', updated_at=?4 WHERE id=?1",
                    params![&id, state, now + 2000, now],
                )?;
                count += 1;
                let _ = task_id;
            }
            Ok(count)
        })
    }

    // ---------- Telemetri ----------
    pub fn save_telemetry(&self, t: &Telemetry) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO telemetry_samples(node_id,ts,cpu_pct,gpu_pct,vram_used_mb,vram_total_mb,
                 ram_used_mb,ram_total_mb,gpu_temp_c,disk_read_bps,disk_write_bps,net_tx_bps,net_rx_bps,
                 active_model,active_tasks) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)
                 ON CONFLICT(node_id,ts) DO UPDATE SET cpu_pct=excluded.cpu_pct",
                params![
                    t.node_id.to_string(), t.ts, t.cpu_pct, t.gpu_pct, t.vram_used_mb, t.vram_total_mb,
                    t.ram_used_mb, t.ram_total_mb, t.gpu_temp_c, t.disk_read_bps as i64,
                    t.disk_write_bps as i64, t.net_tx_bps as i64, t.net_rx_bps as i64,
                    t.active_model, t.active_tasks
                ],
            )?;
            c.execute(
                "UPDATE nodes SET last_seen_at=?2 WHERE id=?1",
                params![t.node_id.to_string(), t.ts],
            )?;
            Ok(())
        })
    }

    pub fn latest_telemetry(&self, node_id: &dub_core::NodeId) -> dub_core::Result<Option<Telemetry>> {
        self.with(|c| {
            c.query_row(
                "SELECT * FROM telemetry_samples WHERE node_id=?1 ORDER BY ts DESC LIMIT 1",
                params![node_id.to_string()],
                row_telemetry,
            )
            .optional()
            .map_err(Into::into)
        })
    }

    pub fn prune_telemetry(&self, before_ms: i64) -> Result<()> {
        self.with(|c| {
            c.execute("DELETE FROM telemetry_samples WHERE ts<?1", params![before_ms])?;
            Ok(())
        })
    }
}

fn row_task(r: &rusqlite::Row<'_>) -> rusqlite::Result<Task> {
    let pid: String = r.get(1)?;
    let id: String = r.get(0)?;
    Ok(Task {
        id: TaskId::parse(&id).map_err(|_| rusqlite::Error::InvalidQuery)?,
        project_id: ProjectId::parse(&pid).map_err(|_| rusqlite::Error::InvalidQuery)?,
        stage: Stage::parse(&r.get::<_, String>(2)?).unwrap_or(Stage::MediaProbe),
        unit_key: r.get(3)?,
        idempotency_key: r.get(4)?,
        state: TaskState::parse(&r.get::<_, String>(5)?),
        priority: r.get(6)?,
        required_caps: parse_json(&r.get::<_, String>(7)?).unwrap_or(Value::Null).as_array()
            .and_then(|v| serde_json::from_value(serde_json::Value::Array(v.clone())).ok()).unwrap_or_default(),
        min_vram_mb: r.get(8)?,
        min_ram_mb: r.get(9)?,
        input_artifacts: parse_json(&r.get::<_, String>(10)?).unwrap_or(Value::Null).as_array()
            .and_then(|v| serde_json::from_value(serde_json::Value::Array(v.clone())).ok()).unwrap_or_default(),
        output_artifacts: parse_json(&r.get::<_, String>(11)?).unwrap_or(Value::Null).as_array()
            .and_then(|v| serde_json::from_value(serde_json::Value::Array(v.clone())).ok()).unwrap_or_default(),
        params: parse_json(&r.get::<_, String>(12)?).unwrap_or(Value::Null),
        attempt_count: r.get(13)?,
        max_attempts: r.get(14)?,
        not_before: r.get(15)?,
        result: r.get::<_, Option<String>>(16)?.and_then(|s| serde_json::from_str(&s).ok()),
        error: r.get(17)?,
        created_at: r.get(18)?,
        updated_at: r.get(19)?,
    })
}

fn row_telemetry(r: &rusqlite::Row<'_>) -> rusqlite::Result<Telemetry> {
    let nid: String = r.get(0)?;
    Ok(Telemetry {
        node_id: dub_core::NodeId::parse(&nid).map_err(|_| rusqlite::Error::InvalidQuery)?,
        ts: r.get(1)?,
        cpu_pct: r.get(2)?,
        gpu_pct: r.get(3)?,
        vram_used_mb: r.get(4)?,
        vram_total_mb: r.get(5)?,
        ram_used_mb: r.get(6)?,
        ram_total_mb: r.get(7)?,
        gpu_temp_c: r.get(8)?,
        disk_read_bps: r.get::<_, i64>(9)? as u64,
        disk_write_bps: r.get::<_, i64>(10)? as u64,
        net_tx_bps: r.get::<_, i64>(11)? as u64,
        net_rx_bps: r.get::<_, i64>(12)? as u64,
        active_model: r.get(13)?,
        active_tasks: r.get(14)?,
    })
}

#[allow(dead_code)]
fn _helpers() {
    let _ = (parse_qc, parse_status, parse_translation_status);
}

#[cfg(test)]
mod tests {
    use super::*;
    use dub_core::{Project, ProjectStatus, QcMode};
    use serde_json::json;

    #[test]
    fn recover_erroneous_done_marks_root_failed_and_resets_dependents() {
        let db = Database::in_memory().unwrap();
        let pid = ProjectId::new();
        db.create_project(&Project {
            id: pid,
            title: "t".into(),
            source_lang: "en".into(),
            target_lang: "tr".into(),
            status: ProjectStatus::Processing,
            qc_mode: QcMode::Strict,
            settings: json!({}),
            created_at: now_ms(),
            updated_at: now_ms(),
        })
        .unwrap();

        let make = |stage: Stage, unit: &str| Task {
            id: TaskId::new(),
            project_id: pid,
            stage,
            unit_key: unit.into(),
            idempotency_key: format!("{}:{unit}", stage.as_str()),
            state: TaskState::Ready,
            priority: 10,
            required_caps: vec![],
            min_vram_mb: 0,
            min_ram_mb: 0,
            input_artifacts: vec![],
            output_artifacts: vec![],
            params: json!({}),
            attempt_count: 0,
            max_attempts: 3,
            not_before: 0,
            result: None,
            error: None,
            created_at: now_ms(),
            updated_at: now_ms(),
        };

        let probe = make(Stage::MediaProbe, "project");
        let sep = make(Stage::Separate, "project");
        let asr = make(Stage::Asr, "chunk:0");
        db.insert_task(&probe).unwrap();
        db.insert_task(&sep).unwrap();
        db.insert_task(&asr).unwrap();
        db.add_dependency(sep.id, probe.id).unwrap();
        db.add_dependency(asr.id, sep.id).unwrap();

        db.set_task_result(probe.id, &json!({"duration_ms": 1000})).unwrap();
        db.set_task_result(
            sep.id,
            &json!({"ok": false, "error": {"code": "MODEL_UNAVAILABLE", "message": "demucs yok"}}),
        )
        .unwrap();
        db.set_task_result(
            asr.id,
            &json!({"ok": false, "error": {"code": "BAD_REQUEST", "message": "audio_path gerekli."}}),
        )
        .unwrap();

        let affected = db.recover_erroneous_done_tasks().unwrap();
        assert_eq!(affected, vec![pid]);
        assert_eq!(db.get_task(probe.id).unwrap().unwrap().state, TaskState::Done);

        let sep_after = db.get_task(sep.id).unwrap().unwrap();
        assert_eq!(sep_after.state, TaskState::Failed);
        assert!(sep_after.result.is_none());
        assert!(sep_after.error.unwrap().contains("MODEL_UNAVAILABLE"));

        let asr_after = db.get_task(asr.id).unwrap().unwrap();
        assert_eq!(asr_after.state, TaskState::Ready);
        assert!(asr_after.result.is_none());
        assert!(asr_after.error.is_none());
        // Bağımlılığı failed olduğu için ready listesinde görünmemeli.
        assert!(db.list_ready_tasks(10).unwrap().is_empty());
    }

    #[test]
    fn reset_tasks_from_stage_resets_only_downstream_stages() {
        let db = Database::in_memory().unwrap();
        let pid = ProjectId::new();
        db.create_project(&Project {
            id: pid,
            title: "t".into(),
            source_lang: "en".into(),
            target_lang: "tr".into(),
            status: ProjectStatus::Completed,
            qc_mode: QcMode::Balanced,
            settings: json!({}),
            created_at: now_ms(),
            updated_at: now_ms(),
        })
        .unwrap();

        let make = |stage: Stage, unit: &str| Task {
            id: TaskId::new(),
            project_id: pid,
            stage,
            unit_key: unit.into(),
            idempotency_key: format!("reset:{}:{unit}", stage.as_str()),
            state: TaskState::Ready,
            priority: 10,
            required_caps: vec![],
            min_vram_mb: 0,
            min_ram_mb: 0,
            input_artifacts: vec![],
            output_artifacts: vec![],
            params: json!({}),
            attempt_count: 0,
            max_attempts: 3,
            not_before: 0,
            result: None,
            error: None,
            created_at: now_ms(),
            updated_at: now_ms(),
        };

        let probe = make(Stage::MediaProbe, "project");
        let tts = make(Stage::Tts, "seg-0");
        let mux = make(Stage::Mux, "project");
        for t in [&probe, &tts, &mux] {
            db.insert_task(t).unwrap();
            db.set_task_result(t.id, &json!({"ok": true})).unwrap();
        }
        let n = db.reset_tasks_from_stage(pid, Stage::Tts).unwrap();
        assert_eq!(n, 2);
        assert_eq!(db.get_task(probe.id).unwrap().unwrap().state, TaskState::Done);
        assert_eq!(db.get_task(tts.id).unwrap().unwrap().state, TaskState::Ready);
        assert_eq!(db.get_task(mux.id).unwrap().unwrap().state, TaskState::Ready);
    }
}
