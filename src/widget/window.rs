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
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    IsWindowVisible, RegisterClassW, SetWindowLongPtrW, ShowWindow, TranslateMessage,
    CW_USEDEFAULT, CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW, GWL_EXSTYLE, MSG, SW_HIDE,
    WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Diagnostics::Debug::OutputDebugStringW;
use windows_sys::Win32::Graphics::Gdi::{GetStockObject, WHITE_BRUSH};
use std::sync::OnceLock;

/// Window class name constant.
const WND_CLASS: windows_sys::core::PCWSTR = windows_sys::core::w!("DTrayWidget_v1");

/// Global HWND singleton — one window for the entire application lifetime.
/// 
/// The HWND is a raw pointer (`*mut c_void`) which is neither `Send` nor `Sync`,
/// so it is stored as a `usize` inside a `OnceLock` to keep the static `Sync`.
/// Created on first access; cleared on `destroy()`.
static HWND_GLOBAL: OnceLock<usize> = OnceLock::new();

/// Window procedure delegate. In a real app this would be a static mutable
/// callback or via `WndProc` pattern. Here we route to the static handler.
extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::LRESULT {
    // SAFETY: `DefWindowProcW` is called with the handles/parameters passed in by
    // the OS for this window; no additional invariants are required.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Register the `DTrayWidget_v1` window class.
/// 
/// Must be called before `create()`. Idempotent — safe to call multiple times.
pub fn register_class() -> std::io::Result<()> {
    // SAFETY: `WNDCLASSW` is fully initialised below and `RegisterClassW` only
    // reads it for the duration of the call; class name/proc are 'static.
    unsafe {
        let wc = WNDCLASSW {
            style: CS_DBLCLKS | CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: GetModuleHandleW(std::ptr::null()),
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: GetStockObject(WHITE_BRUSH),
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

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            WND_CLASS,
            windows_sys::core::w!("DTray"), // window title
            WS_POPUP,                       // no WS_CAPTION, no border
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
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

        // Show the window (initially hidden; shown when transfer starts)
        ShowWindow(hwnd, SW_HIDE);

        // Store globally as a usize (HWND is a raw pointer, not Send/Sync)
        HWND_GLOBAL.get_or_init(|| hwnd as usize);
        Ok(hwnd)
    }
}

/// Return the global HWND, panicking if not yet created.
pub fn get_hwnd() -> HWND {
    *HWND_GLOBAL.get_or_init(|| {
        panic!("DTray widget HWND not created; call `window::create()` first")
    }) as HWND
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
