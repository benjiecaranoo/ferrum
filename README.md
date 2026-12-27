# winrust-taskbar

A Windows 11 style taskbar replacement written from scratch in Rust, talking directly to
the Win32 API through [`windows-sys`](https://crates.io/crates/windows-sys). No GUI
framework, no C++ shim, no web view — just GDI drawing, DWM thumbnails and window
management.

![license](https://img.shields.io/badge/license-MIT-blue?style=flat-square)

## What it does

* **Windows 11 layout**: the **centred** group runs Start, the search pill, Task View and
  Widgets ahead of the pinned and running apps. The tray sits on the right in Windows 11
  order: hidden-icons chevron, quick settings (Wi-Fi and volume), clock and date,
  notification bell, and a show-desktop sliver at the edge.
* **Crisp icons at any DPI**: each app icon is decoded from the largest icon resource its
  executable ships (256 px when available) and area-filtered down to the exact physical
  pixel size, then blended per pixel into the layered canvas — no 16 px resource ever
  gets stretched.
* **Frosted glass**: the bar really is translucent. It grabs the screen behind it,
  blurs it with a separable box blur and tints it, then pushes the result through
  `UpdateLayeredWindow` as a per-pixel canvas.
* **Theme and accent aware**: follows the Windows light/dark mode and accent colour live,
  with no restart. Switch themes or pick a new accent in Settings and the bar, Start menu,
  Quick Settings, Notification Center + calendar, jump list, hidden-icons flyout and
  window previews repaint in place. Turning on "Show accent color on Start and taskbar" tints the frosted bar and
  panel surfaces with the accent, the way Windows 11 does.
* **Apps are grouped**, exactly like Windows 11: several windows of the same program
  share one button, a badge shows the window count, and clicking cycles through them.
* **Running indicators**: a wide accent pill under the focused app (whose button also
  keeps a subtle highlight tile), a short neutral pill under apps running in the
  background.
* **Hover previews**: rest on an app button and a live DWM thumbnail of that window
  appears above the bar, with a title strip and a close button.
* **Task View overlay**: click the Task View button for a full-screen window switcher over
  a blurred, tinted backdrop. Every open window gets a card with a live DWM thumbnail, its
  app icon and title; hover or arrow keys select a card, Enter or a click switches to it,
  Esc or a click on empty space returns to the previous app, and the close button on a
  card closes that window. The grid follows windows opening and closing live.
* **Widgets board**: click the Widgets button for a tall panel that opens from the left edge
  of the monitor above the bar. Live cards show a clock and date hero, a month calendar with
  today marked, power (battery level or AC), the Windows drive's free space, CPU load, memory
  use and uptime, and the active network adapter with its IPv4 address. Everything is read
  from Win32, so it works offline, and the board follows light/dark and accent changes live.
* **Own Search panel**: click the Search button or press `Win+S` for a rounded search popup
  above the bar. Type to search apps from the Start menu, Windows settings pages, files in
  Desktop, Documents, Downloads and Pictures, or fall through to a web search row. Arrow
  keys or hover pick a result, Enter or a click opens it, Esc or clicking elsewhere closes
  the panel, and the panel resizes to fit the number of results.
* **Notification Center + calendar**: click the clock or the notification bell for a
  right-hand panel above the bar. The top lists real notifications harvested from the
  shell's Notification Center, grouped by app with title, body and timestamp; scroll with
  the wheel, arrow keys or PgUp/PgDn. "Clear all" clears every notification, "Clear" on an
  app heading clears that app's notifications, and the "Do not disturb" pill mirrors the
  shell's toggle state (persisted as `dnd=` in `settings.txt`). The bell shows a small
  accent dot while notifications exist. The bottom is a month calendar card with a
  circular accent highlight on today, hover and selection rings for picking a day,
  adjacent-month days shown dimmed (clicking one jumps to that month), a "Today"
  shortcut whenever you browse to another month or pick another date, and a footer
  caption with the selected date's weekday. Esc or clicking elsewhere closes the
  panel.
* **Auto-hide**: right-click an empty spot on the bar and choose "Auto-hide the taskbar"
  (saved as `autohide=1` in `settings.txt`). The bar slides below the screen edge
  shortly after the pointer leaves it and slides back when the pointer touches the bottom
  edge of its monitor. Popups opened from the bar stay where they are, and the Windows key
  still opens the Start menu at its usual spot.
* **The Windows key is ours**: a standalone press of `Win` toggles this Start menu
  instead of the shell's, intercepted with a low-level keyboard hook that only swallows
  the key release of a press that never became a shortcut — `Win+<key>` combinations
  (Win+E, Win+Tab, Win+Shift+S …) still reach Windows untouched; plain `Win+S` is claimed
  for this Search panel.
* **Inline tray icons**: icons promoted in Settings > Personalization > Taskbar >
  "Other system tray icons" are read live from the shell's own tray and drawn on the bar
  between the hidden-icons chevron and Quick Settings, with their real artwork. Clicking
  one invokes the owning app's tray icon, exactly like clicking it on the Windows tray,
  and the bar follows promotion changes without a restart.
* **Real hidden-icons flyout**: click the chevron and the bar opens its own dark flyout
  with the shell's live notification-area icons — their real artwork and tooltips. Icons
  are harvested from the shell's overflow through UI Automation, and left-clicking one
  invokes the real tray icon, so the owning app receives its click. (Right-click tray
  menus are not exposed through UI Automation and are not available.)
* **Pinned launchers**: pin any running app from the right-click menu and drag the
  buttons around to reorder them.
* **Right-click a button** to switch between the app's windows, close them, or pin them.
* One bar per monitor, scaled to that monitor's DPI (per-monitor awareness v2).
* **Anti-aliased glyphs**: tray icons (hidden-icons chevron, Wi-Fi, volume, bell) and the
  Start, Search, Task View and Widgets glyphs are rasterised 8x supersampled, box-filtered
  and cached, giving clean Fluent-style strokes instead of chunky GDI lines.
* Animated hover highlights, all drawn with plain GDI.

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
| `--hide-shell` | Accepted for compatibility. Every launch now makes this bar the main taskbar by hiding the built-in Windows taskbar; it is made fully transparent rather than `SW_HIDE`d, which keeps its notification-area automation tree alive. Turn **Replace Windows taskbar** off in the bar's right-click menu (or exit the app) to restore the Windows taskbar. |

If the bar is ended abruptly (for example from Task Manager), a small detached watchdog process automatically puts the Windows taskbar back.

## Interaction

| Action | Result |
| --- | --- |
| Click an app button | Focus it (or the next window of that app); click again to minimise |
| Hover an app button | Live window preview after a short dwell |
| Drag an app button | Reorder the app group |
| Right-click an app button | List the app's windows / close them / pin the app |
| Click a pinned app | Launch it |
| Click the search box or press `Win+S` | Toggle this Search panel (apps, settings, files, web) |
| Type in the Search panel | Live results grouped into Apps, Settings, Files and Web |
| Up/Down, Enter, Esc in the Search panel | Move the selection, open it, or close the panel |
| Click the task-view button | Toggle this Task View overlay (live thumbnails, arrow keys/Tab, Enter to switch, Esc to dismiss) |
| Task View card close button | Close that window; the overlay stays open and refreshes |
| Task View card / empty backdrop | Switch to the window, or dismiss back to the previous app |
| Click the widgets button | Toggle this Widgets board (clock, calendar, power, storage, system and network cards) |
| Scroll or press Up/Down in the Widgets board | Scroll the card column when the screen is short; Esc or a click elsewhere closes the board |
| Click the widgets button | Open the Widgets board |
| Click the Wi-Fi / volume group | Open Quick Settings |
| Click the clock or the bell | Toggle the Notification Center + calendar flyout |
| Click Clear all / Clear / Do not disturb in the flyout | Clear all notifications, clear one app's notifications, or toggle the shell's Do not disturb |
| Scroll, Up/Down or PgUp/PgDn in the flyout | Scroll the notification list; Esc or a click elsewhere closes the panel |
| Click the month arrows in the flyout | Previous / next month in the calendar |
| Click a day or the Today button in the flyout | Select that date (jumping months for spill-over days), or return to today's month and date |
| Click the chevron | Toggle the hidden-icons flyout of live tray icons; click an icon to invoke it |
| Click an inline tray icon | Invoke the app's real tray icon (same as clicking it on the Windows tray) |
| Right-click empty bar space | Toggle "Auto-hide the taskbar" (saved to `settings.txt`), "Replace Windows taskbar" (off restores the Windows taskbar, removes auto-start and exits), or "Start with Windows" (run this bar at sign-in) |
| Press the Windows key | Toggle this Start menu; Win+<key> shortcuts still go to Windows |
| Click Show Desktop | Minimise everything |

## Configuration

Both files live in `%APPDATA%\winrust-taskbar\`:

* `pins.txt` — one pinned launcher per line, `Label|full path to exe`.
  Right-clicking a task writes the entry for you.
* `settings.txt` — `dnd=0|1` for the Do not disturb pill in the Notification Center
  flyout (synced with the shell's own toggle) and `autohide=0|1` for auto-hide (also
  toggled by right-clicking the bar).

## How it works

| Piece | Win32 used |
| --- | --- |
| Window | `CreateWindowExW` with `WS_EX_TOOLWINDOW \| WS_EX_TOPMOST \| WS_EX_LAYERED` |
| Per-monitor DPI | `SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2)` + `GetDpiForWindow` |
| Task list | `EnumWindows` + `GetWindowTextW`, filtering tool/owned windows, DWM-cloaked UWP frames (`DwmGetWindowAttribute(DWMWA_CLOAKED)`) and shell desktop surfaces; `ApplicationFrameHost.exe` frames resolve to the hosted app's process |
| App grouping | `QueryFullProcessImageNameW` per window, grouped by executable path |
| Icons | `LoadLibraryExW` + `RT_GROUP_ICON` to find the largest native size, `PrivateExtractIconsW` at that size, `GetIconInfo` + `GetDIBits` to premultiplied pixels, area-filtered resample, per-pixel blend (window icon fallback: `WM_GETICON` / `GetClassLongW`) |
| Frosted glass | `BitBlt` + `CAPTUREBLT` of the screen behind the bar, box blurred, then `UpdateLayeredWindow` |
| Theme and accent | Registry `HKCU\...\Themes\Personalize` (`SystemUsesLightTheme`, `ColorPrevalence`) and `HKCU\...\DWM\ColorizationColor` (fallback `AccentColor`), polled once a second; light, dark and accent-tinted palettes are derived in `theme.rs`, and open panels are invalidated when the theme changes |
| Previews and Task View | `DwmRegisterThumbnail` + `DwmQueryThumbnailSourceSize` + `DwmUpdateThumbnailProperties`; the Task View overlay paints its own blurred screen backdrop with a tint, lays out cards in an adaptive grid and repaints thumbnails over it |
| Drawing | GDI into a 32-bit DIB section: `RoundRect`, `DrawTextW`, `Polygon`; glyphs are 8x supersampled, box-filtered, cached and blended per pixel; icons blend straight from decoded pixels |
| Clock and calendar | `GetLocalTime` + a 1 s `WM_TIMER`, civil-date maths |
| Notification Center | UI Automation (`CUIAutomation`) on the shell's persistent, DWM-cloaked `Windows.UI.Core.CoreWindow` "Notification Center": place it at its right-edge rect while cloaked so XAML builds the tree, open it with `Win+N`, move it offscreen as soon as it uncloaks (`DwmGetWindowAttribute(DWMWA_CLOAKED)`), read grouped `ListViewHeaderItem` / `ListViewItem` titles, bodies and timestamps, then close it with Esc and park it back on screen so the shell's own `Win+N` is unaffected; Clear all, per-app clear and Do not disturb use `IUIAutomationInvokePattern` / `IUIAutomationTogglePattern` on the same offscreen tree |
| Hidden-icons flyout | UI Automation (`CUIAutomation`): invoke the shell's "Show Hidden Icons" button, walk the overflow's `NotifyItemIcon` buttons, `PrintWindow(PW_RENDERFULLCONTENT)` + soft-matte crop for the artwork, `IUIAutomationInvokePattern.Invoke` to forward clicks |
| Inline tray icons | UI Automation on `Shell_TrayWnd`: read its promoted `NotifyItemIcon` buttons (refreshed every 2 s), crop their artwork from a `PrintWindow(PW_RENDERFULLCONTENT)` of the shell tray, and `IUIAutomationInvokePattern.Invoke` the matching button on click; `WM_MOUSEACTIVATE` returns `MA_NOACTIVATE` for those clicks so an open flyout keeps focus until its owner toggles it |
| Focus | `SetForegroundWindow`, unlocked with the classic Alt-key trick |
| Windows key | `SetWindowsHookExW(WH_KEYBOARD_LL)`: pass the press through, swallow the release unless another key was pressed while it was held; a plain `Win+S` (no Shift/Ctrl/Alt) has its S and Windows-key release swallowed and is routed to the Search panel |
| Search panel | Reuses the Start menu's shortcut index for apps; a keyword table maps queries to `ms-settings:` pages; a bounded walk of Desktop, Documents, Downloads and Pictures (3 levels, 4 000 entries, 8 results) matches file names; unmatched queries still offer a Bing search opened through `ShellExecuteW`; the panel is resized with `SetWindowPos` and `SetWindowRgn` as results change |
| Auto-hide | 33 ms `GetCursorPos` poll: after a 350 ms grace period away from the bar the window slides below the monitor edge with `SetWindowPos`; the pointer touching the monitor's bottom row slides it back; popups anchor to the cached resting rect |
| Task View focus | `SetForegroundWindow` retried for ~500 ms after showing, then the 33 ms tick hides the overlay if focus moved elsewhere; the last foreground window is remembered so Esc returns to it |
| Widgets board | `GetLocalTime` plus civil-date maths for the calendar; `GetSystemTimes` deltas for CPU load, `GlobalMemoryStatusEx` for memory, `GetTickCount64` for uptime, `GetSystemPowerStatus` for power, `GetDiskFreeSpaceExW` for the Windows drive, `GetAdaptersAddresses` for the active adapter name and IPv4 address; sampled once a second while the board is open |

## Project layout

```
src/main.rs      entry point, window classes, message loop, timers
src/state.rs     shared state, app grouping, task/pin model, config persistence
src/bar.rs       the taskbar bar: layout, painting, input, context menu
src/canvas.rs    layered window canvas, screen capture and blur
src/glyphs.rs    vector glyphs: search, bell, chevron, task view, widgets, logo, Wi-Fi, volume
src/icons.rs     icon decoding from executable resources, area-filtered resampling
src/preview.rs   hover previews (DWM thumbnails)
src/taskview.rs  full-screen Task View overlay with live DWM thumbnail cards
src/widgets.rs   Widgets board: clock, calendar, power, storage, system and network cards
src/search.rs    search panel: apps, settings pages, files and web search, opened from the bar or Win+S
src/flyout.rs    Notification Center + calendar flyout backed by the shell's notifications (UI Automation)
src/tray.rs      hidden-icons flyout and inline tray icons backed by the shell's live tray (UI Automation)
src/winkey.rs    low-level keyboard hook that gives the Windows key to our Start menu
src/util.rs      Win32 helpers: text, rounded rects, gradients, icons
src/theme.rs     live light/dark and accent palette read from the registry
scripts/         verification and setup helpers
```

## License

MIT
