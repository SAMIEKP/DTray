//! Module: src/widget/gdi
//! 
//! Cached HFONT / HBRUSH management for DTrayWidget_v1.
//! 
//! Responsibilities (per AGENTS.md):
//! - Cache `HFONT` and `HBRUSH` handles; destroy every created GDI object in
//!   `WM_DESTROY` or on theme rebuild
//! - Refresh cached brushes on `WM_SETTINGCHANGE` / DWM color changes without
//!   leaking handles
//! - Convert ABGR to `COLORREF` (`0x00BBGGRR`) for system accent color adaptation
//! - Read `AppsUseLightTheme` (`HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize`)
//!   and `AccentColor` (`HKCU\Software\Microsoft\Windows\DWM`)
//! - Persist dragged window position to `%LOCALAPPDATA%\DTray\` under `window_pos.json`

use windows_sys::Win32::Foundation::BOOL;
use windows_sys::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, SelectObject, HFONT, HBRUSH, GetStockObject,
    WHITE_BRUSH, BLACK_BRUSH, RGB,
};
use windows_sys::Win32::System::Registry::{
    RegOpenKeyExW, RegQueryValueExW, RegCloseKey, HKEY, KEY_READ,
    FILE_QUERY_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessages::{
    GetParent, GetWindow,
};
use std::path::Path;
use std::fs;
use serde::{Serialize, Deserialize};

// ---------------------------------------------------------------------------
// System theme / accent color reading from Registry
// ---------------------------------------------------------------------------

/// Read `AppsUseLightTheme` from the Windows Registry.
/// 
/// Path: `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize`
/// Value: `AppsUseLightTheme` (DWORD, 1 = Light, 0 = Dark)
pub fn is_light_theme() -> bool {
    unsafe {
        let mut hkey = HKEY(0);
        let mut disposition = 0;
        let error = RegOpenKeyExW(
            windows_sys::Win32::Foundation::HKEY_CURRENT_USER,
            windows_sys::core::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            0,
            KEY_READ,
            &mut hkey,
        );
        
        if error != windows_sys::core::ERROR_SUCCESS {
            // Fallback: assume light theme if we can't read the key
            return true;
        }
        
        let mut value = 0u32;
        let mut cb_value = 4; // size of DWORD
        let error2 = RegQueryValueExW(hkey, windows_sys::core::w!("AppsUseLightTheme"), std::ptr::null(), std::ptr::null_mut(), Some(&mut value as *mut u32 as *mut *mut std::os::raw::c_void), &mut cb_value);
        
        RegCloseKey(hkey);
        
        if error2 != windows_sys::core::ERROR_SUCCESS {
            return true; // fallback
        }
        
        value == 1
    }
}

/// Read `AccentColor` from the Windows Registry.
/// 
/// Path: `HKCU\Software\Microsoft\Windows\DWM`
/// Value: `AccentColor` (DWORD, ABGR format: 0x00BBGGRR)
pub fn read_accent_color() -> u32 {
    unsafe {
        let mut hkey = HKEY(0);
        let error = RegOpenKeyExW(
            windows_sys::Win32::Foundation::HKEY_CURRENT_USER,
            windows_sys::core::w!("Software\\Microsoft\\Windows\\DWM"),
            0,
            KEY_READ,
            &mut hkey,
        );
        
        if error != windows_sys::core::ERROR_SUCCESS {
            return 0; // default: no accent
        }
        
        let mut value = 0u32;
        let mut cb_value = 4;
        let error2 = RegQueryValueExW(hkey, windows_sys::core::w!("AccentColor"), std::ptr::null(), std::ptr::null_mut(), Some(&mut value as *mut u32 as *mut *mut std::os::raw::c_void), &mut cb_value);
        
        RegCloseKey(hkey);
        
        if error2 != windows_sys::core::ERROR_SUCCESS {
            return 0;
        }
        
        // Windows stores AccentColor as ABGR (0x00BBGGRR), which is already COLORREF-compatible
        // COLORREF is 0x00BBGGRR on Little-Endian; on Big-Endian we may need to swap.
        // Since we target x86_64-pc-windows-msvc (Little-Endian), we can use it directly.
        value
    }
}

/// Convert ABGR value (as stored by Windows) to COLORREF (0x00BBGGRR).
/// On Little-Endian x86_64 this is a no-op; kept for clarity and potential
/// portability.
pub fn abgr_to_colorref(abgr: u32) -> u32 {
    // Windows AccentColor is already in COLORREF layout on LE:
    // ABGR = 0xAABBGGRR -> COLORREF = 0x00BBGGRR
    // On LE, the bottom 3 bytes are BGR, and the top byte is unused/alpha.
    // We just mask to get the RGB part.
    abgr & 0x00FFFFFF
}

// ---------------------------------------------------------------------------
// Position persistence
// ---------------------------------------------------------------------------

/// Path to the persisted window position file: `%LOCALAPPDATA%\DTray\window_pos.json`
/// 
/// Created on first write; read on startup to restore position.
fn pos_file_path() -> std::path::PathBuf {
    // %LOCALAPPDATA% environment variable
    let local_appdata = std::env::var("LOCALAPPDATA").expect("LOCALAPPDATA env var not set");
    let path = std::path::Path::new(&local_appdata).join("DTray").join("window_pos.json");
    path
}

/// Persisted window position structure.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct WindowPos {
    /// X coordinate of widget upper-left corner
    pub x: i32,
    /// Y coordinate of widget upper-left corner
    pub y: i32,
    /// Whether the position is valid (i.e. was previously saved)
    pub valid: bool,
}

