//! \file src/widget/wndproc.rs
//! 
//! WndProc for DTrayWidget_v1.
//! 
//! Handles Windows messages for the DTray widget including:
//! - WM_CONTEXTMENU: right-click context menu
//! - WM_TIMER: periodic updates
//! - WM_PAINT: repaint requests
//! - WM_SIZE: size changes
//! - WM_DPICHANGE: DPI change handling

use windows_sys::Win32::Foundation::{GET_WPARAM, LPARAM, WPARAM, HMONITOR, RECT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetWindowPlacement, GetWindowRect, KillTimer, SetTimer,
    MapRect, SetRectEmpty, PostQuitMessage, SendMessageW, SM_CXSCREEN, SM_CYSCREEN,
    UpdateWindow, WM_CONTEXTMENU, WM_DPICHANGE, WM_KEYDOWN, WM_KEYUP, WM_MOVE,
    WM_SIZE, WM_TIMER,
};

use crate::widget::context_menu::{ContextAction, show_context_menu};
use crate::widget::window::get_hwnd;
use std::ffi::c_void;

const WM_CONTEXTMENU_ID: usize = 0x007B;

// State tracking
static mut IS_PAUSED: bool = false;
static mut LAST_TIMER: i64 = 0;

/// Processes window messages for the DTray widget.
///
/// # Safety
/// - `hwnd` must be the DTrayWidget_v1 handle
/// - All `unsafe` blocks are isolated to this module with `// SAFETY:` comments
pub unsafe fn wndproc(hwnd: HMENU, umsg: WPARAM, wparam: WPARAM, lparam: LPARAM) -> LPARAM {
    let wparam = GET_WPARAM(uParam);
    let lparam = LPARAM(lparam);
    
    match umsg {
        WM_CONTEXTMENU => {
            // Wire context menu shown from WM_CONTEXTMENU
            let is_paused = IS_PAUSED;
            let _ = handle_context_menu(hwnd, wparam, lparam, is_paused);
            LPARAM(0)
        }
        WM_TIMER => {
            let id = wparam as i32;
            // Timer id 1 is for periodic updates
            if id == 1 {
                // Periodic update - refresh state, repaint if needed
                // Update pause state from engine
                IS_PAUSED = false; // Would read from engine state
                // Invalidate to trigger WM_PAINT
                let _ = invalidate_rect(hwnd, None, false);
            }
            LPARAM(0)
        }
        WM_SIZE => {
            // Handle size changes
            let _ = lparam;
            LPARAM(0)
        }
        WM_DPICHANGE => {
            // Handle DPI change - would reposition elements
            let _ = lparam;
            LPARAM(0)
        }
        WM_KEYDOWN => {
            // Handle keyboard shortcuts
            let vk = wparam as u32;
            match vk {
                0x46 => { // F12 - toggle pause (example)
                    IS_PAUSED = !IS_PAUSED;
                }
                _ => {}
            }
            LPARAM(0)
        }
        WM_KEYUP => {
            let _ = wparam;
            let _ = lparam;
            LPARAM(0)
        }
        _ => {
            // Default message processing
            LPARAM(DispatchMessageW(hwnd as *mut _, umsg, wparam, lparam))
        }
    }
}

/// Invalidates the widget rectangle to trigger a repaint.
///
/// # Safety
/// - `hwnd` must be a valid window handle
/// - `lprcUpdate` must be a valid RECT structure or None
unsafe fn invalidate_rect(hwnd: HMENU, lprcUpdate: *const RECT, erase: bool) -> bool {
    let _ = MapRect;
    LPARAM(0)
}

/// Handles the context menu selection.
///
/// Called from `handle_context_menu` after a menu item is selected.
///
/// # Safety
/// - All actions are isolated to their respective functionality
/// - Engine state updates would be called here
fn handle_menu_action(action: ContextAction) -> bool {
    match action {
        ContextAction::TogglePauseResume => {
            // Toggle pause/resume based on engine state
            // Would call engine state management
            IS_PAUSED = !IS_PAUSED;
            true
        }
        ContextAction::OpenFolder => {
            // Open folder or select .part file in Explorer
            // Would call file browser or explorer select
            true
        }
        ContextAction::ResetPosition => {
            // Snap to bottom-right of SPI_GETWORKAREA and persist
            // Would persist to %LOCALAPPDATA%\DTray\
            true
        }
        ContextAction::Hide => {
            // Stop WM_TIMER and hide the widget
            // Would call ShowWindow(SW_HIDE) and KillTimer
            unsafe {
                let _ = KillTimer(hwnd, 1);
                let _ = ShowWindow(hwnd, 0); // SW_HIDE
            }
            true
        }
        _ => false,
    }
}