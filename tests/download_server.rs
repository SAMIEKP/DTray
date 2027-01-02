//! \file tests/download_server.rs
//!
//! Runnable integration tests for DTray's HTTP range/resume contract.
//!
//! A real `std::net::TcpListener`-based HTTP server is started on a random
//! loopback port. It:
//! - serves a deterministic byte pattern (`file_byte`) for a configurable size,
//! - supports `Range` requests (206 + `Content-Range`),
//! - enforces an `ETag` precondition via `If-Match` (412 on mismatch),
//! - truncates a response body once (`disconnect_after`) to simulate a
//!   mid-stream disconnect, so the client can resume from where it stopped.
//!
//! Integration tests are a separate crate and cannot import the binary's
//! private modules, so these exercise the wire contract the engine relies on.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

/// ETag served on every response; clients must echo it via `If-Match`.
pub const ETAG: &str = "\"dtray-test-etag-v1\"";

/// Deterministic file content: byte `i` is `(i % 251) as u8`.
///
/// 251 is prime, so the pattern is non-trivial yet reproducible for integrity
/// checks after a resumed download.
pub fn file_byte(i: u64) -> u8 {
    (i % 251) as u8
}

/// Configuration for the test download server.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Size of the "file" to serve, in bytes.
    pub file_size: u64,
    /// If set, the first response body is truncated after this many bytes and
    /// the connection is closed, simulating a mid-stream disconnect.
    pub disconnect_after: Option<u64>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            file_size: 4096,
            disconnect_after: None,
        }
    }
}

/// Shared server state across connections.
struct ServerState {
    config: ServerConfig,
    /// Set once the simulated disconnect has been delivered, so a resumed
    /// request completes normally.
    disconnect_fired: AtomicBool,
}

/// A minimal HTTP file server bound to a random loopback port.
pub struct DownloadServer {
    addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    accept_thread: Option<thread::JoinHandle<()>>,
}

impl DownloadServer {
    /// Bind to `127.0.0.1:0` and spawn the accept loop.
    pub fn start(config: ServerConfig) -> std::io::Result<DownloadServer> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;

        let shutdown = Arc::new(AtomicBool::new(false));
        let state = Arc::new(ServerState {
            config,
            disconnect_fired: AtomicBool::new(false),
        });

        let sd = shutdown.clone();
        let accept_thread = thread::spawn(move || {
            while !sd.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let state = state.clone();
                        thread::spawn(move || {
                            let _ = handle_connection(stream, &state);
                        });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(DownloadServer {
            addr,
            shutdown,
            accept_thread: Some(accept_thread),
        })
    }

    /// The port the server is listening on.
    pub fn port(&self) -> u16 {
        self.addr.port()
    }
}

impl Drop for DownloadServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        // Wake the accept loop out of its short sleep so it observes `shutdown`.
        let _ = TcpStream::connect(self.addr);
        if let Some(handle) = self.accept_thread.take() {
            let _ = handle.join();
        }
    }
}

/// Parse a request line + headers, then serve the file.
fn handle_connection(mut stream: TcpStream, state: &ServerState) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(stream.try_clone()?);

    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }

    let method = request_line
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_string();

    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let line = line.trim();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    drop(reader);

    match method.as_str() {
        "GET" | "HEAD" => serve(&mut stream, &headers, state, method == "HEAD"),
        _ => stream.write_all(b"HTTP/1.1 501 Not Implemented\r\nContent-Length: 0\r\n\r\n"),
    }
}

/// Build and write an HTTP response for the file, honoring `Range`, `If-Match`
/// and the optional simulated disconnect.
fn serve(
    stream: &mut TcpStream,
    headers: &HashMap<String, String>,
    state: &ServerState,
    head_only: bool,
) -> std::io::Result<()> {
    // ETag precondition check (mirrors the engine's If-Match validation).
    if let Some(if_match) = headers.get("if-match") {
        if if_match != ETAG {
            return stream.write_all(b"HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\n\r\n");
        }
    }

    let file_size = state.config.file_size;
    let is_partial = headers.contains_key("range");
    let (start, end) = match headers.get("range").and_then(|r| parse_range(r, file_size)) {
        Some(range) => range,
        // A malformed/unsatisfiable explicit range is a 416.
        None if is_partial => {
            return stream.write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\n\r\n");
        }
        None => (0, file_size.saturating_sub(1)),
    };
    let len = end - start + 1;

    let status = if is_partial { "206 Partial Content" } else { "200 OK" };
    let mut head = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: application/octet-stream\r\n\
         Accept-Ranges: bytes\r\n\
         ETag: {ETAG}\r\n\
         Content-Length: {len}\r\n"
    );
    if is_partial {
        head.push_str(&format!("Content-Range: bytes {start}-{end}/{file_size}\r\n"));
    }
    head.push_str("Connection: close\r\n\r\n");
    stream.write_all(head.as_bytes())?;

    if head_only {
        return Ok(());
    }

    // The first response may be curtailed to simulate a mid-stream disconnect.
    let body_limit = match state.config.disconnect_after {
        Some(limit) if !state.disconnect_fired.swap(true, Ordering::SeqCst) => limit.min(len),
        _ => len,
    };

    let mut sent = 0u64;
    while sent < body_limit {
        let this = (body_limit - sent).min(128);
        let body: Vec<u8> = (0..this).map(|k| file_byte(start + sent + k)).collect();
        stream.write_all(&body)?;
        sent += this;
    }

    // If the body was curtailed, dropping `stream` on return closes the
    // connection before `len` bytes were sent: a short read for the client.
    Ok(())
}