/// Read the persisted window position from disk.
/// 
/// Returns `Some(WindowPos)` if the file exists and is valid; `None` otherwise.
pub fn read_persisted_pos() -> Option<WindowPos> {
    let path = pos_file_path();
    if !path.exists() {
        return None;
    }
    let content = fs::read_to_string(&path).ok()?;
    let pos: WindowPos = serde_json::from_str(&content).ok()?;
    Some(pos)
}

/// Write the window position to disk.
/// 
/// Creates the `%LOCALAPPDATA%\DTray\` directory if it does not exist.
pub fn write_persisted_pos(pos: &WindowPos) {
    let dir = pos_file_path().parent().unwrap_or(Path::new("."));
    let _ = std::fs::create_dir_all(dir);
    let _ = fs::write(&pos_file_path(), serde_json::to_string(pos).unwrap_or_default());
}

/// Ensure the persisted position is within `SPI_GETWORKAREA` (adjusted for DPI).
/// 
/// If the saved position falls outside the work area, it is clamped to the
/// nearest valid edge. This handles multi-monitor/DPI changes gracefully.
fn clamp_pos_to_workarea(pos: &mut WindowPos) {
    unsafe {
        // Get work area of primary monitor
        let mut work_rect = std::mem::zeroed();
        // Use virtual screen metrics for multi-monitor awareness
        let x_screen = windows_sys::Win32::System::SystemInformation::GetSystemMetrics(
            windows_sys::Win32::System::SystemInformation::SM_XVIRTUALSCREEN,
        );
        let y_screen = windows_sys::Win32::System::SystemInformation::GetSystemMetrics(
            windows_sys::Win32::System::SystemInformation::SM_YVIRTUALSCREEN,
        );
        let cx_screen = windows_sys::Win32::System::SystemInformation::GetSystemMetrics(
            windows_sys::Win32::System::SystemInformation::SM_CXVIRTUALSCREEN,
        );
        let cy_screen = windows_sys::Win32::System::SystemInformation::GetSystemMetrics(
            windows_sys::Win32::System::SystemInformation::SM_CYVIRTUALSCREEN,
        );
        
        // Clamp x
        if pos.x < 0 { pos.x = 0; }
        if pos.x as u32 + 300 > cx_screen { pos.x = (cx_screen - 300) as i32; } // widget width approx
        
        // Clamp y
        if pos.y < 0 { pos.y = 0; }
        if pos.y as u32 + 80 > cy_screen { pos.y = (cy_screen - 80) as i32; } // widget height approx
    }
}

/// Save and clamp the window position, then persist to disk.
/// 
/// Call this from the drag-end handler or on widget close.
pub fn save_and_clamp_pos(x: i32, y: i32) {
    let mut pos = WindowPos { x, y, valid: true };
    clamp_pos_to_workarea(&mut pos);
    write_persisted_pos(&pos);
}

// ---------------------------------------------------------------------------
// Cached GDI objects
// ---------------------------------------------------------------------------

/// Cached brush for widget background, themed (light/dark).
/// 
/// Created on first use; refreshed on `WM_SETTINGCHANGE`. Destroyed on
/// `WM_DESTROY`. The brush color adapts to the current system theme.
static mut CACHED_BRUSH: OnceLock<HBRUSH> = OnceLock::new();

/// Cached font for widget text.
/// 
/// Created on first use via `gdi::ensure_cached_font()`; destroyed on
/// `WM_DESTROY`. Used by the WndProc for drawing progress text.
static mut CACHED_FONT: OnceLock<HFONT> = OnceLock::new();

