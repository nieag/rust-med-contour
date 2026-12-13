use thiserror::Error;

/// Unified error type across the `rust-med-contour` workspace.
#[derive(Debug, Error)]
pub enum MedError {
    #[error("invalid geometry: {0}")]
    InvalidGeometry(String),

    #[error("index or coordinate out of bounds: {0}")]
    OutOfBounds(String),

    #[error("invalid ROI operation: {0}")]
    InvalidRoi(String),

    #[error("ROI representation conversion failed: {0}")]
    ConversionFailed(String),

    #[error("I/O error: {0}")]
    Io(String),

    #[error("file format error: {0}")]
    Format(String),

    #[error("rendering error: {0}")]
    Render(String),

    #[error("command error: {0}")]
    Command(String),
}

/// Workspace result alias.
pub type Result<T> = std::result::Result<T, MedError>;
