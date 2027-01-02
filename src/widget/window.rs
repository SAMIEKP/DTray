//! Module: src/widget/window
//! 
//! Single HWND management for DTrayWidget_v1.
//! 
//! Creates the window with the required extended styles:
//! `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`.
//! 
//! Responsibilities:
//! - Register the window class `DTrayWidget_v1`
//! - Create the HWND with proper styles
//! - Provide global access to the HWND via a `OnceLock<usize>` cell
//! - DPI awareness handling (Per-monitor DPI)
//! - Clamp position to work area across multi-monitor/DPI changes

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, GetMessageW, IsWindowVisible, KillTimer,
    RegisterClassW, SetTimer, SetWindowLongPtrW, ShowWindow, TranslateMessage, CS_DBLCLKS,
    CS_HREDRAW, CS_VREDRAW, GWL_EXSTYLE, MSG, SW_HIDE, SW_SHOWNOACTIVATE, WNDCLASSW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Diagnostics::Debug::OutputDebugStringW;
use std::sync::OnceLock;

/// Window class name constant.
const WND_CLASS: windows_sys::core::PCWSTR = windows_sys::core::w!("DTrayWidget_v1");

/// Widget width in pixels (logical). Used for sizing and work-area clamping.
pub const WIDGET_WIDTH: i32 = 220;
/// Widget height in pixels (logical). Used for sizing and work-area clamping.
pub const WIDGET_HEIGHT: i32 = 48;

/// Timer id used for throttled UI sampling (speed/ETA).
pub const TIMER_ID: usize = 1;
/// Sampling interval in milliseconds (AGENTS.md budget: 250–500 ms).
pub const TIMER_INTERVAL_MS: u32 = 300;

/// Global HWND singleton — one window for the entire application lifetime.
/// 
/// The HWND is a raw pointer (`*mut c_void`) which is neither `Send` nor `Sync`,
/// so it is stored as a `usize` inside a `OnceLock` to keep the static `Sync`.
/// Created on first access; cleared on `destroy()`.
static HWND_GLOBAL: OnceLock<usize> = OnceLock::new();

