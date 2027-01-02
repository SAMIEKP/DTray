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

use windows_sys::Win32::Foundation::{ERROR_SUCCESS, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    CreateFontW, CreateSolidBrush, DeleteObject, GetDC, ReleaseDC,
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, FF_DONTCARE,
    FW_NORMAL, HFONT, HBRUSH, OUT_OUTLINE_PRECIS,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SystemParametersInfoW, SM_CXSCREEN, SM_CYSCREEN, SPI_GETWORKAREA,
};
use std::path::Path;
use std::fs;
use std::sync::Mutex;
use serde::{Serialize, Deserialize};

/// Build a `COLORREF` (`0x00BBGGRR`) from 8-bit red/green/blue components.
/// 
/// `windows-sys` does not export the `RGB` macro, so we build the value
/// explicitly. `CreateSolidBrush` accepts a `COLORREF` (`u32`).
fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

// ---------------------------------------------------------------------------
// System theme / accent color reading from Registry
// ---------------------------------------------------------------------------

/// Read `AppsUseLightTheme` from the Windows Registry.
/// 
/// Path: `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize`
/// Value: `AppsUseLightTheme` (DWORD, 1 = Light, 0 = Dark)
pub fn is_light_theme() -> bool {
    // SAFETY: The registry handle is opened and closed within this function, and
    // all out-parameters point to locals sized for a DWORD value.
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        let error = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            windows_sys::core::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            0,
            KEY_READ,
            &mut hkey,
        );

        if error != ERROR_SUCCESS {
            // Fallback: assume light theme if we can't read the key
            return true;
        }

        let mut value = 0u32;
        let mut cb_value = 4; // size of DWORD
        let error2 = RegQueryValueExW(
            hkey,
            windows_sys::core::w!("AppsUseLightTheme"),
            std::ptr::null(),
            std::ptr::null_mut(),
            &mut value as *mut u32 as *mut u8,
            &mut cb_value,
        );

        RegCloseKey(hkey);

        if error2 != ERROR_SUCCESS {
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
    // SAFETY: The registry handle is opened and closed within this function, and
    // all out-parameters point to locals sized for a DWORD value.
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        let error = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            windows_sys::core::w!("Software\\Microsoft\\Windows\\DWM"),
            0,
            KEY_READ,
            &mut hkey,
        );

        if error != ERROR_SUCCESS {
            return 0; // default: no accent
        }

        let mut value = 0u32;
        let mut cb_value = 4;
        let error2 = RegQueryValueExW(
            hkey,
            windows_sys::core::w!("AccentColor"),
            std::ptr::null(),
            std::ptr::null_mut(),
            &mut value as *mut u32 as *mut u8,
            &mut cb_value,
        );

        RegCloseKey(hkey);

        if error2 != ERROR_SUCCESS {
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
    let dir = pos_file_path().parent().unwrap_or(Path::new(".")).to_path_buf();
    let _ = std::fs::create_dir_all(&dir);
    let _ = fs::write(pos_file_path(), serde_json::to_string(pos).unwrap_or_default());
}

/// Return the primary monitor work area as `(left, top, right, bottom)`.
/// 
/// Uses `SPI_GETWORKAREA` (excludes the taskbar), falling back to the primary
/// screen metrics if the query fails.
pub fn work_area() -> (i32, i32, i32, i32) {
    // SAFETY: `SystemParametersInfoW` fills the caller-owned `RECT` for
    // `SPI_GETWORKAREA`; no other pointers are involved.
    unsafe {
        let mut rect = RECT::default();
        let ok = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            &mut rect as *mut RECT as *mut core::ffi::c_void,
            0,
        );
        if ok != 0 {
            (rect.left, rect.top, rect.right, rect.bottom)
        } else {
            (0, 0, GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN))
        }
    }
}

/// Clamp a widget origin `(x, y)` of size `(w, h)` to the primary work area.
/// 
/// If the origin falls outside the work area it is nudged back to the nearest
/// valid edge, so the widget stays reachable across DPI/monitor changes.
pub fn clamp_to_workarea(x: i32, y: i32, w: i32, h: i32) -> (i32, i32) {
    let (left, top, right, bottom) = work_area();

    let mut cx = x;
    let mut cy = y;
    if cx + w > right {
        cx = right - w;
    }
    if cx < left {
        cx = left;
    }
    if cy + h > bottom {
        cy = bottom - h;
    }
    if cy < top {
        cy = top;
    }

    (cx, cy)
}

/// Save and clamp the window position, then persist to disk.
/// 
/// Call this from the drag-end handler or on widget close.
pub fn save_and_clamp_pos(x: i32, y: i32) {
    let (cx, cy) = clamp_to_workarea(
        x,
        y,
        crate::widget::window::WIDGET_WIDTH,
        crate::widget::window::WIDGET_HEIGHT,
    );
    let pos = WindowPos { x: cx, y: cy, valid: true };
    write_persisted_pos(&pos);
}

// ---------------------------------------------------------------------------
// Cached GDI objects
// ---------------------------------------------------------------------------

