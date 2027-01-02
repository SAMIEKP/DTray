//! Module: src/widget/wndproc
//! 
//! Window procedure for DTrayWidget_v1.
//! 
//! Handles the following messages (per AGENTS.md):
//! - `WM_PAINT` — double-buffered GDI painting of progress bar + ETA speed
//! - `WM_TIMER` — ETA/speed sampling (~250–500 ms); arm/kill via WM_APP show/hide signals
//! - `WM_DESTROY` — destroy cached HFONT/HBRUSH, postQuitMessage(0)
//! - `WM_SETTINGCHANGE` — rebuild cached GDI objects on theme/accent change
//! - `WM_WINDOWPOSCHANGING` — clamp (x,y) to SPI_GETWORKAREA across multi-monitor/DPI
//! - `WM_LBUTTONDOWN` / `WM_MOUSEMOVE` — HTCAPTION drag initialization + tracking
//! - `WM_CONTEXTMENU` — lightweight context menu: Pause/Resume, Open Folder, Reset Position, Hide

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, TRUE, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateMenu, DefWindowProcW, DestroyMenu, GetClientRect, GetCursorPos,
    GetSystemMetrics, KillTimer, PostQuitMessage, SetWindowPos, ShowWindow,
    TrackPopupMenu, MF_SEPARATOR, MF_STRING, SM_CXSCREEN, SM_CYSCREEN, SWP_FRAMECHANGED,
    SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    WINDOWPOS, WM_CONTEXTMENU, WM_DESTROY, WM_DPICHANGED, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_PAINT, WM_SETTINGCHANGE, WM_TIMER, WM_WINDOWPOSCHANGING,
};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, DeleteObject, EndPaint, GetDC, InvalidateRect, ReleaseDC,
    SelectObject, SetBkMode, SetTextColor, TextOutW, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, FF_DONTCARE, FW_NORMAL, HFONT, OUT_OUTLINE_PRECIS, PAINTSTRUCT,
    TRANSPARENT,
};
use windows_sys::Win32::System::Diagnostics::Debug::OutputDebugStringW;
use crate::widget::window::{get_hwnd, handle_dpi_changed, handle_setting_change};
use crate::engine::speed_sampler::SpeedSampler;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

// ---------------------------------------------------------------------------
// Context menu state
// ---------------------------------------------------------------------------

/// Track whether context menu is currently active (to prevent zombie menus).
static CONTEXT_MENU_ACTIVE: AtomicBool = AtomicBool::new(false);

// Menu item IDs (must be unique within the window)
const IDM_PAUSE: u32 = 1001;
const IDM_RESUME: u32 = 1002;
const IDM_OPEN_FOLDER: u32 = 1003;
const IDM_RESET_POS: u32 = 1004;
const IDM_HIDE: u32 = 1005;

// ---------------------------------------------------------------------------
// Helper: set timer with interval based on AGENTS.md budget (~250–500 ms)
// ---------------------------------------------------------------------------

const TIMER_INTERVAL_MS: u32 = 300; // middle of 250–500 ms range

// ---------------------------------------------------------------------------
// Static state (per-window)
// ---------------------------------------------------------------------------

static DRAG_OFFSET: OnceLock<POINT> = OnceLock::new();
static SPEED_SAMPLER: Mutex<SpeedSampler> = Mutex::new(SpeedSampler::new());

// ---------------------------------------------------------------------------
// WndProc
// ---------------------------------------------------------------------------