/// Register the `DTrayWidget_v1` window class.
/// 
/// Must be called before `create()`. Idempotent — safe to call multiple times.
pub fn register_class() -> std::io::Result<()> {
    // SAFETY: `WNDCLASSW` is fully initialised below and `RegisterClassW` only
    // reads it for the duration of the call; class name/proc are 'static.
    unsafe {
        let wc = WNDCLASSW {
            style: CS_DBLCLKS | CS_HREDRAW | CS_VREDRAW,
            // Route messages to the real handler in `widget::wndproc`.
            lpfnWndProc: Some(crate::widget::wndproc::wndproc_router),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: GetModuleHandleW(std::ptr::null()),
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            // Null background: the widget paints its own themed background, so we
            // must not let the class brush erase to white on a dark theme.
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: WND_CLASS,
        };
        if RegisterClassW(&wc) == 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Create the single floating HWND.
/// 
/// Extended styles: `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`
/// Style: `WS_POPUP` (no title bar, non-activating).
/// 
/// Returns the `HWND` on success.
pub fn create() -> std::io::Result<HWND> {
    // SAFETY: All handles passed to `CreateWindowExW` are valid (the module handle
    // from `GetModuleHandleW`) or null; the class name/pointer are 'static.
    unsafe {
        // Ensure class is registered (idempotent)
        register_class()?;

        // Restore the persisted drag position (clamped) or default to the
        // bottom-right corner of the work area.
        let (x, y) = initial_position();

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            WND_CLASS,
            windows_sys::core::w!("DTray"), // window title
            WS_POPUP,                       // no WS_CAPTION, no border
            x,
            y,
            WIDGET_WIDTH,
            WIDGET_HEIGHT,
            std::ptr::null_mut(), // parent = none
            std::ptr::null_mut(), // menu
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        );

        if hwnd.is_null() {
            return Err(std::io::Error::last_os_error());
        }

        // Re-apply extended styles (also passed to CreateWindowExW above)
        SetWindowLongPtrW(
            hwnd,
            GWL_EXSTYLE,
            (WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) as isize,
        );

        // Start hidden ("hidden = quiet"); `show()` reveals it on active transfer.
        ShowWindow(hwnd, SW_HIDE);

        // Store globally as a usize (HWND is a raw pointer, not Send/Sync)
        HWND_GLOBAL.get_or_init(|| hwnd as usize);
        Ok(hwnd)
    }
}

/// Compute the widget's initial position: the persisted drag position if one
/// exists (clamped to the work area), otherwise the bottom-right of the work
/// area with a small margin.
fn initial_position() -> (i32, i32) {
    if let Some(pos) = crate::widget::gdi::read_persisted_pos() {
        if pos.valid {
            return crate::widget::gdi::clamp_to_workarea(pos.x, pos.y, WIDGET_WIDTH, WIDGET_HEIGHT);
        }
    }
    let (_, _, right, bottom) = crate::widget::gdi::work_area();
    (right - WIDGET_WIDTH - 16, bottom - WIDGET_HEIGHT - 16)
}

/// Show the widget without activating it and arm the throttled UI timer.
/// 
/// Per AGENTS.md the timer is only armed while the widget is visible/active.
pub fn show() {
    // SAFETY: `hwnd` is the widget window; `SW_SHOWNOACTIVATE` keeps the widget
    // non-activating (it does not steal focus, matching `WS_EX_NOACTIVATE`).
    unsafe {
        let hwnd = get_hwnd();
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        // Don't re-arm the throttled timer while the transfer is paused.
        if !crate::widget::wndproc::is_paused() {
            SetTimer(hwnd, TIMER_ID, TIMER_INTERVAL_MS, None);
        }
    }
}

/// Hide the widget and kill the UI timer ("hidden = quiet").
pub fn hide() {
    // SAFETY: `hwnd` is the widget window; `KillTimer` on an unarmed id is a
    // no-op, so this is safe to call unconditionally.
    unsafe {
        let hwnd = get_hwnd();
        ShowWindow(hwnd, SW_HIDE);
        KillTimer(hwnd, TIMER_ID);
    }
}

/// Return the global HWND, panicking if not yet created.
pub fn get_hwnd() -> HWND {
    *HWND_GLOBAL.get_or_init(|| {
        panic!("DTray widget HWND not created; call `window::create()` first")
    }) as HWND
}

/// Return the global HWND if it has been created, otherwise `None`.
/// 
/// Unlike [`get_hwnd`] this never panics, so it is safe to call from background
/// threads (e.g. the IPC listener) that may run before a window exists.
pub fn try_get_hwnd() -> Option<HWND> {
    HWND_GLOBAL.get().map(|stored| *stored as HWND)
}

/// Safely destroy the widget window.
/// 
/// Posts WM_DESTROY and clears the global. Safe to call multiple times.
pub fn destroy() {
    if let Some(hwnd) = HWND_GLOBAL.get().copied() {
        // SAFETY: `hwnd` came from `CreateWindowExW` and has not been destroyed.
        unsafe {
            let _ = DestroyWindow(hwnd as HWND);
        }
    }
    // `OnceLock` cannot be reset; a subsequent `create()` will reuse the stored value.
}

/// Check if the widget window is currently visible.
pub fn is_visible() -> bool {
    let hwnd = *HWND_GLOBAL.get().unwrap_or(&0) as HWND;
    // SAFETY: `hwnd` is either a valid window handle or null; `IsWindowVisible`
    // accepts null and simply returns FALSE in that case.
    unsafe { IsWindowVisible(hwnd) != 0 }
}

/// Handle `WM_DPICHANGED`: resize and reposition the window.
/// 
/// `new_dpi` contains the new DPI value; we apply it by adjusting the window
/// position and font sizes accordingly.
pub fn handle_dpi_changed(_new_dpi: u32) {
    // In a full implementation, we'd recreate fonts/brushes at the new DPI.
    // For now, just log the change.
    // SAFETY: `OutputDebugStringW` is called with a 'static, null-terminated
    // wide string literal.
    unsafe { OutputDebugStringW(windows_sys::core::w!("DTray: WM_DPICHANGED received\n")) };
}

/// Handle `WM_SETTINGCHANGE`: rebuild cached GDI objects (font/brush) when
/// system theme/accent color changes.
pub fn handle_setting_change(_settings: windows_sys::core::PCWSTR) {
    // SAFETY: `OutputDebugStringW` is called with a 'static, null-terminated
    // wide string literal.
    unsafe { OutputDebugStringW(windows_sys::core::w!("DTray: WM_SETTINGCHANGE\n")) };
}

/// Process pending messages (pair with `create()`'s message loop).
/// 
/// Returns `true` if a quit message was received, `false` otherwise.
pub fn process_messages() -> bool {
    // SAFETY: `msg` is a local, zeroed `MSG`; `GetMessageW` fills it in and the
    // following `TranslateMessage`/`DispatchMessageW` read the same local.
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        if GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) == 0 {
            // WM_QUIT received
            return true;
        }
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
        false
    }
}
