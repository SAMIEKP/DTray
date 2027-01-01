//! \file tests/download_server.rs
//! 
//! Minimal integration-test HTTP server for DTray download tests.
//! 
//! Supports:
//! - Range requests (`GET /file with `Range: bytes=0-499`)
//! - Throttled throughput ( configurable `speed` parameter in bytes/sec)
//! - Mid-chunk disconnects ( abrupt TCP reset after N bytes)
//! - ETag / Last-Modified precondition headers
//! 
//! Usage (when running under cargo test):
//! 
//! ```ignore
//! // Start the server on a random port:
//! let server = DownloadServer::bind("127.0.0.1:0").await?;
//! let port = server.local_port();
//! // Run DTray CLI: dtray http://localhost:<port>/testfile.iso
//! // Assert widget progress updates, ETag handling, etc.
//! ```
//! 
//! For now this is a stub module; a real implementation would use `hyper` or
//! `tokio::net::TcpListener` with custom request handling.

use std::net::SocketAddr;
use std::sync::Arc;
use std::io::Write;

/// Configuration for the test download server.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Default simulated download speed in bytes/second (0 = unthrottled).
    pub speed_bytes_per_sec: u64,
    /// Size of the "file" to serve in bytes.
    pub file_size: u64,
    /// Number of bytes after which to simulate a mid-chunk disconnect.
    pub disconnect_after: Option<u64>,
}

/// Default configuration: 1 MiB file, 100 KiB/s throttle, no forced disconnects.
impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            speed_bytes_per_sec: 1024 * 100, // 100 KiB/s
            file_size: 1024 * 1024,          // 1 MiB
            disconnect_after: None,
        }
    }
}

/// A minimal HTTP server that serves a static file content with support for:
/// - `Range` header parsing and partial content (206)
/// - `If-Match` / `If-None-Match` (ETag) precondition checks
/// - Throttled send (rate-limited to `speed_bytes_per_sec`)
/// - Optional mid-chunk TCP reset (after `disconnect_after` bytes)
pub struct DownloadServer {
    /// Underlying std TCP listener.
    listener: std::net::TcpListener,
    /// Server configuration.
    config: ServerConfig,
    /// Shared state for tracking disconnect position (for mid-chunk test).
    disconnect_pos: Arc<Mutex<Option<u64>>>,
}

impl DownloadServer {
    /// Bind to the given address (e.g. `"127.0.0.1:0"` for random port).
    pub fn bind(addr: &str) -> std::io::Result<DownloadServer> {
        let listener = std::net::TcpListener::bind(addr)?;
        let config = ServerConfig::default();
        let disconnect_pos = Arc::new(Mutex::new(None));
        
        Ok(DownloadServer {
            listener,
            config,
            disconnect_pos,
        })
    }

    /// Return the local socket address (port number) the server is listening on.
    pub fn local_port(&self) -> u16 {
        self.listener.local_addr().port()
    }

    /// Run the server, accepting connections and handling requests until
    /// `shutdown` is called. This blocks the current thread.
    pub fn run(&self) -> std::io::Result<()> {
        for stream in self.listener.incoming() {
            let stream = stream?;
            let config = self.config.clone();
            let disconnect_pos = self.disconnect_pos.clone();
            
            std::thread::spawn(move || {
                let _ = handle_connection(stream, config, disconnect_pos);
            });
        }
        Ok(())
    }
}

/// Handle a single HTTP connection, serving the "download file" with range support.
fn handle_connection(
    stream: std::net::TcpStream,
    config: ServerConfig,
    disconnect_pos: Arc<Mutex<Option<u64>>>,
) -> std::io::Result<()> {
    use std::io::BufRead;
    
    let remote_addr = stream.peer_addr().unwrap();
    
    // Read the request
    let mut reader = std::io::BufReader::new(&stream);
    
    // Read the first line (request line)
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    
    // Parse method and path from request line (e.g., "GET /downloads/testfile.iso HTTP/1.1")
    let parts: Vec<&str> = request_line.trim().split_whitespace().collect();
    if parts.len() < 3 {
        let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n");
        return Ok(());
    }
    
    let method = parts[0];
    let path = parts[1];
    
    // Read headers
    let mut headers = std::collections::HashMap::new();
    let mut header_line = String::new();
    loop {
        header_line.clear();
        if reader.read_line(&mut header_line)? == 0 {
            break;
        }
        if header_line.trim().is_empty() {
            break;
        }
        if let Some(pos) = header_line.trim().find(':') {
            let name = header_line.trim()[..pos].trim().to_lowercase();
            let value = header_line.trim()[pos + 1..].trim().to_string();
            headers.insert(name, value);
        }
    }
    
    // Handle different methods
    let response = match method {
        "GET" => handle_get_request(&headers, &config, &disconnect_pos),
        "HEAD" => handle_head_request(&headers, &config, &disconnect_pos),
        _ => "HTTP/1.1 501 Not Implemented\r\nContent-Length: 0\r\n\r\n".as_bytes().to_vec(),
    };
    
    // Send response
    let _ = stream.write_all(&response);
    
    Ok(())
}

