use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid project: {0}")]
    InvalidProject(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("validation failed: {0}")]
    Validation(String),
}

impl CoreError {
    pub fn path_context(path: impl Into<PathBuf>, message: impl Into<String>) -> Self {
        CoreError::InvalidInput(format!("{}: {}", path.into().display(), message.into()))
    }
}
