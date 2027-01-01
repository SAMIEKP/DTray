/// Module: src/engine/range
/// 
/// Multi-range HTTP byte-range request construction and parsing.
/// Handles `Range: bytes=X-Y` headers, supports multiple simultaneous ranges,
/// and validates server support for 206 Partial Content.
