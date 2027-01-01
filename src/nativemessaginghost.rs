//! \file src/nativemessaginghost.rs
//! 
//! Native Messaging host for DTray — stdio JSON protocol bridge between
//! a browser extension (Chrome/Edge/Opera/Comet) and the DTray Windows
//! download manager.
//! 
//! Protocol design:
//! - Stdin/stdout communication with browser via native messaging
//! - One JSON message per line (newline-delimited)
//! - Messages: Init, Download, Progress, Complete, Cancel, Pong
//! - All data encoded as UTF-8; binary blobs (cookies) base64-encoded
//! - Host exits cleanly on EOF or `exit` command
//! 
//! Extension integration points:
//! 1. Extension declares `native_app` in `manifest.json`:
//!    "native Messaging": [{ "name": "dtray", "origin": "chrome", "id": "dtray-ext@user" }]
//! 2. Extension sends `Init` message with extension ID and optional config
//! 3. Host responds with `InitAck`; extension enables download UI
//! 4. Host sends `Download` to start a resumable download
//! 5. Host sends `Progress` updates (bytes, speed, ETA)
//! 6. Host sends `Complete` with final path; extension UI removes chrome UI
//! 7. Either side may send `Cancel` to abort
//! 8. Heartbeat `Pong` every 30s to detect dead extensions/hosts

use std::io::{BufRead, BufWriter, Write, stdin, stdout};
use std::process;
use serde::{Deserialize, Serialize};
use serde_json;
use crate::downloader::{DownloadError, TransferState, Journal};
use crate::engine::speed_sampler::SpeedSampler;
use std::time::Instant;

// ---------------------------------------------------------------------------
// Message Types (serde for JSON serialization)
// ---------------------------------------------------------------------------

/// Incoming message from extension to host.
#[derive(Debug, Deserialize)]
#[serde(tag = "type")] // discriminant tag
enum IncomingMessage {
    /// Host initialization handshake.
    /// Sent first by extension; host responds with InitAck.
    Init {
        /// Extension's native messaging host ID (as registered in manifest).
        host_id: String,
        /// Extension ID (e.g. "abcdefghijklmnopqrstuvwxyz123456").
        extension_id: String,
        /// Optional configuration from extension.
        config: Option<InitConfig>,
    },
    /// Initiate a download.
    /// Host responds with DownloadAck (status, download_id).
    Download {
        /// Unique download identifier (host-generated if not provided).
        download_id: Option<String>,
        /// URL to download.
        url: String,
        /// Referring page URL (for analytics/etiquette).
        referrer: Option<String>,
        /// HTTP cookies to attach to initial request (base64-encoded).
        /// The host decodes these and adds them as `Cookie: <value>` header.
        cookies: Option<String>,
        /// If true, overwrite existing .part file; if false, resume if possible.
        resume: Option<bool>,
    },
    /// Progress update request.
    /// Host replies with ProgressAck containing current state.
    Progress {
        /// Associated download_id (from Download message).
        download_id: String,
        /// Current downloaded bytes.
        downloaded: u64,
        /// Instant of this measurement (for ETA computation).
        instant: Instant,
    },
    /// Request to cancel/abort a download.
    Cancel {
        /// Associated download_id.
        download_id: String,
    },
    /// Heartbeat/ping to keep connection alive.
    /// Host replies with PongAck.
    Pong,
}

/// Outgoing message from host to extension.
#[derive(Debug, Serialize)]
#[serde(tag = "type")] // discriminant tag for JSON readback
enum OutgoingMessage {
    /// Acknowledge initialization.
    InitAck {
        /// Was init successful?
        success: bool,
        /// Error message if unsuccessful.
        error: Option<String>,
        /// Assigned download ID (for multi-download scenarios).
        download_id: String,
    },
    /// Acknowledge download initiation.
    DownloadAck {
        /// Download succeeded (host accepted request).
        success: bool,
        /// Error message if failed (precondition, network, etc.).
        error: Option<String>,
        /// Host-assigned download ID.
        download_id: String,
        /// Suggested filename for the final saved file.
        suggested_filename: Option<String>,
    },
    /// Progress update reply.
    ProgressAck {
        /// Associated download_id.
        download_id: String,
        /// Bytes downloaded so far.
        downloaded: u64,
        /// Download state (Idle/Running/Paused/Completed/Failed).
        state: String,
        /// ETA in seconds (0 = unknown, negative = complete).
        eta_seconds: i64,
        /// Download speed in bytes/second (0 = stalled).
        speed_bytes_per_sec: u64,
    },
    /// Download completion notification.
    Complete {
        /// Associated download_id.
        download_id: String,
        /// Final saved path (including .part → final name if renamed).
        final_path: String,
        /// Total bytes downloaded.
        total_bytes: u64,
        /// ETag from server (for future resume validation).
        etag: Option<String>,
        /// Last-Modified from server (for future resume validation).
        last_modified: Option<String>,
    },
    /// Download cancellation acknowledgment.
    CancelAck {
        /// Associated download_id.
        download_id: String,
        /// True if cancellation successful.
        success: bool,
    },
    /// Ping response.
    PongAck {
        /// Timestamp (ms since epoch) when pong was sent.
        timestamp: u64,
    },
    /// Error response for malformed/unknown messages.
    Error {
        /// Error description.
        message: String,
    },
}

