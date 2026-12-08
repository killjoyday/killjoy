use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("model error: {0}")]
    Model(#[from] killjoy_model::ModelError),
    #[error("unsupported schema version {found} (max supported {supported})")]
    UnsupportedSchemaVersion { found: i32, supported: i32 },
    #[error("invalid store input: {0}")]
    InvalidInput(String),
    #[error("secret store error: {0}")]
    Secret(String),
    #[error("store lock poisoned")]
    Poisoned,
}
