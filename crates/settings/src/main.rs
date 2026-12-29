#![windows_subsystem = "windows"]
#![allow(non_snake_case)]

//! winrust-settings: Windows 11 style native Win32 Settings app ("Ferrum Settings").
//! Features live dark/light theme toggle, accent color swatches, Explorer hidden
//! files & file extensions toggles, Ferrum autostart toggle, real-time system
//! info (CPU, RAM, PC name, Storage), live search filter, and quick links to
//! Ferrum tools & Windows `ms-settings:` deep pages.

use std::cell::RefCell;
use std::path::PathBuf;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD, REG_SZ,
};
use windows_sys::Win32::System::SystemInformation::{
    GetLocalTime, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_MOUSELEAVE: u32 = 0x02A3;
const SIDEBAR_W: i32 = 256;
const CARD_H: i32 = 62;
const CARD_GAP: i32 = 8;

const HIT_NONE: i32 = -1;
const HIT_SEARCH: i32 = -2;
const HIT_SIDE_BASE: i32 = -100; // -100 - idx
const HIT_CARD_BASE: i32 = -200; // -200 - idx
const HIT_SWATCH_BASE: i32 = -300; // -300 - idx

const PERSONALIZE_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";
const DWM_KEY: &str = "Software\\Microsoft\\Windows\\DWM";
const EXPLORER_ADV_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced";
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_NAME: &str = "winrust-taskbar";

#[derive(Clone, Copy)]
struct Palette {
    bg: u32,
    sidebar: u32,
    card: u32,
    card_hov: u32,
    border: u32,
    text: u32,
    dim: u32,
    accent: u32,
    toggle_off: u32,
    knob: u32,
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

const ACCENT_SWATCHES: [(&str, u8, u8, u8); 6] = [
    ("Blue", 0, 120, 212),
    ("Red", 232, 17, 35),
    ("Purple", 136, 23, 152),
    ("Teal", 0, 153, 188),
    ("Green", 16, 137, 62),
    ("Orange", 247, 99, 12),
];

unsafe fn reg_read_dword(root: HKEY, sub: &str, name: &str) -> Option<u32> {
    let mut hk = null_mut();
    if RegOpenKeyExW(root, wide(sub).as_ptr(), 0, KEY_READ, &mut hk) != 0 {
        return None;
    }
    let mut data: u32 = 0;
    let mut size: u32 = 4;
    let mut ty: u32 = 0;
    let ok = RegQueryValueExW(
        hk,
        wide(name).as_ptr(),
        null_mut(),
        &mut ty,
        &mut data as *mut u32 as *mut u8,
        &mut size,
    );
    RegCloseKey(hk);
    if ok == 0 {
        Some(data)
    } else {
        None
    }
}

unsafe fn reg_write_dword(root: HKEY, sub: &str, name: &str, val: u32) {
    let mut hk = null_mut();
    if RegCreateKeyW(root, wide(sub).as_ptr(), &mut hk) == 0 {
        let _ = RegSetValueExW(
            hk,
            wide(name).as_ptr(),
            0,
            REG_DWORD,
            &val as *const u32 as *const u8,
            4,
        );
        RegCloseKey(hk);
    }
}

unsafe fn reg_read_string(root: HKEY, sub: &str, name: &str) -> Option<String> {
    let mut hk = null_mut();
    if RegOpenKeyExW(root, wide(sub).as_ptr(), 0, KEY_READ, &mut hk) != 0 {
        return None;
    }
    let mut size: u32 = 0;
    let mut ty: u32 = 0;
    let wname = wide(name);
    if RegQueryValueExW(hk, wname.as_ptr(), null_mut(), &mut ty, null_mut(), &mut size) != 0
        || size < 2
    {
        RegCloseKey(hk);
        return None;
    }
    let mut buf = vec![0u16; (size as usize / 2) + 1];
    let ok = RegQueryValueExW(
        hk,
        wname.as_ptr(),
        null_mut(),
        &mut ty,
        buf.as_mut_ptr() as *mut u8,
        &mut size,
    );
    RegCloseKey(hk);
    if ok != 0 {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]).trim().to_string())
}

unsafe fn broadcast_theme_change() {
    let param = wide("ImmersiveColorSet");
    let mut _res: usize = 0;
    SendMessageTimeoutW(
        HWND_BROADCAST,
        WM_SETTINGCHANGE,
        0,
        param.as_ptr() as LPARAM,
        SMTO_ABORTIFHUNG,
        150,
        &mut _res,
    );
}

unsafe fn is_dark_theme() -> bool {
    reg_read_dword(HKEY_CURRENT_USER, PERSONALIZE_KEY, "AppsUseLightTheme")
        .map(|v| v == 0)
        .unwrap_or(true)
}

unsafe fn system_accent_color() -> u32 {
    if let Some(abgr) = reg_read_dword(HKEY_CURRENT_USER, DWM_KEY, "AccentColor") {
        let r = (abgr & 0xFF) as u8;
        let g = ((abgr >> 8) & 0xFF) as u8;
        let b = ((abgr >> 16) & 0xFF) as u8;
        return rgb(r, g, b);
    }
    rgb(0, 120, 212)
}