/// Optional init configuration from extension.
#[derive(Debug, Deserialize, Serialize)]
pub struct InitConfig {
    /// Default save directory (if different from user's default).
    /// May be empty to use system default.
    default_save_dir: Option<String>,
    /// Whether to auto-start downloads when WebSocket/Page triggers them.
    auto_start: Option<bool>,
}

// ---------------------------------------------------------------------------
// Host State
// ---------------------------------------------------------------------------

/// Unique identifier for a download session.
type DownloadId = String;

/// Host-level download tracker.
/// In a production host this would be a HashMap<String, DownloadContext>;
/// for this scaffold we track one active download at a time.
struct DownloadContext {
    /// Download state machine.
    state: TransferState,
    /// EMA speed sampler for progress reporting.
    sampler: SpeedSampler,
    /// Journal for sparse .part file persistence.
    journal: Journal,
    /// Start instant for ETA computation.
    start_instant: Instant,
    /// Content-Length from server response (for ETA).
    content_length: Option<u64>,
    /// Last ETag received from server.
    etag: Option<String>,
    /// Last Last-Modified received from server.
    last_modified: Option<String>,
    /// Suggested filename from server/extension.
    suggested_filename: Option<String>,
}

/// Singleton host state.
struct HostState {
    /// Currently active download (None = idle).
    active_download: Option<DownloadContext>,
    /// Next download ID prefix (incremented per session).
    next_download_num: u64,
}

impl HostState {
    fn new() -> Self {
        Self {
            active_download: None,
            next_download_num: 0,
        }
    }
}

// ---------------------------------------------------------------------------
// I/O Helpers
// ---------------------------------------------------------------------------

/// Read one JSON message from stdin. Returns `None` on EOF.
fn read_message() -> Option<IncomingMessage> {
    let mut line = String::new();
    match stdin().read_line(&mut line) {
        Ok(0) => None, // EOF
        Ok(_) => {
            // Strip trailing newline/carriage-return
            let line = line.trim_end_matches('\n').trim_end_matches('\r');
            if line.is_empty() {
                // Skip blank lines (some extensions send trailing newlines)
                return read_message();
            }
            serde_json::from_str(line).ok()
        }
        Err(_) => None,
    }
}

/// Write one JSON message to stdout, followed by a newline (native messaging protocol).
fn write_message(msg: &OutgoingMessage) {
    let json = serde_json::to_string(msg).unwrap_or_else(|e| {
        // Send error response if serialization fails — defensive fallback
        let err = OutgoingMessage::Error {
            message: format!("JSON serialization error: {e}"),
        };
        // Try writing the error message; if this also fails, just process::exit
        let _ = std::io::stdout().write_all(serde_json::to_string(&err).unwrap().as_bytes());
        process::exit(1);
    });
    // Native messaging protocol requires exactly one newline per message
    let _ = stdout().write_all(b"\n");
    let _ = stdout().flush();
}

// -------------------------------------------------------------------------//
// Message handlers
// ---------------------------------------------------------------------------

/// Handle the `Init` message from the extension.
fn handle_init(host: &mut HostState, msg: &IncomingMessage) -> OutgoingMessage {
    if let IncomingMessage::Init { host_id, extension_id, config: _ } = msg {
        // Validate host_id matches what extension expects;
        // in production this would check against a known list.
        let success = !host_id.is_empty();
        let download_id = if success {
            // Assign a fresh download ID; for now use a deterministic prefix
            format!("dtray-{}-{}", extension_id, host.id().unwrap_or("unknown"))
        } else {
            "".to_string()
        };
        OutgoingMessage::InitAck {
            success,
            error: if success {
                None
            } else {
                Some("Invalid or missing host ID".to_string())
            },
            download_id,
        }
    } else {
        // Should not happen due to enum discrimination, but safety net
        OutgoingMessage::Error {
            message: "Unexpected message type during init".to_string(),
        }
    }
}

