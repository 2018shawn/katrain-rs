use go_core::CoreError;
use std::io;
use std::path::PathBuf;
use thiserror::Error;

/// Common error type for `katago-client`.
#[derive(Debug, Error)]
pub enum ClientError {
    #[error("Invalid analysis request: {reason}")]
    InvalidRequest { reason: String },

    #[error("Invalid KataGo launch configuration: {reason}")]
    InvalidLaunchConfig { reason: String },

    #[error("Failed to start KataGo process ({}): {source}", program.display())]
    SpawnFailed {
        program: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error("Failed to obtain KataGo child process {stream} pipe")]
    MissingPipe { stream: &'static str },

    #[error("KataGo process I/O failed ({context}): {source}")]
    Io {
        context: &'static str,
        #[source]
        source: io::Error,
    },

    #[error("KataGo stdin channel is closed")]
    ProcessClosed,

    #[error("Board or coordinate conversion failed: {0}")]
    Core(#[from] CoreError),

    #[error("KataGo protocol JSON serialization/deserialization failed: {0}")]
    Json(#[from] serde_json::Error),

    #[error("Invalid KataGo response: {reason}")]
    InvalidResponse { reason: String },
}