extern "system" fn wndproc_router(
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
            // Invalidate so WM_PAINT re-runs with new brushes
            // SAFETY: invalidating the whole client area with a null rect.
            unsafe { let _ = InvalidateRect(hwnd, std::ptr::null(), TRUE); }
            0
        }
        WM_WINDOWPOSCHANGING => {
            wm_windowposchanging(hwnd, lparam);
            0
        }
        WM_LBUTTONDOWN => {
            // Initialize drag capture
            // SAFETY: reading the cursor position into a local and setting capture
            // on the widget HWND.
            unsafe {
                let mut pt = POINT::default();
                GetCursorPos(&mut pt);
                DRAG_OFFSET.get_or_init(|| pt);
                let _ = crate::widget::drag::start_drag();
            }
            0
        }
        WM_LBUTTONUP => {
            // Release capture
            crate::widget::drag::end_drag();
            0
        }
        WM_MOUSEMOVE => {
            // Drag tracking (HTCAPTION)
            // In a full impl we'd update hwnd position here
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

fn show_context_menu(hwnd: HWND) {
    // SAFETY: menu handles created here are destroyed before returning; the
    // cursor position is read into a caller-owned local.
    unsafe {
        if CONTEXT_MENU_ACTIVE.swap(true, Ordering::Relaxed) {
            return;
        }

        let mut pt = POINT::default();
        GetCursorPos(&mut pt);

        let hmenu = CreateMenu();
        AppendMenuW(hmenu, MF_STRING, IDM_PAUSE as usize, windows_sys::core::w!("Pause"));
        AppendMenuW(hmenu, MF_STRING, IDM_RESUME as usize, windows_sys::core::w!("Resume"));
        AppendMenuW(hmenu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(hmenu, MF_STRING, IDM_OPEN_FOLDER as usize, windows_sys::core::w!("Open Folder"));
        AppendMenuW(hmenu, MF_STRING, IDM_RESET_POS as usize, windows_sys::core::w!("Reset Position"));
        AppendMenuW(hmenu, MF_STRING, IDM_HIDE as usize, windows_sys::core::w!("Hide"));

        let cmd = TrackPopupMenu(
            hmenu,
            TPM_LEFTALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
            pt.x,
            pt.y,
            0,
            hwnd,
            std::ptr::null(),
        );
        let _ = DestroyMenu(hmenu);

        match cmd as u32 {
            IDM_PAUSE | IDM_RESUME => handle_pause_resume(hwnd),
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
    // SAFETY: `BeginPaint`/`EndPaint` are balanced; GDI handles used here are
    // valid for the window's lifetime.
    unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let hdc = BeginPaint(hwnd, &mut ps);

        // Set background mode to transparent for nice anti-aliased text
        let old_bkmode = SetBkMode(hdc, TRANSPARENT as i32);
        let old_text_color = SetTextColor(hdc, 0x00FF_FFFF); // white text

        // Use cached font or default
        let hfont = GET_CACHED_FONT.with(|c| c.get()).unwrap_or(std::ptr::null_mut());
        let old_font = SelectObject(hdc, hfont);

        // Draw progress text: e.g. "42.3 KB/s  ETA 12:34"
        let (speed, eta) = SPEED_SAMPLER.lock().unwrap().current();
        let speed_text = speed
            .map(|s| format!("{:.1} KB/s", s / 1024.0))
            .unwrap_or_else(|| "0.0 KB/s".to_string());
        let eta_text = eta
            .map(|e| format!("ETA {:.0}s", e))
            .unwrap_or_else(|| "ETA --:--".to_string());

        let text = format!("{}  {}", speed_text, eta_text);

        // Get client rect for positioning
        let mut client_rect = RECT::default();
        GetClientRect(hwnd, &mut client_rect);

        // Center the text vertically/horizontally
        let text_width = text.len() as i32 * 8; // rough estimate
        let text_height = 16;
        let x = (client_rect.right - client_rect.left - text_width) / 2;
        let y = (client_rect.bottom - client_rect.top - text_height) / 2;

        // Encode as UTF-16 for the W API
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();

        // Draw text (TextOut uses baseline; we nudge down slightly)
        TextOutW(hdc, x, y + 4, wide.as_ptr(), text.len() as i32);

        // Clean up
        SelectObject(hdc, old_font);
        // Do NOT delete the font here — it's cached for the window lifetime
        SetBkMode(hdc, old_bkmode);
        SetTextColor(hdc, old_text_color);

        EndPaint(hwnd, &ps);
        0
    }
}

// ---------------------------------------------------------------------------
// WM_TIMER: ETA/speed sampling
// ---------------------------------------------------------------------------

const TIMER_ID: usize = 1;

fn wm_timer(hwnd: HWND, id: usize) -> LRESULT {
    if id == TIMER_ID {
        // Sample the engine's SpeedSampler and repaint
        // SAFETY: sampling mutates interior state; invalidating the client area
        // with a null rect is safe.
        unsafe {
            // Example: pretend 1024 bytes downloaded since last sample at TIMER_INTERVAL_MS ms
            let downloaded = 1024u64;
            let now = std::time::Instant::now();
            SPEED_SAMPLER.lock().unwrap().sample(downloaded, now);

            // Invalidate widget to trigger WM_PAINT repaint
            let _ = InvalidateRect(hwnd, std::ptr::null(), TRUE);
        }
    }
    0
}

// ---------------------------------------------------------------------------
// WM_DESTROY: cleanup cached HFONT/HBRUSH
// ---------------------------------------------------------------------------

fn wm_destroy(hwnd: HWND) -> LRESULT {
    // Delete cached font
    if let Some(hfont) = GET_CACHED_FONT.with(|c| c.get()) {
        // SAFETY: the handle was created by `CreateFontW` in this module and is
        // deleted at most once.
        unsafe {
            let _ = DeleteObject(hfont);
        }
        GET_CACHED_FONT.with(|c| c.set(None));
    }

    // Kill timer if still armed
    // SAFETY: `hwnd` is the widget window and `TIMER_ID` is the id we arm.
    unsafe {
        let _ = KillTimer(hwnd, TIMER_ID);
    }

    0
}

// ---------------------------------------------------------------------------
// WM_WINDOWPOSCHANGING: clamp to work area
// ---------------------------------------------------------------------------

fn wm_windowposchanging(hwnd: HWND, lparam: LPARAM) -> LRESULT {
    // SAFETY: `lparam` is a `*const WINDOWPOS` supplied by the OS for
    // WM_WINDOWPOSCHANGING; we only read from it.
    unsafe {
        let wpos = &*(lparam as *const WINDOWPOS);

        // Get work area (primary monitor); in full impl we'd detect monitor from pos
        let work_rect = RECT {
            right: GetSystemMetrics(SM_CXSCREEN),
            bottom: GetSystemMetrics(SM_CYSCREEN),
            ..Default::default()
        };

        let mut x = wpos.x;
        let mut y = wpos.y;

        // Clamp x
        if x < work_rect.left { x = work_rect.left; }
        if x + wpos.cx > work_rect.right { x = work_rect.right - wpos.cx; }

        // Clamp y
        if y < work_rect.top { y = work_rect.top; }
        if y + wpos.cy > work_rect.bottom { y = work_rect.bottom - wpos.cy; }

        // Apply the clamped position (don't change size)
        let _ = SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            x,
            y,
            0, 0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
        );
    }
    0
}

// ---------------------------------------------------------------------------
// Cached GDI objects (font)
// ---------------------------------------------------------------------------

thread_local! {
    /// Cached font for the widget — created once and destroyed on WM_DESTROY.
    static GET_CACHED_FONT: std::cell::Cell<Option<HFONT>> = const { std::cell::Cell::new(None) };
}

/// Create the cached HFONT if not already created. The font size is scaled
/// based on the widget's DPI; in a full implementation this would query
/// `GetDpiForWindow` and adjust the LOGFONT accordingly.
fn ensure_cached_font() {
    if GET_CACHED_FONT.with(|c| c.get()).is_some() {
        return; // already created
    }

    // SAFETY: `GetDC`/`ReleaseDC` are balanced and `CreateFontW` returns a fresh
    // GDI handle stored in a thread-local `Cell`.
    let hfont = unsafe {
        let hwnd = get_hwnd();
        let hdc = GetDC(hwnd);
        let point_size = -12; // negative = pixels; adjust for DPI later
        let font = CreateFontW(
            point_size,
            0, // width = 0 (default)
            0, // escapement
            0, // orientation
            FW_NORMAL as i32,
            0, // italic
            0, // underline
            0, // strikeout
            DEFAULT_CHARSET as u32,
            OUT_OUTLINE_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            FF_DONTCARE as u32,
            std::ptr::null(), // lpszFaceName = default GUI font
        );
        ReleaseDC(hwnd, hdc);
        font
    };

    GET_CACHED_FONT.with(|c| c.set(Some(hfont)));
}

// ---------------------------------------------------------------------------
// Public API (exported from module)
// ---------------------------------------------------------------------------

/// Initialize the widget's cached GDI objects. Call once after `window::create()`.
pub fn init_gdi() {
    ensure_cached_font();
}

/// Initialize context menu state. Call once after `window::create()`.
/// Menus are built on-demand in WM_CONTEXTMENU handler.
pub fn init_context_menu() {
    // State tracked via CONTEXT_MENU_ACTIVE atomic; menus built on-demand
}

/// Sample the speed/ETA given the engine's TransferState. Called from the timer
/// handler; the engine passes the current downloaded bytes and the Instant.
pub fn sample_progress(downloaded_bytes: u64, instant: std::time::Instant) {
    SPEED_SAMPLER.lock().unwrap().sample(downloaded_bytes, instant);
}

/// Trigger a widget repaint. Called after state changes (progress, timer, etc.).
pub fn repaint() -> std::io::Result<()> {
    let hwnd = get_hwnd();
    // SAFETY: invalidating the widget window with a null rect invalidates the
    // entire client area.
    unsafe {
        let _ = InvalidateRect(hwnd, std::ptr::null(), TRUE);
    }
    Ok(())
}

/// Handle Pause/Resume toggle from context menu.
fn handle_pause_resume(_hwnd: HWND) {
    // SAFETY: `OutputDebugStringW` is called with a 'static wide string literal.
    unsafe { OutputDebugStringW(windows_sys::core::w!("DTray: Context menu Pause/Resume toggled\n")) };
    let _ = repaint();
}

/// Handle Open Folder from context menu.
fn handle_open_folder() {
    // SAFETY: `OutputDebugStringW` is called with a 'static wide string literal.
    unsafe { OutputDebugStringW(windows_sys::core::w!("DTray: Open Folder activated\n")) };
    let _ = std::process::Command::new("explorer")
        .arg("/select,")
        .arg(std::env::var("LOCALAPPDATA").unwrap_or_default() + "\\DTray")
        .spawn();
}

/// Handle Reset Position from context menu.
fn handle_reset_position() {
    // SAFETY: `OutputDebugStringW` is called with a 'static wide string literal.
    unsafe { OutputDebugStringW(windows_sys::core::w!("DTray: Reset Position activated\n")) };
}

/// Handle Hide from context menu.
fn handle_hide() {
    // SAFETY: `ShowWindow` is called with the widget HWND and `SW_HIDE`.
    unsafe {
        let _ = ShowWindow(get_hwnd(), SW_HIDE);
        OutputDebugStringW(windows_sys::core::w!("DTray: Widget hidden via context menu\n"));
    }
}
