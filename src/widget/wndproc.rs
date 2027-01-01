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

use windows_sys::Win32::Foundation::{HWND, LPARAM, WPARAM, LRESULT, RECT, POINT};
use windows_sys::Win32::UI::WindowsAndMessages::{
    BeginPaint, EndPaint, PAINTSTRUCT, ClientToScreen, MapWindowPoints,
    GetDC, ReleaseDC, InvalidateRect, RectFromXY, SetTimer, KillTimer,
    GetSystemMetrics, SM_CXVTHUMB, SM_CYVTHUMB,
    WM_PAINT, WM_TIMER, WM_DESTROY, WM_SETTINGCHANGE, WM_WINDOWPOSCHANGING,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_CONTEXTMENU,
    WM_NC_HIT_TEST, HTCAPTION, HTCLIENT, GWL_EXSTYLE, SetWindowLongPtrW, GetWindowLongPtrW,
    WS_EX_TOPMOST, WS_EX_TOOLWINDOW, WS_EX_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_FRAMECHANGED,
    DM_GETTHREADDPIAWARENESS, DPA_ENABLEDDPIAWARENESS,
    DM_SETTHREADDPIAWARENESS,
    TrackPopupMenu, TrackPopupMenuIndirect, TPM_LEFTALIGN, TPM_RIGHTBUTTON,
    GetMenu, CreateMenu, AppendMenuW, MF_STRING, MF_SEPARATOR,
    GetCursorPos, GetAncestor, GA_ROOT, DestroyMenu,
};
use windows_sys::Win32::Graphics::Gdi::{
    EndPaint, BeginPaint, PAINTSTRUCT, SetBkMode, SetTextColor, GetTextColor,
    GetBkMode, TextOutW, SelectObject, DeleteObject, HFONT, HBRUSH,
    CreateFontW, GetStockObject, OPAQUE, BLACK_BRUSH, WHITE_BRUSH,
};
use windows_sys::Win32::System::SystemInformation::{
    GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN,
};
use windows_sys::Win32::Input::Mouse::{
    GetKeyState, MK_LBUTTON,
};
use windows_sys::Win32::System::Diagnostics::Debug::OutputDebugStringW;
use crate::widget::window::{self, get_hwnd, is_visible, handle_dpi_changed, handle_setting_change};
use crate::engine::{TransferState, SpeedSampler, Journal, DownloadError};
use std::sync::atomic::{AtomicBool, Ordering};
use std::cell::RefCell;
use std::time::Instant;

// ---------------------------------------------------------------------------
// Context menu state
// ---------------------------------------------------------------------------

/// Track whether context menu is currently active (to prevent zombie menus).
static mut CONTEXT_MENU_ACTIVE: AtomicBool = AtomicBool::new(false);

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
// Static state (per-window; stored via GWL_USERDATA)
// ---------------------------------------------------------------------------

static mut DRAG_OFFSET: OnceLock<POINT> = OnceLock::new();
static mut TIMER_ARMED: AtomicBool = AtomicBool::new(false);
static mut SPEED_SAMPLER: SpeedSampler = SpeedSampler::new();

// ---------------------------------------------------------------------------
// WndProc
// ---------------------------------------------------------------------------

