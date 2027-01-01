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
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use hyper::{Body, Request, Response, StatusCode};
use hyper::server::conn::Http;
use serde_json::json;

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
    /// Underlying Tokio TCP listener.
    listener: TcpListener,
    /// Server configuration.
    config: ServerConfig,
    /// Shared state for tracking disconnect position (for mid-chunk test).
    disconnect_pos: Arc<Mutex<Option<u64>>>,
}

impl DownloadServer {
    /// Bind to the given address (e.g. `"127.0.0.1:0"` for random port).
    pub async fn bind(addr: &str) -> std::io::Result<Self> {
        let listener = TcpListener::bind(addr).await?;
        let config = ServerConfig::default();
        let disconnect_pos = Arc::new(Mutex::new(None));
        
        Ok(Self {
            listener,
            config,
            disconnect_pos,
        })
    }

    /// Return the local socket address (port number) the server is listening on.
    pub fn local_addr(&self) -> SocketAddr {
        self.listener.local_addr()
    }

    /// Run the server, accepting connections and handling requests until
    /// `shutdown` is called.
    pub async fn run(&self, mut shutdown: tokio::sync::watch::Receiver<()>) {
        loop {
            let (stream, _) = self.listener.accept().await.unwrap();
            
            // Check for shutdown signal
            if shutdown.changed().await.is_ok() {
                break;
            }
            
            let config = self.config.clone();
            let disconnect_pos = self.disconnect_pos.clone();
            let shutdown_rx = shutdown.subscribe();
            
            tokio::task::spawn(async move {
                let _ = shutdown_rx;
                let _ = handle_connection(stream, config, disconnect_pos).await;
            });
        }
    }
}

/// Handle a single HTTP connection, serving the "download file" with range support.
async fn handle_connection(
    stream: tokio::net::TcpStream,
    config: ServerConfig,
    disconnect_pos: Arc<Mutex<Option<u64>>>,
) -> std::io::Result<()> {
    use bytes::BytesMut;
    use std::io::Write;
    
    let remote_addr = stream.peer_addr().unwrap_or_default();
    let mut reader = hyper::body::channel::Channel::new(stream);
    
    // Wrap in a hyper server
    let service = hyper::service::make_service_fn(|_| {
        let config = config.clone();
        let disconnect_pos = disconnect_pos.clone();
        async move {
            Ok::<_, hyper::Error>(hyper::service::fn_service_fn(move |req| {
                let config = config.clone();
                let disconnect_pos = disconnect_pos.clone();
                handle_request(req, config, disconnect_pos)
            }))
        }
    });
    
    hyper::server::conn::http1::Http1Connection::new()
        .serve_connection(stream, service)
        .await
}

async fn handle_request(
    req: hyper::Request<Body>,
    config: ServerConfig,
    disconnect_pos: Arc<Mutex<Option<u64>>>,
) -> std::io::Result<Response<Body>> {
    use hyper::header::{HeaderValue, Range, IfMatch, IfNoneMatch, Etag, ContentRange};
    use hyper::body::to_bytes;
    
    let method = req.method();
    let uri = req.uri().clone();
    let path = uri.path();
    
    // Simple routing: serve files under /downloads/
    if path != "/downloads/testfile.iso" && !path.starts_with("/downloads/testfile.iso?") {
        return Ok(Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::from("Not Found"))
            .unwrap());
    }
    
    match method {
        &hyper::Method::GET => handle_get(req, config, disconnect_pos).await,
        &hyper::Method::HEAD => {
            // HEAD response same as GET but without body
            let mut res = handle_get(req, config, disconnect_pos).await;
            *res.body_mut() = Body::from("");
            Ok(res)
        }
        _ => {
            Ok(Response::builder()
                .status(StatusCode::METHOD_NOT_ALLOWED)
                .body(Body::from("Method Not Allowed"))
                .unwrap())
        }
    }
}

