use thiserror::Error;

#[derive(Error, Debug, Clone, PartialEq, Eq)]
pub enum CodecError {
    #[error("Invalid GMSU/GMSF/SMF header or format: {0}")]
    InvalidFormat(String),

    #[error("Unsupported format version: {0}")]
    UnsupportedVersion(u8),

    #[error("Truncated or corrupted binary stream: {0}")]
    Truncated(String),

    #[error("Invalid data: {0}")]
    InvalidData(String),

    #[error("JSON extension error: {0}")]
    JsonError(String),
}
