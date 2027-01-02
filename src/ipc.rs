//! Module: src/ipc
//!
//! Named-pipe IPC between the running DTray GUI instance and external producers
//! (the browser native messaging host, future CLI verbs, etc.).
//!
//! Transport: a single byte-mode duplex named pipe, `\\.\pipe\DTray_IPC_v1`.
//! Framing matches the WebExtensions native messaging envelope — a 4-byte
//! little-endian length prefix followed by that many UTF-8 JSON bytes — so the
//! same helpers serve both the stdio host and the pipe.
//!
//! - [`spawn_server`] — starts the listener thread (called once by the GUI instance)
//! - [`send_request`] — the client used by the native messaging host
//! - [`DownloadRequest`] / [`IpcReply`] — the wire payloads
//!
//! Safety: the Win32 pipe/file calls in this module are wrapped in documented
//! `// SAFETY:` blocks; all public API is safe Rust.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
    ERROR_PIPE_CONNECTED,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};

/// Full name of the IPC named pipe (local namespace, per terminal session).
pub const PIPE_NAME: &str = r"\\.\pipe\DTray_IPC_v1";

/// Pipe instance buffer size (one request/reply fits comfortably).
const PIPE_BUFFER_SIZE: u32 = 4096;

/// Maximum accepted frame size, guarding against a hostile/garbage length prefix.
const MAX_FRAME: usize = 1 << 20; // 1 MiB

/// A download request forwarded to the GUI instance.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadRequest {
    /// Absolute URL to download.
    pub url: String,
    /// Optional raw `Cookie:` header value supplied by the browser.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cookies: Option<String>,
    /// Optional extra request headers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headers: Option<BTreeMap<String, String>>,
    /// Optional referring page URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub referer: Option<String>,
}

/// Reply returned to the client for a single request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcReply {
    /// Whether the GUI instance accepted the request.
    pub success: bool,
    /// Human-readable failure reason when `success` is `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl IpcReply {
    /// Convenience constructor for a rejection with a reason.
    pub fn failure(message: impl Into<String>) -> Self {
        Self {
            success: false,
            error: Some(message.into()),
        }
    }
}

// ---------------------------------------------------------------------------
// Framing (shared by the pipe and the stdio host)
// ---------------------------------------------------------------------------

/// Encode a payload as a 4-byte little-endian length prefix + bytes.
fn frame(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 4);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// Write every byte of `buf` to `handle`, looping until drained.
fn write_all(handle: HANDLE, buf: &[u8]) -> io::Result<()> {
    let mut offset = 0usize;
    while offset < buf.len() {
        let mut written = 0u32;
        // SAFETY: `handle` is a valid pipe/file handle, `buf` is a live slice and
        // `written` is an out-param we own; the synchronous call has no overlapped.
        let ok = unsafe {
            WriteFile(
                handle,
                buf[offset..].as_ptr(),
                (buf.len() - offset) as u32,
                &mut written,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        if written == 0 {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "pipe closed"));
        }
        offset += written as usize;
    }
    Ok(())
}

/// Fill `buf` completely from `handle`, looping until satisfied.
fn read_exact(handle: HANDLE, buf: &mut [u8]) -> io::Result<()> {
    let mut filled = 0usize;
    while filled < buf.len() {
        let mut read = 0u32;
        // SAFETY: `handle` is a valid pipe handle; `buf[filled..]` is a live,
        // correctly-sized writable region and `read` is an out-param we own.
        let ok = unsafe {
            ReadFile(
                handle,
                buf[filled..].as_mut_ptr(),
                (buf.len() - filled) as u32,
                &mut read,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        if read == 0 {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
        }
        filled += read as usize;
    }
    Ok(())
}

/// Write one length-prefixed frame.
fn write_frame(handle: HANDLE, payload: &[u8]) -> io::Result<()> {
    write_all(handle, &frame(payload))
}

/// Read one length-prefixed frame, returning `None` on a clean EOF.
fn read_frame(handle: HANDLE) -> io::Result<Option<Vec<u8>>> {
    let mut len_buf = [0u8; 4];
    match read_exact(handle, &mut len_buf) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_le_bytes(len_buf) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame exceeds MAX_FRAME",
        ));
    }
    let mut buf = vec![0u8; len];
    read_exact(handle, &mut buf)?;
    Ok(Some(buf))
}

/// Convert a Rust string to a NUL-terminated UTF-16 buffer.
fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

