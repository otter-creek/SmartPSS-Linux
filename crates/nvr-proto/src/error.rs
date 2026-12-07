use http::StatusCode;
use thiserror::Error;

/// Errors returned by [`crate::NvrClient`] and protocol helpers.
#[derive(Debug, Error)]
pub enum NvrError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("HTTP protocol error: {0}")]
    Http(String),

    #[error("authentication failed (401 Unauthorized)")]
    Unauthorized,

    #[error("NVR API returned HTTP {status}: {body}")]
    ApiStatus { status: StatusCode, body: String },

    #[error("failed to parse NVR response: {0}")]
    Parse(String),

    #[error("RTSP error: {0}")]
    Rtsp(String),

    #[error("MP4 remux failed: {0}")]
    Remux(String),

    #[error("operation timed out: {0}")]
    Timeout(String),

    #[error("invalid argument: {0}")]
    InvalidArg(String),
}
