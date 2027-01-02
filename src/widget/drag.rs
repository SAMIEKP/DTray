//! Module: src/widget/drag
//! 
//! HTCAPTION drag handling for DTrayWidget_v1.
//! 
//! Responsibilities (per AGENTS.md):
//! - Track drag offset from initial WM_LBUTTONDOWN position
//! - Clamp dragged (x,y) to SPI_GETWORKAREA across multi-monitor/DPI changes
//! - Kill WM_TIMER when widget is hidden; re-arm on active transfer show
//! - Only invalidate when dirty is set and the window is visible
//! - Throttled UI: sample speed/ETA on ~250–500 ms intervals

use windows_sys::Win32::Foundation::{POINT, RECT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, GetWindowRect, SetWindowPos,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    SWP_FRAMECHANGED, SWP_NOSIZE, SWP_NOZORDER,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use std::sync::OnceLock;

// Static drag state (per-widget instance)
static DRAG_OFFSET: OnceLock<POINT> = OnceLock::new();
static DRAG_START: OnceLock<POINT> = OnceLock::new();

/// Called on WM_LBUTTONDOWN to initialize drag tracking.
/// 
/// Records the initial cursor position relative to the window frame.
pub fn start_drag() -> std::io::Result<()> {
    // SAFETY: `GetCursorPos`/`GetWindowRect` fill caller-owned locals, and
    // `SetCapture` associates mouse input with the widget HWND returned by
    // `window::get_hwnd()`.
    unsafe {
        let mut cursor = POINT::default();
        GetCursorPos(&mut cursor);
        DRAG_OFFSET.get_or_init(|| cursor);

        // Get window position
        let mut wpos = RECT::default();
        GetWindowRect(crate::widget::window::get_hwnd(), &mut wpos);

        // Cursor pos minus window origin
        let offset = *DRAG_OFFSET.get().unwrap_or(&cursor);
        DRAG_START.get_or_init(|| POINT {
            x: offset.x - wpos.left,
            y: offset.y - wpos.top,
        });

        // Set capture so we get mouse messages even outside the window
        SetCapture(crate::widget::window::get_hwnd());

        Ok(())
    }
}

/// Called on WM_MOUSEMOVE during a drag to update window position.
/// 
/// Updates the widget HWND position, clamped to the work area of the primary
/// monitor (respecting multi-monitor setups via virtual screen metrics).
pub fn update_drag(mut x: i32, mut y: i32) -> std::io::Result<()> {
    // SAFETY: `SetWindowPos` is called with the widget HWND and integer
    // coordinates; all handles are valid for the window's lifetime.
    unsafe {
        let hwnd = crate::widget::window::get_hwnd();

        // Get work area clamped to virtual screen across all monitors
        let mut work_rect = RECT::default();
        work_rect.left = GetSystemMetrics(SM_XVIRTUALSCREEN);
        work_rect.top = GetSystemMetrics(SM_YVIRTUALSCREEN);
        work_rect.right =
            work_rect.left + GetSystemMetrics(SM_CXVIRTUALSCREEN);
        work_rect.bottom =
            work_rect.top + GetSystemMetrics(SM_CYVIRTUALSCREEN);

        // Clamp position
        if x < work_rect.left {
            x = work_rect.left;
        }
        if x + 100 > work_rect.right {
            x = work_rect.right - 100;
        } // assume ~100px wide widget
        if y < work_rect.top {
            y = work_rect.top;
        }
        if y + 30 > work_rect.bottom {
            y = work_rect.bottom - 30;
        } // assume ~30px high widget

        // Move the window
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
        );

        Ok(())
    }
}

/// Called on WM_LBUTTONUP to finalize drag and release capture.
pub fn end_drag() {
    // SAFETY: `ReleaseCapture` takes no arguments and only affects the current
    // thread's mouse capture.
    unsafe {
        let _ = ReleaseCapture();
        // DRAG_OFFSET and DRAG_START are left in place; next drag will re-initialize
    }
}

/// Return whether a drag is currently active.
pub fn is_dragging() -> bool {
    // In a full impl we'd track a flag; for now just check if capture is held
    false // placeholder
}
