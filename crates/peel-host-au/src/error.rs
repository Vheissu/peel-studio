use thiserror::Error;

#[derive(Debug, Error)]
pub enum AuError {
    #[error("Audio Units are only available on macOS")]
    Unsupported,
    #[error("the Audio Unit {0} is not installed")]
    NotFound(String),
    #[error("{what} failed (OSStatus {status})")]
    Status { what: &'static str, status: i32 },
    #[error("{0}")]
    Other(String),
}

impl AuError {
    /// Turns a nonzero `OSStatus` into an error naming the call.
    #[cfg(target_os = "macos")]
    pub(crate) fn check(status: i32, what: &'static str) -> Result<(), AuError> {
        if status == 0 {
            Ok(())
        } else {
            Err(AuError::Status { what, status })
        }
    }
}
