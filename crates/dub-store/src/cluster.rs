use dub_core::{now_ms, CapabilitySetting, CoreError, ModelInfo, ModelTurkishSupport, Node, NodeId, Result};
use rusqlite::{params, OptionalExtension};
use serde_json::Value;

use crate::db::{json_str, parse_json, Database};

impl Database {
    // ---------- Düğümler ----------
    pub fn upsert_node(&self, node: &Node) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO nodes(id,display_name,public_key,role,status,address,last_seen_at,epoch,joined_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)
                 ON CONFLICT(id) DO UPDATE SET display_name=excluded.display_name, role=excluded.role,
                 status=excluded.status, address=excluded.address, last_seen_at=excluded.last_seen_at,
                 epoch=excluded.epoch",
                params![
                    node.id.to_string(), node.display_name, "", node.role, node.status,
                    node.address, node.last_seen_at, node.epoch, now_ms()
                ],
            )?;
            for cap in &node.capabilities {
                c.execute(
                    "INSERT INTO node_capability_settings(node_id,capability,enabled,max_concurrent,
                     priority_offset,model_overrides_json) VALUES(?1,?2,?3,?4,?5,?6)
                     ON CONFLICT(node_id,capability) DO UPDATE SET enabled=excluded.enabled,
                     max_concurrent=excluded.max_concurrent, priority_offset=excluded.priority_offset,
                     model_overrides_json=excluded.model_overrides_json",
                    params![
                        node.id.to_string(), cap.capability, cap.enabled as i64, cap.max_concurrent,
                        cap.priority_offset, json_str(&serde_json::to_value(&cap.model_overrides)?)
                    ],
                )?;
            }
            Ok(())
        })
    }

    pub fn list_nodes(&self) -> dub_core::Result<Vec<Node>> {
        let rows: Vec<(String, String, String, String, Option<String>, Option<i64>, i64)> = self.with(|c| {
            let mut st = c.prepare("SELECT * FROM nodes ORDER BY joined_at")?;
            st.query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(8)?))
            })?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(Into::into)
        })?;
        let mut out = Vec::new();
        for (id, name, role, status, address, last_seen, epoch) in rows {
            let node_id = NodeId::parse(&id).map_err(|_| CoreError::Engine("geçersiz düğüm id".into()))?;
            let caps = self.capabilities_for(&node_id)?;
            out.push(Node {
                id: node_id,
                display_name: name,
                role,
                status,
                address,
                last_seen_at: last_seen,
                capabilities: caps,
                epoch,
            });
        }
        Ok(out)
    }

    pub fn get_node(&self, id: NodeId) -> dub_core::Result<Option<Node>> {
        Ok(self.list_nodes()?.into_iter().find(|n| n.id == id))
    }

    pub fn capabilities_for(&self, id: &NodeId) -> dub_core::Result<Vec<CapabilitySetting>> {
        self.with(|c| {
            let mut st = c.prepare("SELECT * FROM node_capability_settings WHERE node_id=?1")?;
            st.query_map(params![id.to_string()], |r| {
                let overrides: Value = parse_json(&r.get::<_, String>(5)?).unwrap_or(Value::Null);
                Ok(CapabilitySetting {
                    capability: r.get(1)?,
                    enabled: r.get::<_, i64>(2)? != 0,
                    max_concurrent: r.get(3)?,
                    priority_offset: r.get(4)?,
                    model_overrides: overrides.as_object()
                        .map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string())).collect())
                        .unwrap_or_default(),
                    disabled_until: r.get(6)?,
                })
            })?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(Into::into)
        })
    }

    pub fn set_node_status(&self, id: &NodeId, status: &str) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE nodes SET status=?2 WHERE id=?1",
                params![id.to_string(), status],
            )?;
            Ok(())
        })
    }

    pub fn set_node_role(&self, id: &NodeId, role: &str, epoch: i64) -> Result<()> {
        self.with(|c| {
            c.execute(
                "UPDATE nodes SET role=?2, epoch=?3 WHERE id=?1",
                params![id.to_string(), role, epoch],
            )?;
            Ok(())
        })
    }

    pub fn set_capability(&self, id: &NodeId, cap: &CapabilitySetting) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO node_capability_settings(node_id,capability,enabled,max_concurrent,
                 priority_offset,model_overrides_json,disabled_until) VALUES(?1,?2,?3,?4,?5,?6,?7)
                 ON CONFLICT(node_id,capability) DO UPDATE SET enabled=excluded.enabled,
                 max_concurrent=excluded.max_concurrent, priority_offset=excluded.priority_offset,
                 model_overrides_json=excluded.model_overrides_json, disabled_until=excluded.disabled_until",
                params![
                    id.to_string(), cap.capability, cap.enabled as i64, cap.max_concurrent,
                    cap.priority_offset, json_str(&serde_json::to_value(&cap.model_overrides)?),
                    cap.disabled_until
                ],
            )?;
            Ok(())
        })
    }

    // ---------- Modeller ----------
    pub fn upsert_model(&self, m: &ModelInfo, manifest: &Value) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO model_catalog(id,name,capability,version,source_url,sha256,size_bytes,
                 license,turkish_support,min_vram_mb,min_ram_mb,runtime,notes,manifest_json)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)
                 ON CONFLICT(id) DO UPDATE SET name=excluded.name, capability=excluded.capability,
                 version=excluded.version, source_url=excluded.source_url, sha256=excluded.sha256,
                 size_bytes=excluded.size_bytes, license=excluded.license,
                 turkish_support=excluded.turkish_support, min_vram_mb=excluded.min_vram_mb,
                 min_ram_mb=excluded.min_ram_mb, runtime=excluded.runtime, notes=excluded.notes,
                 manifest_json=excluded.manifest_json",
                params![
                    m.id, m.name, m.capability, m.version, m.source_url, m.sha256, m.size_bytes as i64,
                    m.license, turkish_str(&m.turkish_support), m.min_vram_mb, m.min_ram_mb,
                    m.runtime, m.notes, json_str(manifest)
                ],
            )?;
            Ok(())
        })
    }

    pub fn list_models(&self) -> dub_core::Result<Vec<ModelInfo>> {
        self.with(|c| {
            let mut st = c.prepare("SELECT * FROM model_catalog ORDER BY capability,id")?;
            st.query_map([], |r| {
                Ok(ModelInfo {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    capability: r.get(2)?,
                    version: r.get(3)?,
                    source_url: r.get(4)?,
                    sha256: r.get(5)?,
                    size_bytes: r.get::<_, i64>(6)? as u64,
                    license: r.get(7)?,
                    turkish_support: parse_turkish(&r.get::<_, String>(8)?),
                    min_vram_mb: r.get(9)?,
                    min_ram_mb: r.get(10)?,
                    runtime: r.get(11)?,
                    notes: r.get(12)?,
                })
            })?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(Into::into)
        })
    }

    pub fn get_model(&self, id: &str) -> dub_core::Result<Option<ModelInfo>> {
        Ok(self.list_models()?.into_iter().find(|m| m.id == id))
    }

    pub fn set_node_model(&self, node_id: &NodeId, model_id: &str, state: &str, path: Option<&str>) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO node_models(node_id,model_id,local_path,state,installed_at)
                 VALUES(?1,?2,?3,?4,?5)
                 ON CONFLICT(node_id,model_id) DO UPDATE SET local_path=excluded.local_path,
                 state=excluded.state, installed_at=excluded.installed_at",
                params![node_id.to_string(), model_id, path, state, now_ms()],
            )?;
            Ok(())
        })
    }

    pub fn node_has_model(&self, node_id: &NodeId, model_id: &str) -> dub_core::Result<bool> {
        self.with(|c| {
            c.query_row(
                "SELECT 1 FROM node_models WHERE node_id=?1 AND model_id=?2 AND state='installed'",
                params![node_id.to_string(), model_id],
                |_| Ok(true),
            )
            .optional()
            .map(|v| v.unwrap_or(false))
            .map_err(Into::into)
        })
    }

    pub fn models_for_node(&self, node_id: &NodeId) -> dub_core::Result<Vec<(String, String, Option<String>)>> {
        self.with(|c| {
            let mut st = c.prepare("SELECT model_id,state,local_path FROM node_models WHERE node_id=?1")?;
            st.query_map(params![node_id.to_string()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(Into::into)
        })
    }

    // ---------- Olay günlüğü (çoğaltma) ----------
    pub fn append_event(&self, project_id: Option<&str>, event_type: &str, payload: &Value, origin: &str) -> Result<i64> {
        self.with(|c| {
            c.execute(
                "INSERT INTO outbox_events(project_id,event_type,payload_json,ts,origin_node)
                 VALUES(?1,?2,?3,?4,?5)",
                params![project_id, event_type, json_str(payload), now_ms(), origin],
            )?;
            Ok(c.last_insert_rowid())
        })
    }

    pub fn last_lsn(&self) -> Result<i64> {
        self.with(|c| {
            c.query_row("SELECT COALESCE(MAX(lsn),0) FROM outbox_events", [], |r| r.get(0))
                .map_err(Into::into)
        })
    }

    pub fn fetch_events(&self, after_lsn: i64, limit: i64) -> Result<Vec<(i64, Option<String>, String, Value, i64, String)>> {
        self.with(|c| {
            let mut st = c.prepare(
                "SELECT lsn,project_id,event_type,payload_json,ts,origin_node FROM outbox_events
                 WHERE lsn>?1 ORDER BY lsn LIMIT ?2",
            )?;
            st.query_map(params![after_lsn, limit], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    parse_json(&r.get::<_, String>(3)?).unwrap_or(Value::Null),
                    r.get(4)?,
                    r.get(5)?,
                ))
            })?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(Into::into)
        })
    }

    pub fn apply_replicated_event(
        &self,
        lsn: i64,
        project_id: Option<&str>,
        event_type: &str,
        payload: &Value,
        ts: i64,
        origin: &str,
    ) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT OR IGNORE INTO outbox_events(lsn,project_id,event_type,payload_json,ts,origin_node)
                 VALUES(?1,?2,?3,?4,?5,?6)",
                params![lsn, project_id, event_type, json_str(payload), ts, origin],
            )?;
            Ok(())
        })
    }
}

fn turkish_str(s: &ModelTurkishSupport) -> &'static str {
    match s {
        ModelTurkishSupport::Native => "native",
        ModelTurkishSupport::Adapter => "adapter",
        ModelTurkishSupport::None => "none",
        ModelTurkishSupport::Unknown => "unknown",
    }
}

fn parse_turkish(s: &str) -> ModelTurkishSupport {
    match s {
        "native" => ModelTurkishSupport::Native,
        "adapter" => ModelTurkishSupport::Adapter,
        "none" => ModelTurkishSupport::None,
        _ => ModelTurkishSupport::Unknown,
    }
}