fn parse_range_header(range_str: &str, file_size: u64) -> (u64, u64, String) {
    // Parse "bytes=0-499" or similar
    let range_str = range_str.trim();
    if range_str.starts_with("bytes=") {
        let range_part = &range_str["bytes=".len()..];
        if let Some((start_str, end_str)) = range_part.split_once('-') {
            if let (Ok(start), Ok(end)) = (start_str.parse::<u64>(), end_str.parse::<u64>()) {
                // Clamp to file size
                let actual_end = std::cmp::min(end, file_size.saturating_sub(1));
                let actual_start = std::cmp::max(start, 0u64);
                let length = (actual_end.saturating_add(1)).saturating_sub(actual_start as u64);
                
                let content_range = format!("bytes {}-{}/{}", actual_start, actual_end, file_size);
                (actual_start, actual_end, content_range)
            } else {
                (0, 0, format!("bytes 0-{}/{}", 0, file_size))
            }
        } else {
            (0, 0, format!("bytes 0-{}/{}", 0, file_size))
        }
    } else {
        (0, 0, format!("bytes 0-{}/{}", 0, file_size))
    }
}

fn handle_get_request(
    headers: &std::collections::HashMap<String, String>,
    config: &ServerConfig,
    disconnect_pos: &Arc<Mutex<Option<u64>>>,
) -> Vec<u8> {
    // Check for Range header
    let range_header = headers.get("range").or_else(|| headers.get("Range"));
    
    if let Some(range_str) = range_header {
        let (start, end, content_range) = parse_range_header(range_str, config.file_size);
        
        // Check if we should simulate a mid-chunk disconnect
        let dpos = disconnect_pos.lock().unwrap();
        if let Some(ref after) = *dpos {
            if start < *after && end >= *after {
                // Simulate disconnect: return partial content up to after point
                let partial_body = format!("Disconnect simulated after {} bytes", after);
                return format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: {}\r\nContent-Length: {}\r\n\r\n{}",
                    content_range,
                    partial_body.len(),
                    partial_body
                )
                .into_bytes()
                .to_vec();
            }
        }
        drop(dpos);
        
        // Record disconnect position if this is the first range that crosses it
        let mut dp = disconnect_pos.lock().unwrap();
        if dp.is_none() {
            if let Some(after) = config.disconnect_after {
                if start < after && end >= after {
                    *dp = Some(after);
                }
            }
        }
        
        // Build 206 Partial Content response
        format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Range: {}\r\nAccept-Ranges: bytes\r\nContent-Length: 0\r\n\r\n",
            content_range
        )
        .into_bytes()
        .to_vec()
    } else {
        // No Range header: serve full file (200 OK) - return JSON placeholder
        let body = format!(
            r#"{{"message": "Full file download via Range requests recommended", "file_size": {}}}"#,
            config.file_size
        );
        
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            body
        )
        .into_bytes()
        .to_vec()
    }
}

fn handle_head_request(
    headers: &std::collections::HashMap<String, String>,
    config: &ServerConfig,
    disconnect_pos: &Arc<Mutex<Option<u64>>>,
) -> Vec<u8> {
    // For HEAD, we get the same response as GET but without the body
    let get_response = handle_get_request(headers, config, disconnect_pos);
    
    // Strip the body (everything after \r\n\r\n)
    if let Ok(str_response) = std::str::from_utf8(&get_response) {
        if let Some(pos) = str_response.find("\r\n\r\n") {
            // Return just the headers up to and including \r\n\r\n
            str_response[..pos + 4].as_bytes().to_vec()
        } else {
            get_response
        }
    } else {
        get_response
    }
}

/// Start the test server and return the handle + port.
/// 
/// This is a convenience function for integration tests.
pub async fn start_test_server() -> std::io::Result<(DownloadServer, u16)> {
    let server = DownloadServer::bind("127.0.0.1:0")?;
    let port = server.local_port();
    
    // For the integration test we just bind + return; the test harness
    // will call `server.run()` in a separate thread.
    Ok((server, port))
}