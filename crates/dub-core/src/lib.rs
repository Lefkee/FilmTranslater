//! Ortak alan tipleri ve saf alan kuralları. G/Ç içermez.

pub mod ids;
pub mod model;
pub mod progress;

pub use ids::*;
pub use model::*;
pub use progress::*;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("geçersiz alan: {0}")]
    InvalidValue(String),
    #[error("bulunamadı: {0}")]
    NotFound(String),
    #[error("çakışma: {0}")]
    Conflict(String),
    #[error("harici motor hatası: {0}")]
    Engine(String),
    #[error("i/o: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

pub type Result<T> = std::result::Result<T, CoreError>;

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}
