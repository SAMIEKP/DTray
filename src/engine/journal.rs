/// Module: src/engine/journal
/// 
/// Journaled write to `.part` files: write byte ranges, sync, and atomic finalization.
/// On completion, verify integrity (e.g., SHA-1/hash) and rename `*.part` → final file.
/// All writes go through this module to ensure crash‑safe state.
