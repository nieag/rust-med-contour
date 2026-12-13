use thiserror::Error;

/// Unified error type for vault domain, storage, lockdown, sync, and authentication operations.
#[derive(Debug, Error)]
pub enum VaultError {
    #[error("invalid identifier ({kind}): {detail}")]
    InvalidId { kind: &'static str, detail: String },
    #[error("not found: {0}")]
    NotFound(String),
    #[error("branch head conflict on {branch}: expected {expected:?}, actual {actual:?}")]
    Conflict {
        branch: String,
        expected: Option<String>,
        actual: Option<String>,
    },
    #[error("immutable provenance violation: {0}")]
    Immutable(String),
    #[error("unauthorized: {0}")]
    Unauthorized(String),
    #[error("forbidden: {0}")]
    Forbidden(String),
    #[error("integrity verification failed: {0}")]
    Corrupted(String),
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("medical domain error: {0}")]
    Med(#[from] med_core::MedError),
    #[error("database error: {0}")]
    Database(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("transport error: {0}")]
    Transport(String),
    #[error("serialization error: {0}")]
    Serialization(String),
}

/// Convenient result alias for vault operations.
pub type VaultResult<T> = std::result::Result<T, VaultError>;
