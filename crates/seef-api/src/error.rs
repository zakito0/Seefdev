#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("command not found: {0}")]
    CommandNotFound(String),

    #[error("invalid key shortcut specification: {0}")]
    InvalidShortcut(String),

    #[error("invalid color token: {0}")]
    InvalidColor(String),

    #[error("subsystem error: {0}")]
    Subsystem(#[from] anyhow::Error),
}