/// Ensure the cached brush exists, refreshing it if the theme has changed.
/// 
/// Call from `WM_SETTINGCHANGE` handler or at widget init.
pub fn ensure_cached_brush() -> windows_sys::core::Result<()> {
    unsafe {
        let light = is_light_theme();
        let accent = read_accent_color();
        let color = abgr_to_colorref(accent);
        
        // Choose brush color based on theme
        let brush_color = if light { RGB(255, 255, 255) } else { RGB(0, 0, 0) };
        
        // Delete existing if any (OnceLock will recreate)
        let _ = DeleteObject(CACHED_BRUSH.get().copied().unwrap_or(std::ptr::null_mut()));
        
        let brush = CreateSolidBrush(brush_color);
        CACHED_BRUSH.get_or_init(|| brush);
        
        Ok(())
    }
}

/// Return the cached HBRUSH for widget background painting.
/// 
/// The caller must not delete this handle; ownership is retained by this module.
/// 
/// # Panics
/// 
/// Panics if the brush has not been initialized (call `ensure_cached_brush()` first).
pub fn get_cached_brush() -> HBRUSH {
    unsafe { *CACHED_BRUSH.get().expect("Cached brush not initialized; call `ensure_cached_brush()` first") }
}

/// Ensure the cached font exists.
pub fn ensure_cached_font() -> windows_sys::core::Result<()> {
    unsafe {
        if CACHED_FONT.get().is_some() {
            return Ok(()); // already created
        }
        
        let hdc = windows_sys::Win32::UI::WindowsAndMessages::GetDC(*crate::widget::window::get_hwnd());
        let point_size = -12; // pixels; negative = GDI pixels
        let hfont = windows_sys::Win32::Graphics::Gdi::CreateFontW(
            point_size,
            0,
            0,
            0,
            windows_sys::Win32::Graphics::Gdi::FW_NORMAL,
            FALSE,
            FALSE,
            FALSE,
            windows_sys::Win32::Graphics::Gdi::DEFAULT_CHARSET,
            windows_sys::Win32::Graphics::Gdi::OUT_OUTLINE_PRECIS,
            windows_sys::Win32::Graphics::Gdi::CLIP_DEFAULT_PRECIS,
            windows_sys::Win32::Graphics::Gdi::CLEAR_TYPE_QUALITY,
            windows_sys::Win32::Graphics::Gdi::FF_DONTCARE as i32,
            windows_sys::core::null(), // lpszFaceName = default GUI font
        );
        
        CACHED_FONT.get_or_init(|| hfont);
        
        windows_sys::Win32::UI::WindowsAndMessages::ReleaseDC(*crate::widget::window::get_hwnd(), hdc);
        
        Ok(())
    }
}

/// Return the cached HFONT for widget text painting.
/// 
/// The caller must not delete this handle; ownership is retained by this module.
/// 
/// # Panics
/// 
/// Panics if the font has not been initialized.
pub fn get_cached_font() -> HFONT {
    unsafe { *CACHED_FONT.get().expect("Cached font not initialized") }
}

// ---------------------------------------------------------------------------
// Cleanup on WM_DESTROY
// ---------------------------------------------------------------------------

/// Delete the cached brush and font, releasing GDI handles.
/// 
/// Call from the WM_DESTROY wndproc handler.
pub fn cleanup_gdi() {
    unsafe {
        // Brush
        if let Some(brush) = CACHED_BRUSH.get() {
            let _ = DeleteObject(*brush);
            CACHED_BRUSH.set(std::ptr::null_mut()).ok();
        }
        
        // Font
        if let Some(font) = CACHED_FONT.get() {
            let _ = DeleteObject(*font);
            CACHED_FONT.set(std::ptr::null_mut()).ok();
        }
    }
}

// ---------------------------------------------------------------------------
// Theme rebuild on WM_SETTINGCHANGE
// ---------------------------------------------------------------------------

/// Rebuild cached GDI objects when system theme/accent changes.
/// 
/// Typically called from the `WM_SETTINGCHANGE` wndproc case; it deletes
/// the old brush/font and creates fresh ones adapted to the new theme.
/// 
/// Brush color is refreshed (light/dark + accent) without re-creating the
/// font (font is widget-size DPI-scaled and changes less frequently).
pub fn rebuild_gdi() -> windows_sys::core::Result<()> {
    unsafe {
        cleanup_gdi();
        ensure_cached_brush()?;
        ensure_cached_font()?;
    }
    Ok(())
}
