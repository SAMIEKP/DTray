                             ## DTray

A minimal, low-overhead Windows download manager written in Rust with a **single floating progress widget** (`DTrayWidget_v1`) that adapts automatically to Windows Dark/Light mode and system accent colors.

## Design Goals

- **Tiny footprint:** Raw Win32 via `windows-sys`—no WebView2, XAML, WPF, or Electron runtimes.
- **Single reusable widget:** One `HWND` (`WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`) that floats without stealing focus, drags from anywhere (`HTCAPTION`), and shows filename, progress, size, speed, and ETA.
- **Quiet when idle:** Kills `WM_TIMER` while hidden, throttles UI sampling, and caches `HFONT`/`HBRUSH` handles instead of allocating per frame.
- **System-color aware:** Reads `AppsUseLightTheme` and `AccentColor` (ABGR to `COLORREF`), refreshing cached brushes on `WM_SETTINGCHANGE` and DWM color updates.
- **Resumable transfers:** Multi-range HTTP probing with single-stream fallback, `.part` / journaled state, and `ETag` / `Last-Modified` validation.