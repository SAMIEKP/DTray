//! Module: src/nativemessaginghost
//!
//! WebExtensions native messaging host for DTray.
//!
//! Invoked as `dtray.exe --native-host` by the browser. It speaks the standard
//! native messaging protocol on stdio — a 4-byte little-endian length prefix
//! followed by that many UTF-8 JSON bytes — and forwards each download request
//! to the running GUI instance over the [`crate::ipc`] named pipe.
//!
//! Request (browser → host):
//! ```json
//! { "type": "download", "url": "https://…",
//!   "cookies": "a=1; b=2", "headers": { "X": "y" }, "referer": "https://…" }
//! ```
//! Reply (host → browser):
//! ```json
//! { "type": "ack", "success": true, "download_id": "nm-000001" }
//! ```
//! `{ "type": "ping" }` → `{ "type": "pong", "timestamp": <ms> }` and
//! `{ "type": "exit" }` shuts the host down.
//!
//! Manifest registration (one-time install step) writes the host manifest JSON
//! under `%LOCALAPPDATA%\DTray\nmhost\` and points the HKCU native-messaging
//! registry keys at it for Chrome, Edge and Firefox.
//!
//! Safety: the Win32 registry calls are wrapped in documented `// SAFETY:`
//! blocks; all other code is safe Rust.

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::ipc::{self, DownloadRequest};

/// Registered host name (must match the manifest `name` and the registry key).
const HOST_NAME: &str = "com.dtray.host";

/// Placeholder origin id used when `--register-host` is called without arguments.
/// Chrome/Edge require the exact 32-char extension id, so the operator must
/// re-run registration with the real id(s) for the host to load.
const PLACEHOLDER_EXTENSION_ID: &str = "REPLACE_WITH_EXTENSION_ID";

// ---------------------------------------------------------------------------
// Message types
// ---------------------------------------------------------------------------

/// Incoming message from the browser extension.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Incoming {
    /// Start a download.
    Download {
        /// Absolute URL to download.
        url: String,
        /// Optional raw `Cookie:` header value.
        #[serde(default)]
        cookies: Option<String>,
        /// Optional extra request headers.
        #[serde(default)]
        headers: Option<BTreeMap<String, String>>,
        /// Optional referring page URL (`referrer` accepted as an alias).
        #[serde(default, alias = "referrer")]
        referer: Option<String>,
    },
    /// Liveness probe.
    Ping,
    /// Ask the host to shut down cleanly.
    Exit,
}

/// Outgoing message to the browser extension.
#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Outgoing {
    /// Result of a [`Incoming::Download`] request.
    Ack {
        /// Whether the GUI instance accepted the request.
        success: bool,
        /// Host-assigned download id (empty for non-download acks).
        download_id: String,
        /// Failure reason when `success` is `false`.
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Reply to [`Incoming::Ping`].
    Pong {
        /// Milliseconds since the Unix epoch.
        timestamp: u64,
    },
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

/// Run the native messaging loop until EOF or an `exit` message.
///
/// Returns the process exit code.
pub fn run() -> i32 {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();
    let mut counter: u64 = 0;

    loop {
        let payload = match read_stdio_frame(&mut reader) {
            // Clean EOF: the browser closed its end of the pipe.
            Ok(None) => break,
            // Truncated or malformed stream: nothing sensible left to do.
            Err(_) => break,
            Ok(Some(payload)) => payload,
        };

        let (reply, stop) = handle_message(&payload, &mut counter);
        let bytes = serde_json::to_vec(&reply).unwrap_or_else(|_| b"{}".to_vec());
        if write_stdio_frame(&mut writer, &bytes).is_err() {
            break;
        }
        if stop {
            break;
        }
    }

    0
}

/// Dispatch one decoded request, returning the reply and whether to stop.
fn handle_message(payload: &[u8], counter: &mut u64) -> (Outgoing, bool) {
    let msg: Incoming = match serde_json::from_slice(payload) {
        Ok(msg) => msg,
        Err(e) => {
            return (
                Outgoing::Ack {
                    success: false,
                    download_id: String::new(),
                    error: Some(format!("invalid message: {e}")),
                },
                false,
            )
        }
    };

    match msg {
        Incoming::Download {
            url,
            cookies,
            headers,
            referer,
        } => {
            *counter += 1;
            let download_id = format!("nm-{counter:06}");
            let req = DownloadRequest {
                url,
                cookies,
                headers,
                referer,
            };
            match ipc::send_request(&req) {
                Ok(reply) => (
                    Outgoing::Ack {
                        success: reply.success,
                        download_id,
                        error: reply.error,
                    },
                    false,
                ),
                Err(e) => (
                    Outgoing::Ack {
                        success: false,
                        download_id,
                        error: Some(format!("DTray is not running or IPC failed: {e}")),
                    },
                    false,
                ),
            }
        }
        Incoming::Ping => (
            Outgoing::Pong {
                timestamp: now_ms(),
            },
            false,
        ),
        Incoming::Exit => (
            Outgoing::Ack {
                success: true,
                download_id: String::new(),
                error: None,
            },
            true,
        ),
    }
}

/// Milliseconds since the Unix epoch (0 if the clock predates the epoch).
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// stdio framing (native messaging protocol)
// ---------------------------------------------------------------------------

/// Read one length-prefixed frame from `reader`; `Ok(None)` on clean EOF.
fn read_stdio_frame<R: Read>(reader: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_le_bytes(len_buf) as usize;
    if len > (1 << 20) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "message exceeds 1 MiB",
        ));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    Ok(Some(buf))
}