/// Cached brush for the widget background, themed (light/dark).
/// 
/// GDI handles are raw pointers, so they are stored as `usize` to keep the
/// static `Sync`. A `Mutex` is used instead of a `OnceLock` because theme
/// rebuilds must be able to *replace* the handle (a `OnceLock` can never be
/// reset, which made `rebuild_gdi` delete a handle that could not be recreated).
static CACHED_BRUSH: Mutex<Option<usize>> = Mutex::new(None);

/// Cached accent brush used for the progress fill (system accent color).
static CACHED_ACCENT_BRUSH: Mutex<Option<usize>> = Mutex::new(None);

/// Cached font for widget text.
static CACHED_FONT: Mutex<Option<usize>> = Mutex::new(None);

/// Ensure the cached background and accent brushes exist.
/// 
/// The background follows the system light/dark theme; the accent brush uses
/// the DWM `AccentColor` (falling back to a sensible blue when unavailable).
pub fn ensure_cached_brush() -> std::io::Result<()> {
    // SAFETY: `CreateSolidBrush` returns a fresh GDI handle stored for the widget
    // lifetime (or until the next theme rebuild); the registry reads return
    // plain integers.
    unsafe {
        let light = is_light_theme();

        let bg_color = if light { rgb(255, 255, 255) } else { rgb(32, 32, 32) };
        let mut bg = CACHED_BRUSH.lock().unwrap();
        if bg.is_none() {
            *bg = Some(CreateSolidBrush(bg_color) as usize);
        }
        drop(bg);

        let accent = read_accent_color();
        let accent_color = if accent == 0 {
            if light { rgb(0, 120, 215) } else { rgb(0, 153, 255) }
        } else {
            abgr_to_colorref(accent)
        };
        let mut accent_brush = CACHED_ACCENT_BRUSH.lock().unwrap();
        if accent_brush.is_none() {
            *accent_brush = Some(CreateSolidBrush(accent_color) as usize);
        }

        Ok(())
    }
}

/// Return the cached HBRUSH for the widget background.
/// 
/// The caller must not delete this handle; ownership is retained by this module.
/// 
/// # Panics
/// 
/// Panics if the brush has not been initialized (call `ensure_cached_brush()` first).
pub fn get_cached_brush() -> HBRUSH {
    CACHED_BRUSH
        .lock()
        .unwrap()
        .expect("Cached brush not initialized; call `ensure_cached_brush()` first") as HBRUSH
}

/// Return the cached HBRUSH for the accent progress fill.
/// 
/// # Panics
/// 
/// Panics if the brush has not been initialized (call `ensure_cached_brush()` first).
pub fn get_cached_accent_brush() -> HBRUSH {
    CACHED_ACCENT_BRUSH
        .lock()
        .unwrap()
        .expect("Cached accent brush not initialized; call `ensure_cached_brush()` first")
        as HBRUSH
}

/// Ensure the cached font exists.
pub fn ensure_cached_font() -> std::io::Result<()> {
    // SAFETY: `CreateFontW` returns a fresh GDI handle stored for the widget
    // lifetime; `GetDC`/`ReleaseDC` are balanced within this call.
    unsafe {
        let mut slot = CACHED_FONT.lock().unwrap();
        if slot.is_some() {
            return Ok(()); // already created
        }

        let hwnd = crate::widget::window::get_hwnd();
        let hdc = GetDC(hwnd);
        let point_size = -12; // pixels; negative = GDI pixels
        let hfont = CreateFontW(
            point_size,
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_OUTLINE_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            FF_DONTCARE as u32,
            std::ptr::null(), // lpszFaceName = default GUI font
        );

        *slot = Some(hfont as usize);
        ReleaseDC(hwnd, hdc);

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
    CACHED_FONT
        .lock()
        .unwrap()
        .expect("Cached font not initialized") as HFONT
}

// ---------------------------------------------------------------------------
// Cleanup on WM_DESTROY
// ---------------------------------------------------------------------------

/// Delete the cached brushes and font, releasing GDI handles.
/// 
/// Call from the WM_DESTROY wndproc handler.
pub fn cleanup_gdi() {
    // SAFETY: Each handle was produced by `CreateSolidBrush`/`CreateFontW` in this
    // module and is taken (and deleted) at most once.
    unsafe {
        if let Some(brush) = CACHED_BRUSH.lock().unwrap().take() {
            let _ = DeleteObject(brush as HBRUSH);
        }

        if let Some(brush) = CACHED_ACCENT_BRUSH.lock().unwrap().take() {
            let _ = DeleteObject(brush as HBRUSH);
        }

        if let Some(font) = CACHED_FONT.lock().unwrap().take() {
            let _ = DeleteObject(font as HFONT);
        }
    }
}

// ---------------------------------------------------------------------------
// Theme rebuild on WM_SETTINGCHANGE
// ---------------------------------------------------------------------------

/// Rebuild cached GDI objects when system theme/accent changes.
/// 
/// Called from the `WM_SETTINGCHANGE` wndproc case; deletes the old
/// brush/font and creates fresh ones adapted to the new theme/accent.
pub fn rebuild_gdi() -> std::io::Result<()> {
    cleanup_gdi();
    ensure_cached_brush()?;
    ensure_cached_font()?;
    Ok(())
}
