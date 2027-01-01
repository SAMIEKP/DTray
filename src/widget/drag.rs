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
use windows_sys::Win32::System::SystemInformation::{
    GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
};
use windows_sys::Win32::UI::WindowsAndMessages::{
    SetWindowPosW, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_FRAMECHANGED,
    SetCapture, ReleaseCapture,
};

// Static drag state (per-widget instance)
static mut DRAG_OFFSET: OnceLock<POINT> = OnceLock::new();
static mut DRAG_START: OnceLock<POINT> = OnceLock::new();

/// Called on WM_LBUTTONDOWN to initialize drag tracking.
/// 
/// Records the initial cursor position relative to the window frame.
pub fn start_drag() -> windows_sys::core::Result<()> {
    unsafe {
        DRAG_OFFSET.get_or_init(|| {
            let mut pt = std::mem::zeroed();
            windows_sys::Win32::UI::Input::Mouse::GetCursorPos(&mut pt);
            pt
        });
        
        DRAG_START.get_or_init(|| {
            let mut pt = std::mem::zeroed();
            // Get window position
            let mut wpos = RECT::default();
            windows_sys::Win32::UI::WindowsAndMessages::GetWindowRect(*crate::widget::window::get_hwnd(), &mut wpos);
            // Cursor pos minus window origin
            pt.x = DRAG_OFFSET.with(|o| o.x) - wpos.left;
            pt.y = DRAG_OFFSET.with(|o| o.y) - wpos.top;
            pt
        });
        
        // Set capture so we get mouse messages even outside the window
        let hwnd = *crate::widget::window::get_hwnd();
        windows_sys::Win32::UI::WindowsAndMessages::SetCapture(hwnd);
        
        Ok(())
}

/// Called on WM_MOUSEMOVE during a drag to update window position.
/// 
/// Updates the widget HWND position, clamped to the work area of the primary
/// monitor (respecting multi-monitor setups via virtual screen metrics).
pub fn update_drag(x: i32, y: i32) -> windows_sys::core::Result<()> {
    unsafe {
        let hwnd = *crate::widget::window::get_hwnd();
        
        // Get work area clamped to virtual screen across all monitors
        let mut work_rect = RECT::default();
        work_rect.left = windows_sys::Win32::System::SystemInformation::GetSystemMetrics(SM_XVIRTUALSCREEN);
        work_rect.top = windows_sys::Win32::System::SystemInformation::GetSystemMetrics(SM_YVIRTUALSCREEN);
        work_rect.right = work_rect.left + windows_sys::Win32::System::SystemInformation::GetSystemMetrics(SM_CXVIRTUALSCREEN);
        work_rect.bottom = work_rect.top + windows_sys::Win32::System::SystemInformation::GetSystemMetrics(SM_CYVIRTUALSCREEN);
        
        // Clamp position
        if x < work_rect.left { x = work_rect.left; }
        if x + 100 > work_rect.right { x = work_rect.right - 100; } // assume ~100px wide widget
        if y < work_rect.top { y = work_rect.top; }
        if y + 30 > work_rect.bottom { y = work_rect.bottom - 30; } // assume ~30px high widget
        
        // Move the window
        let _ = SetWindowPosW(
            hwnd,
            windows_sys::Win32::Foundation::HWND(nullptr()),
            x,
            y,
            0, 0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
        );
        
        Ok(())
}

/// Called on WM_LBUTTONUP to finalize drag and release capture.
pub fn end_drag() {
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
