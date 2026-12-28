# winrust-taskbar

A tiny, blazing-fast **Windows 11 shell replacement suite** written in pure Rust directly against Win32 (`windows-sys 0.60`, no .NET, no Electron, no WebView2).

## Suite binaries (`1.64 MB` total)

| Binary | Size | What it replaces |
|---|---:|---|
| `winrust-taskbar.exe` | `~795 KB` | Taskbar, Start menu, Search (`Win+S` + calculator), Quick Settings (Wi-Fi/BT/Sound/Brightness/DND), Notification Center & Calendar, Hover previews, Jump lists, Volume OSD |
| `winrust-explorer.exe` | `~311 KB` | Dark-mode File Explorer with Quick Access, address bar, and `+ New Folder` |
| `winrust-taskmgr.exe` | `~289 KB` | Dark-mode Task Manager with live CPU %, RAM sorting, filter box, and End task |
| `winrust-cleaner.exe` | `~284 KB` | Disk Cleaner for `%TEMP%`, `C:\Windows\Temp`, Chrome Cache, and Edge Cache |

## Live benchmark vs default Windows 11 shell

| Process | Working Set | Private RAM |
|---|---:|---:|
| **`winrust-taskbar`** (main + watchdog) | **`~38 MB`** | **`~11 MB`** |
| `explorer.exe` | `407.7 MB` | `301.1 MB` |
| `StartMenuExperienceHost.exe` | `219.4 MB` | `138.8 MB` |
| `SearchHost.exe` | `152.8 MB` | `85.9 MB` |
| `ShellExperienceHost.exe` | `121.9 MB` | `74.8 MB` |

On startup (and every 30 s while active), `winrust-taskbar` automatically stops idle Windows XAML hosts (`SearchHost`, `StartMenuExperienceHost`, `ShellExperienceHost`), reclaiming **`~412 MB` of RAM** automatically after every reboot.

## Build & Install

```powershell
cargo build --workspace --release
.\scripts\install-suite.ps1
```

## CLI Flags

- `winrust-taskbar.exe --reclaim-ram` — stop idle Windows XAML hosts now
- `winrust-taskbar.exe --install-shell` — opt-in: set `HKCU\...\Winlogon\Shell` to `winrust-taskbar.exe` (backs up original value to `%APPDATA%\winrust-taskbar\shell-backup.txt`)
- `winrust-taskbar.exe --rollback-shell` — restore original `Winlogon\Shell` and launch `explorer.exe`
- `.\scripts\install-suite.ps1 -Rollback` — full rollback and remove auto-start entry

## License

MIT
