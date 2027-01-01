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
use std::collections::HashMap;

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
            windows_sys::core::null(),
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
pub fn rebuild_gdi() -> windows_sys::core::Result<()> {
    unsafe {
        cleanup_gdi();
        ensure_cached_brush()?;
        ensure_cached_font()?;
    }
    Ok(())
}
