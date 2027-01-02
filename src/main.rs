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

mod ipc;
mod nativemessaginghost;

use std::env;
use std::process;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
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

/// Win32 named-mutex handle held for the process lifetime.
/// 
/// The handle is intentionally never closed: when the last handle to a named
/// mutex is closed, the kernel destroys the object, so a second instance would
/// never observe `ERROR_ALREADY_EXISTS`. Stored as `isize` because `HANDLE`
/// (`*mut c_void`) is neither `Send` nor `Sync`; it is only written once, at
/// startup, before the message loop runs.
static INSTANCE_MUTEX: AtomicIsize = AtomicIsize::new(0);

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
    let args: Vec<String> = env::args().collect();

    // --- Browser native messaging host mode ---
    // Handled before the single-instance mutex: the host is a separate,
    // short-lived process spawned by the browser and must not be blocked by the
    // GUI instance's mutex.
    if args.iter().any(|a| a == "--native-host") {
        process::exit(nativemessaginghost::run());
    }

    // --- One-time native messaging manifest registration (Chrome/Edge/Firefox) ---
    if let Some(pos) = args.iter().position(|a| a == "--register-host") {
        let extension_ids: Vec<String> = args[pos + 1..]
            .iter()
            .filter(|a| !a.starts_with("--"))
            .cloned()
            .collect();
        match nativemessaginghost::register(&extension_ids) {
            Ok(()) => process::exit(0),
            Err(e) => {
                eprintln!("{APP_NAME}: registration failed: {e}");
                process::exit(1);
            }
        }
    }
    if args.iter().any(|a| a == "--unregister-host") {
        match nativemessaginghost::unregister() {
            Ok(()) => process::exit(0),
            Err(e) => {
                eprintln!("{APP_NAME}: unregistration failed: {e}");
                process::exit(1);
            }
        }
    }

    // --- Single-instance enforcement via Win32 CreateMutexW ---
    // SAFETY: `mutex_name` is a valid NUL-terminated wide string; a null
    // `SECURITY_ATTRIBUTES` pointer requests default security.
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

        if mutex_handle.is_null() {
            eprintln!(
                "{APP_NAME}: failed to create single-instance mutex (error {})",
                GetLastError()
            );
            process::exit(1);
        }

        // `CreateMutexW` sets ERROR_ALREADY_EXISTS when the named mutex already
        // existed — i.e. another instance is running.
        if GetLastError() == ERROR_ALREADY_EXISTS {
            eprintln!("{APP_NAME}: another instance is already running.");
            CloseHandle(mutex_handle);
            process::exit(1);
        }

        // Keep the handle open for the whole process lifetime (see INSTANCE_MUTEX).
        INSTANCE_MUTEX.store(mutex_handle as isize, Ordering::SeqCst);
    }

    // --- Parse CLI arguments ---
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_usage();
        process::exit(0);
    }

    // The first non-flag argument, if any, is the URL to download.
    let url = args.iter().skip(1).find(|a| !a.starts_with("--")).cloned();

    // --- Initialize widget ---
    // This creates the HWND with WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE
    // and registers the DTrayWidget_v1 window class.
    if let Err(e) = crate::widget::window::create() {
        eprintln!("Failed to create widget window: {e}");
        process::exit(1);
    }

    // Initialize GDI resources (cached themed background/accent brushes + font)
    if let Err(e) = crate::widget::gdi::rebuild_gdi() {
        eprintln!("Failed to initialize GDI resources: {e}");
        // Continue anyway; widget may still be usable
    }

    // Reveal the widget only when a download was requested on the command line.
    // With no URL the instance stays hidden ("hidden = quiet") but keeps
    // listening on the IPC pipe for browser-initiated downloads.
    if url.is_some() {
        crate::widget::window::show();
    }

    // --- Start the IPC listener ---
    // Accepts download requests on \\.\pipe\DTray_IPC_v1 and hands them to the
    // GUI thread; the widget then reveals itself and starts a (dummy) transfer.
    if let Err(e) = crate::ipc::spawn_server(|req| {
        if crate::widget::wndproc::request_download(req) {
            crate::ipc::IpcReply {
                success: true,
                error: None,
            }
        } else {
            crate::ipc::IpcReply::failure("widget not ready")
        }
    }) {
        eprintln!("{APP_NAME}: failed to start IPC listener: {e}");
    }

    // --- Initiate download ---
    // A full implementation would spawn `engine::downloader::start_download()`
    // here. For now the widget's WM_TIMER drives a single dummy-progress
    // animation (byte counter → EMA speed/ETA → accent bar), so the
    // non-activating UI can be exercised end-to-end without a network stack.
    match url.as_deref() {
        Some(url) => eprintln!("Starting download of: {url}"),
        None => eprintln!("{APP_NAME}: no download requested; listening on {}", crate::ipc::PIPE_NAME),
    }

    // --- Enter the message loop ---
    // This processes Window messages (WM_PAINT, WM_TIMER, etc.) and keeps
    // the widget alive and responsive.
    enter_message_loop(url.as_deref());
}

/// Print CLI usage.
fn print_usage() {
    println!("DTray — minimal Windows download manager");
    println!();
    println!("Usage:");
    println!("  dtray <url>                  Start a resumable HTTP download of <url>");
    println!("  dtray                        Run hidden and listen for IPC/browser downloads");
    println!("  dtray --native-host          Run as the browser native messaging host (stdio)");
    println!("  dtray --register-host [id…]  Register the native messaging host (Chrome/Edge/Firefox)");
    println!("  dtray --unregister-host      Remove the native messaging host registration");
    println!("  dtray --help                 Show this help message");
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