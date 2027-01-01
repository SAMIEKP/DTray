/// Module: src/engine
/// 
/// Resumable multi-range HTTP download logic.
/// 
/// Public crates exported from this module:
/// - `downloader` — TransferState machine, ETag/Last-Modified validation,
///   single-stream fallback, sparse .part file allocation, atomic resume journal persistence
/// - `range` — ByteRange struct, HEAD + range probing, multi-range HTTP request construction
/// - `journal` — Sparse .part file allocation + atomic resume journal persistence
/// - `validators` — ETag/Last-Modified precondition check helpers
/// - `speed_sampler` — EMA speed + ETA estimation
/// 
/// Safety:
/// - All public API is safe Rust.
/// - Any `unsafe` blocks are isolated inside `src/widget/` with a `// SAFETY:` comment.

pub mod downloader;
pub mod range;
pub mod journal;
pub mod validators;
pub mod speed_sampler;