/// Write one length-prefixed frame to `writer`, then flush.
fn write_stdio_frame<W: Write>(writer: &mut W, payload: &[u8]) -> io::Result<()> {
    writer.write_all(&(payload.len() as u32).to_le_bytes())?;
    writer.write_all(payload)?;
    writer.flush()
}

// ---------------------------------------------------------------------------
// Manifest registration
// ---------------------------------------------------------------------------

/// Chromium-family registry subkeys (Chrome, Edge) and the Firefox one.
const CHROMIUM_KEYS: [&str; 2] = [
    r"Software\Google\Chrome\NativeMessagingHosts\com.dtray.host",
    r"Software\Microsoft\Edge\NativeMessagingHosts\com.dtray.host",
];
/// Firefox registry subkey.
const FIREFOX_KEY: &str = r"Software\Mozilla\NativeMessagingHosts\com.dtray.host";

/// `%LOCALAPPDATA%\DTray\nmhost` — where the manifest JSON files are written.
fn manifest_dir() -> io::Result<PathBuf> {
    let base = std::env::var("LOCALAPPDATA")
        .map_err(|_| io::Error::new(io::ErrorKind::NotFound, "LOCALAPPDATA is not set"))?;
    Ok(Path::new(&base).join("DTray").join("nmhost"))
}

/// Write the manifest files and point the HKCU registry keys at them.
///
/// `extension_ids` are the browser extension ids allowed to talk to the host.
/// When empty, [`PLACEHOLDER_EXTENSION_ID`] is used and a warning is printed.
pub fn register(extension_ids: &[String]) -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let exe_path = exe.to_string_lossy().into_owned();

    let ids: Vec<String> = if extension_ids.is_empty() {
        eprintln!(
            "DTray: no extension id supplied — using placeholder '{PLACEHOLDER_EXTENSION_ID}'.\n\
             Re-run `dtray --register-host <chrome-ext-id> <firefox-ext-id>` once you know the ids."
        );
        vec![PLACEHOLDER_EXTENSION_ID.to_string()]
    } else {
        extension_ids.to_vec()
    };

    let dir = manifest_dir()?;
    std::fs::create_dir_all(&dir)?;

    let origins: Vec<String> = ids
        .iter()
        .map(|id| format!("chrome-extension://{id}/"))
        .collect();
    let chromium_manifest = serde_json::json!({
        "name": HOST_NAME,
        "description": "DTray native messaging host",
        "path": exe_path,
        "type": "stdio",
        "allowed_origins": origins,
    });
    let firefox_manifest = serde_json::json!({
        "name": HOST_NAME,
        "description": "DTray native messaging host",
        "path": exe_path,
        "type": "stdio",
        "allowed_extensions": ids,
    });

    let chromium_path = dir.join("com.dtray.host.chromium.json");
    let firefox_path = dir.join("com.dtray.host.firefox.json");
    write_manifest(&chromium_path, &chromium_manifest)?;
    write_manifest(&firefox_path, &firefox_manifest)?;

    for key in CHROMIUM_KEYS {
        set_manifest_key(key, &chromium_path)?;
    }
    set_manifest_key(FIREFOX_KEY, &firefox_path)?;

    println!("DTray native messaging host registered:");
    println!("  executable : {exe_path}");
    println!("  chromium   : {}", chromium_path.display());
    println!("  firefox    : {}", firefox_path.display());
    println!(
        "  registry   : HKCU\\{{{}}}, {}",
        CHROMIUM_KEYS.join("}, {"),
        FIREFOX_KEY
    );
    Ok(())
}

