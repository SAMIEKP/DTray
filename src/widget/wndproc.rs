//! Module: src/widget/wndproc
//! 
//! Window procedure for DTrayWidget_v1.
//! 
//! Handles the following messages (per AGENTS.md):
//! - `WM_PAINT` — double-buffered GDI painting of progress bar + ETA speed
//! - `WM_TIMER` — ETA/speed sampling (~250–500 ms); armed by `window::show()`,
//!   disarmed while hidden or paused
//! - `WM_DESTROY` — destroy cached HFONT/HBRUSH, postQuitMessage(0)
//! - `WM_SETTINGCHANGE` — rebuild cached GDI objects on theme/accent change
//! - `WM_WINDOWPOSCHANGING` — clamp (x,y) to SPI_GETWORKAREA across multi-monitor/DPI
//! - `WM_LBUTTONDOWN` / `WM_MOUSEMOVE` — HTCAPTION drag initialization + tracking
//! - `WM_CONTEXTMENU` — popup menu (`CreatePopupMenu`/`TrackPopupMenuEx`): a
//!   state-aware Pause/Resume item, Open Folder, Reset Position, Hide

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DefWindowProcW, DestroyMenu, GetClientRect, GetCursorPos,
    GetWindowRect, KillTimer, PostMessageW, PostQuitMessage, SetForegroundWindow, SetTimer,
    SetWindowPos, TrackPopupMenuEx, MF_SEPARATOR, MF_STRING, SWP_FRAMECHANGED, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, TPM_LEFTALIGN,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, WINDOWPOS, WM_APP, WM_CONTEXTMENU, WM_DESTROY, WM_DPICHANGED,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NULL, WM_PAINT, WM_SETTINGCHANGE, WM_TIMER,
    WM_WINDOWPOSCHANGING,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, FillRect, InvalidateRect, SelectObject, SetBkMode, SetTextColor,
    TextOutW, PAINTSTRUCT, TRANSPARENT,
};
use windows_sys::Win32::System::Diagnostics::Debug::OutputDebugStringW;
use crate::widget::gdi;
use crate::widget::window::{
    get_hwnd, handle_dpi_changed, handle_setting_change, TIMER_ID, TIMER_INTERVAL_MS,
};
use crate::engine::speed_sampler::SpeedSampler;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;

// ---------------------------------------------------------------------------
// Context menu state
// ---------------------------------------------------------------------------

/// Track whether context menu is currently active (to prevent zombie menus).
static CONTEXT_MENU_ACTIVE: AtomicBool = AtomicBool::new(false);

// Menu item IDs (must be unique within the window)
const IDM_PAUSE_RESUME: u32 = 1001;
const IDM_OPEN_FOLDER: u32 = 1003;
const IDM_RESET_POS: u32 = 1004;
const IDM_HIDE: u32 = 1005;

// ---------------------------------------------------------------------------
// Static state (per-window)
// ---------------------------------------------------------------------------

static SPEED_SAMPLER: Mutex<SpeedSampler> = Mutex::new(SpeedSampler::new());

/// Dummy bytes downloaded so far (demo driver for the progress bar).
/// Real builds feed this from the download engine via `sample_progress`.
static FAKE_DOWNLOADED: AtomicU64 = AtomicU64::new(0);

/// Total dummy download size, used to derive a progress fraction.
const FAKE_TOTAL: u64 = 32 * 1024;

/// Progress fraction in parts-per-thousand (0–1000), driving the accent fill.
static PROGRESS_PM: AtomicU32 = AtomicU32::new(0);

/// Whether the (dummy) transfer is paused via the context menu.
/// 
/// While paused the UI timer is disarmed and `WM_TIMER` leaves the progress
/// counter untouched, so speed/ETA and the accent bar stay frozen.
static PAUSED: AtomicBool = AtomicBool::new(false);

/// Custom message posted by the IPC listener thread to hand a parsed download
/// request to the GUI thread (window/GDI state is thread-affine).
pub const WM_APP_DOWNLOAD: u32 = WM_APP + 1;