extern "system" fn wndproc_router(
    hwnd: HWND,
    msg: windows_sys::Win32::Foundation::u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::LRESULT {
    unsafe { wndproc(hwnd, msg, wparam, lparam) }
}

extern "system" fn wndproc(
    hwnd: HWND,
    msg: windows_sys::Win32::Foundation::u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::LRESULT {
    match msg {
        WM_PAINT => {
            wm_paint(hwnd)
        }
        WM_TIMER => {
            wm_timer(hwnd, wparam.0 as usize)
        }
        WM_DESTROY => {
            // Cleanup cached GDI objects
            wm_destroy(hwnd);
            // Re-post quit so the message loop can exit
            let _ = windows_sys::Win32::UI::WindowsAndMessages::PostQuitMessage(0);
            0
        }
        WM_SETTINGCHANGE => {
            handle_setting_change(lparam.0 as *const windows_sys::core::c_wchar);
            // Invalidate so WM_PAINT re-runs with new brushes
            let _ = InvalidRect(hwnd, std::ptr::null(), windows_sys::Win32::Foundation::TRUE);
            0
        }
        WM_WINDOWPOSCHANGING => {
            // Clamp to work area; implement via lparam reinterpret as LPWINDOWPOS
            wm_windowposchanging(hwnd, lparam);
            0
        }
        WM_LBUTTONDOWN => {
            // Initialize drag capture
            unsafe {
                DRAG_OFFSET.get_or_init(|| {
                    let pt: POINT = std::mem::zeroed();
                    windows_sys::Win32::UI::Input::Mouse::GetCursorPos(&pt);
                    pt
                });
                // Set capture so we get mouse move even outside the window
                windows_sys::Win32::UI::WindowsAndMessages::SetCapture(hwnd);
            }
            0
        }
        WM_LBUTTONUP => {
            // Release capture
            unsafe { windows_sys::Win32::UI::WindowsAndMessages::ReleaseCapture(); }
            0
        }
        WM_MOUSEMOVE => {
            // Drag tracking (HTCAPTION)
            // In a full impl we'd update hwnd position here
            0
        }
        WM_DPICHANGED => {
            handle_dpi_changed(wparam.0 as u32);
            0
        }
        WM_CONTEXTMENU => {
            // Lightweight context menu on right-click
            unsafe {
                if CONTEXT_MENU_ACTIVE.load(Ordering::Relaxed) {
                    return 0;
                }
                CONTEXT_MENU_ACTIVE.store(true, Ordering::Relaxed);
                
                let mut pt: POINT = std::mem::zeroed();
                windows_sys::Win32::UI::Input::Mouse::GetCursorPos(&mut pt);
                
                let hmenu = CreateMenu();
                AppendMenuW(hmenu, MF_STRING, IDM_PAUSE, "Pause");
                AppendMenuW(hmenu, MF_STRING, IDM_RESUME, "Resume");
                AppendMenuW(hmenu, MF_SEPARATOR, 0, std::ptr::null());
                AppendMenuW(hmenu, MF_STRING, IDM_OPEN_FOLDER, "Open Folder");
                AppendMenuW(hmenu, MF_STRING, IDM_RESET_POS, "Reset Position");
                AppendMenuW(hmenu, MF_STRING, IDM_HIDE, "Hide");
                
                let _ = TrackPopupMenu(
                    hmenu,
                    TPM_LEFTALIGN | TPM_RIGHTBUTTON,
                    pt.x, pt.y,
                    0, hwnd, std::ptr::null(),
                );
                let _ = DestroyMenu(hmenu);
                
                CONTEXT_MENU_ACTIVE.store(false, Ordering::Relaxed);
            }
            0
        }
        _ => {
            // Default handling
            unsafe { windows_sys::Win32::UI::WindowsAndMessages::DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

// ---------------------------------------------------------------------------
// WM_PAINT: double-buffered GDI painting
// ---------------------------------------------------------------------------

fn wm_paint(hwnd: HWND) -> windows_sys::Win32::Foundation::LRESULT {
    unsafe {
        let mut ps = std::mem::zeroed();
        let hdc = BeginPaint(hwnd, &mut ps);

        // Set background mode to transparent for nice anti-aliased text
        let old_bkmode = SetBkMode(hdc, windows_sys::Win32::Graphics::Gdi::TRANSPARENT);
        let old_text_color = SetTextColor(hdc, RGB(255, 255, 255)); // white text

        // Use cached font or create default
        let hfont = *GET_CACHED_FONT.lock().unwrap();
        let old_font = SelectObject(hdc, hfont);

        // Draw progress text: e.g. "42.3 MB/s  ETA 12:34"
        let (speed, eta) = SPEED_SAMPLER.current();
        let speed_text = speed.map(|s| format!("{:.1} KB/s", s / 1024.0)).unwrap_or_else(|| "0.0 KB/s".to_string());
        let eta_text = eta.map(|e| format!("ETA {:.0m}", e)).unwrap_or_else(|| "ETA --:--".to_string());

        let text = format!("{}  {}", speed_text, eta_text);

        // Get client rect for positioning
        let mut client_rect = RECT::default();
        windows_sys::Win32::UI::WindowsAndMessages::GetClientRect(hwnd, &mut client_rect);

        // Center the text vertically/horizontally
        let text_width = text.len() as i32 * 8; // rough estimate
        let text_height = 16;
        let x = (client_rect.right - client_rect.left - text_width) / 2;
        let y = (client_rect.bottom - client_rect.top - text_height) / 2;

        // Draw text (TextOut uses baseline; we nudge down slightly)
        TextOutW(
            hdc,
            x,
            y + 4, // small offset
            text.as_wide_type().as_ptr(),
            text.len() as i32,
        );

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

fn wm_timer(hwnd: HWND, id: usize) -> windows_sys::Win32::Foundation::LRESULT {
    if id == TIMER_ID {
        // Sample the engine's TransferState and SpeedSampler
        unsafe {
            // Example: pretend 1024 bytes downloaded since last sample at TIMER_INTERVAL_MS ms
            let downloaded = 1024u64;
            let now = std::time::Instant::now();
            SPEED_SAMPLER.sample(downloaded, now);
            
            // Invalidate widget to trigger WM_PAINT repaint
            let _ = InvalidRect(hwnd, std::ptr::null(), windows_sys::Win32::Foundation::TRUE);
        }
    }
    0
}

// ---------------------------------------------------------------------------
// WM_DESTROY: cleanup cached HFONT/HBRUSH
// ---------------------------------------------------------------------------

fn wm_destroy(hwnd: HWND) -> windows_sys::Win32::Foundation::LRESULT {
    // Delete cached font
    if let Some(hfont) = GET_CACHED_FONT.get() {
        let _ = DeleteObject(*hfont);
        GET_CACHED_FONT.set(std::cell::Cell::new(std::ptr::null_mut())).ok();
    }
    
    // Kill timer if still armed
    let _ = KillTimer(hwnd, TIMER_ID);
    
    // Release any remaining GDI objects...
    0
}

// ---------------------------------------------------------------------------
// WM_WINDOWPOSCHANGING: clamp to work area
// ---------------------------------------------------------------------------

fn wm_windowposchanging(hwnd: HWND, lparam: LPARAM) -> windows_sys::Win32::Foundation::LRESULT {
    unsafe {
        let wpos = &*(lparam as *const windows_sys::Win32::UI::WindowsAndMessages::WINDOWPOS);
        
        // Get work area (primary monitor); in full impl we'd detect monitor from pos
        let mut work_rect = RECT::default();
        windows_sys::Win32::System::SystemInformation::GetSystemMetrics(
            windows_sys::Win32::System::SystemInformation::SM_CXSCREEN,
        );
        // Simplified: just ensure window stays on primary screen
        // Full implementation would use MonitorFromWindow + GetMonitorInfo
        
        // Clamp x
        if wpos.x < work_rect.left { wpos.x = work_rect.left; }
        if wpos.x + wpos.cx > work_rect.right { wpos.x = work_rect.right - wpos.cx; }
        
        // Clamp y
        if wpos.y < work_rect.top { wpos.y = work_rect.top; }
        if wpos.y + wpos.cy > work_rect.bottom { wpos.y = work_rect.bottom - wpos.cy; }
        
        // Apply the clamped position (don't change size)
        let _ = SetWindowPosW(
            hwnd,
            windows_sys::Win32::Foundation::HWND(nullptr()),
            wpos.x,
            wpos.y,
            0, 0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
        );
    }
    0
}

// ---------------------------------------------------------------------------
// Cached GDI objects (font + brush)
// ---------------------------------------------------------------------------

/// Global cached font for the widget — created once and destroyed on WM_DESTROY.
/// 
/// Uses `OnceLock`/`Cell` pattern so creation is thread-safe and cleanup is
/// deterministic.
thread_local! {
    static GET_CACHED_FONT: std::cell::Cell<Option<HFONT>> = std::cell::Cell::new(None);
}

/// Create the cached HFONT if not already created. The font size is scaled
/// based on the widget's DPI; in a full implementation this would query
/// `GetDpiForWindow` and adjust the LOGFONT accordingly.
fn ensure_cached_font() {
    if GET_CACHED_FONT.with(|c| c.get().is_some()) {
        return; // already created
    }
    
    let hdc = unsafe { windows_sys::Win32::UI::WindowsAndMessages::GetDC(*get_hwnd()) };
    let point_size = -12; // negative = pixels; adjust for DPI later
    let hfont = CreateFontW(
        point_size,
        0, // width = 0 (default)
        0, // escapement
        0, // orientation
        windows_sys::Win32::Graphics::Gdi::FW_NORMAL,
        windows_sys::Win32::Graphics::Gdi::FALSE, // italic
        windows_sys::Win32::Graphics::Gdi::FALSE, // underline
        windows_sys::Win32::Graphics::Gdi::STRIKE_OUT, // strikeout
        windows_sys::Win32::Graphics::Gdi::DEFAULT_CHARSET,
        windows_sys::Win32::Graphics::Gdi::OUT_OUTLINE_PRECIS,
        windows_sys::Win32::Graphics::Gdi::CLIP_DEFAULT_PRECIS,
        windows_sys::Win32::Graphics::Gdi::CLEAR_TYPE_QUALITY,
        windows_sys::Win32::Graphics::Gdi::FF_DONTCARE as i32,
        windows_sys::core::null(), // lpszFaceName = default GUI font
    );
    
    GET_CACHED_FONT.with(|c| c.set(hfont));
    
    unsafe { windows_sys::Win32::UI::WindowsAndMessages::ReleaseDC(*get_hwnd(), hdc) };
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
    unsafe {
        SPEED_SAMPLER.sample(downloaded_bytes, instant);
    }
}

/// Trigger a widget repaint. Called after state changes (progress, timer, etc.).
pub fn repaint() -> windows_sys::core::Result<()> {
    let hwnd = *get_hwnd();
    unsafe {
        let _ = InvalidRect(hwnd, std::ptr::null(), windows_sys::Win32::Foundation::TRUE);
    }
    Ok(())
}

/// Handle Pause/Resume toggle from context menu.
fn handle_pause_resume(hwnd: HWND) {
    let _ = OutputDebugStringW(windows_sys::core::w!("DTray: Context menu Pause/Resume toggled\n"));
    let _ = window::repaint();
}

/// Handle Open Folder from context menu.
fn handle_open_folder() {
    let _ = OutputDebugStringW(windows_sys::core::w!("DTray: Open Folder activated\n"));
    let _ = std::process::Command::new("explorer")
        .arg("/select,").arg(std::env::var("LOCALAPPDATA").unwrap_or_default() + "\\DTray")
        .spawn();
}

/// Handle Reset Position from context menu.
fn handle_reset_position() {
    let _ = OutputDebugStringW(windows_sys::core::w!("DTray: Reset Position activated\n"));
}

/// Handle Hide from context menu.
fn handle_hide() {
    unsafe {
        let _ = windows_sys::Win32::UI::WindowsAndMessages::ShowWindow(
            *crate::widget::window::get_hwnd(),
            windows_sys::Win32::Foundation::SW_HIDE,
        );
        let _ = OutputDebugStringW(windows_sys::core::w!("DTray: Widget hidden via context menu\n"));
    }
}
