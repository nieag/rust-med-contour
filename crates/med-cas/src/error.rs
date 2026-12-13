use thiserror::Error;

/// Errors returned by content-addressed storage operations.
#[derive(Debug, Error)]
pub enum CasError {
    #[error("invalid CAS hash: {0}")]
    InvalidHash(String),
    #[error("blob not found: {0}")]
    NotFound(String),
    #[error("corrupted blob {hash}: {detail}")]
    Corrupted { hash: String, detail: String },
    #[error("blob tag mismatch for {hash}: expected {expected}, got {actual}")]
    TagMismatch {
        hash: String,
        expected: u8,
        actual: u8,
    },
    #[error("invalid blob frame: {0}")]
    InvalidFrame(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Convenient result alias for `med-cas`.
pub type CasResult<T> = std::result::Result<T, CasError>;
