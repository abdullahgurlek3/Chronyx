use thiserror::Error;

#[derive(Debug, Error)]
pub enum ChronyxError {
    #[error("line protocol parse error at line {line}: {message}")]
    LineProtocol { line: usize, message: String },

    #[error("bucket not found: {0}")]
    BucketNotFound(String),

    #[error("bucket already exists: {0}")]
    BucketExists(String),

    #[error("invalid query: {0}")]
    InvalidQuery(String),

    #[error("unauthorized: {0}")]
    Unauthorized(String),

    #[error("forbidden: {0}")]
    Forbidden(String),

    #[error("storage error: {0}")]
    Storage(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("serialization error: {0}")]
    Serde(String),
}

pub type Result<T> = std::result::Result<T, ChronyxError>;
