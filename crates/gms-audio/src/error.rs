use thiserror::Error;

/// Errors produced by `gms-audio` decoding, bank loading, rendering, and encoding.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum AudioError {
    #[error("Invalid RIFF WAVE buffer: {0}")]
    InvalidRiff(String),

    #[error("Truncated RIFF chunk: {0}")]
    TruncatedChunk(String),

    #[error("Unsupported WAV format: {0}")]
    UnsupportedFormat(String),

    #[error("Sample bank ZIP error: {0}")]
    ZipError(String),

    #[error("Audio export encoding error: {0}")]
    EncodeError(String),

    #[error("Invalid audio argument: {0}")]
    InvalidInput(String),

    #[error("Audio render limit exceeded: {0}")]
    RenderLimitExceeded(String),
}
