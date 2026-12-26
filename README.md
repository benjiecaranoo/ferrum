# winrust-taskbar

A real Windows taskbar replacement written from scratch in Rust, talking directly to the
Win32 API through [`windows-sys`](https://crates.io/crates/windows-sys). No GUI framework,
no C++ shim, no web view — just GDI drawing, DWM thumbnails and window management.

![license](https://img.shields.io/badge/license-MIT-blue?style=flat-square)

## What it does

* **One bar per monitor**, always on top, pinned to the bottom of that monitor's work
  area and scaled to that monitor's DPI (the process opts into per-monitor awareness v2).
* **Live task list** of running top-level windows with their real application icons
  (`WM_GETICON`, falling back to extracting the icon from the owning executable).
* **Hover previews**: rest on a task for a moment and a live DWM thumbnail of that window
  appears above the bar, with a title strip and a close button.
* **Clock flyout**: click the clock for a month calendar (today highlighted, previous and
  next month navigation) plus a quick-actions panel.
* **Pinned launchers**: pin any running app to the left of the task list and drag the
  pins and the tasks around to reorder them.
* **Right-click a task** for Switch / Minimise / Close / Pin.
* Start button, Show Desktop, and a live clock + date.
* Polished visuals: gradient bar, rounded task buttons, a blue accent underline on the
  focused window, and animated hover highlights.

## Build

You need a Rust toolchain and a C linker.

### MSVC (standard for Windows)

```powershell
winget install Rustlang.Rustup
winget install Microsoft.VisualStudio.2022.BuildTools --override "--add Microsoft.VisualStudio.Workload.VCTools"
cargo build --release
```

### GNU / MinGW (lighter)

```powershell
winget install Rustlang.Rustup
winget install BrechtSanders.WinLibs.POSIX.UCRT
rustup default stable-x86_64-pc-windows-gnu
cargo build --release
```

The bundled `.cargo/config.toml` statically links the CRT for the GNU target so the
resulting binary runs without MinGW DLLs on `PATH`.

## Run

```powershell
cargo run --release
# or
.\target\release\winrust-taskbar.exe
```

| Flag | Effect |
| --- | --- |
| `--hide-shell` | Also hides the built-in Windows taskbar, so this bar is the only one. |

## Interaction

| Action | Result |
| --- | --- |
| Click a task | Focus it; click the focused task again to minimise it |
| Hover a task | Live window preview after a short dwell |
| Drag a task | Reorder the task list (the order survives window restarts) |
| Right-click a task | Switch / Minimise / Close / Pin to taskbar |
| Click a pinned launcher | Launch it |
| Click the clock | Calendar + quick actions |
| Click Show Desktop | Minimise everything |

## Configuration

Both files live in `%APPDATA%\winrust-taskbar\`:

* `pins.txt` — one pinned launcher per line, `Label|full path to exe`.
  Right-clicking a task writes the entry for you.
* `settings.txt` — `dnd=0|1` for the do-not-disturb toggle in the flyout.

## How it works

| Piece | Win32 used |
| --- | --- |
| Window | `CreateWindowExW` with `WS_EX_TOOLWINDOW \| WS_EX_TOPMOST`, `WS_POPUP` |
| Per-monitor DPI | `SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2)` + `GetDpiForWindow` |
| Task list | `EnumWindows` + `GetWindowTextW`, filtering tool and owned windows |
| Icons | `WM_GETICON` / `GetClassLongW` / `ExtractIconExW`, each task owns a copy |
| Previews | `DwmRegisterThumbnail` + `DwmUpdateThumbnailProperties` |
| Drawing | Double-buffered GDI: `CreateCompatibleDC` / `CreateCompatibleBitmap` / `BitBlt` |
| Clock and calendar | `GetLocalTime` + a 1 s `WM_TIMER`, civil-date maths |
| Focus | `SetForegroundWindow`, unlocked with the classic Alt-key trick |

## Project layout

```
src/main.rs      entry point, window classes, message loop, timers
src/state.rs     shared state, task/pin model, config persistence
src/bar.rs       the taskbar bar: layout, painting, input, context menu
src/preview.rs   hover previews (DWM thumbnails)
src/flyout.rs    calendar and quick-actions panel
src/util.rs      Win32 helpers: text, rounded rects, gradients, icons
scripts/         verification and setup helpers
```

## License

MIT