fn palette_for(dark: bool, accent: u32) -> Palette {
    if dark {
        Palette {
            bg: rgb(28, 28, 32),
            sidebar: rgb(22, 22, 25),
            card: rgb(39, 39, 44),
            card_hov: rgb(48, 48, 54),
            border: rgb(56, 56, 62),
            text: rgb(245, 245, 247),
            dim: rgb(160, 163, 172),
            accent,
            toggle_off: rgb(92, 94, 102),
            knob: rgb(255, 255, 255),
        }
    } else {
        Palette {
            bg: rgb(243, 243, 246),
            sidebar: rgb(235, 237, 242),
            card: rgb(252, 252, 253),
            card_hov: rgb(244, 245, 248),
            border: rgb(218, 221, 228),
            text: rgb(28, 28, 30),
            dim: rgb(96, 100, 110),
            accent,
            toggle_off: rgb(156, 160, 170),
            knob: rgb(255, 255, 255),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    System,
    Personalization,
    Ferrum,
    Network,
    Apps,
    Time,
    Security,
    About,
}

const PAGES: [(Page, &str, &str); 8] = [
    (Page::System, "System", "Display, sound, power, storage"),
    (Page::Personalization, "Personalization", "Theme, accent color, taskbar"),
    (Page::Ferrum, "Ferrum Suite", "Startup, tools, defaults"),
    (Page::Network, "Network & internet", "Wi-Fi, Ethernet, VPN, proxy"),
    (Page::Apps, "Apps", "Installed apps, defaults, startup"),
    (Page::Time, "Time & language", "Date, time zone, region"),
    (Page::Security, "Privacy & security", "Windows Update, Defender"),
    (Page::About, "About", "Device specifications & versions"),
];

#[derive(Clone)]
enum CardAction {
    ToggleDark,
    ToggleShowExt,
    ToggleShowHidden,
    ToggleAutostart,
    OpenUri(&'static str),
    LaunchTool(&'static str),
    GoPage(Page),
    None,
}

#[derive(Clone)]
struct SettingCard {
    glyph: &'static str,
    title: String,
    subtitle: String,
    toggle: Option<bool>,
    action: CardAction,
}

struct SysInfo {
    user: String,
    pc_name: String,
    cpu: String,
    os_name: String,
    ram_total_gb: f64,
    ram_avail_gb: f64,
    disk_free_gb: f64,
    disk_total_gb: f64,
}

unsafe fn gather_sys_info() -> SysInfo {
    let user = std::env::var("USERNAME").unwrap_or_else(|_| "User".to_string());
    let pc_name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".to_string());
    let cpu = reg_read_string(
        HKEY_LOCAL_MACHINE,
        "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0",
        "ProcessorNameString",
    )
    .unwrap_or_else(|| "x64 Processor".to_string());
    let prod = reg_read_string(
        HKEY_LOCAL_MACHINE,
        "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion",
        "ProductName",
    )
    .unwrap_or_else(|| "Windows 11".to_string());
    let build = reg_read_string(
        HKEY_LOCAL_MACHINE,
        "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion",
        "DisplayVersion",
    )
    .unwrap_or_default();
    let os_name = if build.is_empty() {
        prod
    } else {
        format!("{} ({})", prod, build)
    };

    let mut ms: MEMORYSTATUSEX = std::mem::zeroed();
    ms.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    let (ram_total_gb, ram_avail_gb) = if GlobalMemoryStatusEx(&mut ms) != 0 {
        let g = 1024.0 * 1024.0 * 1024.0;
        (ms.ullTotalPhys as f64 / g, ms.ullAvailPhys as f64 / g)
    } else {
        (0.0, 0.0)
    };

    let mut free_avail = 0u64;
    let mut total = 0u64;
    let mut free_tot = 0u64;
    let (disk_free_gb, disk_total_gb) = if GetDiskFreeSpaceExW(
        wide("C:\\").as_ptr(),
        &mut free_avail,
        &mut total,
        &mut free_tot,
    ) != 0
    {
        let g = 1024.0 * 1024.0 * 1024.0;
        (free_avail as f64 / g, total as f64 / g)
    } else {
        (0.0, 0.0)
    };

    SysInfo {
        user,
        pc_name,
        cpu,
        os_name,
        ram_total_gb,
        ram_avail_gb,
        disk_free_gb,
        disk_total_gb,
    }
}

unsafe fn autostart_enabled() -> bool {
    reg_read_string(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME).is_some()
}

unsafe fn set_autostart(on: bool) {
    let mut hk = null_mut();
    if RegCreateKeyW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), &mut hk) != 0 {
        return;
    }
    if on {
        let exe = std::env::var("LOCALAPPDATA")
            .map(|p| {
                PathBuf::from(p)
                    .join("Programs")
                    .join("winrust-taskbar")
                    .join("winrust-taskbar.exe")
            })
            .unwrap_or_else(|_| PathBuf::from("winrust-taskbar.exe"));
        let val = wide(&format!("\"{}\"", exe.to_string_lossy()));
        let _ = RegSetValueExW(
            hk,
            wide(RUN_NAME).as_ptr(),
            0,
            REG_SZ,
            val.as_ptr() as *const u8,
            (val.len() * 2) as u32,
        );
    } else {
        let _ = RegDeleteValueW(hk, wide(RUN_NAME).as_ptr());
    }
    RegCloseKey(hk);
}

unsafe fn show_ext_enabled() -> bool {
    reg_read_dword(HKEY_CURRENT_USER, EXPLORER_ADV_KEY, "HideFileExt")
        .map(|v| v == 0)
        .unwrap_or(false)
}

unsafe fn show_hidden_enabled() -> bool {
    reg_read_dword(HKEY_CURRENT_USER, EXPLORER_ADV_KEY, "Hidden")
        .map(|v| v == 1)
        .unwrap_or(false)
}

unsafe fn build_cards(page: Page, info: &SysInfo) -> Vec<SettingCard> {
    let dark = is_dark_theme();
    let show_ext = show_ext_enabled();
    let show_hid = show_hidden_enabled();
    let autostart = autostart_enabled();

    match page {
        Page::System => vec![
            SettingCard {
                glyph: "🖥",
                title: "Display".to_string(),
                subtitle: "Monitors, brightness, scaling, night light".to_string(),
                toggle: None,
                action: CardAction::OpenUri("ms-settings:display"),
            },
            SettingCard {
                glyph: "🔊",
                title: "Sound".to_string(),
                subtitle: "Output & input devices, volume levels".to_string(),
                toggle: None,
                action: CardAction::OpenUri("ms-settings:sound"),
            },
            SettingCard {
                glyph: "🔔",
                title: "Notifications".to_string(),
                subtitle: "Alerts from apps and Do not disturb".to_string(),
                toggle: None,
                action: CardAction::OpenUri("ms-settings:notifications"),
            },
            SettingCard {
                glyph: "⚡",
                title: "Power & battery".to_string(),
                subtitle: "Sleep, energy saver, screen timeout".to_string(),
                toggle: None,
                action: CardAction::OpenUri("ms-settings:powersleep"),
            },
            SettingCard {
                glyph: "💾",
                title: "Storage".to_string(),
                subtitle: format!(
                    "{:.1} GB free of {:.1} GB on Local Disk (C:)",
                    info.disk_free_gb, info.disk_total_gb
                ),
                toggle: None,
                action: CardAction::LaunchTool("winrust-cleaner.exe"),
            },
            SettingCard {
                glyph: "ℹ",
                title: "About".to_string(),
                subtitle: format!("{}  ·  {:.0} GB RAM", info.pc_name, info.ram_total_gb),
                toggle: None,
                action: CardAction::GoPage(Page::About),
            },
        ],
        Page::Personalization => vec![
            SettingCard {
                glyph: "🌙",
                title: "Dark mode".to_string(),
                subtitle: "Switches app & shell theme immediately across Windows".to_string(),
                toggle: Some(dark),
                action: CardAction::ToggleDark,
            },
            SettingCard {
                glyph: "🖼",
                title: "Background".to_string(),
                subtitle: "Desktop wallpaper and fit options".to_string(),
                toggle: None,
                action: CardAction::OpenUri("ms-settings:personalization-background"),
            },
            SettingCard {
                glyph: "🎨",
                title: "Windows Colors".to_string(),
                subtitle: "Open full Windows color & transparency settings".to_string(),
                toggle: None,
                action: CardAction::OpenUri("ms-settings:colors"),
            },
            SettingCard {
                glyph: "▬",
                title: "Taskbar".to_string(),
                subtitle: "Alignment, auto-hide, corner icons, system tray".to_string(),
                toggle: None,
                action: CardAction::OpenUri("ms-settings:taskbar"),
            },
        ],
        Page::Ferrum => vec![
            SettingCard {
                glyph: "▶",
                title: "Start Ferrum at sign-in".to_string(),
                subtitle: "Automatically launch Ferrum Taskbar on login".to_string(),
                toggle: Some(autostart),
                action: CardAction::ToggleAutostart,
            },
            SettingCard {
                glyph: "📄",
                title: "Show file extensions".to_string(),
                subtitle: "Display .rs, .exe, .png extensions in File Explorer".to_string(),
                toggle: Some(show_ext),
                action: CardAction::ToggleShowExt,
            },
            SettingCard {
                glyph: "👁",
                title: "Show hidden files".to_string(),
                subtitle: "Reveal hidden and system files in File Explorer".to_string(),
                toggle: Some(show_hid),
                action: CardAction::ToggleShowHidden,
            },
            SettingCard {
                glyph: "📁",
                title: "Ferrum Files".to_string(),
                subtitle: "Native Rust File Explorer with drag & drop and thumbnails".to_string(),
                toggle: None,
                action: CardAction::LaunchTool("winrust-explorer.exe"),
            },
            SettingCard {
                glyph: "📊",
                title: "Ferrum Task Manager".to_string(),
                subtitle: "Live CPU, RAM, GPU, network, and startup apps".to_string(),
                toggle: None,
                action: CardAction::LaunchTool("winrust-taskmgr.exe"),
            },
            SettingCard {
                glyph: "🧹",
                title: "Ferrum Disk Cleaner".to_string(),
                subtitle: "Reclaim temp files and empty the Recycle Bin".to_string(),
                toggle: None,
                action: CardAction::LaunchTool("winrust-cleaner.exe"),
            },
        ],
        Page::Network => vec![
            SettingCard {
                glyph: "📶",
                title: "Wi-Fi".to_string(),
                subtitle: "Connect, manage known networks, hardware properties".to_string(),
                toggle: None,
                action: CardAction::OpenUri("ms-settings:network-wifi"),
            },
            SettingCard {
                glyph: "🔌",
                title: "Ethernet".to_string(),
                subtitle: "Wired network adapter and DNS settings".to_string(),
                toggle: None,
                action: CardAction::OpenUri("ms-settings:network-ethernet"),
            },
            SettingCard {
                glyph: "🛡",
                title: "VPN".to_string(),
                subtitle: "Add or manage VPN connections".to_string(),
                toggle: None,
                action: CardAction::OpenUri("ms-settings:network-vpn"),
            },
            SettingCard {
                glyph: "🌐",
                title: "Proxy".to_string(),
                subtitle: "Configure manual or automatic proxy servers".to_string(),
                toggle: None,
                action: CardAction::OpenUri("ms-settings:network-proxy"),
            },
        ],
        Page::Apps => vec![
            SettingCard {
                glyph: "📦",
                title: "Installed apps".to_string(),
                subtitle: "Uninstall or repair desktop & Store apps".to_string(),
                toggle: None,
                action: CardAction::OpenUri("ms-settings:appsfeatures"),
            },
            SettingCard {
                glyph: "⚙",
                title: "Default apps".to_string(),
                subtitle: "Choose defaults for browsers, images, and file types".to_string(),
                toggle: None,
                action: CardAction::OpenUri("ms-settings:defaultapps"),
            },
            SettingCard {
                glyph: "🚀",
                title: "Startup apps".to_string(),
                subtitle: "Manage startup programs in Ferrum Task Manager".to_string(),
                toggle: None,
                action: CardAction::LaunchTool("winrust-taskmgr.exe"),
            },
        ],
        Page::Time => {
            let mut now: SYSTEMTIME = std::mem::zeroed();
            GetLocalTime(&mut now);
            let date_str = format!(
                "{:04}-{:02}-{:02}  {:02}:{:02}",
                now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute
            );
            vec![
                SettingCard {
                    glyph: "🕒",
                    title: "Date & time".to_string(),
                    subtitle: format!("Current local time: {}", date_str),
                    toggle: None,
                    action: CardAction::OpenUri("ms-settings:dateandtime"),
                },
                SettingCard {
                    glyph: "🌍",
                    title: "Language & region".to_string(),
                    subtitle: "Display language, keyboard layouts, regional formats".to_string(),
                    toggle: None,
                    action: CardAction::OpenUri("ms-settings:regionlanguage"),
                },
            ]
        }
        Page::Security => vec![
            SettingCard {
                glyph: "🔄",
                title: "Windows Update".to_string(),
                subtitle: "Check for OS & driver updates".to_string(),
                toggle: None,
                action: CardAction::OpenUri("ms-settings:windowsupdate"),
            },
            SettingCard {
                glyph: "🔒",
                title: "Windows Security".to_string(),
                subtitle: "Virus & threat protection, firewall, device security".to_string(),
                toggle: None,
                action: CardAction::OpenUri("windowsdefender:"),
            },
            SettingCard {
                glyph: "🛡",
                title: "Privacy & permissions".to_string(),
                subtitle: "Camera, microphone, location, background apps".to_string(),
                toggle: None,
                action: CardAction::OpenUri("ms-settings:privacy"),
            },
            SettingCard {
                glyph: "🧰",
                title: "Recovery".to_string(),
                subtitle: "Reset, advanced startup, go back".to_string(),
                toggle: None,
                action: CardAction::OpenUri("ms-settings:recovery"),
            },
        ],
        Page::About => vec![
            SettingCard {
                glyph: "💻",
                title: "Device name".to_string(),
                subtitle: info.pc_name.clone(),
                toggle: None,
                action: CardAction::None,
            },
            SettingCard {
                glyph: "⚙",
                title: "Processor".to_string(),
                subtitle: info.cpu.clone(),
                toggle: None,
                action: CardAction::None,
            },
            SettingCard {
                glyph: "🧠",
                title: "Installed RAM".to_string(),
                subtitle: format!(
                    "{:.1} GB total  ·  {:.1} GB available",
                    info.ram_total_gb, info.ram_avail_gb
                ),
                toggle: None,
                action: CardAction::None,
            },
            SettingCard {
                glyph: "🪟",
                title: "Operating System".to_string(),
                subtitle: info.os_name.clone(),
                toggle: None,
                action: CardAction::OpenUri("ms-settings:about"),
            },
            SettingCard {
                glyph: "🦀",
                title: "Ferrum Shell Suite".to_string(),
                subtitle: "Native Win32 Rust shell · Taskbar, Explorer, Taskmgr, Cleaner, Settings"
                    .to_string(),
                toggle: None,
                action: CardAction::None,
            },
        ],
    }
}

struct AppState {
    pal: Palette,
    page: Page,
    info: SysInfo,
    cards: Vec<SettingCard>,
    hover: i32,
    search: String,
    search_focus: bool,
    status_note: String,
}

thread_local! {
    static STATE: RefCell<AppState> = RefCell::new(AppState {
        pal: palette_for(true, rgb(0, 120, 212)),
        page: Page::System,
        info: SysInfo {
            user: "User".into(),
            pc_name: "PC".into(),
            cpu: "".into(),
            os_name: "Windows 11".into(),
            ram_total_gb: 0.0,
            ram_avail_gb: 0.0,
            disk_free_gb: 0.0,
            disk_total_gb: 0.0,
        },
        cards: Vec::new(),
        hover: HIT_NONE,
        search: String::new(),
        search_focus: false,
        status_note: String::new(),
    });
}

unsafe fn refresh_state(hwnd: HWND) {
    let dark = is_dark_theme();
    let accent = system_accent_color();
    let flag: i32 = if dark { 1 } else { 0 };
    let _ = DwmSetWindowAttribute(
        hwnd,
        20,
        &flag as *const i32 as *const core::ffi::c_void,
        std::mem::size_of::<i32>() as u32,
    );
    let info = gather_sys_info();
    let page = STATE.with(|s| s.borrow().page);
    let cards = build_cards(page, &info);
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.pal = palette_for(dark, accent);
        s.info = info;
        s.cards = cards;
    });
}