/// Remove the registry keys and manifest files written by [`register`].
pub fn unregister() -> io::Result<()> {
    let dir = manifest_dir()?;

    for key in CHROMIUM_KEYS {
        delete_manifest_key(key)?;
    }
    delete_manifest_key(FIREFOX_KEY)?;

    for name in ["com.dtray.host.chromium.json", "com.dtray.host.firefox.json"] {
        match std::fs::remove_file(dir.join(name)) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }

    println!("DTray native messaging host unregistered.");
    Ok(())
}

/// Serialize `manifest` as pretty JSON and write it to `path`.
fn write_manifest(path: &Path, manifest: &serde_json::Value) -> io::Result<()> {
    let text = serde_json::to_string_pretty(manifest)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    std::fs::write(path, text)
}

/// Set the default value of `HKCU\<subkey>` to the manifest path (REG_SZ).
fn set_manifest_key(subkey: &str, manifest_path: &Path) -> io::Result<()> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE,
        REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    let subkey_w = to_wide(subkey);
    let mut hkey: HKEY = std::ptr::null_mut();

    // SAFETY: `subkey_w` is a live NUL-terminated wide string; `hkey` is an
    // out-param we own; null class/security pointers request defaults.
    let created = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey_w.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            std::ptr::null(),
            &mut hkey,
            std::ptr::null_mut(),
        )
    };
    if created != 0 {
        return Err(io::Error::from_raw_os_error(created as i32));
    }

    let data: Vec<u16> = manifest_path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // A NUL-only value name targets the key's default value.
    let value_name = to_wide("");

    // SAFETY: `hkey` is a key opened above; `value_name` is NUL-terminated;
    // `data` is a live UTF-16 buffer whose byte length is exactly 2*len.
    let set = unsafe {
        RegSetValueExW(
            hkey,
            value_name.as_ptr(),
            0,
            REG_SZ,
            data.as_ptr() as *const u8,
            (data.len() * std::mem::size_of::<u16>()) as u32,
        )
    };

    // SAFETY: `hkey` was returned by `RegCreateKeyExW` and is closed exactly once.
    unsafe { RegCloseKey(hkey) };

    if set != 0 {
        return Err(io::Error::from_raw_os_error(set as i32));
    }
    Ok(())
}

/// Delete `HKCU\<subkey>`; a missing key is not an error.
fn delete_manifest_key(subkey: &str) -> io::Result<()> {
    use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows_sys::Win32::System::Registry::{RegDeleteKeyW, HKEY_CURRENT_USER};

    let subkey_w = to_wide(subkey);
    // SAFETY: `subkey_w` is a live NUL-terminated wide string; the key we delete
    // has no subkeys.
    let rc = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, subkey_w.as_ptr()) };
    if rc != 0 && rc != ERROR_FILE_NOT_FOUND {
        return Err(io::Error::from_raw_os_error(rc as i32));
    }
    Ok(())
}

/// Convert a Rust string to a NUL-terminated UTF-16 buffer.
fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_download_message_with_optionals() {
        let json = br#"{"type":"download","url":"https://e/f","cookies":"a=1",
                       "headers":{"Referer":"https://e/"},"referrer":"https://e/"}"#;
        match serde_json::from_slice::<Incoming>(json).unwrap() {
            Incoming::Download {
                url,
                cookies,
                headers,
                referer,
            } => {
                assert_eq!(url, "https://e/f");
                assert_eq!(cookies.as_deref(), Some("a=1"));
                assert_eq!(referer.as_deref(), Some("https://e/"));
                assert_eq!(
                    headers.unwrap().get("Referer").map(String::as_str),
                    Some("https://e/")
                );
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn parses_ping_and_exit() {
        assert!(matches!(
            serde_json::from_slice::<Incoming>(br#"{"type":"ping"}"#).unwrap(),
            Incoming::Ping
        ));
        assert!(matches!(
            serde_json::from_slice::<Incoming>(br#"{"type":"exit"}"#).unwrap(),
            Incoming::Exit
        ));
    }

    #[test]
    fn ack_serializes_without_error_field_when_successful() {
        let ack = Outgoing::Ack {
            success: true,
            download_id: "nm-000001".to_string(),
            error: None,
        };
        let json = serde_json::to_string(&ack).unwrap();
        assert_eq!(
            json,
            r#"{"type":"ack","success":true,"download_id":"nm-000001"}"#
        );
    }

    #[test]
    fn unknown_message_is_rejected() {
        let mut counter = 0;
        let (reply, stop) = handle_message(br#"{"type":"nope"}"#, &mut counter);
        assert!(!stop);
        match reply {
            Outgoing::Ack { success, error, .. } => {
                assert!(!success);
                assert!(error.unwrap().starts_with("invalid message"));
            }
            other => panic!("unexpected: {other:?}"),
        }
    }
}