/// Send one [`DownloadRequest`] to the running GUI instance and read its reply.
///
/// Returns [`io::ErrorKind::NotFound`] when no DTray instance is listening.
pub fn send_request(req: &DownloadRequest) -> io::Result<IpcReply> {
    let payload = serde_json::to_vec(req)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let name = to_wide(PIPE_NAME);

    // SAFETY: `name` is a live NUL-terminated wide string; the remaining
    // arguments are plain integers/null for an existing-pipe open; the returned
    // handle is closed exactly once before returning.
    unsafe {
        let handle = CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }

        let result = (|| {
            write_frame(handle, &payload)?;
            let reply = read_frame(handle)?
                .ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
            serde_json::from_slice(&reply)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
        })();

        let _ = FlushFileBuffers(handle);
        CloseHandle(handle);
        result
    }
}

// ---------------------------------------------------------------------------
// Server
// ---------------------------------------------------------------------------

/// Start the IPC listener on a dedicated thread.
///
/// `handler` runs on the listener thread for each accepted request; it should be
/// cheap and must not touch window state directly (widget state is thread-affine
/// — post a message to the GUI thread instead, see `widget::wndproc`).
pub fn spawn_server<F>(handler: F) -> io::Result<()>
where
    F: Fn(DownloadRequest) -> IpcReply + Send + 'static,
{
    std::thread::Builder::new()
        .name("dtray-ipc".to_string())
        .spawn(move || server_loop(handler))?;
    Ok(())
}

/// Accept-one-request-at-a-time listener loop (runs until the process exits).
fn server_loop<F>(handler: F)
where
    F: Fn(DownloadRequest) -> IpcReply,
{
    let name = to_wide(PIPE_NAME);
    loop {
        // SAFETY: `name` is a live NUL-terminated wide string and the mode
        // arguments are plain integers; a null SECURITY_ATTRIBUTES requests the
        // default DACL. The handle is closed at the end of each iteration.
        let handle = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                PIPE_BUFFER_SIZE,
                PIPE_BUFFER_SIZE,
                0,
                std::ptr::null(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            // Pipe could not be created (e.g. name in use); back off and retry.
            std::thread::sleep(std::time::Duration::from_millis(500));
            continue;
        }

        // SAFETY: block until a client connects; a null OVERLAPPED selects the
        // blocking (non-overlapped) wait.
        let connected = unsafe { ConnectNamedPipe(handle, std::ptr::null_mut()) };
        if connected == 0 {
            // SAFETY: `GetLastError` takes no arguments.
            let err = unsafe { GetLastError() };
            // ERROR_PIPE_CONNECTED simply means the client arrived first.
            if err != ERROR_PIPE_CONNECTED {
                // SAFETY: `handle` is our pipe instance; close it and retry.
                unsafe {
                    let _ = DisconnectNamedPipe(handle);
                    CloseHandle(handle);
                }
                continue;
            }
        }

        // A disconnected client or a framing error just ends this instance.
        if let Ok(Some(payload)) = read_frame(handle) {
            let reply = match serde_json::from_slice::<DownloadRequest>(&payload) {
                Ok(req) => handler(req),
                Err(e) => IpcReply::failure(format!("malformed request: {e}")),
            };
            if let Ok(bytes) = serde_json::to_vec(&reply) {
                let _ = write_frame(handle, &bytes);
            }
        }

        // SAFETY: `handle` is our pipe instance; flush pending output, then
        // disconnect and close exactly once.
        unsafe {
            let _ = FlushFileBuffers(handle);
            let _ = DisconnectNamedPipe(handle);
            CloseHandle(handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_roundtrips_length_prefix() {
        let encoded = frame(b"hello");
        assert_eq!(&encoded[..4], &5u32.to_le_bytes());
        assert_eq!(&encoded[4..], b"hello");
    }

    #[test]
    fn download_request_omits_empty_optional_fields() {
        let req = DownloadRequest {
            url: "https://example.com/a.bin".to_string(),
            cookies: None,
            headers: None,
            referer: None,
        };
        let json = serde_json::to_string(&req).unwrap();
        assert_eq!(json, r#"{"url":"https://example.com/a.bin"}"#);
    }

    #[test]
    fn download_request_deserializes_optional_fields() {
        let json = r#"{"url":"https://e/x","cookies":"a=1","referer":"https://e/"}"#;
        let req: DownloadRequest = serde_json::from_str(json).unwrap();
        assert_eq!(req.url, "https://e/x");
        assert_eq!(req.cookies.as_deref(), Some("a=1"));
        assert_eq!(req.referer.as_deref(), Some("https://e/"));
        assert!(req.headers.is_none());
    }
}