fn side_rect(i: usize) -> RECT {
    let top = 122 + i as i32 * 38;
    RECT {
        left: 12,
        top,
        right: SIDEBAR_W - 12,
        bottom: top + 34,
    }
}

fn search_rect() -> RECT {
    RECT {
        left: 14,
        top: 74,
        right: SIDEBAR_W - 14,
        bottom: 108,
    }
}

fn swatch_rect(idx: usize) -> RECT {
    let l = SIDEBAR_W + 32 + idx as i32 * 40;
    let t = 78 + 4 * (CARD_H + CARD_GAP) + 38;
    RECT {
        left: l,
        top: t,
        right: l + 30,
        bottom: t + 30,
    }
}

fn card_rect(w: i32, idx: usize) -> RECT {
    let top = 78 + idx as i32 * (CARD_H + CARD_GAP);
    RECT {
        left: SIDEBAR_W + 28,
        top,
        right: w - 28,
        bottom: top + CARD_H,
    }
}

fn pt_in(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn visible_cards(s: &AppState) -> Vec<(usize, SettingCard)> {
    let q = s.search.trim().to_lowercase();
    s.cards
        .iter()
        .cloned()
        .enumerate()
        .filter(|(_, c)| {
            q.is_empty()
                || c.title.to_lowercase().contains(&q)
                || c.subtitle.to_lowercase().contains(&q)
        })
        .collect()
}

fn hit_test(w: i32, x: i32, y: i32) -> i32 {
    if pt_in(&search_rect(), x, y) {
        return HIT_SEARCH;
    }
    if x < SIDEBAR_W {
        for i in 0..PAGES.len() {
            if pt_in(&side_rect(i), x, y) {
                return HIT_SIDE_BASE - i as i32;
            }
        }
        return HIT_NONE;
    }
    let (page, vis_count, search_empty) = STATE.with(|s| {
        let s = s.borrow();
        (s.page, visible_cards(&s).len(), s.search.trim().is_empty())
    });
    for i in 0..vis_count {
        if pt_in(&card_rect(w, i), x, y) {
            return HIT_CARD_BASE - i as i32;
        }
    }
    if page == Page::Personalization && search_empty {
        for i in 0..ACCENT_SWATCHES.len() {
            if pt_in(&swatch_rect(i), x, y) {
                return HIT_SWATCH_BASE - i as i32;
            }
        }
    }
    HIT_NONE
}

unsafe fn round_fill(dc: HDC, r: &RECT, rad: i32, fill: u32, border: Option<u32>) {
    let br = CreateSolidBrush(fill);
    let pen = match border {
        Some(bc) => CreatePen(PS_SOLID, 1, bc),
        None => GetStockObject(NULL_PEN) as HPEN,
    };
    let ob = SelectObject(dc, br as HGDIOBJ);
    let op = SelectObject(dc, pen as HGDIOBJ);
    RoundRect(dc, r.left, r.top, r.right, r.bottom, rad * 2, rad * 2);
    SelectObject(dc, op);
    SelectObject(dc, ob);
    DeleteObject(br as HGDIOBJ);
    if border.is_some() {
        DeleteObject(pen as HGDIOBJ);
    }
}

unsafe fn draw_text(dc: HDC, text: &str, r: &RECT, font: HFONT, color: u32, flags: u32) {
    let mut rc = *r;
    let buf = wide(text);
    let of = SelectObject(dc, font as HGDIOBJ);
    let oc = SetTextColor(dc, color);
    SetBkMode(dc, TRANSPARENT as i32);
    DrawTextW(dc, buf.as_ptr(), buf.len() as i32 - 1, &mut rc, flags | DT_NOPREFIX);
    SelectObject(dc, of);
    SetTextColor(dc, oc);
}

unsafe fn make_font(px: i32, weight: i32, face: &str) -> HFONT {
    CreateFontW(
        -px,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        CLEARTYPE_QUALITY as u32,
        DEFAULT_PITCH as u32,
        wide(face).as_ptr(),
    )
}

unsafe fn draw_toggle(dc: HDC, right_x: i32, cy: i32, on: bool, pal: Palette) {
    let tw = 42;
    let th = 22;
    let tr = RECT {
        left: right_x - tw,
        top: cy - th / 2,
        right: right_x,
        bottom: cy + th / 2,
    };
    round_fill(
        dc,
        &tr,
        11,
        if on { pal.accent } else { pal.toggle_off },
        None,
    );
    let kr = 7;
    let kx = if on { tr.right - 11 } else { tr.left + 11 };
    let kr_rect = RECT {
        left: kx - kr,
        top: cy - kr,
        right: kx + kr,
        bottom: cy + kr,
    };
    round_fill(dc, &kr_rect, kr, pal.knob, None);
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() {
        return;
    }
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w <= 0 || h <= 0 {
        EndPaint(hwnd, &ps);
        return;
    }

    let mem = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, w, h);
    let old_bmp = SelectObject(mem, bmp as HGDIOBJ);

    let f_title = make_font(26, 600, "Segoe UI Semibold");
    let f_semi = make_font(14, 600, "Segoe UI Semibold");
    let f_ui = make_font(13, 400, "Segoe UI");
    let f_sm = make_font(12, 400, "Segoe UI");
    let f_icon = make_font(16, 400, "Segoe UI Emoji");

    STATE.with(|s| {
        let s = s.borrow();
        let pal = s.pal;

        let bgr = CreateSolidBrush(pal.bg);
        FillRect(mem, &rc, bgr);
        DeleteObject(bgr as HGDIOBJ);

        let sbr = CreateSolidBrush(pal.sidebar);
        FillRect(
            mem,
            &RECT {
                left: 0,
                top: 0,
                right: SIDEBAR_W,
                bottom: h,
            },
            sbr,
        );
        DeleteObject(sbr as HGDIOBJ);

        // User avatar + name
        let initial = s
            .info
            .user
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "U".to_string());
        let av = RECT {
            left: 16,
            top: 16,
            right: 58,
            bottom: 58,
        };
        round_fill(mem, &av, 21, pal.accent, None);
        draw_text(
            mem,
            &initial,
            &av,
            f_title,
            rgb(255, 255, 255),
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
        draw_text(
            mem,
            &s.info.user,
            &RECT {
                left: 70,
                top: 18,
                right: SIDEBAR_W - 12,
                bottom: 38,
            },
            f_semi,
            pal.text,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT,
        );
        draw_text(
            mem,
            &s.info.pc_name,
            &RECT {
                left: 70,
                top: 37,
                right: SIDEBAR_W - 12,
                bottom: 55,
            },
            f_sm,
            pal.dim,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
        );

        // Search box
        let sr = search_rect();
        round_fill(
            mem,
            &sr,
            6,
            pal.card,
            Some(if s.search_focus { pal.accent } else { pal.border }),
        );
        let stxt_owned;
        let stxt = if s.search_focus {
            stxt_owned = format!("{}|", s.search);
            &stxt_owned
        } else if s.search.is_empty() {
            "Find a setting"
        } else {
            &s.search
        };
        draw_text(
            mem,
            stxt,
            &RECT {
                left: sr.left + 12,
                top: sr.top,
                right: sr.right - 12,
                bottom: sr.bottom,
            },
            f_ui,
            if s.search.is_empty() && !s.search_focus {
                pal.dim
            } else {
                pal.text
            },
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
        );

        // Sidebar pages
        for (i, (p, label, _)) in PAGES.iter().enumerate() {
            let r = side_rect(i);
            let act = s.page == *p;
            let hov = s.hover == HIT_SIDE_BASE - i as i32;
            if act {
                round_fill(mem, &r, 6, pal.card_hov, None);
                round_fill(
                    mem,
                    &RECT {
                        left: r.left + 2,
                        top: r.top + 8,
                        right: r.left + 5,
                        bottom: r.bottom - 8,
                    },
                    2,
                    pal.accent,
                    None,
                );
            } else if hov {
                round_fill(mem, &r, 6, pal.card, None);
            }
            draw_text(
                mem,
                label,
                &RECT {
                    left: r.left + 14,
                    top: r.top,
                    right: r.right - 10,
                    bottom: r.bottom,
                },
                if act { f_semi } else { f_ui },
                pal.text,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
            );
        }

        // Page title
        let page_title = PAGES
            .iter()
            .find(|(p, _, _)| *p == s.page)
            .map(|(_, l, _)| *l)
            .unwrap_or("Settings");
        draw_text(
            mem,
            page_title,
            &RECT {
                left: SIDEBAR_W + 28,
                top: 22,
                right: w - 28,
                bottom: 62,
            },
            f_title,
            pal.text,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT,
        );

        // Setting cards
        let vis = visible_cards(&s);
        for (vi, (_, card)) in vis.iter().enumerate() {
            let cr = card_rect(w, vi);
            if cr.bottom > h - 32 {
                break;
            }
            let hov = s.hover == HIT_CARD_BASE - vi as i32;
            round_fill(
                mem,
                &cr,
                8,
                if hov { pal.card_hov } else { pal.card },
                Some(pal.border),
            );
            draw_text(
                mem,
                card.glyph,
                &RECT {
                    left: cr.left + 14,
                    top: cr.top,
                    right: cr.left + 44,
                    bottom: cr.bottom,
                },
                f_icon,
                pal.text,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
            let right_pad = if card.toggle.is_some() { 70 } else { 40 };
            draw_text(
                mem,
                &card.title,
                &RECT {
                    left: cr.left + 50,
                    top: cr.top + 10,
                    right: cr.right - right_pad,
                    bottom: cr.top + 32,
                },
                f_semi,
                pal.text,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
            );
            draw_text(
                mem,
                &card.subtitle,
                &RECT {
                    left: cr.left + 50,
                    top: cr.top + 32,
                    right: cr.right - right_pad,
                    bottom: cr.bottom - 8,
                },
                f_sm,
                pal.dim,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
            );
            if let Some(on) = card.toggle {
                draw_toggle(mem, cr.right - 18, (cr.top + cr.bottom) / 2, on, pal);
            } else if !matches!(card.action, CardAction::None) {
                draw_text(
                    mem,
                    "›",
                    &RECT {
                        left: cr.right - 34,
                        top: cr.top,
                        right: cr.right - 12,
                        bottom: cr.bottom,
                    },
                    f_semi,
                    pal.dim,
                    DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                );
            }
        }

        // Accent color swatches on Personalization page
        if s.page == Page::Personalization && s.search.trim().is_empty() {
            let lbl_y = 78 + 4 * (CARD_H + CARD_GAP) + 12;
            draw_text(
                mem,
                "Accent color",
                &RECT {
                    left: SIDEBAR_W + 32,
                    top: lbl_y,
                    right: w - 28,
                    bottom: lbl_y + 22,
                },
                f_semi,
                pal.text,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT,
            );
            for (i, &(_, r, g, b)) in ACCENT_SWATCHES.iter().enumerate() {
                let sw = swatch_rect(i);
                let col = rgb(r, g, b);
                let is_cur = col == pal.accent;
                let is_hov = s.hover == HIT_SWATCH_BASE - i as i32;
                round_fill(
                    mem,
                    &sw,
                    8,
                    col,
                    if is_cur || is_hov {
                        Some(pal.text)
                    } else {
                        Some(pal.border)
                    },
                );
            }
        }

        // Status note footer
        if !s.status_note.is_empty() {
            draw_text(
                mem,
                &s.status_note,
                &RECT {
                    left: SIDEBAR_W + 28,
                    top: h - 28,
                    right: w - 28,
                    bottom: h - 6,
                },
                f_sm,
                pal.accent,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT,
            );
        }
    });

    BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
    for f in [f_title, f_semi, f_ui, f_sm, f_icon] {
        DeleteObject(f as HGDIOBJ);
    }
    SelectObject(mem, old_bmp);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem);
    EndPaint(hwnd, &ps);
}

