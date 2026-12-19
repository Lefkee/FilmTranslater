use std::{path::Path, sync::Mutex};

use dub_core::{CoreError, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::sql::MIGRATION_V1;

#[derive(Debug)]
pub struct Database {
    conn: Mutex<Connection>,
    pub path: std::path::PathBuf,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path).map_err(|e| CoreError::Engine(format!("sqlite: {e}")))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA synchronous=NORMAL; PRAGMA busy_timeout=5000;",
        )
        .map_err(|e| CoreError::Engine(format!("sqlite pragma: {e}")))?;
        let mut db = Self { conn: Mutex::new(conn), path: path.to_path_buf() };
        db.migrate()?;
        Ok(db)
    }

    pub fn in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().map_err(|e| CoreError::Engine(format!("sqlite: {e}")))?;
        conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;")
            .map_err(|e| CoreError::Engine(format!("sqlite pragma: {e}")))?;
        let mut db = Self { conn: Mutex::new(conn), path: std::path::PathBuf::from(":memory:") };
        db.migrate()?;
        Ok(db)
    }

    fn migrate(&mut self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let version: i64 = conn
            .query_row("SELECT COALESCE(MAX(version),0) FROM schema_migrations", [], |r| r.get(0))
            .unwrap_or(0);
        if version < 1 {
            conn.execute_batch(MIGRATION_V1)
                .map_err(|e| CoreError::Engine(format!("migration v1: {e}")))?;
            conn.execute(
                "INSERT INTO schema_migrations(version, applied_at) VALUES(1, ?1)",
                params![dub_core::now_ms()],
            )
            .map_err(|e| CoreError::Engine(format!("migration kaydı: {e}")))?;
        }
        Ok(())
    }

    pub fn with<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let conn = self.conn.lock().unwrap();
        f(&conn)
    }

    pub fn transaction<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction().map_err(|e| CoreError::Engine(format!("tx: {e}")))?;
        let out = f(&tx)?;
        tx.commit().map_err(|e| CoreError::Engine(format!("commit: {e}")))?;
        Ok(out)
    }

    pub fn integrity_check(&self) -> Result<bool> {
        self.with(|c| {
            let v: String = c.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
            Ok(v == "ok")
        })
    }

    pub fn get_json(&self, key: &str) -> Result<Option<Value>> {
        self.with(|c| {
            c.query_row("SELECT value_json FROM settings WHERE key=?1", params![key], |r| r.get::<_, String>(0))
                .optional()?
                .map(|s| serde_json::from_str(&s))
                .transpose()
                .map_err(Into::into)
        })
    }

    pub fn set_json(&self, key: &str, value: &Value) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO settings(key,value_json,updated_at) VALUES(?1,?2,?3)
                 ON CONFLICT(key) DO UPDATE SET value_json=excluded.value_json, updated_at=excluded.updated_at",
                params![key, value.to_string(), dub_core::now_ms()],
            )?;
            Ok(())
        })
    }
}

pub fn parse_json<T: DeserializeOwned>(s: &str) -> Result<T> {
    serde_json::from_str(s).map_err(Into::into)
}

pub fn json_str(v: &Value) -> String {
    v.to_string()
}