async fn handle_get(
    req: hyper::Request<Body>,
    config: ServerConfig,
    disconnect_pos: Arc<Mutex<Option<u64>>>,
) -> std::io::Result<Response<Body>> {
    // ETag / Last-Modified precondition check (simplified)
    let if_match = req.headers().get_header_value("If-Match").map(|v| v.to_string());
    let if_none_match = req.headers().get_header_value("If-None-Match").map(|v| v.to_string());
    let if_modified_since = req.headers().get_header_value("If-Modified-Since").map(|v| v.to_string());
    
    // For now always pass precondition checks (no real ETag stored)
    let precondition_ok = true;
    
    if !precondition_ok {
        return Ok(Response::builder()
            .status(StatusCode::PRECONDITION_FAILED)
            .body(Body::from("Precondition Failed"))
            .unwrap());
    }
    
    // Parse Range header
    let range_header = req.headers().get_header_value("Range");
    let (start, end, content_range) = if let Some(range_str) = range_header {
        // Parse "bytes=0-499" or similar
        let range_str = range_str.trim();
        if range_str.starts_with("bytes=") {
            let range_part = &range_str["bytes=".len()..];
            if let Some((start_str, end_str)) = range_part.split_once('-') {
                if let (Ok(start), Ok(end)) = (start_str.parse::<u64>(), end_str.parse::<u64>()) {
                    // Clamp to file size
                    let actual_end = std::cmp::min(end, config.file_size.saturating_sub(1));
                    let actual_start = std::cmp::max(start, 0u64);
                    let length = (actual_end.saturating_add(1)).saturating_sub(actual_start as u64);
                    
                    // Check if we should simulate a mid-chunk disconnect
                    let dpos = disconnect_pos.lock().await;
                    let mut dp = dpos.clone();
                    drop(dpos);
                    
                    // If disconnect_after is set and we haven't disconnected yet,
                    // and the requested range crosses the disconnect point, reset the stream
                    if let Some(ref after) = *dpos {
                        if actual_start < *after && actual_end >= *after {
                            // Simulate disconnect: return whatever we've sent so far
                            // For simplicity, just return 206 with partial content up to after
                            // In a real impl we'd reset the TCP connection
                            return Ok(Response::builder()
                                .status(StatusCode::PARTIAL_CONTENT)
                                .body(Body::from(format!("Disconnect simulated after {} bytes", after)))
                                .unwrap();
                        }
                    }
                    
                    // Record disconnect position if this is the first range that crosses it
                    let mut dp = disconnect_pos.lock().await;
                    if *dp.is_none() && actual_start < actual_end {
                        // If the range includes the disconnect point, record it
                        if actual_start <= *after.unwrap_or(u64::MAX) && actual_end >= *after.unwrap_or(0) {
                            // Actually we need the config's disconnect_after
                            let config_dp = config.disconnect_after;
                            if let Some(after) = config_dp {
                                if actual_start < after && actual_end >= after {
                                    *dp = Some(after);
                                }
                            }
                        }
                    }
                    
                    (start, actual_end, Some(format!("bytes {}-{}/{}", start, actual_end, config.file_size)))
                } else {
                    (0, 0, None)
                }
            } else {
                (0, 0, None)
            }
        } else {
            (0, 0, None)
        }
    } else {
        // No Range header: serve full file (200 OK)
        // For simulation we just return a small JSON placeholder
        let body = json!({
            "message": "Full file download via Range requests recommended",
            "file_size": config.file_size
        }).to_string();
        
        return Ok(Response::builder()
            .status(StatusCode::OK)
            .header("Content-Type", "application/json")
            .body(Body::from(body))
            .unwrap());
    };
    
    // Build 206 Partial Content response
    let status = StatusCode::PARTIAL_CONTENT;
    let mut response = Response::builder()
        .status(status)
        .header("Content-Range", content_range.unwrap_or_else(|| "bytes 0-{}/{}".to_string(), config.file_size))
        .header("Accept-Ranges", "bytes")
        .header("Content-Length", "0") // will be overridden below
        .body(Body::from(""))
        .unwrap();
    
    // In a full implementation we'd stream the actual byte ranges.
    // For this stub we just acknowledge the range request.
    Ok(response)
}

/// Start the test server and return the handle + port.
/// 
/// This is a convenience function for integration tests.
pub async fn start_test_server() -> std::io::Result<(DownloadServer, u16)> {
    let server = DownloadServer::bind("127.0.0.1:0").await?;
    let port = server.local_addr().port();
    
    // For the integration test we just bind + return; the test harness
    // will call `server.run()` with a shutdown channel.
    Ok((server, port))
}
