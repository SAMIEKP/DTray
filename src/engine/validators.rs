//! Module: src/engine/validators
//! 
//! ETag / Last-Modified precondition check helpers for resumable downloads.
//! 
//! Public API:
//! - `check_etag(server_etag: &str, client_etag: Option<&str>) -> Result<(), DownloadError>`
//! - `check_last_modified(server_lm: &str, client_lm: Option<&str>) -> Result<(), DownloadError>`
//! - `etag_mismatch(server_etag: &str, client_etag: &str) -> DownloadError`

use crate::engine::downloader::DownloadError;

/// Validate that the server's ETag matches the client's cached ETag.
/// 
/// If `client_etag` is `None`, the check always passes (no prior ETag).
/// If the ETags differ, returns a `Precondition` error that the caller
/// should use to abort/reset the download.
pub fn check_etag(server_etag: &str, client_etag: Option<&str>) -> Result<(), DownloadError> {
    let Some(client) = client_etag else {
        return Ok(());
    };
    if server_etag != client {
        return Err(DownloadError::Precondition(format!(
            "ETag mismatch: server sent '{}', client had '{}'",
            server_etag, client
        )));
    }
    Ok(())
}

/// Validate that the server's Last-Modified matches the client's cached value.
/// 
/// If `client_last_modified` is `None`, the check always passes (no prior LM).
/// If they differ, returns a `Precondition` error.
pub fn check_last_modified(
    server_lm: &str,
    client_last_modified: Option<&str>,
) -> Result<(), DownloadError> {
    let Some(client) = client_last_modified else {
        return Ok(());
    };
    if server_lm != client {
        return Err(DownloadError::Precondition(format!(
            "Last-Modified mismatch: server sent '{}', client had '{}'",
            server_lm, client
        )));
    }
    Ok(())
}

/// Construct a `DownloadError::Precondition` for ETag mismatch.
pub fn etag_mismatch(server_etag: &str, client_etag: &str) -> DownloadError {
    DownloadError::Precondition(format!("ETag mismatch: server '{}' vs client '{}'", server_etag, client_etag))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::downloader::DownloadError;

    #[test]
    fn test_check_etag_match() {
        let result = check_etag("abc123", Some("abc123"));
        assert!(result.is_ok());
    }

    #[test]
    fn test_check_etag_mismatch() {
        let result = check_etag("abc123", Some("def456"));
        assert!(matches!(result, Err(DownloadError::Precondition(_))));
    }

    #[test]
    fn test_check_etag_no_client() {
        let result = check_etag("abc123", None);
        assert!(result.is_ok()); // no prior ETag = always pass
    }

    #[test]
    fn test_check_last_modified_match() {
        let result = check_last_modified("Wed, 21 Oct 2026 07:28:00 GMT", Some("Wed, 21 Oct 2026 07:28:00 GMT"));
        assert!(result.is_ok());
    }

    #[test]
    fn test_check_last_modified_mismatch() {
        let result = check_last_modified("Wed, 21 Oct 2026 07:28:00 GMT", Some("Tue, 20 Oct 2026 07:28:00 GMT"));
        assert!(matches!(result, Err(DownloadError::Precondition(_))));
    }

    #[test]
    fn test_check_last_modified_no_client() {
        let result = check_last_modified("Wed, 21 Oct 2026 07:28:00 GMT", None);
        assert!(result.is_ok());
    }

    #[test]
    fn test_etag_mismatch_error() {
        let err = etag_mismatch("abc123", "def456");
        assert!(matches!(err, DownloadError::Precondition(_)));
        assert!(err.to_string().contains("ETag mismatch"));
    }
}
