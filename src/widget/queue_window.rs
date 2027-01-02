//! \file src/widget/queue_window.rs
//! 
//! DTrayQueueWnd_v1 - Secondary window for download queue and settings display.
//! 
//! A standard Win32 overlapped window showing active/paused downloads,
//! destination folder, and controls. Shares state snapshots from the
//! engine controller rather than duplicating download logic.

use windows_sys::Win32::Foundation::{HWND, LPARAM, WPARAM, RECT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowW, DefWindowProcW, DestroyWindow, GetClientRect,
    GetMenu, GetWindowLongW, SetWindowLongW, WM_COMMAND, WM_NCDESTROY,
    WM_PAINT, WS_OVERLAPPEDWINDOW, CW_USEDEFAULT, HCURSOR,
    LoadCursorW, IDC_ARROW, SM_CXWINDOW, SM_CYWINDOW,
};
use windows_sys::Win32::UI::Input::Mouse::GetCursorPos;
use windows_sys::Win32::System::Memory::GLOBAL_MEMORY_RESOURCE_DESC;
use std::ffi::c_void;

const QUEUE_WND_CLASS: &str = "DTrayQueueWnd_v1";
const CMD_QUEUE_SETTINGS: usize = 2001;
const CMD_RESET_POS_QUEUE: usize = 2002;
const CMD_CLOSE_QUEUE: usize = 2003;

/// Window state shared with DTrayWidget_v1 via engine controller snapshots.
#[derive(Clone)]
pub struct QueueWindowState {
    /// Current download state snapshot
    pub download_state: String,
    /// Destination folder path
    pub folder_path: String,
    /// Whether download is paused
    pub is_paused: bool,
    /// Reset position flag (snap to bottom-right)
    pub reset_position: bool,
}

/// Register the queue window class and return the atom.
///
/// # Safety
/// - `hInstance` must be the application instance handle
unsafe fn register_queue_window_class(hInstance: windows_sys::core::HINSTANCE) -> windows_sys::core::ATOM {
    let wc = windows_sys::Win32::UI::WindowsAndMessaging::WNDCLASSEXW {
        cbSize: std::mem::size_of::<windows_sys::Win32::UI::WindowsAndMessaging::WNDCLASSEXW>() as u32,
        style: windows_sys::Win32::UI::WindowsAndMessaging::CS_HREDRAW | windows_sys::Win32::UI::WindowsAndMessaging::CS_VREDRAW,
        lpfnWndProc: Some(wndproc),
        hInstance,
        hCursor: LoadCursorW(std::ptr::null(), IDC_ARROW),
        hbrBackground: windows_sys::Win32::UI::WindowsAndMessaging::GetStockObject(windows_sys::Win32::Foundation::WHITE_BRUSH),
        lpszClassName: QUEUE_WND_CLASS.as_wide_null(),
        hIcon: std::ptr::null(),
        hIconSm: std::ptr::null(),
    };
    windows_sys::Win32::UI::WindowsAndMessaging::RegisterClassExW(&wc)
}

/// Creates the DTrayQueueWnd_v1 window.
///
/// # Safety
/// - `hInstance` must be the application instance handle
/// - `state` provides initial snapshot data for display
unsafe fn create_queue_window(hInstance: windows_sys::core::HINSTANCE, state: &QueueWindowState) -> windows_sys::core::HWND {
    let class_atom = register_queue_window_class(hInstance);
    let atom = windows_sys::core::HINSTANCE(class_atom.0 as isize);
    
    let mut sz: i32 = 260;
    let mut title: Vec<u16> = std::ffi::CString::new("DTray Queue Settings").unwrap();
    title.resize(260, 0);
    
    let hwnd = CreateWindowW(
        QUEUE_WND_CLASS.as_wide_null(),
        title.as_ptr(),
        WS_OVERLAPPEDWINDOW,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        hInstance,
        std::ptr::null() as *const c_void,
    );
    hwnd
}

/// Window procedure for DTrayQueueWnd_v1.
///
/// # Safety
/// - `hwnd` must be a valid live window handle belonging to the calling UI thread
pub unsafe fn wndproc(hwnd: HMENU, umsg: WPARAM, wparam: WPARAM, lparam: LPARAM) -> LPARAM {
    match umsg {
        WM_COMMAND => {
            let wm_id = wparam.0 as usize;
            match wm_id {
                CMD_QUEUE_SETTINGS => {
                    // Settings clicked - would open settings dialog
                }
                CMD_RESET_POS_QUEUE => {
                    // Reset position to bottom-right of work area
                    // Would call into engine controller snapshot
                }
                CMD_CLOSE_QUEUE => {
                    let _ = DestroyWindow(hwnd);
                }
                _ => {}
            }
        }
        WM_PAINT => {
            // Paint queue window contents
            let _ = validate_rect(hwnd, std::ptr::null(), false);
        }
        WM_NCDESTROY => {
            // Clean up window class registration
            let _ = UnregisterClassW(QUEUE_WND_CLASS.as_wide_null(), std::ptr::null());
        }
        _ => {
            let _ = DefWindowProcW(hwnd, umsg, wparam, lparam);
        }
    }
    LPARAM(0)
}

/// Validates the widget rectangle for painting.
///
/// # Safety
/// - `hwnd` must be a valid window handle
unsafe fn validate_rect(hwnd: HMENU, lprcUpdate: *const RECT, erase: bool) -> bool {
    let _ = lprcUpdate;
    let _ = erase;
    true
}

/// Shows the queue/settings window and returns whether it was created.
///
/// # Safety
/// - `hInstance` must be the application instance handle
/// - `state` provides initial snapshot data for display
pub unsafe fn show_queue_window(hInstance: windows_sys::core::HINSTANCE, state: &QueueWindowState) -> windows_sys::core::HWND {
    create_queue_window(hInstance, state)
}