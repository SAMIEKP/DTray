/// Module: src/engine
/// 
/// Resumable multi-range HTTP download logic.
/// All public API is safe Rust; any unsafe isolation is explicitly noted.
/// 
/// Exported types and functions:
/// - `Downloader` — state machine (idle/running/paused/finalizing)
/// - `start(url: &str, dest: &str) -> Result<(), DownloadError>` — validates ETag/Last-Modified,
///   initiates range requests, writes to `.part` journal
/// - `pause()` / `resume()` — control the state machine
/// - `join()` — wait for completion, atomically finalize on success

pub mod downloader;
pub mod range;
pub mod journal;
pub mod validators;
