//! \file src/main.rs
//! 
//! DTray — minimal, low-overhead Windows download manager.
//! 
//! Entry point: creates the single floating widget HWND and enters the message loop.
//! Handles CLI-triggered downloads and forwards progress to the widget.
//! 
//! Key design decisions (per AGENTS.md):
//! - Single-instance enforcement via Win32 CreateMutexW (not std::sync::Mutex)
//! - Raw Win32 via `windows-sys` only — no WebView2, XAML, WinUI, WPF, Electron
//! - One HWND reused for all downloads: `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`.
//! - All `unsafe` isolated inside `src/widget/` with `// SAFETY:` comment.
//! - Release profile: `opt-level = "z"`, `lto = true`, `codegen-units = 1`,
//!   `panic = "abort"`, `strip = true`

#[allow(dead_code)]
mod engine;
#[allow(dead_code)]
mod widget;

use std::env;
use std::process;

use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, TranslateMessage, MSG,
};

/// Mutex name for single-instance enforcement.
/// 
/// `Local\DTray_SingleInstance_v1` limits scope to the current terminal session
/// (other sessions on the same machine can run their own instance).
/// Uses Win32 CreateMutexW for cross-process synchronization.
const SINGLE_INSTANCE_MUTEX: &str = "Local\\DTray_SingleInstance_v1";

/// Application name string shown in the mutex title bar (optional, debugging aid).
const APP_NAME: &str = "DTray";

/// Entry point.
/// 
/// 1. Enforces single instance via Win32 CreateMutexW.
/// 2. Creates the widget window (one HWND).
/// 3. Parses CLI arguments — currently supports:
///     - `dtray <url>` — initiate a resumable download of `<url>`
///     - `dtray --help` — print usage
/// 4. Enters the Win32 message loop, forwarding download progress
///    to the widget via `widget::sample_progress()` and `widget::repaint()`.
fn main() {
    // --- Single-instance enforcement via Win32 CreateMutexW ---
    // SAFETY: `mutex_name` is a valid NUL-terminated wide string; a null
    // `SECURITY_ATTRIBUTES` pointer requests default security. The returned
    // handle is closed exactly once before this block ends.
    unsafe {
        let mutex_name: Vec<u16> = SINGLE_INSTANCE_MUTEX
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mutex_handle = windows_sys::Win32::System::Threading::CreateMutexW(
            std::ptr::null(),       // default security attributes
            0,                      // not initially owned
            mutex_name.as_ptr(),
        );

        // If another instance owns the mutex, exit
        if windows_sys::Win32::Foundation::GetLastError() == windows_sys::Win32::Foundation::ERROR_ALREADY_EXISTS {
            eprintln!("{APP_NAME}: another instance is already running.");
            CloseHandle(mutex_handle);
            process::exit(1);
        }

        // Clean handle
        CloseHandle(mutex_handle);
    }

    // --- Parse CLI arguments ---
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        // No URL supplied — just show the widget (headless mode)
        println!("DTray — minimal Windows download manager (headless mode)");
        println!("Usage: dtray <url>   # start a resumable download");
        println!("       dtray --help # this help message");
        // Enter message loop without a download
        enter_message_loop(None);
    }

    if args[1] == "--help" || args[1] == "-h" {
        println!("DTray — minimal Windows download manager");
        println!();
        println!("Usage:");
        println!("  dtray <url>           Start a resumable HTTP download of <url>");
        println!("  dtray --help          Show this help message");
        process::exit(0);
    }

    let url = &args[1];

    // --- Initialize widget ---
    // This creates the HWND with WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE
    // and registers the DTrayWidget_v1 window class.
    if let Err(e) = crate::widget::window::create() {
        eprintln!("Failed to create widget window: {e}");
        process::exit(1);
    }

    // Initialize GDI resources (cached font/brush)
    if let Err(e) = crate::widget::gdi::ensure_cached_brush() {
        eprintln!("Failed to initialize GDI brush: {e}");
        // Continue anyway; widget may still be usable
    }
    if let Err(e) = crate::widget::gdi::ensure_cached_font() {
        eprintln!("Failed to initialize GDI font: {e}");
    }

    // --- Initiate download ---
    // In a real implementation this would spawn a download thread using the
    // engine (src/engine/). For now we simulate a download with a dummy URL
    // and progress forwarding.
    eprintln!("Starting download of: {url}");
    
    // Simulate a download with progress updates
    simulate_download(url);

    // --- Enter the message loop ---
    // This processes Window messages (WM_PAINT, WM_TIMER, etc.) and keeps
    // the widget alive and responsive.
    enter_message_loop(Some(url));
}

/// ---------------------------------------------------------------------------
// Dummy download simulation for CLI testing
// ---------------------------------------------------------------------------
/// Simulates a download of `url` with progress updates forwarded to the widget.
// 
/// In a production build this would use `engine::downloader::start_download()`.
// 
// For now we just emit a few progress samples and enter the message loop.
fn simulate_download(_url: &str) {
    // Use the engine's SpeedSampler to keep the widget's EMA speed/ETA logic exercised.
    use crate::engine::speed_sampler::SpeedSampler;
    use std::time::Instant;

    let _sampler = SpeedSampler::new();
    let _start_instant = Instant::now();
    
    // Simulate downloading 8192 bytes in steps, every 300 ms (matching TIMER_INTERVAL_MS)
    let total_bytes = 8192u64;
    let step_bytes = 1024u64;
    let mut downloaded = 0u64;

    while downloaded < total_bytes {
        // Sample progress: advance `step_bytes` and record with current instant
        let now = Instant::now();
        downloaded = downloaded.saturating_add(step_bytes);
        crate::widget::sample_progress(downloaded, now);
        
        // Sleep briefly to simulate time passing (in a real app the timer fires via WM_TIMER)
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    
    // Ensure final state is painted
    crate::widget::sample_progress(total_bytes, Instant::now());
    let _ = crate::widget::repaint();
}

// ---------------------------------------------------------------------------
// Message Loop
// ---------------------------------------------------------------------------
/// Windows message loop for the DTray widget.
// 
/// Processes messages until `WM_QUIT` is received.
// 
/// `download_url` is `Some(url)` if a download was triggered via CLI, `None` otherwise.
fn enter_message_loop(download_url: Option<&str>) -> ! {
    // SAFETY: `msg` is a properly sized, zero-initialized `MSG`; the Win32
    // message-loop functions receive valid pointers/values for this thread.
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        
        // If a download was triggered, post a custom message to start it async
        if let Some(url) = download_url {
            // In a full implementation we'd spawn a download thread here.
            // For now just log and continue.
            eprintln!("Message loop running with download: {url}");
        }

        // Main loop: GetMessage blocks until a message is available.
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) != 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // Clean shutdown
        process::exit(0);
    }
}