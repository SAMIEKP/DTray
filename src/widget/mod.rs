//! Module: src/widget
//! 
//! Single floating draggable non-activating Win32 progress widget (class `DTrayWidget_v1`).
//! 
//! Responsibilities (per AGENTS.md):
//! - Create window with `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`
//! - WndProc: WM_PAINT (draw progress), WM_TIMER (ETA/speed), WM_DESTROY (GDI cleanup),
//!   WM_SETTINGCHANGE (theme rebuild), WM_WINDOWPOSCHANGING (clamp to work area),
//!   WM_LBUTTONDOWN / WM_MOUSEMOVE (drag)
//! - Cache HFONT / HBRUSH; destroy every created GDI object in WM_DESTROY or on theme rebuild
//! - Kill WM_TIMER when hidden; re-arm on active transfer show
//! - Sample speed/ETA on ~250–500 ms intervals; only invalidate when dirty and visible
//! - Clamp dragged (x,y) to SPI_GETWORKAREA across multi-monitor/DPI changes
//! - All unsafe blocks prefixed with `// SAFETY:` comment

pub mod wndproc;
pub mod gdi;
pub mod drag;
pub mod window;

pub use wndproc::{repaint, sample_progress};
