# Ferrum

A tiny, blazing-fast **Windows 11 shell replacement suite** written in pure Rust directly against Win32 (`windows-sys 0.60`, no .NET, no Electron, no WebView2).

## Suite binaries (`~3.1 MB` total)

| App | Binary | Size | What it replaces |
|---|---|---:|---|
| **Ferrum Bar** | `winrust-taskbar.exe` | `~1.3 MB` | Taskbar, Start menu, Search (`Win+S` + calculator), Quick Settings (Wi-Fi/BT/Sound/Brightness/DND/Energy saver/Night light), Notification Center & Calendar, Hover previews, Jump lists, Volume OSD, `Win+E` interception |
| **Ferrum Files** | `winrust-explorer.exe` | `~632 KB` | Theme-aware File Explorer with Windows 11 Home view, real Shell icons, multi-tabs, Back/Forward/Up, clickable breadcrumbs, Command bar, sortable columns, Recycle Bin delete, `Ctrl+C/X/V`, `F2` rename, and live folder search |
| **Ferrum Tasks** | `winrust-taskmgr.exe` | `~680 KB` | Theme-aware Task Manager with live metric cards (CPU, MEM, DISK, NET, GPU 3D), expanded Performance graphs with real hardware names, Processes table (User/Status columns, optional tree view, sortable columns, filter), Details view (threads/handles), Users sessions view, Services view, Startup apps manager, Run new task, End task/tree, suspend/resume, priority/affinity/efficiency mode, properties dialog, compact right-click menu, and Always-on-top Pin |
| **Ferrum Cleaner** | `winrust-cleaner.exe` | `~505 KB` | Theme-aware Disk Cleaner with non-blocking background scan, Recycle Bin support, category checkboxes, dry-run Preview, and confirmation prompt |

## Live benchmark vs default Windows 11 shell

| Process | Working Set | Private RAM |
|---|---:|---:|
| **Ferrum Bar** (main + watchdog) | **`~38 MB`** | **`~11 MB`** |
| `explorer.exe` | `407.7 MB` | `301.1 MB` |
| `StartMenuExperienceHost.exe` | `219.4 MB` | `138.8 MB` |
| `SearchHost.exe` | `152.8 MB` | `85.9 MB` |
| `ShellExperienceHost.exe` | `121.9 MB` | `74.8 MB` |

On startup (and every 30 s while active), Ferrum Bar automatically stops idle Windows XAML hosts (`SearchHost`, `StartMenuExperienceHost`, `ShellExperienceHost`), reclaiming **`~412 MB` of RAM** automatically after every reboot.

## Build & Install

```powershell
cargo build --workspace --release
```

## CLI Flags (`winrust-taskbar.exe`)

- `--reclaim-ram` — stop idle Windows XAML hosts now
- `--set-default-explorer` — set Ferrum Files (`winrust-explorer.exe`) as default handler for folders & drives (`HKCU\Software\Classes`)
- `--reset-default-explorer` — restore default Windows Explorer folder & drive handlers
- `--install-shell` — opt-in: set `HKCU\...\Winlogon\Shell` to `winrust-taskbar.exe` (backs up original value to `%APPDATA%\winrust-taskbar\shell-backup.txt`)
- `--rollback-shell` — restore original `Winlogon\Shell` and launch `explorer.exe`

## License

MIT