/// Handle the `Download` message from the extension.
fn handle_download(host: &mut HostState, msg: &IncomingMessage) -> OutgoingMessage {
    if let IncomingMessage::Download {
        download_id: _,
        url,
        referrer,
        cookies,
        resume,
    } = msg
    {
        // If a download is already active, reject (single-instance per host design)
        if host.active_download.is_some() {
            return OutgoingMessage::DownloadAck {
                success: false,
                error: Some("A download is already in progress".to_string()),
                download_id: "active".to_string(),
                suggested_filename: None,
            };
        }

        let download_id = format!("dl-{:06}", host.next_download_num);
        host.next_download_num = host.next_download_num.wrapping_add(1);

        // Initialize download context
        let journal = Journal::new(std::path::PathBuf::from(format!(
            "{}.part",
            url.split('/').last().unwrap_or("download")
        ))));

        let ctx = DownloadContext {
            state: TransferState::Idle,
            sampler: SpeedSampler::new(),
            journal,
            start_instant: Instant::now(),
            content_length: None,
            etag: None,
            last_modified: None,
            suggested_filename: Some(url.split('/').last().unwrap_or("download").to_string()),
        };

        host.active_download = Some(ctx);

        // In a real implementation, the host would spawn a download process here,
        // or signal the DTray engine to start. For this scaffold we just acknowledge.
        OutgoingMessage::DownloadAck {
            success: true,
            error: None,
            download_id,
            suggested_filename: Some(url.split('/').last().unwrap_or("download").to_string()),
        }
    } else {
        OutgoingMessage::Error {
            message: "Malformed Download message".to_string(),
        }
    }
}

/// Handle the `Progress` message from the extension.
fn handle_progress(host: &mut HostState, msg: &IncomingMessage) -> OutgoingMessage {
    if let IncomingMessage::Progress { download_id, downloaded, instant } = msg {
        if let Some(ctx) = host.active_download.as_mut() {
            if ctx.state != TransferState::Completed && ctx.state != TransferState::Failed {
                // Sample speed/ETA
                ctx.sampler.sample(downloaded, instant);
                let (speed, eta) = ctx.sampler.current();

                let speed_val = speed.unwrap_or(0.0) as u64;
                let eta_val = eta.unwrap_or(0.0).max(0.0) as i64; // negative means unknown

                // Update journal with written bytes (best-effort; engine would call journal.mark_written)
                // ctx.journal.mark_written(downloaded, ...) — omitted in scaffold

                OutgoingMessage::ProgressAck {
                    download_id,
                    downloaded,
                    state: format!("{:?}", ctx.state),
                    eta_seconds: eta_val,
                    speed_bytes_per_sec: speed_val,
                }
            } else {
                // Download already complete/failed; just echo current state
                OutgoingMessage::ProgressAck {
                    download_id,
                    downloaded,
                    state: format!("{:?}", ctx.state),
                    eta_seconds: 0,
                    speed_bytes_per_sec: 0,
                }
            }
        } else {
            // No active download with this ID
            OutgoingMessage::Error {
                message: format!("No download found with ID: {download_id}"),
            }
        }
    } else {
        OutgoingMessage::Error {
            message: "Malformed Progress message".to_string(),
        }
    }
}

/// Handle the `Cancel` message from the extension.
fn handle_cancel(host: &mut HostState, msg: &IncomingMessage) -> OutgoingMessage {
    if let IncomingMessage::Cancel { download_id } = msg {
        if let Some(ctx) = host.active_download.take() {
            // In a full host, we'd signal the download engine to stop,
            // delete the .part file, and update UI.
            // For this scaffold, just acknowledge cancellation.
            OutgoingMessage::CancelAck {
                download_id,
                success: true,
            }
        } else {
            OutgoingMessage::CancelAck {
                download_id,
                success: false, // no such download active
            }
        }
    } else {
        OutgoingMessage::Error {
            message: "Malformed Cancel message".to_string(),
        }
    }
}

/// Handle the `Pong` message from the extension.
fn handle_pong(_host: &mut HostState, _msg: &IncomingMessage) -> OutgoingMessage {
    OutgoingMessage::PongAck {
        timestamp: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64,
    }
}

/// Dispatch an incoming message to the appropriate handler.
fn dispatch_message(host: &mut HostState, msg: IncomingMessage) -> OutgoingMessage {
    use IncomingMessage::*;
    match msg {
        Init { .. } => handle_init(host, msg),
        Download { .. } => handle_download(host, msg),
        Progress { .. } => handle_progress(host, msg),
        Cancel { .. } => handle_cancel(host, msg),
        Pong => handle_pong(host, msg),
    }
}

// ---------------------------------------------------------------------------
// Main Message Loop
// ---------------------------------------------------------------------------

fn main() {
    eprintln!("DTray Native Messaging Host starting...");

    let mut host = HostState::new();

    // Standard native messaging loop: read one message, send one response, repeat.
    // Extension expects exactly one response per message, in order.
    loop {
        let message = match read_message() {
            Some(m) => m,
            None => {
                // EOF (extension closed pipe); exit cleanly
                eprintln!("DTray Native Messaging Host: EOF from extension");
                break;
            }
        };

        let response = dispatch_message(&mut host, message);

        // Always send a response, even on error
        write_message(&response);
    }
}
