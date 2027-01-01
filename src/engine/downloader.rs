/// Module: src/engine/downloader
/// 
/// Core download state machine: start / pause / resume / finalize.
/// Writes byte ranges to a `.part` file; performs ETag/Last-Modified validation
/// before resuming an incomplete download.