unsafe fn open_uri(uri: &str) {
    let _ = ShellExecuteW(
        null_mut(),
        wide("open").as_ptr(),
        wide(uri).as_ptr(),
        null_mut(),
        null_mut(),
        SW_SHOWNORMAL,
    );
}

unsafe fn launch_tool(exe_name: &str) {
    let path = std::env::var("LOCALAPPDATA")
        .map(|p| PathBuf::from(p).join("Programs").join("winrust-taskbar").join(exe_name))
        .unwrap_or_else(|_| PathBuf::from(exe_name));
    let _ = ShellExecuteW(
        null_mut(),
        wide("open").as_ptr(),
        wide(&path.to_string_lossy()).as_ptr(),
        null_mut(),
        null_mut(),
        SW_SHOWNORMAL,
    );
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            if let Some(arg) = std::env::args().nth(1) {
                let page = match arg.to_ascii_lowercase().as_str() {
                    "personalization" | "theme" | "colors" => Page::Personalization,
                    "ferrum" | "taskbar" => Page::Ferrum,
                    "network" | "wifi" | "ethernet" => Page::Network,
                    "apps" | "startup" => Page::Apps,
                    "time" | "date" => Page::Time,
                    "security" | "update" | "privacy" => Page::Security,
                    "about" => Page::About,
                    _ => Page::System,
                };
                STATE.with(|s| s.borrow_mut().page = page);
            }
            refresh_state(hwnd);
            0
        }
        WM_SETTINGCHANGE => {
            refresh_state(hwnd);
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let h = hit_test(rc.right, x, y);
            let changed = STATE.with(|s| {
                let mut s = s.borrow_mut();
                if s.hover != h {
                    s.hover = h;
                    true
                } else {
                    false
                }
            });
            if changed {
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            let mut tme: TRACKMOUSEEVENT = std::mem::zeroed();
            tme.cbSize = std::mem::size_of::<TRACKMOUSEEVENT>() as u32;
            tme.dwFlags = TME_LEAVE;
            tme.hwndTrack = hwnd;
            TrackMouseEvent(&mut tme);
            0
        }
        WM_MOUSELEAVE => {
            STATE.with(|s| s.borrow_mut().hover = HIT_NONE);
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let h = hit_test(rc.right, x, y);
            if h == HIT_SEARCH {
                STATE.with(|s| s.borrow_mut().search_focus = true);
            } else {
                STATE.with(|s| s.borrow_mut().search_focus = false);
                if h <= HIT_SIDE_BASE && h > HIT_SIDE_BASE - 32 {
                    let idx = (HIT_SIDE_BASE - h) as usize;
                    if let Some(&(p, _, _)) = PAGES.get(idx) {
                        STATE.with(|s| {
                            let mut s = s.borrow_mut();
                            s.page = p;
                            s.search.clear();
                            s.status_note.clear();
                        });
                        refresh_state(hwnd);
                    }
                } else if h <= HIT_SWATCH_BASE && h > HIT_SWATCH_BASE - 16 {
                    let idx = (HIT_SWATCH_BASE - h) as usize;
                    if let Some(&(name, r, g, b)) = ACCENT_SWATCHES.get(idx) {
                        let abgr = (r as u32) | ((g as u32) << 8) | ((b as u32) << 16) | 0xFF00_0000;
                        reg_write_dword(HKEY_CURRENT_USER, DWM_KEY, "AccentColor", abgr);
                        broadcast_theme_change();
                        STATE.with(|s| s.borrow_mut().status_note = format!("Accent set to {}", name));
                        refresh_state(hwnd);
                    }
                } else if h <= HIT_CARD_BASE && h > HIT_CARD_BASE - 64 {
                    let vi = (HIT_CARD_BASE - h) as usize;
                    let action = STATE.with(|s| {
                        let s = s.borrow();
                        visible_cards(&s).get(vi).map(|(_, c)| c.action.clone())
                    });
                    if let Some(act) = action {
                        match act {
                            CardAction::ToggleDark => {
                                let next = if is_dark_theme() { 1 } else { 0 };
                                reg_write_dword(HKEY_CURRENT_USER, PERSONALIZE_KEY, "AppsUseLightTheme", next);
                                reg_write_dword(HKEY_CURRENT_USER, PERSONALIZE_KEY, "SystemUsesLightTheme", next);
                                broadcast_theme_change();
                                STATE.with(|s| {
                                    s.borrow_mut().status_note = if next == 0 {
                                        "Dark mode enabled".into()
                                    } else {
                                        "Light mode enabled".into()
                                    };
                                });
                                refresh_state(hwnd);
                            }
                            CardAction::ToggleShowExt => {
                                let next = if show_ext_enabled() { 1 } else { 0 };
                                reg_write_dword(HKEY_CURRENT_USER, EXPLORER_ADV_KEY, "HideFileExt", next);
                                STATE.with(|s| {
                                    s.borrow_mut().status_note = if next == 0 {
                                        "File extensions shown".into()
                                    } else {
                                        "File extensions hidden".into()
                                    };
                                });
                                refresh_state(hwnd);
                            }
                            CardAction::ToggleShowHidden => {
                                let next = if show_hidden_enabled() { 2 } else { 1 };
                                reg_write_dword(HKEY_CURRENT_USER, EXPLORER_ADV_KEY, "Hidden", next);
                                STATE.with(|s| {
                                    s.borrow_mut().status_note = if next == 1 {
                                        "Hidden files shown".into()
                                    } else {
                                        "Hidden files hidden".into()
                                    };
                                });
                                refresh_state(hwnd);
                            }
                            CardAction::ToggleAutostart => {
                                let next = !autostart_enabled();
                                set_autostart(next);
                                STATE.with(|s| {
                                    s.borrow_mut().status_note = if next {
                                        "Ferrum autostart enabled".into()
                                    } else {
                                        "Ferrum autostart disabled".into()
                                    };
                                });
                                refresh_state(hwnd);
                            }
                            CardAction::OpenUri(u) => open_uri(u),
                            CardAction::LaunchTool(exe) => launch_tool(exe),
                            CardAction::GoPage(p) => {
                                STATE.with(|s| s.borrow_mut().page = p);
                                refresh_state(hwnd);
                            }
                            CardAction::None => {}
                        }
                    }
                }
            }
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_KEYDOWN => {
            if wparam as u16 == VK_ESCAPE {
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.search.clear();
                    s.search_focus = false;
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            0
        }
        WM_CHAR => {
            let focused = STATE.with(|s| s.borrow().search_focus);
            if !focused {
                return 0;
            }
            let ch = wparam as u32;
            if ch == 8 {
                STATE.with(|s| {
                    s.borrow_mut().search.pop();
                });
            } else if ch >= 32 && ch != 127 {
                if let Some(c) = char::from_u32(ch) {
                    STATE.with(|s| s.borrow_mut().search.push(c));
                }
            }
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn main() {
    unsafe {
        let hinst = GetModuleHandleW(null_mut());
        let cls = wide("WinRustSettings");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null_mut(),
            lpszClassName: cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            0,
            cls.as_ptr(),
            wide("Ferrum Settings").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            980,
            660,
            null_mut(),
            null_mut(),
            hinst,
            null_mut(),
        );
        if hwnd.is_null() {
            return;
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
