//! Error type for the download engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadError {
    /// Network error (connection failed, timeout, etc.)
    Network(String),
    /// Precondition mismatch (ETag/If-Match mismatch)
    Precondition(String),
    /// Range not satisfiable
    RangeNotSatisfiable,
    /// IO error during file operations
    Io(String),
}

impl std::fmt::Display for DownloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DownloadError::Network(msg) => write!(f, "Network error: {}", msg),
            DownloadError::Precondition(msg) => write!(f, "Precondition mismatch: {}", msg),
            DownloadError::RangeNotSatisfiable => write!(f, "Range not satisfiable"),
            DownloadError::Io(msg) => write!(f, "IO error: {}", msg),
        }
    }
}

impl std::error::Error for DownloadError {}