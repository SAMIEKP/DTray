/// Module: src/widget/context_menu
/// 
/// Context menu handling for DTrayWidget_v1.
/// 
/// Provides right-click menu with options:
/// - Toggle Pause/Resume
/// - Open Folder
/// - Reset Position
/// - Hide Widget
/// 
/// Menu lifetime and command dispatch are isolated from wnd_proc.

use std::ffi::c_void;
use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, PostMessageW,
    SetForegroundWindow, TrackPopupMenuEx, HMENU, MF_ENABLED, MF_SEPARATOR,
    MF_STRING, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, WM_NULL,
};

const CMD_PAUSE_RESUME: usize = 1001;
const CMD_OPEN_FOLDER: usize = 1002;
const CMD_RESET_POS: usize = 1003;
const CMD_HIDE: usize = 1004;

/// Action returned from context menu selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextAction {
    TogglePauseResume,
    OpenFolder,
    ResetPosition,
    Hide,
}

fn to_wide_null(s: &str) -> *const u16 {
    s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>().as_ptr()
}

fn unpack_menu_point(hwnd: HWND, lparam: LPARAM) -> POINT {
    if lparam == -1 {
        let mut pt = POINT { x: 0, y: 0 };
        // SAFETY: `pt` is a valid out-pointer for the current thread's cursor position.
        unsafe {
            let _ = windows_sys::Win32::UI::Input::Mouse::GetCursorPos(&mut pt);
        }
        return pt;
    }

    let x = (lparam & 0xFFFF) as i16 as i32;
    let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
    let _ = hwnd;
    POINT { x, y }
}

/// Shows the right-click menu for `DTrayWidget_v1` and returns the chosen action.
///
/// # Safety
/// `hwnd` must be a valid live window handle belonging to the calling UI thread.
pub unsafe fn show_context_menu(
    hwnd: HWND,
    lparam: LPARAM,
    is_paused: bool,
) -> Option<ContextAction> {
    let hmenu: HMENU = CreatePopupMenu();
    if hmenu.is_null() {
        return None;
    }

    let pause_label = if is_paused { "Resume" } else { "Pause" };
    let pause_w = to_wide_null(pause_label);
    let open_w = to_wide_null("Open Folder");
    let reset_w = to_wide_null("Reset Position");
    let hide_w = to_wide_null("Hide");

    let _ = AppendMenuW(hmenu, MF_STRING | MF_ENABLED, CMD_PAUSE_RESUME as usize, pause_w);
    let _ = AppendMenuW(hmenu, MF_STRING | MF_ENABLED, CMD_OPEN_FOLDER as usize, open_w);
    let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, std::ptr::null());
    let _ = AppendMenuW(hmenu, MF_STRING | MF_ENABLED, CMD_RESET_POS as usize, reset_w);
    let _ = AppendMenuW(hmenu, MF_STRING | MF_ENABLED, CMD_HIDE as usize, hide_w);

    let pt = unpack_menu_point(hwnd, lparam);
    let flags = TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY;

    let _ = SetForegroundWindow(hwnd);
    let selected = TrackPopupMenuEx(
        hmenu,
        flags,
        pt.x,
        pt.y,
        hwnd,
        std::ptr::null::<c_void>() as _,
    );
    let _ = PostMessageW(hwnd, WM_NULL, 0 as WPARAM, 0 as LPARAM);
    let _ = DestroyMenu(hmenu);

    match selected as usize {
        CMD_PAUSE_RESUME => Some(ContextAction::TogglePauseResume),
        CMD_OPEN_FOLDER => Some(ContextAction::OpenFolder),
        CMD_RESET_POS => Some(ContextAction::ResetPosition),
        CMD_HIDE => Some(ContextAction::Hide),
        _ => None,
    }
}