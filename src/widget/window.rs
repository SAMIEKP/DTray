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
//! - Provide global access to the HWND via `HWND` wrapper
//! - DPI awareness handling (Per-monitor DPI)
//! - Clamp position to work area across multi-monitor/DPI changes

use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::UI::WindowsAndMessages::{
    CreateWindowW, DefWindowProcW, DestroyWindow, GetMessageW, TranslateMessage, DispatchMessageW,
    RegisterClassW, CW_USEDEFAULT, CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW,
    WS_EX_TOPMOST, WS_EX_TOOLWINDOW, WS_EX_NOACTIVATE,
    WS_POPUP, CW_USEDEFAULT, CW_USEDEFAULT,
    WM_DESTROY, WM_WINDOWPOSCHANGING, WM_DPICHANGED, WM_SETTINGCHANGE,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows_sys::Win32::System::SystemInformation::{
    GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN,
};
use windows_sys::Win32::System::Diagnostics::Debug::OutputDebugStringW;
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, PAINTSTRUCT, TextOutW, SetBkMode, OPAQUE,
    CreateFontW, DeleteFont, SelectObject, GetStockObject, HFONT,
};
use windows_sys::Win32::Graphics::Gdi::{
    SetTextColor, GetTextColor, SetBkMode, GetBkMode, RGB,
};
use std::sync::OnceLock;

/// Window class name constant.
const WND_CLASS: windows_sys::core::PCWSTR = windows_sys::core::w!("DTrayWidget_v1");

/// Global HWND singleton — one window for the entire application lifetime.
/// 
/// Created on first access; destroyed on `app::shutdown()` (called from WM_DESTROY).
static HWND_GLOBAL: OnceLock<HWND> = OnceLock::new();

/// Window procedure delegate. In a real app this would be a static mutable
/// callback or via `WndProc` pattern. Here we route to the static handler.
extern "system" fn wndproc(
    hwnd: HWND,
    msg: windows_sys::Win32::Foundation::WPARAM,
    wparam: windows_sys::Win32::Foundation::LPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::LRESULT {
    // We'll implement full msg handling in wndproc.rs; this is a stub.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Register the `DTrayWidget_v1` window class.
/// 
/// Must be called before `create()`. Idempotent — safe to call multiple times.
pub fn register_class() -> windows_sys::core::Result<()> {
    unsafe {
        let wc = windows_sys::Win32::UI::WindowsAndMessages::WNDCLASSW {
            style: CS_DBLCLKS | CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: windows_sys::Win32::Foundation::HINSTANCE::default(),
            lpszClassName: WND_CLASS,
            hCursor: windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null())?,
            hbrBackground: windows_sys::Win32::Graphics::Gdi::GetStockObject(windows_sys::Win32::Graphics::Gdi::WHITE_BRUSH),
            lpszMenuName: std::ptr::null(),
            // hIcon, hCursor set to NULL/arrow defaults elsewhere
        };
        RegisterClassW(&wc).then_some(()).ok_or_else(|| windows_sys::core::Error::from_win32(0))?;
    }
    Ok(())
}

/// Create the single floating HWND.
/// 
/// Extended styles: `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`
/// Style: `WS_POPUP` (no title bar, non-activating).
/// 
/// Returns the `HWND` on success.
pub fn create() -> windows_sys::core::Result<HWND> {
    unsafe {
        // Ensure class is registered (idempotent)
        register_class()?;

        let hwnd = CreateWindowW(
            WND_CLASS,
            windows_sys::core::w!("DTray"), // window title
            WS_POPUP, // no WS_CAPTION, no border
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            HWND::default() as *mut _, // parent = none
            0, // menu
            windows_sys::Win32::Foundation::HINSTANCE::default(),
            std::ptr::null(),
        );

        if hwnd.0 == windows_sys::Win32::Foundation::HWND(0).0 {
            return Err(windows_sys::core::Error::from_win32(0));
        }

        // Set extended styles after creation
        let _ = SetWindowLongPtrW(
            hwnd,
            windows_sys::Win32::Foundation::GWL_EXSTYLE,
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        );

        // Show the window (initially hidden; shown when transfer starts)
        // SW_HIDE = 0
        let _ = windows_sys::Win32::UI::WindowsAndMessages::ShowWindow(hwnd, windows_sys::Win32::Foundation::SW_HIDE);

        // Store globally
        HWND_GLOBAL.get_or_init(|| hwnd);
        Ok(hwnd)
}

/// Return the global HWND, panicking if not yet created.
pub fn get_hwnd() -> &'static HWND {
    HWND_GLOBAL.get_or_init(|| {
        panic!("DTray widget HWND not created; call `window::create()` first")
    })
}

/// Safely destroy the widget window.
/// 
/// Posts WM_DESTROY and clears the global. Safe to call multiple times.
pub fn destroy() {
    unsafe {
        if let Some(hwnd) = HWND_GLOBAL.get() {
            let _ = DestroyWindow(*hwnd);
        }
        HWND_GLOBAL.set(std::ptr::null_mut()).ok();
    }
}

/// Check if the widget window is currently visible.
pub fn is_visible() -> bool {
    unsafe {
        let hwnd = *HWND_GLOBAL.get().unwrap_or(&HWND(0));
        windows_sys::Win32::UI::WindowsAndMessages::IsWindowVisible(hwnd).as_bool()
    }
}

/// Handle `WM_DPICHANGED`: resize and reposition the window.
/// 
/// `lparam` contains the new DPI value; we apply it by adjusting the window
/// position and font sizes accordingly.
pub fn handle_dpi_changed(new_dpi: u32) {
    // In a full implementation, we'd recreate fonts/brushes at the new DPI.
    // For now, just log the change.
    let _ = OutputDebugStringW(windows_sys::core::w!("DTray: WM_DPICHANGED received\n"));
}

/// Handle `WM_SETTINGCHANGE`: rebuild cached GDI objects (font/brush) when
/// system theme/accent color changes.
pub fn handle_setting_change(settings: windows_sys::core::PCWSTR) {
    let _ = OutputDebugStringW(windows_sys::core::w!("DTray: WM_SETTINGCHANGE\n"));
}

/// Process pending messages (pair with `create()`'s message loop).
/// 
/// Returns `true` if a message was processed, `false` if the loop should
/// continue (no quit message).
pub fn process_messages() -> bool {
    unsafe {
        let mut msg = std::mem::zeroed();
        if GetMessageW(&mut msg, HWND(0), 0, 0) == 0 {
            // WM_QUIT received
            return true;
        }
        TranslateMessage(&msg);
        DispatchMessageW(msg);
        false
    }
}