/// Parse a `Range: bytes=start-end` header against a known file size.
fn parse_range(value: &str, file_size: u64) -> Option<(u64, u64)> {
    let spec = value.trim().strip_prefix("bytes=")?;
    let (start_str, end_str) = spec.split_once('-')?;
    let start: u64 = start_str.trim().parse().ok()?;
    let end: u64 = end_str.trim().parse().ok()?;
    if file_size == 0 || start > end {
        return None;
    }
    let last = file_size - 1;
    if start > last {
        return None;
    }
    Some((start, end.min(last)))
}

/// A parsed HTTP response.
struct HttpResponse {
    status: u16,
    content_range: Option<String>,
    body: Vec<u8>,
}

/// Issue a `GET /file.bin` and read the full response to EOF.
fn http_get(
    port: u16,
    range: Option<(u64, u64)>,
    if_match: Option<&str>,
) -> std::io::Result<HttpResponse> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;

    let mut request = format!(
        "GET /file.bin HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n"
    );
    if let Some((start, end)) = range {
        request.push_str(&format!("Range: bytes={start}-{end}\r\n"));
    }
    if let Some(tag) = if_match {
        request.push_str(&format!("If-Match: {tag}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes())?;

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw)?;

    let split = raw.windows(4).position(|w| w == b"\r\n\r\n");
    let (head, body) = match split {
        Some(idx) => (raw[..idx].to_vec(), raw[idx + 4..].to_vec()),
        None => (raw, Vec::new()),
    };

    let head = String::from_utf8_lossy(&head);
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    let mut content_range = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-range") {
                content_range = Some(value.trim().to_string());
            }
        }
    }

    Ok(HttpResponse {
        status,
        content_range,
        body,
    })
}

#[test]
fn range_request_returns_exact_bytes() {
    let server = DownloadServer::start(ServerConfig {
        file_size: 4096,
        disconnect_after: None,
    })
    .expect("start server");

    let resp = http_get(server.port(), Some((100, 199)), None).expect("GET range");

    assert_eq!(resp.status, 206);
    assert_eq!(resp.content_range.as_deref(), Some("bytes 100-199/4096"));
    let expected: Vec<u8> = (100..200).map(file_byte).collect();
    assert_eq!(resp.body, expected);
}

#[test]
fn mid_stream_disconnect_then_resume_completes_file() {
    let server = DownloadServer::start(ServerConfig {
        file_size: 4096,
        disconnect_after: Some(1000),
    })
    .expect("start server");
    let port = server.port();

    // First attempt: the server truncates the body after 1000 bytes.
    let first = http_get(port, Some((0, 4095)), None).expect("first GET");
    assert_eq!(first.status, 206);
    assert_eq!(first.body.len(), 1000, "expected a truncated body");

    // Resume from where the transfer stopped.
    let received = first.body.len() as u64;
    let second = http_get(port, Some((received, 4095)), None).expect("resume GET");
    assert_eq!(second.status, 206);
    assert_eq!(second.content_range.as_deref(), Some("bytes 1000-4095/4096"));

    // Assemble and verify integrity against the deterministic pattern.
    let mut assembled = first.body;
    assembled.extend_from_slice(&second.body);
    let expected: Vec<u8> = (0..4096).map(file_byte).collect();
    assert_eq!(assembled, expected);
}

#[test]
fn etag_precondition_mismatch_is_rejected() {
    let server = DownloadServer::start(ServerConfig::default()).expect("start server");
    let port = server.port();

    let ok = http_get(port, Some((0, 9)), Some(ETAG)).expect("matching etag");
    assert_eq!(ok.status, 206);

    let bad = http_get(port, Some((0, 9)), Some("\"stale-etag\"")).expect("mismatched etag");
    assert_eq!(bad.status, 412);
}
