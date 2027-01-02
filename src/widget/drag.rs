//! Module: src/widget/drag
//! 
//! HTCAPTION drag handling for DTrayWidget_v1.
//! 
//! Responsibilities (per AGENTS.md):
//! - Track the cursor offset from the initial WM_LBUTTONDOWN position
//! - Clamp dragged (x,y) to SPI_GETWORKAREA across multi-monitor/DPI changes
//! - Move the single widget HWND (no per-download popups)

use windows_sys::Win32::Foundation::{POINT, RECT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetWindowRect, SetWindowPos, SWP_FRAMECHANGED, SWP_NOSIZE, SWP_NOZORDER,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// Cursor offset (screen coordinates) relative to the widget origin at the
/// moment the drag started. `None` when no drag is in progress.
static DRAG_OFFSET: Mutex<Option<POINT>> = Mutex::new(None);

/// Whether a drag is currently active.
static DRAGGING: AtomicBool = AtomicBool::new(false);

/// Called on WM_LBUTTONDOWN to begin drag tracking.
/// 
/// Records the cursor offset within the window and captures the mouse so moves
/// outside the widget are still delivered.
pub fn start_drag() -> std::io::Result<()> {
    // SAFETY: `GetCursorPos`/`GetWindowRect` fill caller-owned locals, and
    // `SetCapture` associates mouse input with the widget HWND.
    unsafe {
        let hwnd = crate::widget::window::get_hwnd();

        let mut cursor = POINT::default();
        GetCursorPos(&mut cursor);

        let mut rect = RECT::default();
        GetWindowRect(hwnd, &mut rect);

        *DRAG_OFFSET.lock().unwrap() = Some(POINT {
            x: cursor.x - rect.left,
            y: cursor.y - rect.top,
        });
        DRAGGING.store(true, Ordering::Relaxed);

        SetCapture(hwnd);
        Ok(())
    }
}

/// Called on WM_MOUSEMOVE to move the widget so the captured offset stays under
/// the cursor, clamped to the work area.
pub fn drag_to_cursor() -> std::io::Result<()> {
    // SAFETY: reading the cursor position into a caller-owned local and moving
    // the widget HWND via `move_to`.
    unsafe {
        let mut cursor = POINT::default();
        GetCursorPos(&mut cursor);

        let offset = *DRAG_OFFSET.lock().unwrap();
        match offset {
            Some(o) => move_to(cursor.x - o.x, cursor.y - o.y),
            None => Ok(()),
        }
    }
}

/// Move the widget to `(x, y)`, clamped to the work area.
pub fn move_to(x: i32, y: i32) -> std::io::Result<()> {
    // SAFETY: `SetWindowPos` is called with the widget HWND and integer
    // coordinates; all handles are valid for the window's lifetime.
    unsafe {
        let hwnd = crate::widget::window::get_hwnd();
        let (cx, cy) = crate::widget::gdi::clamp_to_workarea(
            x,
            y,
            crate::widget::window::WIDGET_WIDTH,
            crate::widget::window::WIDGET_HEIGHT,
        );

        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            cx,
            cy,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
        );

        Ok(())
    }
}

/// Called on WM_LBUTTONUP to finalize the drag and release capture.
pub fn end_drag() {
    // SAFETY: `ReleaseCapture` takes no arguments and only affects the current
    // thread's mouse capture.
    unsafe { let _ = ReleaseCapture(); }
    DRAGGING.store(false, Ordering::Relaxed);
    *DRAG_OFFSET.lock().unwrap() = None;
}

/// Return whether a drag is currently active.
pub fn is_dragging() -> bool {
    DRAGGING.load(Ordering::Relaxed)
}
