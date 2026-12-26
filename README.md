# winrust-taskbar

A real Windows taskbar replacement written from scratch in Rust, talking directly to the
Win32 API through [`windows-sys`](https://crates.io/crates/windows-sys). No GUI framework,
no C++ shim, no web view — just GDI drawing and window management.

![features](https://img.shields.io/badge/Win32-FFA500?style=flat-square&logo=rust)
![license](https://img.shields.io/badge/license-MIT-blue?style=flat-square)

## What it does

* An always-on-top, tool-window style bar pinned to the bottom of the screen
  (it respects the work area, so it sits above the real taskbar).
* A live list of running top-level windows, each with its **real application icon**
  and window title.
* Click a task to focus it; click the focused task again to minimise it.
* A Start button that raises the real Windows Start menu.
* A Show Desktop button that minimises everything on the task list.
* A live clock and date, refreshed every second.
* DPI-aware: the bar scales with the system DPI.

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

Useful flags:

| Flag | Effect |
| --- | --- |
| `--hide-shell` | Also hides the built-in Windows taskbar, so this bar is the only one. |

The original taskbar can be brought back with Explorer, or by running the program
without the flag and restarting Explorer.

## How it works

| Piece | Win32 used |
| --- | --- |
| Window | `CreateWindowExW` with `WS_EX_TOOLWINDOW \| WS_EX_TOPMOST`, `WS_POPUP` |
| Task list | `EnumWindows` + `GetWindowTextW`, filtering out tool windows and owned windows |
| Icons | `WM_GETICON` / `GetClassLongW` + `CopyIcon` so each task owns its icon copy |
| Drawing | Double-buffered GDI: `CreateCompatibleDC` / `CreateCompatibleBitmap` / `BitBlt` |
| Clock | `GetLocalTime`, refreshed by a 1 s `WM_TIMER` |
| Focus | `SetForegroundWindow`, unlocked with the classic Alt-key trick |

## Project layout

```
src/main.rs        everything: window class, task enumeration, painting, input
scripts/verify.ps1 launches the app, asserts the window exists, and screenshots the bar
```

## License

MIT
