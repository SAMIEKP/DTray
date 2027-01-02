//! \file src/engine/validators.rs
//! 
//! Validation functions for download state and progress.
//! 
/// Provides functions to validate download progress, verify state transitions,
//! and ensure download integrity during the journaled write process.

/// Validate that a download state transition is valid.
/// 
/// # Arguments
/// * `from` - The current state
/// * `to` - The target state
/// 
/// # Returns
/// `true` if the transition is valid, `false` otherwise.
pub fn validate_state_transition(
    from: crate::engine::downloader::TransferState,
    to: crate::engine::downloader::TransferState,
) -> bool {
    // A transition is valid if we're moving from Idle to Running,
    // or from any state to Completed (final state).
    matches!(from, crate::engine::downloader::TransferState::Idle)
        && matches!(to, crate::engine::downloader::TransferState::Running(_))
        || matches!(to, crate::engine::downloader::TransferState::Completed)
}