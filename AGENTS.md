# AGENTS.md — DTray (Rust Windows Download Manager)

## Project Goal
Build **DTray**, a minimal, low-overhead Windows download manager in Rust with:
- A resumable, multi-range HTTP download engine (`src/engine/`).
- A **single**, floating, draggable, non-activating Win32 progress widget (`src/widget/`), class `DTrayWidget_v1`.
- Automatic adaptation to Windows Dark/Light mode and system accent colors.

## Hard Constraints (Do Not Violate)
1. **Stack & Footprint**
   - Language: Rust (`edition = "2021"`), targeting Windows (`x86_64-pc-windows-msvc`).
   - UI: Raw Win32 via `windows-sys` only. **No** WebView2, XAML, WinUI, WPF, Electron, or heavy GUI toolkits.
   - Single window: Reuse **one** `HWND` (`WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`). Never spawn per-download popups.
2. **Resource & Idle Budgets**
   - **Hidden = quiet:** Kill `WM_TIMER` when hidden; only re-arm on active transfer show.
   - **Throttled UI:** Sample speed/ETA on ~250–500 ms intervals; only invalidate when `dirty` is set and the window is visible.
   - **Zero per-frame GDI allocations:** Cache `HFONT` and `HBRUSH` handles; destroy every created GDI object in `WM_DESTROY` or on theme rebuild.
   - **Release profile:** Keep `opt-level = "z"`, `lto = true`, `codegen-units = 1`, `panic = "abort"`, and `strip = true` in `Cargo.toml`.
3. **System Theme & Geometry**
   - Read `AppsUseLightTheme` (`HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize`) and `AccentColor` (`HKCU\Software\Microsoft\Windows\DWM`), converting ABGR to `COLORREF` (`0x00BBGGRR`).
   - Refresh cached brushes on `WM_SETTINGCHANGE` / DWM color changes without leaking handles.
   - Clamp dragged `(x, y)` coordinates to `SPI_GETWORKAREA` across multi-monitor/DPI changes.
4. **Correctness & Safety**
   - Prefer safe Rust; isolate `unsafe` inside `src/widget/` with a short `// SAFETY:` comment on every block.
   - Validate `ETag` / `Last-Modified` before resuming; never splice mismatched byte ranges.
   - Write to `.part` / journaled state and finalize atomically after integrity checks.

## Boundaries & Workflow
- **Read-only planning first:** For multi-file changes, draft a brief plan and affected file list before editing.
- **Scoped edits:** Keep changes inside the assigned module (`engine/`, `widget/`, `main.rs`, `tests/`) unless a shared contract requires an update.
- **Do not touch:** `.cargo/config.toml` secrets/toolchains, CI workflows, or unrelated crates unless explicitly asked.

## Verification Gates (Required Before Done)
- `cargo check --all-targets`
- `cargo clippy --all-targets -- -D warnings`
- `cargo test`
- On release/packaging tasks: build `--release` and report the resulting `.exe` size in bytes/MB.

## Output & Review Style
- Report exact file paths changed, key trade-offs, and any remaining `unsafe` or edge-case assumptions.
- Flag GDI handle lifetimes, integer/range overflows, and `Arc`/HWND teardown ordering explicitly during reviews.