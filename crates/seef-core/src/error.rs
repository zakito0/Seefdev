#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("file is not valid UTF-8: {0}")]
    InvalidUtf8(#[from] std::string::FromUtf8Error),

    #[error("byte offset {byte_idx} is not on a UTF-8 character boundary")]
    InvalidUtf8Boundary { byte_idx: usize },

    #[error("byte range {start}..{end} out of bounds for buffer length {len_bytes}")]
    RangeOutOfBounds {
        start: usize,
        end: usize,
        len_bytes: usize,
    },

    #[error("invalid byte range {start}..{end} (start > end)")]
    InvalidRange { start: usize, end: usize },

    #[error("position (line={line}, col={col}) out of bounds")]
    PositionOutOfBounds { line: usize, col: usize },

    #[error("overlapping or duplicate point edits in atomic edit batch")]
    OverlappingEdits,

    #[error("invalid undo branch index {branch} (branch count: {count})")]
    InvalidUndoBranch { branch: usize, count: usize },

    #[error("no active transaction to commit or rollback")]
    NoActiveTransaction,

    #[error("an edit transaction is already active")]
    TransactionAlreadyActive,

    #[error("buffer is read-only")]
    ReadOnlyBuffer,
}