/// URL most recently handed over by the IPC listener, consumed on the GUI thread.
static PENDING_URL: Mutex<Option<String>> = Mutex::new(None);

// ---------------------------------------------------------------------------
// WndProc
// ---------------------------------------------------------------------------

/// The window procedure registered by `widget::window::register_class`.
pub(crate) extern "system" fn wndproc_router(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    wndproc(hwnd, msg, wparam, lparam)
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => wm_paint(hwnd),
        WM_TIMER => wm_timer(hwnd, wparam),
        WM_DESTROY => {
            // Cleanup cached GDI objects
            wm_destroy(hwnd);
            // Re-post quit so the message loop can exit
            // SAFETY: PostQuitMessage takes a plain integer exit code.
            unsafe { PostQuitMessage(0) };
            0
        }
        WM_SETTINGCHANGE => {
            handle_setting_change(lparam as *const u16);
            // Rebuild cached GDI objects for the new theme/accent, then repaint.
            let _ = gdi::rebuild_gdi();
            // SAFETY: invalidating the client area with a null rect is safe.
            unsafe { let _ = InvalidateRect(hwnd, std::ptr::null(), 1); }
            0
        }
        WM_WINDOWPOSCHANGING => {
            wm_windowposchanging(lparam);
            0
        }
        WM_LBUTTONDOWN => {
            let _ = crate::widget::drag::start_drag();
            0
        }
        WM_LBUTTONUP => {
            crate::widget::drag::end_drag();
            // Persist the final dragged position (clamped to the work area).
            // SAFETY: reading the widget's window rect into a local RECT.
            unsafe {
                let mut rect = RECT::default();
                GetWindowRect(hwnd, &mut rect);
                gdi::save_and_clamp_pos(rect.left, rect.top);
            }
            0
        }
        WM_MOUSEMOVE => {
            if crate::widget::drag::is_dragging() {
                let _ = crate::widget::drag::drag_to_cursor();
            }
            0
        }
        WM_DPICHANGED => {
            handle_dpi_changed(wparam as u32);
            0
        }
        WM_CONTEXTMENU => {
            show_context_menu(hwnd);
            0
        }
        WM_APP_DOWNLOAD => {
            wm_app_download();
            0
        }
        _ => {
            // Default handling
            // SAFETY: delegating unhandled messages to the default window proc.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

// ---------------------------------------------------------------------------
// WM_CONTEXTMENU
// ---------------------------------------------------------------------------

/// Label for the combined Pause/Resume item, reflecting the current state.
fn pause_resume_label(paused: bool) -> &'static str {
    if paused {
        "Resume"
    } else {
        "Pause"
    }
}

fn show_context_menu(hwnd: HWND) {
    // SAFETY: `hwnd` is the widget window; the popup menu is created and
    // destroyed within this call; `TrackPopupMenuEx` is passed a null
    // `TPMPARAMS`; the wide `label` outlives the `AppendMenuW` call; and the
    // foreground/post-null dance works around the `WS_EX_NOACTIVATE` quirk (a
    // non-activating window must be foreground or the menu may fail to dismiss
    // when the user clicks elsewhere).
    unsafe {
        if CONTEXT_MENU_ACTIVE.swap(true, Ordering::Relaxed) {
            return;
        }

        let mut pt = POINT::default();
        GetCursorPos(&mut pt);

        let paused = PAUSED.load(Ordering::Relaxed);
        let label: Vec<u16> = pause_resume_label(paused)
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        let hmenu = CreatePopupMenu();
        AppendMenuW(hmenu, MF_STRING, IDM_PAUSE_RESUME as usize, label.as_ptr());
        AppendMenuW(hmenu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(hmenu, MF_STRING, IDM_OPEN_FOLDER as usize, windows_sys::core::w!("Open Folder"));
        AppendMenuW(hmenu, MF_STRING, IDM_RESET_POS as usize, windows_sys::core::w!("Reset Position"));
        AppendMenuW(hmenu, MF_STRING, IDM_HIDE as usize, windows_sys::core::w!("Hide"));

        SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenuEx(
            hmenu,
            TPM_LEFTALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
            pt.x,
            pt.y,
            hwnd,
            std::ptr::null(),
        );
        // Benign re-post so the menu fully dismisses under WS_EX_NOACTIVATE.
        PostMessageW(hwnd, WM_NULL, 0, 0);
        let _ = DestroyMenu(hmenu);

        match cmd as u32 {
            IDM_PAUSE_RESUME => set_paused(hwnd, !paused),
            IDM_OPEN_FOLDER => handle_open_folder(),
            IDM_RESET_POS => handle_reset_position(),
            IDM_HIDE => handle_hide(),
            _ => {}
        }

        CONTEXT_MENU_ACTIVE.store(false, Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------------------
// WM_PAINT: double-buffered GDI painting
// ---------------------------------------------------------------------------

fn wm_paint(hwnd: HWND) -> LRESULT {
    // SAFETY: `BeginPaint`/`EndPaint` are balanced; the GDI objects used here are
    // the module's cached handles and stay valid for the window lifetime.
    unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let hdc = BeginPaint(hwnd, &mut ps);

        let mut client = RECT::default();
        GetClientRect(hwnd, &mut client);

        // 1. Themed background fill.
        FillRect(hdc, &client, gdi::get_cached_brush());

        // 2. Accent-colored progress bar along the bottom edge.
        let width = client.right - client.left;
        let filled = (width as i64 * PROGRESS_PM.load(Ordering::Relaxed) as i64 / 1000) as i32;
        if filled > 0 {
            let bar = RECT {
                left: client.left,
                top: client.bottom - 4,
                right: client.left + filled,
                bottom: client.bottom,
            };
            FillRect(hdc, &bar, gdi::get_cached_accent_brush());
        }

        // 3. Speed/ETA text in a theme-appropriate color.
        let text_color = if gdi::is_light_theme() { 0x0000_0000 } else { 0x00FF_FFFF };
        let old_bkmode = SetBkMode(hdc, TRANSPARENT as i32);
        let old_text_color = SetTextColor(hdc, text_color);
        let old_font = SelectObject(hdc, gdi::get_cached_font());

        let (speed, eta) = SPEED_SAMPLER.lock().unwrap().current();
        let speed_text = speed
            .map(|s| format!("{:.1} KB/s", s / 1024.0))
            .unwrap_or_else(|| "0.0 KB/s".to_string());
        let eta_text = eta
            .map(|e| format!("ETA {:.0}s", e))
            .unwrap_or_else(|| "ETA --:--".to_string());
        let text = if PAUSED.load(Ordering::Relaxed) {
            format!("Paused  {}  {}", speed_text, eta_text)
        } else {
            format!("{}  {}", speed_text, eta_text)
        };
        let wide: Vec<u16> = text.encode_utf16().collect();

        TextOutW(hdc, client.left + 8, client.top + 6, wide.as_ptr(), wide.len() as i32);

        SelectObject(hdc, old_font);
        SetBkMode(hdc, old_bkmode);
        SetTextColor(hdc, old_text_color);

        EndPaint(hwnd, &ps);
        0
    }
}

// ---------------------------------------------------------------------------
// WM_TIMER: ETA/speed sampling
// ---------------------------------------------------------------------------

fn wm_timer(hwnd: HWND, id: usize) -> LRESULT {
    if id == TIMER_ID && !PAUSED.load(Ordering::Relaxed) {
        // Dummy progress: advance a fake download so the EMA speed/ETA and the
        // accent progress bar animate. Real builds drive this from the engine.
        let downloaded = FAKE_DOWNLOADED.fetch_add(1024, Ordering::Relaxed) + 1024;
        SPEED_SAMPLER
            .lock()
            .unwrap()
            .sample(downloaded, std::time::Instant::now());

        let pm = (downloaded.saturating_mul(1000) / FAKE_TOTAL).min(1000);
        PROGRESS_PM.store(pm as u32, Ordering::Relaxed);

        // SAFETY: invalidating the client area with a null rect is safe.
        unsafe { let _ = InvalidateRect(hwnd, std::ptr::null(), 1); }
    }
    0
}

// ---------------------------------------------------------------------------
// WM_DESTROY: cleanup cached HFONT/HBRUSH
// ---------------------------------------------------------------------------

fn wm_destroy(hwnd: HWND) -> LRESULT {
    // Delete every cached GDI object (background/accent brushes + font).
    gdi::cleanup_gdi();

    // Kill the UI timer if still armed.
    // SAFETY: `hwnd` is the widget window and `TIMER_ID` is the id we arm.
    unsafe {
        let _ = KillTimer(hwnd, TIMER_ID);
    }

    0
}

// ---------------------------------------------------------------------------
// WM_WINDOWPOSCHANGING: clamp to the work area
// ---------------------------------------------------------------------------

fn wm_windowposchanging(lparam: LPARAM) -> LRESULT {
    // SAFETY: `lparam` is a `*mut WINDOWPOS` supplied by the OS for
    // WM_WINDOWPOSCHANGING; we only clamp the rectangle in place.
    unsafe {
        let wpos = &mut *(lparam as *mut WINDOWPOS);

        // Respect explicit no-move requests.
        if wpos.flags & SWP_NOMOVE != 0 {
            return 0;
        }

        let (cx, cy) = gdi::clamp_to_workarea(wpos.x, wpos.y, wpos.cx, wpos.cy);
        wpos.x = cx;
        wpos.y = cy;
    }
    0
}

// ---------------------------------------------------------------------------
// WM_APP_DOWNLOAD: download handed over by the IPC listener thread
// ---------------------------------------------------------------------------

/// Consume a URL stashed by [`request_download`], reveal the widget and reset the
/// (dummy) transfer so the accent bar and speed readout restart for the new job.
fn wm_app_download() {
    let url = PENDING_URL.lock().ok().and_then(|mut slot| slot.take());
    if let Some(url) = url {
        let wide: Vec<u16> = format!("DTray: IPC download requested: {url}\n")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `wide` is a live NUL-terminated UTF-16 buffer valid for the call.
        unsafe { OutputDebugStringW(wide.as_ptr()) };
    }

    FAKE_DOWNLOADED.store(0, Ordering::Relaxed);
    PROGRESS_PM.store(0, Ordering::Relaxed);
    crate::widget::window::show();
    let _ = repaint();
}

// ---------------------------------------------------------------------------
// Public API (exported from module)
// ---------------------------------------------------------------------------

/// Initialize the widget's cached GDI objects. Call once after `window::create()`.
pub fn init_gdi() {
    let _ = gdi::rebuild_gdi();
}

/// Initialize context menu state. Call once after `window::create()`.
/// Menus are built on-demand in WM_CONTEXTMENU handler.
pub fn init_context_menu() {
    // State tracked via CONTEXT_MENU_ACTIVE atomic; menus built on-demand
}

/// Hand a download request from the IPC listener thread to the GUI thread.
///
/// The URL is stashed in `PENDING_URL` and a [`WM_APP_DOWNLOAD`] message is
/// posted; on receipt the widget reveals itself and resets its progress.
/// Returns `false` if the widget window has not been created yet.
pub fn request_download(req: crate::ipc::DownloadRequest) -> bool {
    if let Ok(mut slot) = PENDING_URL.lock() {
        *slot = Some(req.url);
    }
    // SAFETY: `try_get_hwnd` yields the widget window if it was created; posting
    // a custom message with null wparam/lparam is safe. The non-panicking
    // accessor keeps this safe to call from the IPC listener thread.
    unsafe {
        match crate::widget::window::try_get_hwnd() {
            Some(hwnd) => PostMessageW(hwnd, WM_APP_DOWNLOAD, 0, 0) != 0,
            None => false,
        }
    }
}

/// Sample the speed/ETA given the engine's TransferState. Called from the timer
/// handler; the engine passes the current downloaded bytes and the Instant.
pub fn sample_progress(downloaded_bytes: u64, instant: std::time::Instant) {
    SPEED_SAMPLER.lock().unwrap().sample(downloaded_bytes, instant);
}

/// Whether the transfer is currently paused via the context menu.
/// 
/// Consulted by `window::show()` so the throttled UI timer is not re-armed
/// while a paused transfer is (re)displayed.
pub fn is_paused() -> bool {
    PAUSED.load(Ordering::Relaxed)
}

/// Trigger a widget repaint. Called after state changes (progress, timer, etc.).
pub fn repaint() -> std::io::Result<()> {
    let hwnd = get_hwnd();
    // SAFETY: invalidating the widget window with a null rect invalidates the
    // entire client area.
    unsafe {
        let _ = InvalidateRect(hwnd, std::ptr::null(), 1);
    }
    Ok(())
}

/// Set the paused state, disarming/arming the UI timer and repainting once.
/// 
/// Pausing disarms the throttled timer so no progress work happens while
/// frozen; resuming re-arms it. Either way the widget repaints so the menu
/// checkmark and the "Paused" label reflect the new state immediately.
fn set_paused(hwnd: HWND, paused: bool) {
    PAUSED.store(paused, Ordering::Relaxed);
    // SAFETY: `hwnd` is the widget window; `KillTimer`/`SetTimer` operate on the
    // fixed `TIMER_ID` with a `None` callback.
    unsafe {
        if paused {
            let _ = KillTimer(hwnd, TIMER_ID);
        } else {
            SetTimer(hwnd, TIMER_ID, TIMER_INTERVAL_MS, None);
        }
    }
    let _ = repaint();
}

/// Handle Open Folder from context menu: reveal the download destination.
fn handle_open_folder() {
    let dir = downloads_dir();
    // SAFETY: `OutputDebugStringW` is called with a 'static wide string literal.
    unsafe { OutputDebugStringW(windows_sys::core::w!("DTray: Open Folder activated\n")) };
    let _ = std::process::Command::new("explorer").arg(dir).spawn();
}

/// Folder that "Open Folder" reveals: the user's `Downloads` directory when it
/// exists, otherwise DTray's `%LOCALAPPDATA%\DTray` data folder.
fn downloads_dir() -> std::path::PathBuf {
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let downloads = std::path::Path::new(&profile).join("Downloads");
        if downloads.is_dir() {
            return downloads;
        }
    }
    std::path::Path::new(&std::env::var("LOCALAPPDATA").unwrap_or_default()).join("DTray")
}

/// Handle Reset Position from context menu: move back to the bottom-right of the
/// work area and persist the new position.
fn handle_reset_position() {
    // SAFETY: `SetWindowPos` is called with the widget HWND and integer coords;
    // `OutputDebugStringW` is called with a 'static wide string literal.
    unsafe {
        OutputDebugStringW(windows_sys::core::w!("DTray: Reset Position activated\n"));
        let hwnd = get_hwnd();
        let (_, _, right, bottom) = gdi::work_area();
        let x = right - crate::widget::window::WIDGET_WIDTH - 16;
        let y = bottom - crate::widget::window::WIDGET_HEIGHT - 16;
        let _ = SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
        );
        gdi::save_and_clamp_pos(x, y);
    }
}

/// Handle Hide from context menu (hide + kill the UI timer).
fn handle_hide() {
    crate::widget::window::hide();
    // SAFETY: `OutputDebugStringW` is called with a 'static wide string literal.
    unsafe { OutputDebugStringW(windows_sys::core::w!("DTray: Widget hidden via context menu\n")) };
}

#[cfg(test)]
mod tests {
    use super::pause_resume_label;

    #[test]
    fn pause_resume_label_is_state_aware() {
        assert_eq!(pause_resume_label(false), "Pause");
        assert_eq!(pause_resume_label(true), "Resume");
    }
}
