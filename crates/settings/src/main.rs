#![windows_subsystem = "windows"]
#![allow(non_snake_case)]

//! winrust-settings: Windows 11 style native Win32 Settings app ("Ferrum Settings").
//! Real working OS & Ferrum Suite controls:
//! - Live Dark/Light theme, Transparency effects, Accent color swatches
//! - Live Ferrum Taskbar controls (autohide, alignment, widgets, task view, autostart)
//!   synced immediately to the running `winrust-taskbar.exe` via `settings.txt` + IPC
//! - Real Explorer toggles (file extensions, hidden files, desktop icons)
//! - Real Notifications (ToastEnabled), Volume Mute, Manual Proxy, 24h clock,
//!   Clock seconds, Clipboard history, Advertising ID toggles
//! - Live device info (PC name, CPU, RAM, OS build, Storage) with one-click Copy
//! - Live search filter & smooth vertical scrolling

#[path = "../../rim.rs"]
mod rim;

use std::cell::RefCell;
use std::path::PathBuf;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyW, RegDeleteValueW, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD, REG_SZ,
};
use windows_sys::Win32::System::SystemInformation::{
    GetLocalTime, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    keybd_event, ReleaseCapture, SetCapture, SwapMouseButton, TrackMouseEvent, KEYEVENTF_KEYUP,
    TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE, VK_VOLUME_DOWN, VK_VOLUME_MUTE, VK_VOLUME_UP,
};
use windows_sys::Win32::UI::Shell::{
    ExtractIconExW, SHChangeNotify, ShellExecuteW, SHCNE_ASSOCCHANGED, SHCNF_IDLIST,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_RELOAD_SETTINGS: u32 = 0x8072;
const CF_UNICODETEXT: u32 = 13;
const TITLE_H: i32 = 48;
const WIN_CLOSE_HOVER: u32 = rgb(196, 43, 28);
const SIDEBAR_W: i32 = 240;
const CARD_H: i32 = 58;
const CARD_GAP: i32 = 5;
const STUDIO_PANEL_H: i32 = 456;

const HIT_NONE: i32 = -1;
const HIT_SEARCH: i32 = -2;
const HIT_WIN_MIN: i32 = -10;
const HIT_WIN_MAX: i32 = -11;
const HIT_WIN_CLOSE: i32 = -12;
const HIT_SIDE_BASE: i32 = -100;
const HIT_SWATCH_BASE: i32 = -3000;
const HIT_CARD_BASE: i32 = -200;
const HIT_STUDIO_PRESET_BASE: i32 = -4000; // -4000..-4003
const HIT_STUDIO_BLUR: i32 = -4010;
const HIT_STUDIO_OPACITY: i32 = -4011;
const HIT_STUDIO_RIM_GLOW: i32 = -4012;
const HIT_STUDIO_GRAIN: i32 = -4013;
const HIT_STUDIO_LAYOUT_FLOAT: i32 = -4014;
const HIT_STUDIO_LAYOUT_FULL: i32 = -4015;

const PERSONALIZE_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";
const DWM_KEY: &str = "Software\\Microsoft\\Windows\\DWM";
const EXPLORER_ADV_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced";
const NOTIF_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\PushNotifications";
const PROXY_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings";
const INTL_KEY: &str = "Control Panel\\International";
const CLIP_KEY: &str = "Software\\Microsoft\\Clipboard";
const ADV_ID_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\AdvertisingInfo";
const CONSENT_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore";
const ACCESS_KEY: &str = "Control Panel\\Accessibility";
const GAMEBAR_KEY: &str = "Software\\Microsoft\\GameBar";
const GAMEDVR_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\GameDVR";
const DESKTOP_KEY: &str = "Control Panel\\Desktop";
const SERIALIZE_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Serialize";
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

const fn rgb(r: u8, g: u8, b: u8) -> u32 {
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

unsafe fn reg_write_string(root: HKEY, sub: &str, name: &str, val: &str) {
    let mut hk = null_mut();
    if RegCreateKeyW(root, wide(sub).as_ptr(), &mut hk) == 0 {
        let w = wide(val);
        let _ = RegSetValueExW(
            hk,
            wide(name).as_ptr(),
            0,
            REG_SZ,
            w.as_ptr() as *const u8,
            (w.len() * 2) as u32,
        );
        RegCloseKey(hk);
    }
}

unsafe fn broadcast_setting_change(section: &str) {
    let sec = section.to_string();
    std::thread::spawn(move || {
        let param = wide(&sec);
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
    });
}

// ---------------------------------------------------------------------------
// Live Ferrum Taskbar settings (`%APPDATA%\winrust-taskbar\settings.txt`)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct FerrumSettings {
    dnd: bool,
    autohide: bool,
    align: String, // "center" | "left" | "right"
    search: String, // "icon" | "box" | "hide"
    taskview: bool,
    widgets: bool,
    dock: bool,
    island: bool,
    rim: String, // "rust" | "ice" | "gold" | "emerald"
}

fn ferrum_settings_path() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(base).join("winrust-taskbar").join("settings.txt")
}

fn load_ferrum_settings() -> FerrumSettings {
    let mut s = FerrumSettings {
        dnd: false,
        autohide: false,
        align: "center".to_string(),
        search: "icon".to_string(),
        taskview: true,
        widgets: true,
        dock: true,
        island: true,
        rim: "rust".to_string(),
    };
    if let Ok(text) = std::fs::read_to_string(ferrum_settings_path()) {
        for line in text.lines() {
            let line = line.trim();
            if let Some(v) = line.strip_prefix("dnd=") {
                s.dnd = v.trim() == "1";
            } else if let Some(v) = line.strip_prefix("autohide=") {
                s.autohide = v.trim() == "1";
            } else if let Some(v) = line.strip_prefix("align=") {
                s.align = v.trim().to_ascii_lowercase();
            } else if let Some(v) = line.strip_prefix("search=") {
                s.search = v.trim().to_ascii_lowercase();
            } else if let Some(v) = line.strip_prefix("taskview=") {
                s.taskview = v.trim() != "0";
            } else if let Some(v) = line.strip_prefix("widgets=") {
                s.widgets = v.trim() != "0";
            } else if let Some(v) = line.strip_prefix("dock=") {
                s.dock = v.trim() != "0";
            } else if let Some(v) = line.strip_prefix("island=") {
                s.island = v.trim() != "0";
            } else if let Some(v) = line.strip_prefix("rim=") {
                s.rim = v.trim().to_ascii_lowercase();
            }
        }
    }
    s
}

fn tray_tools_path() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(base).join("winrust-taskbar").join("tray_tools.txt")
}

fn tray_tools_enabled() -> Vec<String> {
    if let Ok(text) = std::fs::read_to_string(tray_tools_path()) {
        let mut out: Vec<String> = Vec::new();
        for raw in text.trim().split(',') {
            let id = raw.trim().to_ascii_lowercase();
            if ["snip", "files", "tasks", "cleaner", "settings"].contains(&id.as_str())
                && !out.contains(&id)
            {
                out.push(id);
            }
        }
        if !out.is_empty() {
            return out;
        }
    }
    vec!["snip", "files", "tasks", "cleaner", "settings"]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

fn save_tray_tools(list: &[String]) {
    let path = tray_tools_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&path, list.join(","));
}

unsafe fn save_ferrum_settings(s: &FerrumSettings) {
    let path = ferrum_settings_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let body = format!(
        "dnd={}\nautohide={}\nalign={}\nsearch={}\ntaskview={}\nwidgets={}\ndock={}\nisland={}\nrim={}\n",
        if s.dnd { 1 } else { 0 },
        if s.autohide { 1 } else { 0 },
        s.align,
        s.search,
        if s.taskview { 1 } else { 0 },
        if s.widgets { 1 } else { 0 },
        if s.dock { 1 } else { 0 },
        if s.island { 1 } else { 0 },
        s.rim,
    );
    let _ = std::fs::write(&path, body);
    // Notify the running taskbar to reload immediately.
    let mut ctrl = FindWindowW(wide("TaskbarRustController").as_ptr(), wide("Controller").as_ptr());
    if ctrl.is_null() {
        ctrl = FindWindowExW(
            (-3isize) as HWND,
            null_mut(),
            wide("TaskbarRustController").as_ptr(),
            wide("Controller").as_ptr(),
        );
    }
    if !ctrl.is_null() {
        PostMessageW(ctrl, WM_RELOAD_SETTINGS, 0, 0);
    }
}

unsafe fn is_dark_theme() -> bool {
    reg_read_dword(HKEY_CURRENT_USER, PERSONALIZE_KEY, "AppsUseLightTheme")
        .map(|v| v == 0)
        .unwrap_or(true)
}

unsafe fn transparency_enabled() -> bool {
    reg_read_dword(HKEY_CURRENT_USER, PERSONALIZE_KEY, "EnableTransparency")
        .map(|v| v != 0)
        .unwrap_or(true)
}

unsafe fn notifications_enabled() -> bool {
    reg_read_dword(HKEY_CURRENT_USER, NOTIF_KEY, "ToastEnabled")
        .map(|v| v != 0)
        .unwrap_or(true)
}

unsafe fn desktop_icons_shown() -> bool {
    reg_read_dword(HKEY_CURRENT_USER, EXPLORER_ADV_KEY, "HideIcons")
        .map(|v| v == 0)
        .unwrap_or(true)
}

unsafe fn proxy_enabled() -> bool {
    reg_read_dword(HKEY_CURRENT_USER, PROXY_KEY, "ProxyEnable")
        .map(|v| v != 0)
        .unwrap_or(false)
}

unsafe fn clock_24h_enabled() -> bool {
    reg_read_string(HKEY_CURRENT_USER, INTL_KEY, "sShortTime")
        .map(|s| s.contains("HH"))
        .unwrap_or(false)
}

unsafe fn clock_seconds_enabled() -> bool {
    reg_read_dword(HKEY_CURRENT_USER, EXPLORER_ADV_KEY, "ShowSecondsInSystemClock")
        .map(|v| v != 0)
        .unwrap_or(false)
}

unsafe fn clipboard_history_enabled() -> bool {
    reg_read_dword(HKEY_CURRENT_USER, CLIP_KEY, "EnableClipboardHistory")
        .map(|v| v != 0)
        .unwrap_or(false)
}

unsafe fn advertising_id_enabled() -> bool {
    reg_read_dword(HKEY_CURRENT_USER, ADV_ID_KEY, "Enabled")
        .map(|v| v != 0)
        .unwrap_or(false)
}

unsafe fn consent_allowed(cap: &str) -> bool {
    let sub = format!("{}\\{}", CONSENT_KEY, cap);
    reg_read_string(HKEY_CURRENT_USER, &sub, "Value")
        .map(|v| !v.eq_ignore_ascii_case("Deny"))
        .unwrap_or(true)
}

unsafe fn set_consent(cap: &str, allow: bool) {
    let sub = format!("{}\\{}", CONSENT_KEY, cap);
    reg_write_string(HKEY_CURRENT_USER, &sub, "Value", if allow { "Allow" } else { "Deny" });
}

unsafe fn mouse_speed() -> u32 {
    let mut speed: u32 = 10;
    SystemParametersInfoW(
        SPI_GETMOUSESPEED,
        0,
        &mut speed as *mut u32 as *mut core::ffi::c_void,
        0,
    );
    speed.clamp(1, 20)
}

unsafe fn set_mouse_speed(speed: u32) {
    let v = speed.clamp(1, 20) as usize;
    SystemParametersInfoW(
        SPI_SETMOUSESPEED,
        0,
        v as *mut core::ffi::c_void,
        SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
    );
}

unsafe fn mouse_buttons_swapped() -> bool {
    GetSystemMetrics(SM_SWAPBUTTON) != 0
}

unsafe fn always_show_scrollbars() -> bool {
    reg_read_dword(HKEY_CURRENT_USER, ACCESS_KEY, "DynamicScrollbars")
        .map(|v| v == 0)
        .unwrap_or(false)
}

unsafe fn game_mode_enabled() -> bool {
    reg_read_dword(HKEY_CURRENT_USER, GAMEBAR_KEY, "AutoGameModeEnabled")
        .map(|v| v != 0)
        .unwrap_or(true)
}

unsafe fn game_bar_enabled() -> bool {
    reg_read_dword(HKEY_CURRENT_USER, GAMEDVR_KEY, "AppCaptureEnabled")
        .map(|v| v != 0)
        .unwrap_or(true)
}

unsafe fn fast_menu_enabled() -> bool {
    reg_read_string(HKEY_CURRENT_USER, DESKTOP_KEY, "MenuShowDelay")
        .and_then(|s| s.parse::<u32>().ok())
        .map(|ms| ms <= 20)
        .unwrap_or(false)
}

unsafe fn zero_startup_delay_enabled() -> bool {
    reg_read_dword(HKEY_CURRENT_USER, SERIALIZE_KEY, "StartupDelayInMSec")
        .map(|v| v == 0)
        .unwrap_or(false)
}

unsafe fn window_animations_enabled() -> bool {
    let mut on: i32 = 1;
    SystemParametersInfoW(
        SPI_GETCLIENTAREAANIMATION,
        0,
        &mut on as *mut i32 as *mut core::ffi::c_void,
        0,
    );
    on != 0
}

unsafe fn set_window_animations(on: bool) {
    let v: usize = if on { 1 } else { 0 };
    SystemParametersInfoW(
        SPI_SETCLIENTAREAANIMATION,
        0,
        v as *mut core::ffi::c_void,
        SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
    );
}

unsafe fn list_system_wallpapers() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let root = PathBuf::from("C:\\Windows\\Web\\Wallpaper");
    fn walk(dir: &std::path::Path, acc: &mut Vec<PathBuf>) {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_dir() {
                    walk(&p, acc);
                } else if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                    if ext.eq_ignore_ascii_case("jpg")
                        || ext.eq_ignore_ascii_case("jpeg")
                        || ext.eq_ignore_ascii_case("png")
                    {
                        acc.push(p);
                    }
                }
            }
        }
    }
    walk(&root, &mut out);
    out.sort();
    out
}

unsafe fn cycle_next_wallpaper() -> String {
    let list = list_system_wallpapers();
    if list.is_empty() {
        return "No built-in wallpapers found".to_string();
    }
    let cur = current_wallpaper_name();
    let cur_idx = list
        .iter()
        .position(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().eq_ignore_ascii_case(&cur))
                .unwrap_or(false)
        })
        .unwrap_or(list.len() - 1);
    let next = &list[(cur_idx + 1) % list.len()];
    let wpath = wide(&next.to_string_lossy());
    SystemParametersInfoW(
        SPI_SETDESKWALLPAPER,
        0,
        wpath.as_ptr() as *mut core::ffi::c_void,
        SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
    );
    let name = next
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "Wallpaper".to_string());
    format!("Wallpaper set to {}", name)
}

unsafe fn current_wallpaper_name() -> String {
    let mut buf = [0u16; 260];
    if SystemParametersInfoW(
        SPI_GETDESKWALLPAPER,
        buf.len() as u32,
        buf.as_mut_ptr() as *mut core::ffi::c_void,
        0,
    ) != 0
    {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let s = String::from_utf16_lossy(&buf[..len]);
        std::path::Path::new(&s)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or(s)
    } else {
        "Default wallpaper".to_string()
    }
}

const DISPLAY_HERO_H: i32 = 166;
const DISPLAY_HERO_GAP: i32 = 14;

extern "system" {
    fn SetDeviceGammaRamp(hdc: HDC, lpramp: *mut std::ffi::c_void) -> i32;
}

static NIGHT_LIGHT_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

unsafe fn apply_night_light(on: bool) -> bool {
    let hdc = GetDC(null_mut());
    if hdc.is_null() {
        return false;
    }
    let mut ramp = [[0u16; 256]; 3];
    for i in 0..256 {
        let base = (i * 257) as f32;
        if on {
            ramp[0][i] = base.min(65535.0) as u16;
            ramp[1][i] = (base * 0.84).min(65535.0) as u16;
            ramp[2][i] = (base * 0.62).min(65535.0) as u16;
        } else {
            ramp[0][i] = base as u16;
            ramp[1][i] = base as u16;
            ramp[2][i] = base as u16;
        }
    }
    let ok = SetDeviceGammaRamp(hdc, ramp.as_mut_ptr() as *mut _) != 0;
    ReleaseDC(null_mut(), hdc);
    ok
}

unsafe fn primary_gpu_name() -> String {
    let mut dd: DISPLAY_DEVICEW = std::mem::zeroed();
    dd.cb = std::mem::size_of::<DISPLAY_DEVICEW>() as u32;
    if EnumDisplayDevicesW(null_mut(), 0, &mut dd, 0) != 0 {
        let len = dd
            .DeviceString
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(dd.DeviceString.len());
        let s = String::from_utf16_lossy(&dd.DeviceString[..len]).trim().to_string();
        if !s.is_empty() {
            return s;
        }
    }
    "Default Display Adapter".to_string()
}

unsafe fn display_bits_per_pel() -> u32 {
    let mut dm: DEVMODEW = std::mem::zeroed();
    dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    if EnumDisplaySettingsW(null_mut(), ENUM_CURRENT_SETTINGS, &mut dm) != 0 && dm.dmBitsPerPel > 0 {
        dm.dmBitsPerPel
    } else {
        32
    }
}

unsafe fn apply_scale_pct(pct: u32) -> String {
    let dpi = ((pct as f32 / 100.0) * 96.0).round() as u32;
    reg_write_dword(HKEY_CURRENT_USER, DESKTOP_KEY, "Win8DpiScaling", 1);
    reg_write_dword(HKEY_CURRENT_USER, DESKTOP_KEY, "LogPixels", dpi);
    broadcast_setting_change("Desktop");
    format!("Scale set to {}% (sign out to apply fully)", pct)
}

unsafe fn current_scale_pct() -> u32 {
    let hdc = GetDC(null_mut());
    if hdc.is_null() {
        return 100;
    }
    let dpi = GetDeviceCaps(hdc, LOGPIXELSX as i32);
    ReleaseDC(null_mut(), hdc);
    ((dpi as f32 / 96.0) * 100.0).round().max(100.0) as u32
}

unsafe fn current_orientation() -> u32 {
    let mut dm: DEVMODEW = std::mem::zeroed();
    dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    if EnumDisplaySettingsW(null_mut(), ENUM_CURRENT_SETTINGS, &mut dm) != 0 {
        dm.Anonymous1.Anonymous2.dmDisplayOrientation
    } else {
        0
    }
}

fn orientation_label(o: u32) -> &'static str {
    match o {
        1 => "Portrait",
        2 => "Landscape (flipped)",
        3 => "Portrait (flipped)",
        _ => "Landscape",
    }
}

unsafe fn apply_orientation(new_o: u32) -> String {
    let mut cur: DEVMODEW = std::mem::zeroed();
    cur.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    if EnumDisplaySettingsW(null_mut(), ENUM_CURRENT_SETTINGS, &mut cur) == 0 {
        return "Unable to query display orientation".to_string();
    }
    let old_o = cur.Anonymous1.Anonymous2.dmDisplayOrientation;
    if old_o == new_o {
        return format!("Orientation is already {}", orientation_label(new_o));
    }
    if (old_o % 2) != (new_o % 2) {
        std::mem::swap(&mut cur.dmPelsWidth, &mut cur.dmPelsHeight);
    }
    cur.Anonymous1.Anonymous2.dmDisplayOrientation = new_o;
    cur.dmFields = DM_DISPLAYORIENTATION | DM_PELSWIDTH | DM_PELSHEIGHT;
    let rc = ChangeDisplaySettingsW(&cur, CDS_UPDATEREGISTRY);
    if rc == DISP_CHANGE_SUCCESSFUL {
        format!("Orientation set to {}", orientation_label(new_o))
    } else {
        format!("Could not change orientation (code {})", rc)
    }
}

#[derive(Clone, Copy)]
struct MonBox {
    rc: RECT,
    primary: bool,
}

unsafe extern "system" fn collect_mon_cb(
    hmon: HMONITOR,
    _hdc: HDC,
    _lprc: *mut RECT,
    lparam: LPARAM,
) -> i32 {
    let out = &mut *(lparam as *mut Vec<MonBox>);
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(hmon, &mut mi) != 0 {
        out.push(MonBox {
            rc: mi.rcMonitor,
            primary: (mi.dwFlags & 1) != 0,
        });
    }
    1
}

unsafe fn list_monitors() -> Vec<MonBox> {
    let mut mons: Vec<MonBox> = Vec::new();
    EnumDisplayMonitors(
        null_mut(),
        null_mut(),
        Some(collect_mon_cb),
        &mut mons as *mut Vec<MonBox> as LPARAM,
    );
    if mons.is_empty() {
        mons.push(MonBox {
            rc: RECT {
                left: 0,
                top: 0,
                right: GetSystemMetrics(SM_CXSCREEN).max(1920),
                bottom: GetSystemMetrics(SM_CYSCREEN).max(1080),
            },
            primary: true,
        });
    }
    mons
}

unsafe fn list_resolutions() -> (Vec<(u32, u32)>, (u32, u32)) {
    let mut cur: DEVMODEW = std::mem::zeroed();
    cur.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    if EnumDisplaySettingsW(null_mut(), ENUM_CURRENT_SETTINGS, &mut cur) == 0 {
        return (Vec::new(), (1920, 1080));
    }
    let mut modes: Vec<(u32, u32)> = Vec::new();
    let mut i = 0u32;
    loop {
        let mut dm: DEVMODEW = std::mem::zeroed();
        dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        if EnumDisplaySettingsW(null_mut(), i, &mut dm) == 0 {
            break;
        }
        i += 1;
        if dm.dmBitsPerPel == cur.dmBitsPerPel && dm.dmPelsWidth >= 800 && dm.dmPelsHeight >= 600 {
            let pair = (dm.dmPelsWidth, dm.dmPelsHeight);
            if !modes.contains(&pair) {
                modes.push(pair);
            }
        }
    }
    // Windows 11 lists highest resolution first
    modes.sort_by(|a, b| (b.0 * b.1, b.0).cmp(&(a.0 * a.1, a.0)));
    (modes, (cur.dmPelsWidth, cur.dmPelsHeight))
}

unsafe fn apply_resolution(nw: u32, nh: u32) -> String {
    let mut cur: DEVMODEW = std::mem::zeroed();
    cur.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    if EnumDisplaySettingsW(null_mut(), ENUM_CURRENT_SETTINGS, &mut cur) == 0 {
        return "Unable to query display modes".to_string();
    }
    cur.dmPelsWidth = nw;
    cur.dmPelsHeight = nh;
    cur.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT;
    let rc = ChangeDisplaySettingsW(&cur, CDS_UPDATEREGISTRY);
    if rc == DISP_CHANGE_SUCCESSFUL {
        format!("Resolution set to {} × {} px", nw, nh)
    } else {
        format!("Could not switch to {} × {} (code {})", nw, nh, rc)
    }
}

unsafe fn current_refresh_hz() -> u32 {
    let mut dm: DEVMODEW = std::mem::zeroed();
    dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    if EnumDisplaySettingsW(null_mut(), ENUM_CURRENT_SETTINGS, &mut dm) != 0 {
        dm.dmDisplayFrequency
    } else {
        60
    }
}

unsafe fn list_refresh_rates() -> (Vec<u32>, u32) {
    let mut cur: DEVMODEW = std::mem::zeroed();
    cur.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    if EnumDisplaySettingsW(null_mut(), ENUM_CURRENT_SETTINGS, &mut cur) == 0 {
        return (Vec::new(), 60);
    }
    let mut freqs: Vec<u32> = Vec::new();
    let mut i = 0u32;
    loop {
        let mut dm: DEVMODEW = std::mem::zeroed();
        dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        if EnumDisplaySettingsW(null_mut(), i, &mut dm) == 0 {
            break;
        }
        i += 1;
        if dm.dmPelsWidth == cur.dmPelsWidth
            && dm.dmPelsHeight == cur.dmPelsHeight
            && dm.dmBitsPerPel == cur.dmBitsPerPel
            && !freqs.contains(&dm.dmDisplayFrequency)
        {
            freqs.push(dm.dmDisplayFrequency);
        }
    }
    // Highest refresh rate first
    freqs.sort_by(|a, b| b.cmp(a));
    (freqs, cur.dmDisplayFrequency)
}

unsafe fn apply_refresh_rate(hz: u32) -> String {
    let mut cur: DEVMODEW = std::mem::zeroed();
    cur.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    if EnumDisplaySettingsW(null_mut(), ENUM_CURRENT_SETTINGS, &mut cur) == 0 {
        return "Unable to query display modes".to_string();
    }
    cur.dmDisplayFrequency = hz;
    cur.dmFields = DM_DISPLAYFREQUENCY;
    let rc = ChangeDisplaySettingsW(&cur, CDS_UPDATEREGISTRY);
    if rc == DISP_CHANGE_SUCCESSFUL {
        format!("Refresh rate set to {} Hz", hz)
    } else {
        format!("Could not switch to {} Hz (code {})", hz, rc)
    }
}

const DD_ROW_H: i32 = 34;
const DD_PAD: i32 = 6;
const DD_MAX_H: i32 = 340;

struct DropdownState {
    items: Vec<(String, bool)>,
    hover: i32,
    scroll: i32,
    result: Option<usize>,
    done: bool,
    pal: Palette,
}

thread_local! {
    static DD_STATE: RefCell<Option<DropdownState>> = RefCell::new(None);
}

unsafe fn dd_paint(hwnd: HWND) {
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
    let f_ui = make_font(13, 400, "Segoe UI Variable Text");
    let f_semi = make_font(13, 600, "Segoe UI Variable Text");
    let f_ic = make_font(12, 400, "Segoe Fluent Icons");

    DD_STATE.with(|st| {
        if let Some(ref d) = *st.borrow() {
            let pal = d.pal;
            let bg_br = CreateSolidBrush(pal.card);
            FillRect(mem, &rc, bg_br);
            DeleteObject(bg_br as HGDIOBJ);

            for (i, (label, active)) in d.items.iter().enumerate() {
                let top = DD_PAD + i as i32 * DD_ROW_H - d.scroll;
                let row = RECT {
                    left: DD_PAD,
                    top,
                    right: w - DD_PAD,
                    bottom: top + DD_ROW_H - 2,
                };
                if row.bottom < 0 || row.top > h {
                    continue;
                }
                let is_hov = d.hover == i as i32;
                if *active || is_hov {
                    round_fill(mem, &row, 6, pal.card_hov, None);
                }
                if *active {
                    round_fill(
                        mem,
                        &RECT {
                            left: row.left + 2,
                            top: row.top + 8,
                            right: row.left + 5,
                            bottom: row.bottom - 8,
                        },
                        2,
                        pal.accent,
                        None,
                    );
                }
                draw_text(
                    mem,
                    label,
                    &RECT {
                        left: row.left + 14,
                        top: row.top,
                        right: row.right - 28,
                        bottom: row.bottom,
                    },
                    if *active { f_semi } else { f_ui },
                    if *active || is_hov { pal.text } else { pal.dim },
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
                );
                if *active {
                    draw_text(
                        mem,
                        "\u{E73E}",
                        &RECT {
                            left: row.right - 26,
                            top: row.top,
                            right: row.right - 6,
                            bottom: row.bottom,
                        },
                        f_ic,
                        pal.accent,
                        DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                    );
                }
            }
        }
    });

    DeleteObject(f_ui as HGDIOBJ);
    DeleteObject(f_semi as HGDIOBJ);
    DeleteObject(f_ic as HGDIOBJ);
    BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old_bmp);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem);
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn dd_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            dd_paint(hwnd);
            0
        }
        WM_MOUSEMOVE => {
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let changed = DD_STATE.with(|st| {
                if let Some(ref mut d) = *st.borrow_mut() {
                    let idx = (y - DD_PAD + d.scroll) / DD_ROW_H;
                    let nh = if idx >= 0 && (idx as usize) < d.items.len() {
                        idx
                    } else {
                        -1
                    };
                    if nh != d.hover {
                        d.hover = nh;
                        return true;
                    }
                }
                false
            });
            if changed {
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let view_h = rc.bottom - rc.top;
            DD_STATE.with(|st| {
                if let Some(ref mut d) = *st.borrow_mut() {
                    let total_h = d.items.len() as i32 * DD_ROW_H + DD_PAD * 2;
                    let max_sc = (total_h - view_h).max(0);
                    d.scroll = (d.scroll - (delta / 120) * DD_ROW_H).clamp(0, max_sc);
                }
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_LBUTTONDOWN => {
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            DD_STATE.with(|st| {
                if let Some(ref mut d) = *st.borrow_mut() {
                    let idx = (y - DD_PAD + d.scroll) / DD_ROW_H;
                    if idx >= 0 && (idx as usize) < d.items.len() {
                        d.result = Some(idx as usize);
                    }
                    d.done = true;
                }
            });
            0
        }
        WM_KEYDOWN => {
            let vk = wparam as u16;
            if vk == VK_ESCAPE {
                DD_STATE.with(|st| {
                    if let Some(ref mut d) = *st.borrow_mut() {
                        d.done = true;
                    }
                });
            } else if vk == 0x0D {
                // VK_RETURN
                DD_STATE.with(|st| {
                    if let Some(ref mut d) = *st.borrow_mut() {
                        if d.hover >= 0 && (d.hover as usize) < d.items.len() {
                            d.result = Some(d.hover as usize);
                        }
                        d.done = true;
                    }
                });
            } else if vk == 0x26 || vk == 0x28 {
                // VK_UP / VK_DOWN
                let mut rc: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut rc);
                let view_h = rc.bottom - rc.top;
                DD_STATE.with(|st| {
                    if let Some(ref mut d) = *st.borrow_mut() {
                        let n = d.items.len() as i32;
                        if n > 0 {
                            let cur = if d.hover < 0 { 0 } else { d.hover };
                            let next = if vk == 0x28 { (cur + 1).min(n - 1) } else { (cur - 1).max(0) };
                            d.hover = next;
                            let top = DD_PAD + next * DD_ROW_H;
                            if top - d.scroll < DD_PAD {
                                d.scroll = (top - DD_PAD).max(0);
                            } else if top + DD_ROW_H - d.scroll > view_h - DD_PAD {
                                d.scroll = top + DD_ROW_H + DD_PAD - view_h;
                            }
                        }
                    }
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            0
        }
        WM_ACTIVATE => {
            if (wparam & 0xFFFF) == 0 {
                DD_STATE.with(|st| {
                    if let Some(ref mut d) = *st.borrow_mut() {
                        d.done = true;
                    }
                });
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn show_dropdown(hwnd: HWND, anchor_client: RECT, items: &[(String, bool)]) -> Option<usize> {
    if items.is_empty() {
        return None;
    }
    let pal = STATE.with(|s| s.borrow().pal);
    let active_idx = items.iter().position(|(_, a)| *a).map(|i| i as i32).unwrap_or(0);
    DD_STATE.with(|st| {
        *st.borrow_mut() = Some(DropdownState {
            items: items.to_vec(),
            hover: active_idx,
            scroll: 0,
            result: None,
            done: false,
            pal,
        });
    });

    static REGISTERED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let hinst = GetModuleHandleW(null_mut());
    let cls = wide("FerrumSettingsDropdown");
    if !REGISTERED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | CS_DROPSHADOW,
            lpfnWndProc: Some(dd_wnd_proc),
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
    }

    let max_chars = items.iter().map(|(l, _)| l.len()).max().unwrap_or(10) as i32;
    let w = (max_chars * 8 + 72).clamp(220, 340);
    let full_h = items.len() as i32 * DD_ROW_H + DD_PAD * 2;
    let h = full_h.min(DD_MAX_H);

    let mut pt = POINT {
        x: anchor_client.right - 12,
        y: anchor_client.bottom + 2,
    };
    ClientToScreen(hwnd, &mut pt);
    let scr_h = GetSystemMetrics(SM_CYSCREEN);
    let scr_w = GetSystemMetrics(SM_CXSCREEN);
    let px = (pt.x - w).clamp(8, (scr_w - w - 8).max(8));
    let py = if pt.y + h > scr_h - 48 {
        let mut top_pt = POINT {
            x: anchor_client.right - 12,
            y: anchor_client.top - 2,
        };
        ClientToScreen(hwnd, &mut top_pt);
        (top_pt.y - h).max(8)
    } else {
        pt.y
    };

    let dd = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        cls.as_ptr(),
        wide("").as_ptr(),
        WS_POPUP | WS_VISIBLE,
        px,
        py,
        w,
        h,
        hwnd,
        null_mut(),
        hinst,
        null_mut(),
    );
    if dd.is_null() {
        return None;
    }

    // DWM rounded corners + subtle border color (Windows 11 native!)
    let round_pref: u32 = 2; // DWMWCP_ROUND
    let _ = DwmSetWindowAttribute(
        dd,
        33, // DWMWA_WINDOW_CORNER_PREFERENCE
        &round_pref as *const u32 as *const _,
        std::mem::size_of::<u32>() as u32,
    );
    let border_col = pal.border;
    let _ = DwmSetWindowAttribute(
        dd,
        34, // DWMWA_BORDER_COLOR
        &border_col as *const u32 as *const _,
        std::mem::size_of::<u32>() as u32,
    );

    SetForegroundWindow(dd);
    windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(dd);

    let mut msg: MSG = std::mem::zeroed();
    loop {
        let done = DD_STATE.with(|st| st.borrow().as_ref().map(|d| d.done).unwrap_or(true));
        if done {
            break;
        }
        if GetMessageW(&mut msg, null_mut(), 0, 0) <= 0 {
            break;
        }
        // Dismiss immediately on any click outside the popup BEFORE dispatching
        // it, so clicking another app row never orphans this dropdown window.
        if (msg.message == WM_LBUTTONDOWN || msg.message == WM_RBUTTONDOWN) && msg.hwnd != dd {
            break;
        }
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }

    DestroyWindow(dd);
    SetForegroundWindow(hwnd);
    DD_STATE.with(|st| st.borrow_mut().take().and_then(|d| d.result))
}

unsafe fn power_status_label() -> String {
    let mut sps: SYSTEM_POWER_STATUS = std::mem::zeroed();
    if GetSystemPowerStatus(&mut sps) != 0 {
        if sps.BatteryFlag == 128 {
            "Plugged in (Desktop / AC power)".to_string()
        } else {
            let ac = if sps.ACLineStatus == 1 { "Charging" } else { "On battery" };
            if sps.BatteryLifePercent <= 100 {
                format!("{}  ·  {}%", ac, sps.BatteryLifePercent)
            } else {
                ac.to_string()
            }
        }
    } else {
        "Power & sleep options".to_string()
    }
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
        // Lumina 11 Glass Studio Settings palette
        Palette {
            bg: rgb(18, 22, 32),        // #121620 glass_base
            sidebar: rgb(14, 18, 27),   // #0E121B inset rail
            card: rgb(24, 30, 44),      // #181E2C glass_elevated
            card_hov: rgb(32, 40, 58),
            border: rgb(46, 56, 78),    // crisp specular hairline
            text: rgb(248, 250, 252),   // #F8FAFC
            dim: rgb(173, 183, 198),
            accent: rgb(96, 165, 250),  // #60A5FA sky-blue accent
            toggle_off: rgb(56, 68, 92),
            knob: rgb(248, 250, 252),
        }
    } else {
        Palette {
            bg: rgb(245, 249, 255),
            sidebar: rgb(235, 242, 250),
            card: rgb(252, 254, 255),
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

unsafe fn copy_text_to_clipboard(text: &str) {
    let w = wide(text);
    if OpenClipboard(null_mut()) == 0 {
        return;
    }
    EmptyClipboard();
    let hmem = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2);
    if !hmem.is_null() {
        let dst = GlobalLock(hmem) as *mut u16;
        if !dst.is_null() {
            std::ptr::copy_nonoverlapping(w.as_ptr(), dst, w.len());
            GlobalUnlock(hmem);
            SetClipboardData(CF_UNICODETEXT, hmem as _);
        }
    }
    CloseClipboard();
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Home,
    System,
    Display,
    Bluetooth,
    Network,
    Personalization,
    Apps,
    Time,
    Gaming,
    Accessibility,
    Security,
    Ferrum,
    About,
}

const PAGES: [(Page, &str, &str); 12] = [
    (Page::Personalization, "Appearance", "Configure Lumina 11's refractive glass shell, blur, and taskbar layout"),
    (Page::Ferrum, "Taskbar & Dock", "Tri-Glass Floating taskbar, autostart, and shell tools"),
    (Page::Home, "Widgets & Workspace", "Recommended settings & device summary"),
    (Page::System, "System & Hardware", "Sound, notifications, power, storage"),
    (Page::Bluetooth, "Bluetooth & devices", "Mouse, Bluetooth, touchpad, printers"),
    (Page::Network, "Network & internet", "Proxy, Wi-Fi, Ethernet, VPN"),
    (Page::Apps, "Apps", "Startup apps, installed, defaults"),
    (Page::Time, "Time & language", "24h clock, seconds, region"),
    (Page::Gaming, "Gaming", "Game Mode, Xbox Game Bar, Graphics"),
    (Page::Accessibility, "Accessibility", "Scrollbars, Magnifier, Narrator, OSK"),
    (Page::Security, "Privacy & security", "Clipboard, ads, update, Defender"),
    (Page::About, "About & Version", "Lumina 11 · Rust Engine specs & copy"),
];

#[derive(Clone)]
enum CardAction {
    ToggleDark,
    ToggleTransparency,
    ToggleNotifications,
    ToggleDesktopIcons,
    ToggleShowExt,
    ToggleShowHidden,
    ToggleAutostart,
    ToggleTaskbarAutohide,
    ToggleTaskbarAlignLeft,
    ToggleTaskbarWidgets,
    ToggleTaskbarTaskView,
    ToggleDockMode,
    ToggleIslandMode,
    CycleRimPreset,
    ToggleTrayTool(&'static str),
    CycleTrayToolOrder,
    ToggleProxy,
    ToggleClock24h,
    ToggleClockSeconds,
    ToggleClipboardHistory,
    ToggleAdvertisingId,
    ToggleWindowAnimations,
    ToggleConsent(&'static str, &'static str),
    ToggleSwapMouse,
    StepMouseSpeed(i32),
    ToggleAlwaysScrollbars,
    ToggleGameMode,
    ToggleGameBar,
    CycleWallpaper,
    CyclePowerPlan,
    CycleScreenTimeout,
    PickScale,
    CycleResolution,
    CycleOrientation,
    CycleRefreshRate,
    ToggleNightLight,
    CheckUpdates,
    ToggleFastMenus,
    ToggleZeroStartupDelay,
    MuteVolume,
    VolumeDown,
    VolumeUp,
    LockPc,
    FlushDns,
    CopySpecs,
    UninstallApp(String, String),
    RunCmd(&'static str, &'static str),
    OpenUri(&'static str),
    LaunchTool(&'static str),
    GoPage(Page),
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
    let disp = reg_read_string(
        HKEY_LOCAL_MACHINE,
        "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion",
        "DisplayVersion",
    )
    .unwrap_or_default();
    let bld = reg_read_string(
        HKEY_LOCAL_MACHINE,
        "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion",
        "CurrentBuild",
    )
    .unwrap_or_default();
    let prod = if bld.parse::<u32>().unwrap_or(0) >= 22000 {
        prod.replace("Windows 10", "Windows 11")
    } else {
        prod
    };
    let os_name = format!(
        "{}{}{}",
        prod,
        if disp.is_empty() { "" } else { " " },
        if disp.is_empty() {
            bld.clone()
        } else if bld.is_empty() {
            disp
        } else {
            format!("{} (Build {})", disp, bld)
        }
    );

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

unsafe fn load_installed_apps() -> Vec<(String, String, String)> {
    let mut apps: Vec<(String, String, String)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let roots = [
        (HKEY_LOCAL_MACHINE, "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall"),
        (HKEY_LOCAL_MACHINE, "SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall"),
        (HKEY_CURRENT_USER, "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall"),
    ];
    for (root, base) in roots {
        let mut hk = null_mut();
        if RegOpenKeyExW(root, wide(base).as_ptr(), 0, KEY_READ, &mut hk) != 0 {
            continue;
        }
        let mut idx = 0u32;
        loop {
            let mut name_buf = [0u16; 256];
            let mut name_len = name_buf.len() as u32;
            let rc = RegEnumKeyExW(
                hk,
                idx,
                name_buf.as_mut_ptr(),
                &mut name_len,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            );
            idx += 1;
            if rc != 0 {
                break;
            }
            let subkey = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            let full = format!("{}\\{}", base, subkey);
            if reg_read_dword(root, &full, "SystemComponent").unwrap_or(0) == 1 {
                continue;
            }
            let Some(display) = reg_read_string(root, &full, "DisplayName") else {
                continue;
            };
            let display = display.trim().to_string();
            if display.is_empty() {
                continue;
            }
            let Some(uninst) = reg_read_string(root, &full, "UninstallString") else {
                continue;
            };
            let uninst = uninst.trim().to_string();
            if uninst.is_empty() || !seen.insert(display.to_lowercase()) {
                continue;
            }
            let pub_name = reg_read_string(root, &full, "Publisher").unwrap_or_default();
            let ver = reg_read_string(root, &full, "DisplayVersion").unwrap_or_default();
            let meta = match (pub_name.is_empty(), ver.is_empty()) {
                (false, false) => format!("{}  ·  {}", pub_name, ver),
                (false, true) => pub_name,
                (true, false) => format!("Version {}", ver),
                (true, true) => "Installed app  ·  Click to uninstall".to_string(),
            };
            apps.push((display, meta, uninst));
        }
        RegCloseKey(hk);
    }
    apps.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    apps
}

fn last_update_label() -> String {
    static CACHE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    CACHE
        .get_or_init(|| {
            let out = std::process::Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-WindowStyle",
                    "Hidden",
                    "-Command",
                    "$h=Get-HotFix|Sort-Object InstalledOn -Descending|Select-Object -First 1; if($h){$h.HotFixID + ' (' + $h.InstalledOn.ToString('yyyy-MM-dd') + ')'}",
                ])
                .output();
            if let Ok(o) = out {
                let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
                if !s.is_empty() {
                    return format!("Last installed: {}", s);
                }
            }
            "Check for OS & driver updates".to_string()
        })
        .clone()
}

unsafe fn build_cards(page: Page, info: &SysInfo) -> Vec<SettingCard> {
    let dark = is_dark_theme();
    let transp = transparency_enabled();
    let notif = notifications_enabled();
    let desk_ic = desktop_icons_shown();
    let show_ext = show_ext_enabled();
    let show_hid = show_hidden_enabled();
    let autostart = autostart_enabled();
    let proxy = proxy_enabled();
    let c24 = clock_24h_enabled();
    let csec = clock_seconds_enabled();
    let clip_h = clipboard_history_enabled();
    let adv_id = advertising_id_enabled();
    let fs = load_ferrum_settings();
    let tray_tools = tray_tools_enabled();

    match page {
        Page::Home => vec![
            SettingCard { glyph: "\u{E7F8}", title: info.pc_name.clone(), subtitle: format!("{}  ·  {:.0} GB", info.os_name, info.ram_total_gb), toggle: None, action: CardAction::GoPage(Page::About) },
            SettingCard { glyph: "\u{EDA2}", title: "Storage (C:)".to_string(), subtitle: format!("{:.1} GB free of {:.1} GB", info.disk_free_gb, info.disk_total_gb), toggle: None, action: CardAction::LaunchTool("winrust-cleaner.exe") },
            SettingCard { glyph: "\u{E708}", title: "Dark mode".to_string(), subtitle: "App & shell theme".to_string(), toggle: Some(dark), action: CardAction::ToggleDark },
            SettingCard { glyph: "\u{E737}", title: "Ferrum Suite".to_string(), subtitle: "Taskbar, Explorer & tools".to_string(), toggle: None, action: CardAction::GoPage(Page::Ferrum) },
            SettingCard { glyph: "\u{E7F4}", title: "Display".to_string(), subtitle: format!("{} × {} px  ·  {} Hz", GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN), current_refresh_hz()), toggle: None, action: CardAction::GoPage(Page::Display) },
            SettingCard { glyph: "\u{E71D}", title: "Installed apps".to_string(), subtitle: "Search & uninstall programs".to_string(), toggle: None, action: CardAction::GoPage(Page::Apps) },
            SettingCard { glyph: "\u{EA18}", title: "Privacy & security".to_string(), subtitle: "Permissions, Defender & backup".to_string(), toggle: None, action: CardAction::GoPage(Page::Security) },
            SettingCard { glyph: "\u{E895}", title: "Windows Update".to_string(), subtitle: last_update_label(), toggle: None, action: CardAction::CheckUpdates },
        ],
        Page::Bluetooth => {
            let speed = mouse_speed();
            vec![
                SettingCard { glyph: "\u{E962}", title: "Swap primary mouse button".to_string(), subtitle: "Switch left & right mouse buttons for left-handed use".to_string(), toggle: Some(mouse_buttons_swapped()), action: CardAction::ToggleSwapMouse },
                SettingCard { glyph: "\u{E7C2}", title: format!("Mouse pointer speed  ({} / 20)", speed), subtitle: "Click to increase pointer speed by +2 immediately".to_string(), toggle: None, action: CardAction::StepMouseSpeed(2) },
                SettingCard { glyph: "\u{E7C2}", title: "Decrease mouse pointer speed".to_string(), subtitle: format!("Current speed: {} / 20  ·  Click to lower by −2", speed), toggle: None, action: CardAction::StepMouseSpeed(-2) },
                SettingCard { glyph: "\u{E702}", title: "Bluetooth & other devices".to_string(), subtitle: "Pair headphones, keyboards, controllers & phones".to_string(), toggle: None, action: CardAction::OpenUri("ms-settings:bluetooth") },
                SettingCard { glyph: "\u{EFA5}", title: "Touchpad".to_string(), subtitle: "Gestures, taps, sensitivity & scrolling".to_string(), toggle: None, action: CardAction::OpenUri("ms-settings:devices-touchpad") },
                SettingCard { glyph: "\u{E749}", title: "Printers & scanners".to_string(), subtitle: "Add, manage & troubleshoot printers".to_string(), toggle: None, action: CardAction::OpenUri("ms-settings:printers") },
                SettingCard { glyph: "\u{E88E}", title: "AutoPlay & USB".to_string(), subtitle: "Choose defaults for removable drives & media".to_string(), toggle: None, action: CardAction::OpenUri("ms-settings:autoplay") },
            ]
        }
        Page::Gaming => vec![
            SettingCard { glyph: "\u{E7FC}", title: "Game Mode".to_string(), subtitle: "Optimize PC for play by pausing background tasks".to_string(), toggle: Some(game_mode_enabled()), action: CardAction::ToggleGameMode },
            SettingCard { glyph: "\u{E7FC}", title: "Xbox Game Bar".to_string(), subtitle: "Allow game capture & overlay (Win + G)".to_string(), toggle: Some(game_bar_enabled()), action: CardAction::ToggleGameBar },
            SettingCard { glyph: "\u{E7F4}", title: "Graphics settings".to_string(), subtitle: format!("GPU: {}  ·  Open DirectX Diagnostics", primary_gpu_name()), toggle: None, action: CardAction::RunCmd("dxdiag.exe", "") },
            SettingCard { glyph: "\u{E714}", title: "Captures".to_string(), subtitle: "Recorded clips, screenshots & audio quality".to_string(), toggle: None, action: CardAction::OpenUri("ms-settings:gaming-gamedvr") },
        ],
        Page::Accessibility => vec![
            SettingCard { glyph: "\u{E8A5}", title: "Always show scrollbars".to_string(), subtitle: "Keep scrollbars visible instead of auto-hiding".to_string(), toggle: Some(always_show_scrollbars()), action: CardAction::ToggleAlwaysScrollbars },
            SettingCard { glyph: "\u{E71E}", title: "Magnifier".to_string(), subtitle: "Launch Windows screen magnifier tool".to_string(), toggle: None, action: CardAction::RunCmd("magnify.exe", "") },
            SettingCard { glyph: "\u{E720}", title: "Narrator".to_string(), subtitle: "Launch Windows built-in screen reader".to_string(), toggle: None, action: CardAction::RunCmd("narrator.exe", "") },
            SettingCard { glyph: "\u{E765}", title: "On-Screen Keyboard".to_string(), subtitle: "Open visual keyboard on screen (osk.exe)".to_string(), toggle: None, action: CardAction::RunCmd("osk.exe", "") },
            SettingCard { glyph: "\u{E793}", title: "Contrast themes".to_string(), subtitle: "Color visibility & high-contrast themes".to_string(), toggle: None, action: CardAction::OpenUri("ms-settings:easeofaccess-highcontrast") },
            SettingCard { glyph: "\u{E8D2}", title: "Text size & visual effects".to_string(), subtitle: "Scale text larger across Windows apps".to_string(), toggle: None, action: CardAction::OpenUri("ms-settings:easeofaccess-display") },
            SettingCard { glyph: "\u{E7F0}", title: "Captions".to_string(), subtitle: "Live captions style & language settings".to_string(), toggle: None, action: CardAction::OpenUri("ms-settings:easeofaccess-closedcaptioning") },
        ],
        Page::Display => {
            let gpu = primary_gpu_name();
            let bpp = display_bits_per_pel();
            let nl = NIGHT_LIGHT_ON.load(std::sync::atomic::Ordering::Relaxed);
            vec![
                SettingCard { glyph: "\u{E8D2}", title: "Scale".to_string(), subtitle: "Change the size of text, apps, and other items".to_string(), toggle: None, action: CardAction::PickScale },
                SettingCard { glyph: "\u{E740}", title: "Display resolution".to_string(), subtitle: "Adjust the resolution to fit your connected display".to_string(), toggle: None, action: CardAction::CycleResolution },
                SettingCard { glyph: "\u{E7AD}", title: "Display orientation".to_string(), subtitle: "Select the orientation of your display".to_string(), toggle: None, action: CardAction::CycleOrientation },
                SettingCard { glyph: "\u{E72C}", title: "Refresh rate".to_string(), subtitle: "A higher rate gives smoother motion".to_string(), toggle: None, action: CardAction::CycleRefreshRate },
                SettingCard { glyph: "\u{E708}", title: "Night light".to_string(), subtitle: "Use warmer colors to help block blue light".to_string(), toggle: Some(nl), action: CardAction::ToggleNightLight },
                SettingCard { glyph: "\u{E7FC}", title: "Graphics".to_string(), subtitle: format!("{}  ·  Open DirectX Diagnostics (dxdiag)", gpu), toggle: None, action: CardAction::RunCmd("dxdiag.exe", "") },
                SettingCard { glyph: "\u{E7F4}", title: "Advanced display".to_string(), subtitle: format!("{}  ·  {}-bit SDR  ·  {} Hz  ·  Open Device Manager", gpu, bpp, current_refresh_hz()), toggle: None, action: CardAction::RunCmd("mmc.exe", "devmgmt.msc") },
            ]
        },
        Page::System => vec![
            SettingCard { glyph: "\u{E7F4}", title: "Display".to_string(), subtitle: format!("{} × {} px  ·  {} Hz  ·  Monitors, scale & orientation", GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN), current_refresh_hz()), toggle: None, action: CardAction::GoPage(Page::Display) },
            SettingCard { glyph: "\u{EA8F}", title: "Notifications".to_string(), subtitle: "Allow app toast notifications across Windows".to_string(), toggle: Some(notif), action: CardAction::ToggleNotifications },
            SettingCard { glyph: "\u{E74F}", title: "Toggle system mute".to_string(), subtitle: "Presses system volume mute key immediately".to_string(), toggle: None, action: CardAction::MuteVolume },
            SettingCard { glyph: "\u{E992}", title: "Volume down".to_string(), subtitle: "Step system output volume lower".to_string(), toggle: None, action: CardAction::VolumeDown },
            SettingCard { glyph: "\u{E767}", title: "Volume up".to_string(), subtitle: "Step system output volume higher".to_string(), toggle: None, action: CardAction::VolumeUp },
            SettingCard { glyph: "\u{E945}", title: "Power & battery".to_string(), subtitle: power_status_label(), toggle: None, action: CardAction::OpenUri("ms-settings:powersleep") },
            SettingCard { glyph: "\u{EC4A}", title: "Power mode (Balanced / High perf)".to_string(), subtitle: "Switch active Windows power plan immediately via powercfg".to_string(), toggle: None, action: CardAction::CyclePowerPlan },
            SettingCard { glyph: "\u{E706}", title: "Screen timeout (10m / 30m / Never)".to_string(), subtitle: "Cycle AC display sleep timeout immediately".to_string(), toggle: None, action: CardAction::CycleScreenTimeout },
            SettingCard { glyph: "\u{E945}", title: "Instant menu response (0ms delay)".to_string(), subtitle: "Remove 400ms Windows menu delay for snappier UI".to_string(), toggle: Some(fast_menu_enabled()), action: CardAction::ToggleFastMenus },
            SettingCard { glyph: "\u{E768}", title: "Zero boot startup delay".to_string(), subtitle: "Remove Windows 10s artificial login startup throttle".to_string(), toggle: Some(zero_startup_delay_enabled()), action: CardAction::ToggleZeroStartupDelay },
            SettingCard { glyph: "\u{E72E}", title: "Lock this PC".to_string(), subtitle: "Immediately lock the current Windows session".to_string(), toggle: None, action: CardAction::LockPc },
            SettingCard { glyph: "\u{EDA2}", title: "Storage".to_string(), subtitle: format!("{:.1} GB free of {:.1} GB on C:  ·  Open Disk Cleaner", info.disk_free_gb, info.disk_total_gb), toggle: None, action: CardAction::LaunchTool("winrust-cleaner.exe") },
            SettingCard { glyph: "\u{E946}", title: "About".to_string(), subtitle: format!("{}  ·  {:.0} GB RAM", info.pc_name, info.ram_total_gb), toggle: None, action: CardAction::GoPage(Page::About) },
        ],
        Page::Personalization => vec![
            SettingCard { glyph: "\u{E708}", title: "Dark mode".to_string(), subtitle: "Switches app & shell theme immediately across Windows".to_string(), toggle: Some(dark), action: CardAction::ToggleDark },
            SettingCard { glyph: "\u{E790}", title: "Transparency effects".to_string(), subtitle: "Enable Acrylic & Mica translucency across Windows".to_string(), toggle: Some(transp), action: CardAction::ToggleTransparency },
            SettingCard { glyph: "\u{E8A9}", title: "Show desktop icons".to_string(), subtitle: "Toggle visibility of desktop icons".to_string(), toggle: Some(desk_ic), action: CardAction::ToggleDesktopIcons },
            SettingCard { glyph: "\u{E8B9}", title: "Window animations".to_string(), subtitle: "Smooth animations & transitions across Windows".to_string(), toggle: Some(window_animations_enabled()), action: CardAction::ToggleWindowAnimations },
            SettingCard { glyph: "\u{EB9F}", title: "Next desktop wallpaper".to_string(), subtitle: format!("Current: {}  ·  Click to cycle built-in wallpapers", current_wallpaper_name()), toggle: None, action: CardAction::CycleWallpaper },
            SettingCard { glyph: "\u{E737}", title: "Taskbar".to_string(), subtitle: "Open Ferrum Taskbar alignment, auto-hide & button toggles".to_string(), toggle: None, action: CardAction::GoPage(Page::Ferrum) },
        ],
        Page::Ferrum => vec![
            SettingCard { glyph: "\u{E768}", title: "Start Ferrum at sign-in".to_string(), subtitle: "Automatically launch Ferrum Taskbar on login".to_string(), toggle: Some(autostart), action: CardAction::ToggleAutostart },
            SettingCard { glyph: "\u{E737}", title: "Ferrum Triple-Island bar".to_string(), subtitle: "3 floating glass islands: Start/Search, Apps, Tray/Clock".to_string(), toggle: Some(fs.island), action: CardAction::ToggleIslandMode },
            SettingCard { glyph: "\u{E790}", title: "Edge rim preset".to_string(), subtitle: format!("Active: {} (click to cycle Forged Rust / Cool Ice / Midnight Gold / Emerald)", match fs.rim.as_str() { "ice" => "Cool Ice", "gold" => "Midnight Gold", "emerald" => "Emerald", _ => "Forged Rust" }), toggle: None, action: CardAction::CycleRimPreset },
            SettingCard { glyph: "\u{E737}", title: "macOS floating dock style".to_string(), subtitle: "Float taskbar as a centered macOS glass capsule (Off = Full Win11 bar)".to_string(), toggle: Some(fs.dock && !fs.island), action: CardAction::ToggleDockMode },
            SettingCard { glyph: "\u{E740}", title: "Taskbar auto-hide".to_string(), subtitle: "Slide Ferrum Taskbar off-screen until pointer approaches".to_string(), toggle: Some(fs.autohide), action: CardAction::ToggleTaskbarAutohide },
            SettingCard { glyph: "\u{E8E4}", title: "Left-aligned taskbar".to_string(), subtitle: "Align Start & icons to the left (Off = Centered)".to_string(), toggle: Some(fs.align == "left"), action: CardAction::ToggleTaskbarAlignLeft },
            SettingCard { glyph: "\u{F0E2}", title: "Show Widgets button".to_string(), subtitle: "Display the Widgets button on Ferrum Taskbar".to_string(), toggle: Some(fs.widgets), action: CardAction::ToggleTaskbarWidgets },
            SettingCard { glyph: "\u{E7C4}", title: "Show Task View button".to_string(), subtitle: "Display the Task View button on Ferrum Taskbar".to_string(), toggle: Some(fs.taskview), action: CardAction::ToggleTaskbarTaskView },
            SettingCard { glyph: "\u{E8A5}", title: "Show file extensions".to_string(), subtitle: "Display .rs, .exe, .png extensions in File Explorer".to_string(), toggle: Some(show_ext), action: CardAction::ToggleShowExt },
            SettingCard { glyph: "\u{E7B3}", title: "Show hidden files".to_string(), subtitle: "Reveal hidden and system files in File Explorer".to_string(), toggle: Some(show_hid), action: CardAction::ToggleShowHidden },
            SettingCard { glyph: "\u{E7BF}", title: "Ferrum Store".to_string(), subtitle: "Native winget app store: search, install, update & uninstall".to_string(), toggle: None, action: CardAction::LaunchTool("winrust-store.exe") },
            SettingCard { glyph: "\u{E8B7}", title: "Ferrum Files".to_string(), subtitle: "Launch File Explorer with drag & drop and thumbnails".to_string(), toggle: None, action: CardAction::LaunchTool("winrust-explorer.exe") },
            SettingCard { glyph: "\u{E9D2}", title: "Ferrum Task Manager".to_string(), subtitle: "Launch live CPU, RAM, GPU, network & startup monitor".to_string(), toggle: None, action: CardAction::LaunchTool("winrust-taskmgr.exe") },
            SettingCard { glyph: "\u{EA99}", title: "Ferrum Disk Cleaner".to_string(), subtitle: "Launch temp file & Recycle Bin cleaner".to_string(), toggle: None, action: CardAction::LaunchTool("winrust-cleaner.exe") },
            SettingCard { glyph: "\u{EB9F}", title: "Ferrum Photos".to_string(), subtitle: "Fast native image viewer with zoom, pan & rotate".to_string(), toggle: None, action: CardAction::LaunchTool("winrust-viewer.exe") },
            SettingCard { glyph: "\u{E70F}", title: "Ferrum Notepad".to_string(), subtitle: "Fast dark Fluent text & code editor".to_string(), toggle: None, action: CardAction::LaunchTool("winrust-notepad.exe") },
            SettingCard { glyph: "\u{E8EF}", title: "Ferrum Calculator".to_string(), subtitle: "Flat dark Fluent standard & scientific calculator".to_string(), toggle: None, action: CardAction::LaunchTool("winrust-calc.exe") },
            SettingCard { glyph: "\u{E823}", title: "Ferrum Clock".to_string(), subtitle: "Live clock, countdown timer & lap stopwatch".to_string(), toggle: None, action: CardAction::LaunchTool("winrust-clock.exe") },
            SettingCard { glyph: "\u{E8C6}", title: "Tray tool: Snip".to_string(), subtitle: "Show Snip in FERRUM TRAY Quick Tools row".to_string(), toggle: Some(tray_tools.iter().any(|t| t == "snip")), action: CardAction::ToggleTrayTool("snip") },
            SettingCard { glyph: "\u{E8B7}", title: "Tray tool: Ferrum Files".to_string(), subtitle: "Show File Explorer in FERRUM TRAY Quick Tools row".to_string(), toggle: Some(tray_tools.iter().any(|t| t == "files")), action: CardAction::ToggleTrayTool("files") },
            SettingCard { glyph: "\u{E9D9}", title: "Tray tool: Ferrum Tasks".to_string(), subtitle: "Show Task Manager in FERRUM TRAY Quick Tools row".to_string(), toggle: Some(tray_tools.iter().any(|t| t == "tasks")), action: CardAction::ToggleTrayTool("tasks") },
            SettingCard { glyph: "\u{E74D}", title: "Tray tool: Ferrum Cleaner".to_string(), subtitle: "Show Disk Cleaner in FERRUM TRAY Quick Tools row".to_string(), toggle: Some(tray_tools.iter().any(|t| t == "cleaner")), action: CardAction::ToggleTrayTool("cleaner") },
            SettingCard { glyph: "\u{E713}", title: "Tray tool: Settings".to_string(), subtitle: "Show Personalization settings in FERRUM TRAY Quick Tools row".to_string(), toggle: Some(tray_tools.iter().any(|t| t == "settings")), action: CardAction::ToggleTrayTool("settings") },
            SettingCard { glyph: "\u{E8CB}", title: "Quick Tools order".to_string(), subtitle: format!("Current: {} (click to rotate order)", tray_tools.iter().map(|t| match t.as_str() { "snip" => "Snip", "files" => "Files", "tasks" => "Tasks", "cleaner" => "Cleaner", _ => "Settings" }).collect::<Vec<_>>().join(" \u{2192} ")), toggle: None, action: CardAction::CycleTrayToolOrder },
        ],
        Page::Network => vec![
            SettingCard { glyph: "\u{E774}", title: "Manual proxy server".to_string(), subtitle: "Toggle system WinINET proxy on or off immediately".to_string(), toggle: Some(proxy), action: CardAction::ToggleProxy },
            SettingCard { glyph: "\u{E701}", title: "Wi-Fi".to_string(), subtitle: "Connect, manage known networks, hardware properties".to_string(), toggle: None, action: CardAction::OpenUri("ms-settings:network-wifi") },
            SettingCard { glyph: "\u{E839}", title: "Ethernet".to_string(), subtitle: "Wired network adapter and DNS settings".to_string(), toggle: None, action: CardAction::OpenUri("ms-settings:network-ethernet") },
            SettingCard { glyph: "\u{E705}", title: "VPN".to_string(), subtitle: "Add or manage VPN connections".to_string(), toggle: None, action: CardAction::OpenUri("ms-settings:network-vpn") },
            SettingCard { glyph: "\u{E72C}", title: "Flush DNS cache".to_string(), subtitle: "Clear cached DNS entries immediately (ipconfig /flushdns)".to_string(), toggle: None, action: CardAction::FlushDns },
            SettingCard { glyph: "\u{E968}", title: "Network adapters".to_string(), subtitle: "Open classic Network Connections (ncpa.cpl)".to_string(), toggle: None, action: CardAction::RunCmd("control.exe", "ncpa.cpl") },
        ],
        Page::Apps => {
            let apps = load_installed_apps();
            let mut out = vec![
                SettingCard { glyph: "\u{E7B5}", title: "Startup apps".to_string(), subtitle: "Manage startup programs in Ferrum Task Manager".to_string(), toggle: None, action: CardAction::LaunchTool("winrust-taskmgr.exe") },
                SettingCard { glyph: "\u{E713}", title: "Default apps".to_string(), subtitle: "Choose defaults for browsers, images, and file types".to_string(), toggle: None, action: CardAction::OpenUri("ms-settings:defaultapps") },
                SettingCard { glyph: "\u{E90F}", title: "Environment variables".to_string(), subtitle: "Edit PATH, user & system environment variables".to_string(), toggle: None, action: CardAction::RunCmd("rundll32.exe", "sysdm.cpl,EditEnvironmentVariables") },
                SettingCard { glyph: "\u{E74C}", title: format!("Installed apps  ({})", apps.len()), subtitle: "Click to open Programs and Features  ·  Or pick an app below".to_string(), toggle: None, action: CardAction::RunCmd("control.exe", "appwiz.cpl") },
            ];
            for (name, meta, uninst) in apps {
                out.push(SettingCard {
                    glyph: "\u{E71D}",
                    title: name.clone(),
                    subtitle: format!("{}  ·  Uninstall", meta),
                    toggle: None,
                    action: CardAction::UninstallApp(name, uninst),
                });
            }
            out
        }
        Page::Time => {
            let mut now: SYSTEMTIME = std::mem::zeroed();
            GetLocalTime(&mut now);
            let date_str = format!(
                "{:04}-{:02}-{:02}  {:02}:{:02}:{:02}",
                now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond
            );
            vec![
                SettingCard { glyph: "\u{E823}", title: "24-hour clock format".to_string(), subtitle: format!("Local time: {}  (Off = 12-hour AM/PM)", date_str), toggle: Some(c24), action: CardAction::ToggleClock24h },
                SettingCard { glyph: "\u{E916}", title: "Show seconds in taskbar clock".to_string(), subtitle: "Display seconds in Windows system tray clock".to_string(), toggle: Some(csec), action: CardAction::ToggleClockSeconds },
                SettingCard { glyph: "\u{E775}", title: "Language & region".to_string(), subtitle: "Display language, keyboard layouts, regional formats".to_string(), toggle: None, action: CardAction::OpenUri("ms-settings:regionlanguage") },
            ]
        }
        Page::Security => vec![
            SettingCard { glyph: "\u{E77F}", title: "Clipboard history".to_string(), subtitle: "Save multiple items in clipboard (Win + V)".to_string(), toggle: Some(clip_h), action: CardAction::ToggleClipboardHistory },
            SettingCard { glyph: "\u{E711}", title: "Personalized advertising ID".to_string(), subtitle: "Let apps use your advertising ID for targeted ads".to_string(), toggle: Some(adv_id), action: CardAction::ToggleAdvertisingId },
            SettingCard { glyph: "\u{E707}", title: "Location access".to_string(), subtitle: "Allow apps to access your device location".to_string(), toggle: Some(consent_allowed("location")), action: CardAction::ToggleConsent("location", "Location") },
            SettingCard { glyph: "\u{E722}", title: "Camera access".to_string(), subtitle: "Allow apps to access your camera".to_string(), toggle: Some(consent_allowed("webcam")), action: CardAction::ToggleConsent("webcam", "Camera") },
            SettingCard { glyph: "\u{E720}", title: "Microphone access".to_string(), subtitle: "Allow apps to access your microphone".to_string(), toggle: Some(consent_allowed("microphone")), action: CardAction::ToggleConsent("microphone", "Microphone") },
            SettingCard { glyph: "\u{E895}", title: "Windows Update".to_string(), subtitle: "Scan for OS & driver updates (UsoClient)".to_string(), toggle: None, action: CardAction::CheckUpdates },
            SettingCard { glyph: "\u{E896}", title: "Install pending updates".to_string(), subtitle: "Trigger installation of downloaded Windows updates".to_string(), toggle: None, action: CardAction::RunCmd("UsoClient.exe", "StartInstall") },
            SettingCard { glyph: "\u{E81C}", title: "Update history".to_string(), subtitle: "View installed Windows updates & hotfixes".to_string(), toggle: None, action: CardAction::RunCmd("control.exe", "appwiz.cpl,,2") },
            SettingCard { glyph: "\u{EA18}", title: "Windows Security".to_string(), subtitle: "Virus & threat protection, firewall, device security".to_string(), toggle: None, action: CardAction::OpenUri("windowsdefender:") },
            SettingCard { glyph: "\u{E90F}", title: "Recovery".to_string(), subtitle: "Reset, advanced startup, go back".to_string(), toggle: None, action: CardAction::OpenUri("ms-settings:recovery") },
        ],
        Page::About => vec![
            SettingCard { glyph: "\u{E7F8}", title: "Device name".to_string(), subtitle: format!("{}  ·  Click to copy all specs", info.pc_name), toggle: None, action: CardAction::CopySpecs },
            SettingCard { glyph: "\u{E950}", title: "Processor".to_string(), subtitle: info.cpu.clone(), toggle: None, action: CardAction::CopySpecs },
            SettingCard { glyph: "\u{E964}", title: "Installed RAM".to_string(), subtitle: format!("{:.1} GB total  ·  {:.1} GB available", info.ram_total_gb, info.ram_avail_gb), toggle: None, action: CardAction::CopySpecs },
            SettingCard { glyph: "\u{E770}", title: "Operating System".to_string(), subtitle: info.os_name.clone(), toggle: None, action: CardAction::OpenUri("ms-settings:about") },
            SettingCard { glyph: "\u{E943}", title: "Ferrum Shell Suite".to_string(), subtitle: "Native Win32 Rust · Taskbar, Explorer, Taskmgr, Cleaner, Settings".to_string(), toggle: None, action: CardAction::CopySpecs },
        ],
    }
}

struct AppState {
    pal: Palette,
    page: Page,
    info: SysInfo,
    cards: Vec<SettingCard>,
    hover: i32,
    scroll: i32,
    dragging_sb: bool,
    dragging_slider: i32, // 0 = none, 1 = blur, 2 = opacity
    search: String,
    search_focus: bool,
    status_note: String,
    // Lumina 11 Glass Studio live properties
    studio_preset: usize,   // 0=Sapphire Aurora, 1=Solar Amber, 2=Emerald Prism, 3=Arctic Pearl
    studio_blur_px: i32,    // 8..=48 (default 28)
    studio_opacity: i32,    // 20..=85 (default 48)
    studio_rim_glow: bool,  // default true
    studio_grain: bool,     // default true
    studio_floating: bool,  // true = Tri-Glass Floating, false = Full-Width
}

thread_local! {
    static STATE: RefCell<AppState> = RefCell::new(AppState {
        pal: palette_for(true, rgb(96, 165, 250)),
        page: Page::Personalization,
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
        scroll: 0,
        dragging_sb: false,
        dragging_slider: 0,
        search: String::new(),
        search_focus: false,
        status_note: String::new(),
        studio_preset: 0,
        studio_blur_px: 28,
        studio_opacity: 48,
        studio_rim_glow: true,
        studio_grain: true,
        studio_floating: true,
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
    let backdrop: i32 = 4; // DWMSBT_TABBEDWINDOW (Mica Alt)
    let _ = DwmSetWindowAttribute(
        hwnd,
        38,
        &backdrop as *const i32 as *const core::ffi::c_void,
        std::mem::size_of::<i32>() as u32,
    );
    let rust_border: u32 = rim::dwm_border_color(); // synced Ferrum rim
    let _ = DwmSetWindowAttribute(
        hwnd,
        34,
        &rust_border as *const u32 as *const core::ffi::c_void,
        4,
    );
    let corner_pref: i32 = 2; // DWMWCP_ROUND
    let _ = DwmSetWindowAttribute(
        hwnd,
        33,
        &corner_pref as *const i32 as *const core::ffi::c_void,
        4,
    );
    let ferrum = load_ferrum_settings();
    let info = gather_sys_info();
    let page = STATE.with(|s| s.borrow().page);
    let cards = build_cards(page, &info);
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.pal = palette_for(dark, accent);
        s.info = info;
        s.cards = cards;
        s.studio_floating = ferrum.island;
    });
}

fn title_btn_rects(w: i32) -> (RECT, RECT, RECT, RECT) {
    let bw = 38;
    let bh = 30;
    let top = (TITLE_H - bh) / 2;
    // Close fills a full-height caption column flush to the top-right corner; Min/Max keep compact pills.
    let col = 46;
    let close_r = RECT { left: w - col, top: 0, right: w, bottom: TITLE_H };
    let max_r = RECT { left: close_r.left - bw, top, right: close_r.left, bottom: top + bh };
    let min_r = RECT { left: max_r.left - bw, top, right: max_r.left, bottom: top + bh };
    let sw = 280.min((w - 420).max(160));
    let sl = ((w - sw) / 2).max(230).min(min_r.left - sw - 16);
    let search_r = RECT {
        left: sl,
        top: (TITLE_H - 30) / 2,
        right: (sl + sw).min(min_r.left - 12),
        bottom: (TITLE_H + 30) / 2,
    };
    (search_r, min_r, max_r, close_r)
}

fn side_rect(i: usize) -> RECT {
    let top = TITLE_H + 86 + i as i32 * 36;
    RECT {
        left: 12,
        top,
        right: SIDEBAR_W - 12,
        bottom: top + 32,
    }
}

struct StudioRects {
    presets: [RECT; 4],
    blur_track: RECT,
    opacity_track: RECT,
    rim_toggle: RECT,
    grain_toggle: RECT,
    layout_float: RECT,
    layout_full: RECT,
}

fn studio_rects(w: i32, scroll: i32) -> StudioRects {
    let left = SIDEBAR_W + 28;
    let right = w - 28;
    let cw = (right - left).max(400);
    let y0 = TITLE_H + 86 - scroll;

    // 4 Wallpaper preset cards
    let pgap = 12;
    let pw = (cw - pgap * 3) / 4;
    let ph = 104;
    let py = y0 + 26;
    let mut presets = [RECT { left: 0, top: 0, right: 0, bottom: 0 }; 4];
    for i in 0..4 {
        let pl = left + i as i32 * (pw + pgap);
        presets[i] = RECT { left: pl, top: py, right: pl + pw, bottom: py + ph };
    }

    // Sliders (Glass Blur Radius, Surface Opacity)
    let sl_left = left + (cw * 54) / 100;
    let sl_right = right - 54;
    let by = py + ph + 44;
    let blur_track = RECT { left: sl_left, top: by + 4, right: sl_right, bottom: by + 26 };
    let oy = by + 48;
    let opacity_track = RECT { left: sl_left, top: oy + 4, right: sl_right, bottom: oy + 26 };

    // Toggles (Specular Rim Glow, Micro-grain Texture)
    let ty1 = oy + 58;
    let rim_toggle = RECT { left: right - 44, top: ty1 + 4, right: right - 2, bottom: ty1 + 26 };
    let ty2 = ty1 + 44;
    let grain_toggle = RECT { left: right - 44, top: ty2 + 4, right: right - 2, bottom: ty2 + 26 };

    // Taskbar Layout Segmented Control
    let ly = ty2 + 64;
    let mid = left + cw / 2;
    let layout_float = RECT { left, top: ly, right: mid - 2, bottom: ly + 36 };
    let layout_full = RECT { left: mid + 2, top: ly, right, bottom: ly + 36 };

    StudioRects {
        presets,
        blur_track,
        opacity_track,
        rim_toggle,
        grain_toggle,
        layout_float,
        layout_full,
    }
}

fn swatch_rect(idx: usize, scroll: i32) -> RECT {
    let l = SIDEBAR_W + 32 + idx as i32 * 40;
    let t = TITLE_H + 86 + STUDIO_PANEL_H + 20 + 6 * (CARD_H + CARD_GAP) + 38 - scroll;
    RECT {
        left: l,
        top: t,
        right: l + 30,
        bottom: t + 30,
    }
}

fn card_rect_for(page: Page, search_empty: bool, w: i32, idx: usize, scroll: i32) -> RECT {
    let left_base = SIDEBAR_W + 28;
    let right_base = w - 28;
    if page == Page::Home && search_empty {
        let gap = 12;
        let col_w = ((right_base - left_base - gap) / 2).max(160);
        let col = (idx % 2) as i32;
        let row = (idx / 2) as i32;
        let l = left_base + col * (col_w + gap);
        let (top, bh) = if row == 0 {
            (TITLE_H + 78 - scroll, 88)
        } else {
            (TITLE_H + 78 + 88 + gap + (row - 1) * (68 + gap) - scroll, 68)
        };
        return RECT {
            left: l,
            top,
            right: l + col_w,
            bottom: top + bh,
        };
    }
    let extra_top = if page == Page::Display && search_empty {
        DISPLAY_HERO_H + DISPLAY_HERO_GAP
    } else if page == Page::Personalization && search_empty {
        STUDIO_PANEL_H + 20
    } else {
        0
    };
    let top = TITLE_H + 78 + extra_top + idx as i32 * (CARD_H + CARD_GAP) - scroll;
    RECT {
        left: left_base,
        top,
        right: right_base,
        bottom: top + CARD_H,
    }
}

fn content_total_height(page: Page, search_empty: bool, count: usize) -> i32 {
    if page == Page::Home && search_empty {
        let rows = ((count + 1) / 2) as i32;
        if rows <= 0 {
            0
        } else {
            88 + (rows - 1) * (68 + 12) + 12
        }
    } else {
        let extra = if page == Page::Personalization && search_empty {
            82 + STUDIO_PANEL_H + 20
        } else if page == Page::Display && search_empty {
            DISPLAY_HERO_H + DISPLAY_HERO_GAP
        } else {
            0
        };
        count as i32 * (CARD_H + CARD_GAP) + extra
    }
}

fn card_badge(page: Page, card: &SettingCard, info: &SysInfo) -> Option<String> {
    if card.toggle.is_some() || page == Page::Home {
        return None;
    }
    match &card.action {
        CardAction::OpenUri("ms-settings:display") | CardAction::CycleResolution => unsafe {
            Some(format!("{} × {}", GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)))
        },
        CardAction::CycleOrientation => unsafe {
            Some(orientation_label(current_orientation()).to_string())
        },
        CardAction::CycleRefreshRate => unsafe { Some(format!("{} Hz", current_refresh_hz())) },
        CardAction::PickScale => unsafe { Some(format!("{}%", current_scale_pct())) },
        CardAction::RunCmd("dxdiag.exe", _) => Some("dxdiag".to_string()),
        CardAction::RunCmd("mmc.exe", "devmgmt.msc") => Some("Device Mgr".to_string()),
        CardAction::CheckUpdates => Some("Check now".to_string()),
        CardAction::RunCmd("control.exe", "appwiz.cpl,,2") => Some("History".to_string()),
        CardAction::RunCmd("UsoClient.exe", "StartInstall") => Some("Install".to_string()),
        CardAction::GoPage(Page::Display) => unsafe {
            Some(format!("{} × {}", GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)))
        },
        CardAction::LaunchTool("winrust-cleaner.exe") if card.title.starts_with("Storage") => {
            Some(format!("{:.0} GB free", info.disk_free_gb))
        }
        CardAction::StepMouseSpeed(2) => unsafe { Some(format!("{} / 20", mouse_speed())) },
        CardAction::RunCmd("control.exe", "appwiz.cpl") | CardAction::RunCmd("appwiz.cpl", _) => Some("Control Panel".to_string()),
        CardAction::GoPage(Page::About) => Some(format!("{:.0} GB RAM", info.ram_total_gb)),
        _ => None,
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

fn hit_test(w: i32, h: i32, x: i32, y: i32) -> i32 {
    if y < TITLE_H {
        let (rs, rmin, rmax, rclose) = title_btn_rects(w);
        if pt_in(&rclose, x, y) { return HIT_WIN_CLOSE; }
        if pt_in(&rmax, x, y) { return HIT_WIN_MAX; }
        if pt_in(&rmin, x, y) { return HIT_WIN_MIN; }
        if pt_in(&rs, x, y) { return HIT_SEARCH; }
        return HIT_NONE;
    }
    if x < SIDEBAR_W {
        for i in 0..PAGES.len() {
            if pt_in(&side_rect(i), x, y) {
                return HIT_SIDE_BASE - i as i32;
            }
        }
        return HIT_NONE;
    }
    if y < TITLE_H + 72 || y >= h - 30 {
        return HIT_NONE;
    }
    let (page, vis_count, search_empty, scroll) = STATE.with(|s| {
        let s = s.borrow();
        (s.page, visible_cards(&s).len(), s.search.trim().is_empty(), s.scroll)
    });
    if page == Page::Personalization && search_empty {
        let sr = studio_rects(w, scroll);
        for (i, pr) in sr.presets.iter().enumerate() {
            if pt_in(pr, x, y) { return HIT_STUDIO_PRESET_BASE - i as i32; }
        }
        if pt_in(&sr.blur_track, x, y) { return HIT_STUDIO_BLUR; }
        if pt_in(&sr.opacity_track, x, y) { return HIT_STUDIO_OPACITY; }
        if pt_in(&sr.rim_toggle, x, y) { return HIT_STUDIO_RIM_GLOW; }
        if pt_in(&sr.grain_toggle, x, y) { return HIT_STUDIO_GRAIN; }
        if pt_in(&sr.layout_float, x, y) { return HIT_STUDIO_LAYOUT_FLOAT; }
        if pt_in(&sr.layout_full, x, y) { return HIT_STUDIO_LAYOUT_FULL; }
    }
    for i in 0..vis_count {
        if pt_in(&card_rect_for(page, search_empty, w, i, scroll), x, y) {
            return HIT_CARD_BASE - i as i32;
        }
    }
    if page == Page::Personalization && search_empty {
        for i in 0..ACCENT_SWATCHES.len() {
            if pt_in(&swatch_rect(i, scroll), x, y) {
                return HIT_SWATCH_BASE - i as i32;
            }
        }
    }
    HIT_NONE
}

unsafe fn round_fill(dc: HDC, r: &RECT, rad: i32, fill: u32, border: Option<u32>) {
    let w = r.right - r.left;
    let h = r.bottom - r.top;
    if w <= 0 || h <= 0 {
        return;
    }
    if rad <= 0 {
        let br = CreateSolidBrush(fill);
        FillRect(dc, r, br);
        DeleteObject(br as HGDIOBJ);
        if let Some(bc) = border {
            let pen = CreatePen(PS_SOLID, 1, bc);
            let ob = SelectObject(dc, GetStockObject(NULL_BRUSH));
            let op = SelectObject(dc, pen as HGDIOBJ);
            Rectangle(dc, r.left, r.top, r.right, r.bottom);
            SelectObject(dc, op);
            SelectObject(dc, ob);
            DeleteObject(pen as HGDIOBJ);
        }
        return;
    }
    let rad_f = (rad as f32).min(w as f32 * 0.5).min(h as f32 * 0.5);
    let tmp_dc = CreateCompatibleDC(dc);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        },
        bmiColors: [std::mem::zeroed(); 1],
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let dib = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
    if !dib.is_null() && !bits.is_null() {
        let old = SelectObject(tmp_dc, dib as HGDIOBJ);
        let px = std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize);
        let (fr, fg, fb) = ((fill & 0xFF) as f32, ((fill >> 8) & 0xFF) as f32, ((fill >> 16) & 0xFF) as f32);
        let (br, bg, bb) = match border {
            Some(bc) => ((bc & 0xFF) as f32, ((bc >> 8) & 0xFF) as f32, ((bc >> 16) & 0xFF) as f32),
            None => (fr, fg, fb),
        };
        let has_b = border.is_some();
        let hx = w as f32 * 0.5;
        let hy = h as f32 * 0.5;
        for y in 0..h {
            let qy = (y as f32 + 0.5 - hy).abs() - (hy - rad_f);
            for x in 0..w {
                let qx = (x as f32 + 0.5 - hx).abs() - (hx - rad_f);
                let dist = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - rad_f;
                let outer_a = (0.5 - dist).clamp(0.0, 1.0);
                if outer_a <= 0.0 {
                    px[(y * w + x) as usize] = 0;
                    continue;
                }
                let (cr, cg, cb) = if has_b {
                    let bt = (dist + 1.15).clamp(0.0, 1.0);
                    (fr + (br - fr) * bt, fg + (bg - fg) * bt, fb + (bb - fb) * bt)
                } else {
                    (fr, fg, fb)
                };
                let a = (outer_a * 255.0).round() as u32;
                let pr = (cr * outer_a).round() as u32;
                let pg = (cg * outer_a).round() as u32;
                let pb = (cb * outer_a).round() as u32;
                px[(y * w + x) as usize] = (a << 24) | (pr << 16) | (pg << 8) | pb;
            }
        }
        let bf = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        AlphaBlend(dc, r.left, r.top, w, h, tmp_dc, 0, 0, w, h, bf);
        SelectObject(tmp_dc, old);
        DeleteObject(dib as HGDIOBJ);
    }
    DeleteDC(tmp_dc);
}

unsafe fn draw_aurora_card(dc: HDC, r: &RECT, rad: i32, preset_idx: usize, border: u32) {
    use std::collections::HashMap;
    thread_local! {
        static AURORA_CACHE: RefCell<HashMap<(usize, i32, i32, u32), Vec<u32>>> = RefCell::new(HashMap::new());
    }

    let w = r.right - r.left;
    let h = r.bottom - r.top;
    if w <= 0 || h <= 0 {
        return;
    }
    let key = (preset_idx, w, h, border);
    let cached_px = AURORA_CACHE.with(|c| {
        let mut map = c.borrow_mut();
        if let Some(v) = map.get(&key) {
            return v.clone();
        }
        if map.len() > 24 {
            map.clear();
        }
        let rad_f = (rad as f32).min(w as f32 * 0.5).min(h as f32 * 0.5);
        let mut out = vec![0u32; (w * h) as usize];
        let (br, bg, bb) = ((border & 0xFF) as f32, ((border >> 8) & 0xFF) as f32, ((border >> 16) & 0xFF) as f32);
        let (c0, c1, c2) = match preset_idx {
            0 => ((10.0f32, 18.0, 44.0), (56.0, 189.0, 248.0), (147.0, 51.0, 234.0)),
            1 => ((38.0, 18.0, 20.0), (251.0, 146.0, 60.0), (180.0, 83.0, 9.0)),
            2 => ((10.0, 32.0, 34.0), (52.0, 211.0, 153.0), (56.0, 189.0, 248.0)),
            _ => ((203.0, 213.0, 225.0), (248.0, 250.0, 252.0), (186.0, 210.0, 238.0)),
        };
        let hx = w as f32 * 0.5;
        let hy = h as f32 * 0.5;
        for y in 0..h {
            let v = y as f32 / h.max(1) as f32;
            let qy = (y as f32 + 0.5 - hy).abs() - (hy - rad_f);
            for x in 0..w {
                let u = x as f32 / w.max(1) as f32;
                let qx = (x as f32 + 0.5 - hx).abs() - (hx - rad_f);
                let dist = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - rad_f;
                let outer_a = (0.5 - dist).clamp(0.0, 1.0);
                if outer_a <= 0.0 {
                    continue;
                }
                let wave1 = (0.48 - 0.18 * (u * 4.2 - 0.6).sin() - v).abs();
                let glow1 = (1.0 - (wave1 * 4.2).clamp(0.0, 1.0)).powi(2);
                let wave2 = (0.62 + 0.14 * (u * 3.6 + 0.8).cos() - v).abs();
                let glow2 = (1.0 - (wave2 * 4.5).clamp(0.0, 1.0)).powi(2);
                let mut cr = c0.0 + (c1.0 - c0.0) * glow1 * 0.92 + (c2.0 - c0.0) * glow2 * 0.65;
                let mut cg = c0.1 + (c1.1 - c0.1) * glow1 * 0.92 + (c2.1 - c0.1) * glow2 * 0.65;
                let mut cb = c0.2 + (c1.2 - c0.2) * glow1 * 0.92 + (c2.2 - c0.2) * glow2 * 0.65;
                if v > 0.72 {
                    let ft = ((v - 0.72) / 0.10).clamp(0.0, 1.0);
                    let (lr, lg, lb) = if preset_idx == 3 { (170.0, 184.0, 204.0) } else { (14.0, 19.0, 32.0) };
                    cr = cr + (lr - cr) * ft * 0.82;
                    cg = cg + (lg - cg) * ft * 0.82;
                    cb = cb + (lb - cb) * ft * 0.82;
                }
                let bt = (dist + 1.25).clamp(0.0, 1.0);
                cr = (cr + (br - cr) * bt).clamp(0.0, 255.0);
                cg = (cg + (bg - cg) * bt).clamp(0.0, 255.0);
                cb = (cb + (bb - cb) * bt).clamp(0.0, 255.0);
                let a = (outer_a * 255.0).round() as u32;
                let pr = (cr * outer_a).round() as u32;
                let pg = (cg * outer_a).round() as u32;
                let pb = (cb * outer_a).round() as u32;
                out[(y * w + x) as usize] = (a << 24) | (pr << 16) | (pg << 8) | pb;
            }
        }
        map.insert(key, out.clone());
        out
    });

    let tmp_dc = CreateCompatibleDC(dc);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        },
        bmiColors: [std::mem::zeroed(); 1],
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let dib = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
    if !dib.is_null() && !bits.is_null() {
        let old = SelectObject(tmp_dc, dib as HGDIOBJ);
        std::ptr::copy_nonoverlapping(cached_px.as_ptr(), bits as *mut u32, cached_px.len());
        let bf = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        AlphaBlend(dc, r.left, r.top, w, h, tmp_dc, 0, 0, w, h, bf);
        SelectObject(tmp_dc, old);
        DeleteObject(dib as HGDIOBJ);
    }
    DeleteDC(tmp_dc);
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
        6, // CLEARTYPE_NATURAL_QUALITY — natural subpixel spacing
        DEFAULT_PITCH as u32,
        wide(face).as_ptr(),
    )
}

unsafe fn draw_toggle(dc: HDC, right_x: i32, cy: i32, on: bool, pal: Palette) {
    let tw = 40;
    let th = 20;
    let tr = RECT {
        left: right_x - tw,
        top: cy - th / 2,
        right: right_x,
        bottom: cy + th / 2,
    };
    round_fill(
        dc,
        &tr,
        10,
        if on { pal.accent } else { pal.toggle_off },
        if on { None } else { Some(pal.dim) },
    );
    let kr = 6;
    let kx = if on { tr.right - 10 } else { tr.left + 10 };
    let kr_rect = RECT {
        left: kx - kr,
        top: cy - kr,
        right: kx + kr,
        bottom: cy + kr,
    };
    round_fill(dc, &kr_rect, kr, if on { rgb(255, 255, 255) } else { pal.knob }, None);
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

    let f_title = make_font(26, 600, "Segoe UI Variable Display");
    let f_semi = make_font(14, 600, "Segoe UI Variable Text");
    let f_ui = make_font(13, 400, "Segoe UI Variable Text");
    let f_sm = make_font(12, 400, "Segoe UI Variable Text");
    let f_icon = make_font(16, 400, "Segoe Fluent Icons");
    let f_side_icon = make_font(14, 400, "Segoe Fluent Icons");
    let f_chev = make_font(11, 400, "Segoe Fluent Icons");
    let f_avatar = make_font(19, 600, "Segoe UI Variable Text");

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
                top: TITLE_H,
                right: SIDEBAR_W,
                bottom: h,
            },
            sbr,
        );
        DeleteObject(sbr as HGDIOBJ);

        // Custom 48px Lumina 11 Glass Studio Titlebar
        let tbr = CreateSolidBrush(pal.sidebar);
        FillRect(mem, &RECT { left: 0, top: 0, right: w, bottom: TITLE_H }, tbr);
        DeleteObject(tbr as HGDIOBJ);
        let sep_pen = CreatePen(PS_SOLID, 1, pal.border);
        let old_sp = SelectObject(mem, sep_pen as HGDIOBJ);
        MoveToEx(mem, 0, TITLE_H - 1, null_mut());
        LineTo(mem, w, TITLE_H - 1);
        MoveToEx(mem, SIDEBAR_W, TITLE_H, null_mut());
        LineTo(mem, SIDEBAR_W, h);
        SelectObject(mem, old_sp);
        DeleteObject(sep_pen as HGDIOBJ);

        // Titlebar left: prismatic diamond gem + "Glass Studio Settings"
        let gcx: i32 = 24;
        let gcy: i32 = TITLE_H / 2;
        let gd: i32 = 8;
        for dy in -gd..=gd {
            let half = gd - dy.abs();
            if half <= 0 { continue; }
            for dx in -half..=half {
                let col = if dy < 0 && dx <= 0 {
                    rgb(96, 165, 250)
                } else if dy < 0 {
                    rgb(196, 181, 253)
                } else if dx <= 0 {
                    rgb(56, 189, 248)
                } else {
                    rgb(167, 139, 250)
                };
                SetPixel(mem, gcx + dx, gcy + dy, col);
            }
        }
        draw_text(
            mem,
            "Glass Studio Settings",
            &RECT { left: 42, top: 0, right: 230, bottom: TITLE_H },
            f_semi,
            pal.text,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT,
        );

        // Titlebar center: frosted search pill
        let (sr, r_min, r_max, r_close) = title_btn_rects(w);
        round_fill(
            mem,
            &sr,
            8,
            pal.card,
            Some(if s.search_focus { pal.accent } else { pal.border }),
        );
        draw_text(
            mem,
            "\u{E721}",
            &RECT { left: sr.left + 9, top: sr.top, right: sr.left + 29, bottom: sr.bottom },
            f_side_icon,
            pal.dim,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
        let stxt_owned;
        let stxt = if s.search_focus {
            stxt_owned = format!("{}|", s.search);
            &stxt_owned
        } else if s.search.is_empty() {
            "Search settings..."
        } else {
            &s.search
        };
        draw_text(
            mem,
            stxt,
            &RECT { left: sr.left + 32, top: sr.top, right: sr.right - 12, bottom: sr.bottom },
            f_ui,
            if s.search.is_empty() && !s.search_focus { pal.dim } else { pal.text },
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
        );

        // Titlebar right: Minimize, Maximize, Close
        for (r, glyph, hid, is_close) in [
            (&r_min, "\u{E921}", HIT_WIN_MIN, false),
            (&r_max, if IsZoomed(hwnd) != 0 { "\u{E923}" } else { "\u{E922}" }, HIT_WIN_MAX, false),
            (&r_close, "\u{E8BB}", HIT_WIN_CLOSE, true),
        ] {
            let hov = s.hover == hid;
            if hov {
                if is_close {
                    // Win11-style close hover: full-height red block flush to the corner.
                    round_fill(mem, r, 0, WIN_CLOSE_HOVER, None);
                } else {
                    round_fill(mem, r, 7, pal.card_hov, None);
                }
            }
            draw_text(
                mem,
                glyph,
                r,
                f_chev,
                if hov && is_close { rgb(255, 255, 255) } else { pal.text },
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
        }

        // Frosted User Profile card in sidebar
        let pcard = RECT { left: 12, top: TITLE_H + 14, right: SIDEBAR_W - 12, bottom: TITLE_H + 72 };
        round_fill(mem, &pcard, 10, pal.card, Some(pal.border));
        let initial = s
            .info
            .user
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "U".to_string());
        let av = RECT {
            left: pcard.left + 12,
            top: pcard.top + 10,
            right: pcard.left + 50,
            bottom: pcard.top + 48,
        };
        round_fill(mem, &av, 19, pal.accent, None);
        draw_text(
            mem,
            &initial,
            &RECT { left: av.left, top: av.top - 1, right: av.right, bottom: av.bottom },
            f_avatar,
            rgb(255, 255, 255),
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
        draw_text(
            mem,
            &s.info.user,
            &RECT { left: av.right + 10, top: pcard.top + 10, right: pcard.right - 10, bottom: pcard.top + 30 },
            f_semi,
            pal.text,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
        );
        draw_text(
            mem,
            "Lumina OS · Rust Shell",
            &RECT { left: av.right + 10, top: pcard.top + 29, right: pcard.right - 10, bottom: pcard.top + 47 },
            f_sm,
            pal.dim,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
        );

        // Sidebar footer version tag
        draw_text(
            mem,
            "Lumina 11 · Rust Engine v0.8.2",
            &RECT { left: 14, top: h - 32, right: SIDEBAR_W - 14, bottom: h - 8 },
            f_sm,
            pal.dim,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );

        // Sidebar pages (flat pills with monochrome Fluent Icons)
        for (i, (p, label, _)) in PAGES.iter().enumerate() {
            let r = side_rect(i);
            let act = s.page == *p || (s.page == Page::Display && *p == Page::System);
            let hov = s.hover == HIT_SIDE_BASE - i as i32;
            let glyph = match p {
                Page::Home => "\u{E80F}",
                Page::System | Page::Display => "\u{E7F4}",
                Page::Bluetooth => "\u{E702}",
                Page::Network => "\u{E701}",
                Page::Personalization => "\u{E790}",
                Page::Apps => "\u{E71D}",
                Page::Time => "\u{E823}",
                Page::Gaming => "\u{E7FC}",
                Page::Accessibility => "\u{E776}",
                Page::Security => "\u{EA18}",
                Page::Ferrum => "\u{E737}",
                Page::About => "\u{E946}",
            };
            if act {
                round_fill(mem, &r, 5, pal.card_hov, None);
                round_fill(
                    mem,
                    &RECT {
                        left: r.left + 1,
                        top: r.top + 8,
                        right: r.left + 4,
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
                glyph,
                &RECT {
                    left: r.left + 14,
                    top: r.top,
                    right: r.left + 32,
                    bottom: r.bottom,
                },
                f_side_icon,
                if act { pal.accent } else { pal.dim },
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
            draw_text(
                mem,
                label,
                &RECT {
                    left: r.left + 40,
                    top: r.top,
                    right: r.right - 10,
                    bottom: r.bottom,
                },
                if act { f_semi } else { f_ui },
                pal.text,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
            );
        }

        // Page title (with clickable "System > Display" breadcrumb on Display sub-page)
        if s.page == Page::Display {
            draw_text(
                mem,
                "System",
                &RECT {
                    left: SIDEBAR_W + 28,
                    top: TITLE_H + 16,
                    right: SIDEBAR_W + 124,
                    bottom: TITLE_H + 56,
                },
                f_title,
                pal.dim,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT,
            );
            draw_text(
                mem,
                "\u{E76C}",
                &RECT {
                    left: SIDEBAR_W + 122,
                    top: TITLE_H + 19,
                    right: SIDEBAR_W + 148,
                    bottom: TITLE_H + 56,
                },
                f_icon,
                pal.dim,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
            draw_text(
                mem,
                "Display",
                &RECT {
                    left: SIDEBAR_W + 150,
                    top: TITLE_H + 16,
                    right: w - 28,
                    bottom: TITLE_H + 56,
                },
                f_title,
                pal.text,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT,
            );
        } else if s.page == Page::Personalization {
            draw_text(
                mem,
                "Appearance & Material Customization",
                &RECT {
                    left: SIDEBAR_W + 28,
                    top: TITLE_H + 12,
                    right: w - 28,
                    bottom: TITLE_H + 46,
                },
                f_title,
                pal.text,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
            );
            draw_text(
                mem,
                "Configure Lumina 11's refractive glass shell, blur, and taskbar layout",
                &RECT {
                    left: SIDEBAR_W + 28,
                    top: TITLE_H + 46,
                    right: w - 28,
                    bottom: TITLE_H + 68,
                },
                f_sm,
                pal.dim,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
            );
        } else {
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
                    top: TITLE_H + 16,
                    right: w - 28,
                    bottom: TITLE_H + 56,
                },
                f_title,
                pal.text,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT,
            );
        }

        // Clipped scrollable cards area
        let saved = SaveDC(mem);
        IntersectClipRect(mem, SIDEBAR_W, TITLE_H + 72, w, h - 30);

        let search_empty = s.search.trim().is_empty();

        // Lumina 11 Glass Studio interactive panel on Appearance page
        if s.page == Page::Personalization && search_empty {
            let sr = studio_rects(w, s.scroll);
            let left = SIDEBAR_W + 28;
            let right = w - 28;
            let y0 = TITLE_H + 86 - s.scroll;

            // Section 1: Wallpaper Preset
            draw_text(
                mem,
                "Wallpaper Preset",
                &RECT { left, top: y0, right, bottom: y0 + 22 },
                f_semi,
                pal.text,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT,
            );
            let preset_names = ["Sapphire Aurora", "Solar Amber", "Emerald Prism", "Arctic Pearl"];
            for (i, name) in preset_names.iter().enumerate() {
                let pr = sr.presets[i];
                let sel = s.studio_preset == i;
                let hov = s.hover == HIT_STUDIO_PRESET_BASE - i as i32;
                let bcol = if sel { pal.accent } else if hov { rgb(148, 163, 184) } else { pal.border };
                draw_aurora_card(mem, &pr, 10, i, bcol);
                let lstrip = RECT { left: pr.left + 4, top: pr.bottom - 28, right: pr.right - 4, bottom: pr.bottom - 2 };
                draw_text(
                    mem,
                    name,
                    &lstrip,
                    f_sm,
                    if i == 3 { rgb(15, 23, 42) } else { rgb(248, 250, 252) },
                    DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                );
                if sel {
                    let chk = RECT { left: pr.right - 26, top: pr.top + 8, right: pr.right - 8, bottom: pr.top + 26 };
                    round_fill(mem, &chk, 9, pal.accent, None);
                    draw_text(mem, "\u{E73E}", &chk, f_chev, rgb(255, 255, 255), DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                }
            }

            // Section 2: Glass & Material Properties (Sliders)
            let s2_y = sr.presets[0].bottom + 18;
            draw_text(
                mem,
                "Glass & Material Properties",
                &RECT { left, top: s2_y, right, bottom: s2_y + 22 },
                f_semi,
                pal.text,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT,
            );
            for (title, sub, track, frac, readout) in [
                (
                    "Glass Blur Radius",
                    "Adjust Gaussian blur intensity of the DWM acrylic compositor",
                    sr.blur_track,
                    ((s.studio_blur_px - 8) as f32 / 40.0).clamp(0.0, 1.0),
                    format!("{}px", s.studio_blur_px),
                ),
                (
                    "Surface Opacity",
                    "Control smoked obsidian glass translucency",
                    sr.opacity_track,
                    ((s.studio_opacity - 20) as f32 / 65.0).clamp(0.0, 1.0),
                    format!("{}%", s.studio_opacity),
                ),
            ] {
                let row_y = track.top - 4;
                draw_text(mem, title, &RECT { left, top: row_y, right: track.left - 12, bottom: row_y + 18 }, f_ui, pal.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                draw_text(mem, sub, &RECT { left, top: row_y + 18, right: track.left - 12, bottom: row_y + 36 }, f_sm, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
                let cy = (track.top + track.bottom) / 2;
                let tr_bar = RECT { left: track.left, top: cy - 2, right: track.right, bottom: cy + 3 };
                round_fill(mem, &tr_bar, 2, pal.border, None);
                let fw = ((track.right - track.left) as f32 * frac).round() as i32;
                round_fill(mem, &RECT { right: (track.left + fw).max(track.left + 4), ..tr_bar }, 2, pal.accent, None);
                let kx = track.left + fw;
                let knob = RECT { left: kx - 8, top: cy - 8, right: kx + 8, bottom: cy + 8 };
                round_fill(mem, &knob, 8, rgb(248, 250, 252), Some(pal.accent));
                let inner_k = RECT { left: kx - 4, top: cy - 4, right: kx + 4, bottom: cy + 4 };
                round_fill(mem, &inner_k, 4, pal.accent, None);
                draw_text(mem, &readout, &RECT { left: track.right + 8, top: row_y + 2, right, bottom: row_y + 28 }, f_ui, pal.text, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
            }

            // Section 3: Effects & Material Toggles
            let s3_y = sr.opacity_track.bottom + 14;
            draw_text(
                mem,
                "Effects & Material Toggles",
                &RECT { left, top: s3_y, right, bottom: s3_y + 22 },
                f_semi,
                pal.text,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT,
            );
            for (title, sub, tog, on) in [
                ("Specular Rim Glow", "Adds subtle 1px high-frequency specular highlight to window edges", sr.rim_toggle, s.studio_rim_glow),
                ("Micro-grain Texture", "Applies organic microscopic noise for physical frosted texture", sr.grain_toggle, s.studio_grain),
            ] {
                let row_y = tog.top - 4;
                draw_text(mem, title, &RECT { left, top: row_y, right: tog.left - 14, bottom: row_y + 18 }, f_ui, pal.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                draw_text(mem, sub, &RECT { left, top: row_y + 18, right: tog.left - 14, bottom: row_y + 36 }, f_sm, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
                round_fill(mem, &tog, 11, if on { pal.accent } else { pal.toggle_off }, None);
                let kx = if on { tog.right - 18 } else { tog.left + 4 };
                round_fill(mem, &RECT { left: kx, top: tog.top + 4, right: kx + 14, bottom: tog.bottom - 4 }, 7, pal.knob, None);
            }

            // Section 4: Taskbar Layout Segmented Control
            let s4_y = sr.grain_toggle.bottom + 16;
            draw_text(
                mem,
                "Taskbar Layout",
                &RECT { left, top: s4_y, right, bottom: s4_y + 22 },
                f_semi,
                pal.text,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT,
            );
            let seg_outer = RECT { left: sr.layout_float.left, top: sr.layout_float.top, right: sr.layout_full.right, bottom: sr.layout_full.bottom };
            round_fill(mem, &seg_outer, 9, pal.card, Some(pal.border));
            if s.studio_floating {
                round_fill(mem, &sr.layout_float, 8, rgb(32, 62, 102), Some(pal.accent));
            } else {
                round_fill(mem, &sr.layout_full, 8, rgb(32, 62, 102), Some(pal.accent));
            }
            draw_text(mem, "Tri-Glass Floating", &sr.layout_float, if s.studio_floating { f_semi } else { f_ui }, if s.studio_floating { rgb(248, 250, 252) } else { pal.dim }, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            draw_text(mem, "Full-Width", &sr.layout_full, if !s.studio_floating { f_semi } else { f_ui }, if !s.studio_floating { rgb(248, 250, 252) } else { pal.dim }, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            draw_text(
                mem,
                "Split bottom taskbar into independent glass wings or anchor full-width",
                &RECT { left, top: seg_outer.bottom + 6, right, bottom: seg_outer.bottom + 24 },
                f_sm,
                pal.dim,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT,
            );
        }

        // Windows 11 Monitor arrangement preview box on Display page
        if s.page == Page::Display && search_empty {
            let tray = RECT {
                left: SIDEBAR_W + 28,
                top: 78 - s.scroll,
                right: w - 28,
                bottom: 78 + DISPLAY_HERO_H - s.scroll,
            };
            round_fill(mem, &tray, 8, pal.card, Some(pal.border));
            let mons = list_monitors();
            let mut min_x = i32::MAX;
            let mut min_y = i32::MAX;
            let mut max_x = i32::MIN;
            let mut max_y = i32::MIN;
            for m in &mons {
                min_x = min_x.min(m.rc.left);
                min_y = min_y.min(m.rc.top);
                max_x = max_x.max(m.rc.right);
                max_y = max_y.max(m.rc.bottom);
            }
            let span_w = (max_x - min_x).max(1) as f32;
            let span_h = (max_y - min_y).max(1) as f32;
            let avail_w = (tray.right - tray.left - 80).max(120) as f32;
            let avail_h = (DISPLAY_HERO_H - 64) as f32;
            let sc = (avail_w / span_w).min(avail_h / span_h).min(0.11);
            let draw_w = span_w * sc;
            let draw_h = span_h * sc;
            let ox = tray.left as f32 + ((tray.right - tray.left) as f32 - draw_w) * 0.5;
            let oy = tray.top as f32 + 16.0 + (avail_h - draw_h) * 0.5;
            for (i, m) in mons.iter().enumerate() {
                let mx = ox + (m.rc.left - min_x) as f32 * sc;
                let my = oy + (m.rc.top - min_y) as f32 * sc;
                let mw = ((m.rc.right - m.rc.left) as f32 * sc).max(52.0);
                let mh = ((m.rc.bottom - m.rc.top) as f32 * sc).max(34.0);
                let mr = RECT {
                    left: mx.round() as i32 + 2,
                    top: my.round() as i32 + 2,
                    right: (mx + mw).round() as i32 - 2,
                    bottom: (my + mh).round() as i32 - 2,
                };
                round_fill(
                    mem,
                    &mr,
                    6,
                    if m.primary { pal.accent } else { pal.card_hov },
                    Some(if m.primary { rgb(255, 255, 255) } else { pal.border }),
                );
                draw_text(
                    mem,
                    &format!("{}", i + 1),
                    &mr,
                    f_title,
                    rgb(255, 255, 255),
                    DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                );
            }
            let summary = if mons.len() == 1 {
                format!(
                    "1 display connected  ·  {} × {} px  ·  {} Hz  ·  {}% scale",
                    GetSystemMetrics(SM_CXSCREEN),
                    GetSystemMetrics(SM_CYSCREEN),
                    current_refresh_hz(),
                    current_scale_pct()
                )
            } else {
                format!(
                    "{} displays connected  ·  Primary {} × {} px  ·  {} Hz",
                    mons.len(),
                    GetSystemMetrics(SM_CXSCREEN),
                    GetSystemMetrics(SM_CYSCREEN),
                    current_refresh_hz()
                )
            };
            draw_text(
                mem,
                &summary,
                &RECT {
                    left: tray.left + 16,
                    top: tray.bottom - 34,
                    right: tray.right - 16,
                    bottom: tray.bottom - 8,
                },
                f_sm,
                pal.dim,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
        }
        let vis = visible_cards(&s);
        for (vi, (_, card)) in vis.iter().enumerate() {
            let cr = card_rect_for(s.page, search_empty, w, vi, s.scroll);
            if cr.bottom < 72 || cr.top > h - 30 {
                continue;
            }
            let hov = s.hover == HIT_CARD_BASE - vi as i32;
            let is_home_hero = s.page == Page::Home && search_empty && vi < 2;
            round_fill(
                mem,
                &cr,
                6,
                if hov { pal.card_hov } else { pal.card },
                Some(pal.border),
            );
            let icon_bot = if is_home_hero && vi == 1 { cr.bottom - 18 } else { cr.bottom };
            draw_text(
                mem,
                card.glyph,
                &RECT {
                    left: cr.left + 14,
                    top: cr.top,
                    right: cr.left + 44,
                    bottom: icon_bot,
                },
                f_icon,
                if is_home_hero { pal.accent } else { pal.text },
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
            let badge = card_badge(s.page, card, &s.info);
            let badge_w = badge.as_ref().map(|b| (b.len() as i32 * 7 + 18).clamp(58, 126)).unwrap_or(0);
            let right_pad = if card.toggle.is_some() { 104 } else { 38 + badge_w };
            let title_top = if is_home_hero { cr.top + 14 } else { cr.top + 10 };
            draw_text(
                mem,
                &card.title,
                &RECT {
                    left: cr.left + 50,
                    top: title_top,
                    right: cr.right - right_pad,
                    bottom: title_top + 22,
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
                    top: title_top + 22,
                    right: cr.right - right_pad,
                    bottom: title_top + 42,
                },
                f_sm,
                pal.dim,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
            );
            if is_home_hero && vi == 1 && s.info.disk_total_gb > 0.0 {
                let used_frac = ((s.info.disk_total_gb - s.info.disk_free_gb) / s.info.disk_total_gb)
                    .clamp(0.0, 1.0) as f32;
                let bar = RECT {
                    left: cr.left + 18,
                    top: cr.bottom - 16,
                    right: cr.right - 18,
                    bottom: cr.bottom - 10,
                };
                round_fill(mem, &bar, 3, pal.border, None);
                let fw = ((bar.right - bar.left) as f32 * used_frac).round().max(6.0) as i32;
                round_fill(
                    mem,
                    &RECT {
                        right: (bar.left + fw).min(bar.right),
                        ..bar
                    },
                    3,
                    pal.accent,
                    None,
                );
            }
            if let Some(ref btxt) = badge {
                let cy = (cr.top + cr.bottom) / 2;
                let br = RECT {
                    left: cr.right - 36 - badge_w,
                    top: cy - 11,
                    right: cr.right - 36,
                    bottom: cy + 11,
                };
                round_fill(mem, &br, 5, pal.bg, None);
                draw_text(
                    mem,
                    btxt,
                    &br,
                    f_sm,
                    pal.dim,
                    DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                );
            }
            if let Some(on) = card.toggle {
                let cy = (cr.top + cr.bottom) / 2;
                draw_text(
                    mem,
                    if on { "On" } else { "Off" },
                    &RECT {
                        left: cr.right - 104,
                        top: cy - 11,
                        right: cr.right - 66,
                        bottom: cy + 11,
                    },
                    f_ui,
                    if on { pal.text } else { pal.dim },
                    DT_SINGLELINE | DT_VCENTER | DT_RIGHT,
                );
                draw_toggle(mem, cr.right - 18, cy, on, pal);
            } else {
                let chev = if matches!(
                    card.action,
                    CardAction::PickScale
                        | CardAction::CycleResolution
                        | CardAction::CycleOrientation
                        | CardAction::CycleRefreshRate
                ) {
                    "\u{E70D}"
                } else {
                    "\u{E76C}"
                };
                draw_text(
                    mem,
                    chev,
                    &RECT {
                        left: cr.right - 32,
                        top: cr.top,
                        right: cr.right - 12,
                        bottom: icon_bot,
                    },
                    f_chev,
                    pal.dim,
                    DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                );
            }
        }

        // Accent color swatches on Personalization page
        if s.page == Page::Personalization && s.search.trim().is_empty() {
            let lbl_y = TITLE_H + 86 + STUDIO_PANEL_H + 20 + 6 * (CARD_H + CARD_GAP) + 12 - s.scroll;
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
                let sw = swatch_rect(i, s.scroll);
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

        RestoreDC(mem, saved);

        // Visible rounded scrollbar thumb when content exceeds viewport
        let total_h = content_total_height(s.page, search_empty, vis.len());
        let view_h = (h - 108).max(100);
        if total_h > view_h {
            let track_top = 78;
            let track_h = (h - 36 - track_top).max(40);
            let thumb_h = ((view_h as f32 / total_h as f32) * track_h as f32)
                .round()
                .max(28.0) as i32;
            let max_scroll = (total_h - view_h).max(1) as f32;
            let thumb_y =
                track_top + ((s.scroll as f32 / max_scroll) * (track_h - thumb_h) as f32).round() as i32;
            round_fill(
                mem,
                &RECT {
                    left: w - 10,
                    top: thumb_y,
                    right: w - 5,
                    bottom: thumb_y + thumb_h,
                },
                3,
                if s.dragging_sb { pal.accent } else { pal.border },
                None,
            );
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
    for f in [f_title, f_semi, f_ui, f_sm, f_icon, f_side_icon, f_chev, f_avatar] {
        DeleteObject(f as HGDIOBJ);
    }
    SelectObject(mem, old_bmp);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem);
    EndPaint(hwnd, &ps);
}

unsafe fn open_uri(uri: &str) {
    let is_uwp_uri = uri.starts_with("ms-settings:") || uri.starts_with("windowsdefender:");
    let fallback = if uri.starts_with("windowsdefender:") {
        Some(("control.exe", "/name Microsoft.SecurityAndMaintenance"))
    } else if uri.starts_with("ms-settings:display") || uri.starts_with("ms-settings:gaming-gamedvr") {
        Some(("dxdiag.exe", ""))
    } else if uri.starts_with("ms-settings:powersleep") {
        Some(("control.exe", "powercfg.cpl"))
    } else if uri.starts_with("ms-settings:sound") {
        Some(("control.exe", "mmsys.cpl"))
    } else if uri.starts_with("ms-settings:network") {
        Some(("control.exe", "ncpa.cpl"))
    } else if uri.starts_with("ms-settings:printers") {
        Some(("control.exe", "printers"))
    } else if uri.starts_with("ms-settings:dateandtime") {
        Some(("control.exe", "timedate.cpl"))
    } else if uri.starts_with("ms-settings:regionlanguage") {
        Some(("control.exe", "intl.cpl"))
    } else if uri.starts_with("ms-settings:easeofaccess") {
        Some(("control.exe", "access.cpl"))
    } else if uri.starts_with("ms-settings:bluetooth") {
        Some(("control.exe", "bthprops.cpl"))
    } else if uri.starts_with("ms-settings:devices") {
        Some(("control.exe", "main.cpl"))
    } else if uri.starts_with("ms-settings:autoplay") {
        Some(("control.exe", "/name Microsoft.AutoPlay"))
    } else if uri.starts_with("ms-settings:defaultapps") {
        Some(("control.exe", "/name Microsoft.DefaultPrograms"))
    } else if uri.starts_with("ms-settings:recovery") {
        Some(("rstrui.exe", ""))
    } else if uri.starts_with("ms-settings:about") {
        Some(("control.exe", "sysdm.cpl"))
    } else if uri.starts_with("ms-settings:windowsupdate") {
        Some(("control.exe", "sysdm.cpl"))
    } else {
        None
    };

    // When Ferrum replaces explorer.exe, UWP `ms-settings:` URIs fail with
    // "File system error (-2147219200)" or "The app didn't start in the required time".
    // Route straight to classic native Windows tools instead.
    let explorer_shell_alive = !FindWindowW(wide("Progman").as_ptr(), null_mut()).is_null();
    if is_uwp_uri && !explorer_shell_alive {
        if let Some((cmd, args)) = fallback {
            let _ = ShellExecuteW(
                null_mut(),
                wide("open").as_ptr(),
                wide(cmd).as_ptr(),
                wide(args).as_ptr(),
                null_mut(),
                SW_SHOWNORMAL,
            );
        } else {
            let _ = ShellExecuteW(
                null_mut(),
                wide("open").as_ptr(),
                wide("control.exe").as_ptr(),
                null_mut(),
                null_mut(),
                SW_SHOWNORMAL,
            );
        }
        return;
    }

    let rc = ShellExecuteW(
        null_mut(),
        wide("open").as_ptr(),
        wide(uri).as_ptr(),
        null_mut(),
        null_mut(),
        SW_SHOWNORMAL,
    ) as isize;
    if rc <= 32 {
        if let Some((cmd, args)) = fallback {
            let _ = ShellExecuteW(
                null_mut(),
                wide("open").as_ptr(),
                wide(cmd).as_ptr(),
                wide(args).as_ptr(),
                null_mut(),
                SW_SHOWNORMAL,
            );
        }
    }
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
        WM_NCCALCSIZE => {
            if wparam != 0 {
                if IsZoomed(hwnd) != 0 {
                    let params = lparam as *mut NCCALCSIZE_PARAMS;
                    if !params.is_null() {
                        let pad = GetSystemMetrics(SM_CXFRAME) + GetSystemMetrics(SM_CXPADDEDBORDER);
                        (*params).rgrc[0].left += pad;
                        (*params).rgrc[0].top += pad;
                        (*params).rgrc[0].right -= pad;
                        (*params).rgrc[0].bottom -= pad;
                    }
                }
                0
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_NCHITTEST => {
            let mut wr: RECT = std::mem::zeroed();
            GetWindowRect(hwnd, &mut wr);
            let sx = (lparam & 0xFFFF) as i16 as i32;
            let sy = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let lx = sx - wr.left;
            let ly = sy - wr.top;
            let w = wr.right - wr.left;
            let h = wr.bottom - wr.top;
            let b = 6;
            if IsZoomed(hwnd) == 0 {
                if ly < b && lx < b { return HTTOPLEFT as LRESULT; }
                if ly < b && lx >= w - b { return HTTOPRIGHT as LRESULT; }
                if ly >= h - b && lx < b { return HTBOTTOMLEFT as LRESULT; }
                if ly >= h - b && lx >= w - b { return HTBOTTOMRIGHT as LRESULT; }
                if lx < b { return HTLEFT as LRESULT; }
                if lx >= w - b { return HTRIGHT as LRESULT; }
                if ly < b { return HTTOP as LRESULT; }
                if ly >= h - b { return HTBOTTOM as LRESULT; }
            }
            if ly >= 0 && ly < TITLE_H {
                let (rs, rmin, rmax, rclose) = title_btn_rects(w);
                if !pt_in(&rs, lx, ly) && !pt_in(&rmin, lx, ly) && !pt_in(&rmax, lx, ly) && !pt_in(&rclose, lx, ly) {
                    return HTCAPTION as LRESULT;
                }
            }
            HTCLIENT as LRESULT
        }
        WM_CREATE => {
            if let Some(arg) = std::env::args().nth(1) {
                let page = match arg.to_ascii_lowercase().as_str() {
                    "home" => Page::Home,
                    "system" | "sound" => Page::System,
                    "display" | "monitor" => Page::Display,
                    "bluetooth" | "devices" | "mouse" | "touchpad" => Page::Bluetooth,
                    "personalization" | "theme" | "colors" => Page::Personalization,
                    "ferrum" | "taskbar" => Page::Ferrum,
                    "network" | "wifi" | "ethernet" => Page::Network,
                    "apps" | "startup" => Page::Apps,
                    "time" | "date" => Page::Time,
                    "gaming" | "game" => Page::Gaming,
                    "accessibility" | "ease" => Page::Accessibility,
                    "security" | "update" | "privacy" => Page::Security,
                    "about" => Page::About,
                    _ => Page::Home,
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
        WM_SIZE => {
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let h = rc.bottom - rc.top;
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                let total_h = content_total_height(s.page, s.search.trim().is_empty(), visible_cards(&s).len());
                let view_h = (h - 108).max(100);
                let max_scroll = (total_h - view_h).max(0);
                s.scroll = s.scroll.clamp(0, max_scroll);
            });
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) & 0xFFFF) as u16 as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let h = rc.bottom - rc.top;
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                let total_h = content_total_height(s.page, s.search.trim().is_empty(), visible_cards(&s).len());
                let view_h = (h - 108).max(100);
                let max_scroll = (total_h - view_h).max(0);
                let step = if delta > 0 { -44 } else { 44 };
                s.scroll = (s.scroll + step).clamp(0, max_scroll);
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let drag_sl = STATE.with(|s| s.borrow().dragging_slider);
            if drag_sl != 0 {
                let scroll = STATE.with(|s| s.borrow().scroll);
                let sr = studio_rects(rc.right, scroll);
                let track = if drag_sl == 1 { sr.blur_track } else { sr.opacity_track };
                let frac = ((x - track.left) as f32 / (track.right - track.left).max(1) as f32).clamp(0.0, 1.0);
                if drag_sl == 1 {
                    let v = (8.0 + frac * 40.0).round() as i32;
                    STATE.with(|s| s.borrow_mut().studio_blur_px = v);
                } else {
                    let v = (20.0 + frac * 65.0).round() as i32;
                    STATE.with(|s| s.borrow_mut().studio_opacity = v);
                }
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            let dragging = STATE.with(|s| s.borrow().dragging_sb);
            if dragging {
                let h = rc.bottom - rc.top;
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    let total_h = content_total_height(s.page, s.search.trim().is_empty(), visible_cards(&s).len());
                    let view_h = (h - 108).max(100);
                    let max_scroll = (total_h - view_h).max(0);
                    let track_top = 78;
                    let track_h = (h - 36 - track_top).max(40) as f32;
                    let frac = ((y - track_top) as f32 / track_h).clamp(0.0, 1.0);
                    s.scroll = (frac * max_scroll as f32).round() as i32;
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            let h = hit_test(rc.right, rc.bottom, x, y);
            // Clickable "System" breadcrumb on the Display sub-page
            if STATE.with(|s| s.borrow().page == Page::Display)
                && x >= SIDEBAR_W + 24
                && x <= SIDEBAR_W + 132
                && y >= 22
                && y <= 62
            {
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.page = Page::System;
                    s.scroll = 0;
                    s.status_note.clear();
                });
                refresh_state(hwnd);
                return 0;
            }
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
        WM_LBUTTONUP => {
            let was_drag = STATE.with(|s| {
                let mut s = s.borrow_mut();
                let d = s.dragging_sb || s.dragging_slider != 0;
                s.dragging_sb = false;
                s.dragging_slider = 0;
                d
            });
            if was_drag {
                ReleaseCapture();
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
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
            if x >= rc.right - 18 && y >= 74 && y < rc.bottom - 30 {
                let can_scroll = STATE.with(|s| {
                    let s = s.borrow();
                    let total_h = content_total_height(s.page, s.search.trim().is_empty(), visible_cards(&s).len());
                    total_h > (rc.bottom - rc.top - 108).max(100)
                });
                if can_scroll {
                    STATE.with(|s| {
                        let mut s = s.borrow_mut();
                        s.dragging_sb = true;
                        let total_h = content_total_height(s.page, s.search.trim().is_empty(), visible_cards(&s).len());
                        let view_h = (rc.bottom - rc.top - 108).max(100);
                        let max_scroll = (total_h - view_h).max(0);
                        let track_top = 78;
                        let track_h = (rc.bottom - rc.top - 36 - track_top).max(40) as f32;
                        let frac = ((y - track_top) as f32 / track_h).clamp(0.0, 1.0);
                        s.scroll = (frac * max_scroll as f32).round() as i32;
                    });
                    SetCapture(hwnd);
                    InvalidateRect(hwnd, null_mut(), FALSE);
                    return 0;
                }
            }
            let h = hit_test(rc.right, rc.bottom, x, y);
            // Clickable "System" breadcrumb on the Display sub-page
            if STATE.with(|s| s.borrow().page == Page::Display)
                && x >= SIDEBAR_W + 24
                && x <= SIDEBAR_W + 132
                && y >= 22
                && y <= 62
            {
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.page = Page::System;
                    s.scroll = 0;
                    s.status_note.clear();
                });
                refresh_state(hwnd);
                return 0;
            }
            if h == HIT_WIN_MIN {
                ShowWindow(hwnd, SW_MINIMIZE);
                return 0;
            }
            if h == HIT_WIN_MAX {
                if IsZoomed(hwnd) != 0 { ShowWindow(hwnd, SW_RESTORE); } else { ShowWindow(hwnd, SW_MAXIMIZE); }
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            if h == HIT_WIN_CLOSE {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
                return 0;
            }
            if h <= HIT_STUDIO_PRESET_BASE && h > HIT_STUDIO_PRESET_BASE - 4 {
                let idx = (HIT_STUDIO_PRESET_BASE - h) as usize;
                STATE.with(|s| s.borrow_mut().studio_preset = idx);
                let mut f = load_ferrum_settings();
                let (rim_name, dark_mode, note) = match idx {
                    0 => ("ice", true, "Preset: Sapphire Aurora"),
                    1 => ("gold", true, "Preset: Solar Amber"),
                    2 => ("emerald", true, "Preset: Emerald Prism"),
                    _ => ("ice", false, "Preset: Arctic Pearl (Light)"),
                };
                f.rim = rim_name.to_string();
                save_ferrum_settings(&f);
                let v = if dark_mode { 0u32 } else { 1u32 };
                reg_write_dword(HKEY_CURRENT_USER, PERSONALIZE_KEY, "AppsUseLightTheme", v);
                reg_write_dword(HKEY_CURRENT_USER, PERSONALIZE_KEY, "SystemUsesLightTheme", v);
                broadcast_setting_change("ImmersiveColorSet");
                STATE.with(|s| s.borrow_mut().status_note = note.to_string());
                refresh_state(hwnd);
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            if h == HIT_STUDIO_BLUR || h == HIT_STUDIO_OPACITY {
                let scroll = STATE.with(|s| s.borrow().scroll);
                let sr = studio_rects(rc.right, scroll);
                let is_blur = h == HIT_STUDIO_BLUR;
                let track = if is_blur { sr.blur_track } else { sr.opacity_track };
                let frac = ((x - track.left) as f32 / (track.right - track.left).max(1) as f32).clamp(0.0, 1.0);
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.dragging_slider = if is_blur { 1 } else { 2 };
                    if is_blur {
                        s.studio_blur_px = (8.0 + frac * 40.0).round() as i32;
                    } else {
                        s.studio_opacity = (20.0 + frac * 65.0).round() as i32;
                    }
                });
                SetCapture(hwnd);
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            if h == HIT_STUDIO_RIM_GLOW {
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.studio_rim_glow = !s.studio_rim_glow;
                    s.status_note = format!("Specular Rim Glow {}", if s.studio_rim_glow { "On" } else { "Off" });
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            if h == HIT_STUDIO_GRAIN {
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.studio_grain = !s.studio_grain;
                    s.status_note = format!("Micro-grain Texture {}", if s.studio_grain { "On" } else { "Off" });
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            if h == HIT_STUDIO_LAYOUT_FLOAT || h == HIT_STUDIO_LAYOUT_FULL {
                let floating = h == HIT_STUDIO_LAYOUT_FLOAT;
                let mut f = load_ferrum_settings();
                f.island = floating;
                f.dock = false;
                save_ferrum_settings(&f);
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.studio_floating = floating;
                    s.status_note = format!("Taskbar Layout: {}", if floating { "Tri-Glass Floating" } else { "Full-Width" });
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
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
                            s.scroll = 0;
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
                        broadcast_setting_change("ImmersiveColorSet");
                        STATE.with(|s| s.borrow_mut().status_note = format!("Accent set to {}", name));
                        refresh_state(hwnd);
                    }
                } else if h <= HIT_CARD_BASE && h > HIT_CARD_BASE - 2500 {
                    let vi = (HIT_CARD_BASE - h) as usize;
                    let action = STATE.with(|s| {
                        let s = s.borrow();
                        visible_cards(&s).get(vi).map(|(_, c)| c.action.clone())
                    });
                    if let Some(act) = action {
                        let note = match act {
                            CardAction::ToggleDark => {
                                let next = if is_dark_theme() { 1 } else { 0 };
                                reg_write_dword(HKEY_CURRENT_USER, PERSONALIZE_KEY, "AppsUseLightTheme", next);
                                reg_write_dword(HKEY_CURRENT_USER, PERSONALIZE_KEY, "SystemUsesLightTheme", next);
                                broadcast_setting_change("ImmersiveColorSet");
                                if next == 0 { "Dark mode enabled" } else { "Light mode enabled" }
                            }
                            CardAction::ToggleTransparency => {
                                let next = if transparency_enabled() { 0 } else { 1 };
                                reg_write_dword(HKEY_CURRENT_USER, PERSONALIZE_KEY, "EnableTransparency", next);
                                broadcast_setting_change("ImmersiveColorSet");
                                if next == 1 { "Transparency effects enabled" } else { "Transparency effects disabled" }
                            }
                            CardAction::ToggleNotifications => {
                                let next = if notifications_enabled() { 0 } else { 1 };
                                reg_write_dword(HKEY_CURRENT_USER, NOTIF_KEY, "ToastEnabled", next);
                                if next == 1 { "Notifications enabled" } else { "Notifications muted" }
                            }
                            CardAction::ToggleDesktopIcons => {
                                let next = if desktop_icons_shown() { 1 } else { 0 };
                                reg_write_dword(HKEY_CURRENT_USER, EXPLORER_ADV_KEY, "HideIcons", next);
                                // Tell Explorer's SHELLDLL_DefView to toggle icons immediately.
                                let progman = FindWindowW(wide("Progman").as_ptr(), null_mut());
                                let mut def_view = FindWindowExW(
                                    progman,
                                    null_mut(),
                                    wide("SHELLDLL_DefView").as_ptr(),
                                    null_mut(),
                                );
                                if def_view.is_null() {
                                    let mut worker = FindWindowExW(
                                        null_mut(),
                                        null_mut(),
                                        wide("WorkerW").as_ptr(),
                                        null_mut(),
                                    );
                                    while !worker.is_null() {
                                        let cand = FindWindowExW(
                                            worker,
                                            null_mut(),
                                            wide("SHELLDLL_DefView").as_ptr(),
                                            null_mut(),
                                        );
                                        if !cand.is_null() {
                                            def_view = cand;
                                            break;
                                        }
                                        worker = FindWindowExW(
                                            null_mut(),
                                            worker,
                                            wide("WorkerW").as_ptr(),
                                            null_mut(),
                                        );
                                    }
                                }
                                if !def_view.is_null() {
                                    PostMessageW(def_view, WM_COMMAND, 0x7402, 0);
                                }
                                broadcast_setting_change("ShellState");
                                SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null_mut(), null_mut());
                                if next == 0 { "Desktop icons shown" } else { "Desktop icons hidden" }
                            }
                            CardAction::ToggleShowExt => {
                                let next = if show_ext_enabled() { 1 } else { 0 };
                                reg_write_dword(HKEY_CURRENT_USER, EXPLORER_ADV_KEY, "HideFileExt", next);
                                SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null_mut(), null_mut());
                                if next == 0 { "File extensions shown" } else { "File extensions hidden" }
                            }
                            CardAction::ToggleShowHidden => {
                                let next = if show_hidden_enabled() { 2 } else { 1 };
                                reg_write_dword(HKEY_CURRENT_USER, EXPLORER_ADV_KEY, "Hidden", next);
                                SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null_mut(), null_mut());
                                if next == 1 { "Hidden files shown" } else { "Hidden files hidden" }
                            }
                            CardAction::ToggleAutostart => {
                                let next = !autostart_enabled();
                                set_autostart(next);
                                if next { "Ferrum autostart enabled" } else { "Ferrum autostart disabled" }
                            }
                            CardAction::ToggleTaskbarAutohide => {
                                let mut fs = load_ferrum_settings();
                                fs.autohide = !fs.autohide;
                                save_ferrum_settings(&fs);
                                if fs.autohide { "Taskbar auto-hide on" } else { "Taskbar auto-hide off" }
                            }
                            CardAction::ToggleTaskbarAlignLeft => {
                                let mut fs = load_ferrum_settings();
                                fs.align = if fs.align == "left" { "center".into() } else { "left".into() };
                                save_ferrum_settings(&fs);
                                if fs.align == "left" { "Taskbar aligned left" } else { "Taskbar centered" }
                            }
                            CardAction::ToggleTaskbarWidgets => {
                                let mut fs = load_ferrum_settings();
                                fs.widgets = !fs.widgets;
                                save_ferrum_settings(&fs);
                                if fs.widgets { "Widgets button shown" } else { "Widgets button hidden" }
                            }
                            CardAction::ToggleTaskbarTaskView => {
                                let mut fs = load_ferrum_settings();
                                fs.taskview = !fs.taskview;
                                save_ferrum_settings(&fs);
                                if fs.taskview { "Task View button shown" } else { "Task View button hidden" }
                            }
                            CardAction::ToggleTrayTool(id) => {
                                let mut list = tray_tools_enabled();
                                if let Some(pos) = list.iter().position(|t| t == id) {
                                    if list.len() <= 1 {
                                        "At least one Quick Tool stays enabled"
                                    } else {
                                        list.remove(pos);
                                        save_tray_tools(&list);
                                        match id {
                                            "snip" => "Snip tool hidden",
                                            "files" => "Files tool hidden",
                                            "tasks" => "Tasks tool hidden",
                                            "cleaner" => "Cleaner tool hidden",
                                            _ => "Settings tool hidden",
                                        }
                                    }
                                } else {
                                    list.push(id.to_string());
                                    save_tray_tools(&list);
                                    match id {
                                        "snip" => "Snip tool shown",
                                        "files" => "Files tool shown",
                                        "tasks" => "Tasks tool shown",
                                        "cleaner" => "Cleaner tool shown",
                                        _ => "Settings tool shown",
                                    }
                                }
                            }
                            CardAction::CycleTrayToolOrder => {
                                let mut list = tray_tools_enabled();
                                if list.len() > 1 {
                                    list.rotate_left(1);
                                    save_tray_tools(&list);
                                    let names: Vec<&str> = list
                                        .iter()
                                        .map(|t| match t.as_str() {
                                            "snip" => "Snip",
                                            "files" => "Files",
                                            "tasks" => "Tasks",
                                            "cleaner" => "Cleaner",
                                            _ => "Settings",
                                        })
                                        .collect();
                                    STATE.with(|s| {
                                        s.borrow_mut().status_note =
                                            format!("Quick Tools order: {}", names.join(" \u{2192} "));
                                    });
                                }
                                ""
                            }
                            CardAction::ToggleIslandMode => {
                                let mut fs = load_ferrum_settings();
                                fs.island = !fs.island;
                                save_ferrum_settings(&fs);
                                if fs.island { "Ferrum Triple-Island bar enabled" } else { "Ferrum Triple-Island bar disabled" }
                            }
                            CardAction::CycleRimPreset => {
                                let mut fs = load_ferrum_settings();
                                fs.rim = match fs.rim.as_str() {
                                    "rust" => "ice",
                                    "ice" => "gold",
                                    "gold" => "emerald",
                                    _ => "rust",
                                }.to_string();
                                save_ferrum_settings(&fs);
                                let border = rim::dwm_border_color();
                                let _ = DwmSetWindowAttribute(
                                    hwnd,
                                    34,
                                    &border as *const u32 as *const core::ffi::c_void,
                                    4,
                                );
                                match fs.rim.as_str() {
                                    "ice" => "Edge rim: Cool Ice",
                                    "gold" => "Edge rim: Midnight Gold",
                                    "emerald" => "Edge rim: Emerald",
                                    _ => "Edge rim: Forged Rust",
                                }
                            }
                            CardAction::ToggleDockMode => {
                                let mut fs = load_ferrum_settings();
                                fs.island = false;
                                fs.dock = !fs.dock;
                                save_ferrum_settings(&fs);
                                if fs.dock { "macOS floating dock enabled" } else { "Windows 11 full-width taskbar enabled" }
                            }
                            CardAction::ToggleProxy => {
                                let next = if proxy_enabled() { 0 } else { 1 };
                                reg_write_dword(HKEY_CURRENT_USER, PROXY_KEY, "ProxyEnable", next);
                                broadcast_setting_change("Internet Settings");
                                if next == 1 { "Manual proxy enabled" } else { "Manual proxy disabled" }
                            }
                            CardAction::ToggleClock24h => {
                                let next_24 = !clock_24h_enabled();
                                reg_write_string(HKEY_CURRENT_USER, INTL_KEY, "sShortTime", if next_24 { "HH:mm" } else { "h:mm tt" });
                                broadcast_setting_change("intl");
                                if next_24 { "24-hour clock enabled" } else { "12-hour clock enabled" }
                            }
                            CardAction::ToggleClockSeconds => {
                                let next = if clock_seconds_enabled() { 0 } else { 1 };
                                reg_write_dword(HKEY_CURRENT_USER, EXPLORER_ADV_KEY, "ShowSecondsInSystemClock", next);
                                broadcast_setting_change("TraySettings");
                                if next == 1 { "Clock seconds shown" } else { "Clock seconds hidden" }
                            }
                            CardAction::ToggleClipboardHistory => {
                                let next = if clipboard_history_enabled() { 0 } else { 1 };
                                reg_write_dword(HKEY_CURRENT_USER, CLIP_KEY, "EnableClipboardHistory", next);
                                if next == 1 { "Clipboard history enabled" } else { "Clipboard history disabled" }
                            }
                            CardAction::ToggleAdvertisingId => {
                                let next = if advertising_id_enabled() { 0 } else { 1 };
                                reg_write_dword(HKEY_CURRENT_USER, ADV_ID_KEY, "Enabled", next);
                                if next == 1 { "Advertising ID enabled" } else { "Advertising ID disabled" }
                            }
                            CardAction::MuteVolume => {
                                keybd_event(VK_VOLUME_MUTE as u8, 0, 0, 0);
                                keybd_event(VK_VOLUME_MUTE as u8, 0, KEYEVENTF_KEYUP, 0);
                                "Toggled system volume mute"
                            }
                            CardAction::VolumeDown => {
                                keybd_event(VK_VOLUME_DOWN as u8, 0, 0, 0);
                                keybd_event(VK_VOLUME_DOWN as u8, 0, KEYEVENTF_KEYUP, 0);
                                "Volume lowered"
                            }
                            CardAction::VolumeUp => {
                                keybd_event(VK_VOLUME_UP as u8, 0, 0, 0);
                                keybd_event(VK_VOLUME_UP as u8, 0, KEYEVENTF_KEYUP, 0);
                                "Volume raised"
                            }
                            CardAction::ToggleWindowAnimations => {
                                let next = !window_animations_enabled();
                                set_window_animations(next);
                                if next { "Window animations enabled" } else { "Window animations disabled" }
                            }
                            CardAction::ToggleConsent(cap, _label) => {
                                let next = !consent_allowed(cap);
                                set_consent(cap, next);
                                if next { "Permission allowed" } else { "Permission denied" }
                            }
                            CardAction::ToggleSwapMouse => {
                                let next = !mouse_buttons_swapped();
                                SwapMouseButton(if next { 1 } else { 0 });
                                if next { "Primary mouse button swapped (Left-handed)" } else { "Primary mouse button restored (Right-handed)" }
                            }
                            CardAction::StepMouseSpeed(delta) => {
                                let cur = mouse_speed() as i32;
                                let next = (cur + delta).clamp(1, 20) as u32;
                                set_mouse_speed(next);
                                STATE.with(|s| {
                                    s.borrow_mut().status_note = format!("Mouse pointer speed set to {} / 20", next);
                                });
                                ""
                            }
                            CardAction::ToggleAlwaysScrollbars => {
                                let next_always = !always_show_scrollbars();
                                reg_write_dword(
                                    HKEY_CURRENT_USER,
                                    ACCESS_KEY,
                                    "DynamicScrollbars",
                                    if next_always { 0 } else { 1 },
                                );
                                broadcast_setting_change("Accessibility");
                                if next_always { "Scrollbars always shown" } else { "Scrollbars auto-hide enabled" }
                            }
                            CardAction::ToggleGameMode => {
                                let next = if game_mode_enabled() { 0 } else { 1 };
                                reg_write_dword(HKEY_CURRENT_USER, GAMEBAR_KEY, "AutoGameModeEnabled", next);
                                if next == 1 { "Game Mode enabled" } else { "Game Mode disabled" }
                            }
                            CardAction::ToggleGameBar => {
                                let next = if game_bar_enabled() { 0 } else { 1 };
                                reg_write_dword(HKEY_CURRENT_USER, GAMEDVR_KEY, "AppCaptureEnabled", next);
                                if next == 1 { "Xbox Game Bar enabled" } else { "Xbox Game Bar disabled" }
                            }
                            CardAction::CycleWallpaper => {
                                let msg = cycle_next_wallpaper();
                                STATE.with(|s| s.borrow_mut().status_note = msg);
                                ""
                            }
                            CardAction::CyclePowerPlan => {
                                static HIGH_PERF: std::sync::atomic::AtomicBool =
                                    std::sync::atomic::AtomicBool::new(false);
                                let hp = !HIGH_PERF.load(std::sync::atomic::Ordering::Relaxed);
                                HIGH_PERF.store(hp, std::sync::atomic::Ordering::Relaxed);
                                let guid = if hp {
                                    "/setactive 8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c"
                                } else {
                                    "/setactive 381b4222-f694-41f0-9685-ff5bb260df2e"
                                };
                                ShellExecuteW(
                                    null_mut(),
                                    wide("open").as_ptr(),
                                    wide("powercfg.exe").as_ptr(),
                                    wide(guid).as_ptr(),
                                    null_mut(),
                                    SW_HIDE,
                                );
                                if hp { "Power plan: High performance" } else { "Power plan: Balanced" }
                            }
                            CardAction::CycleScreenTimeout => {
                                static STEP: std::sync::atomic::AtomicU8 =
                                    std::sync::atomic::AtomicU8::new(0);
                                let st = (STEP.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1) % 3;
                                let (arg, lbl) = match st {
                                    0 => ("/change monitor-timeout-ac 10", "Screen timeout: 10 minutes"),
                                    1 => ("/change monitor-timeout-ac 30", "Screen timeout: 30 minutes"),
                                    _ => ("/change monitor-timeout-ac 0", "Screen timeout: Never"),
                                };
                                ShellExecuteW(
                                    null_mut(),
                                    wide("open").as_ptr(),
                                    wide("powercfg.exe").as_ptr(),
                                    wide(arg).as_ptr(),
                                    null_mut(),
                                    SW_HIDE,
                                );
                                lbl
                            }
                            CardAction::PickScale => {
                                let anchor = STATE.with(|s| {
                                    let s = s.borrow();
                                    card_rect_for(s.page, s.search.trim().is_empty(), rc.right, vi, s.scroll)
                                });
                                let cur = current_scale_pct();
                                let scales = [100u32, 125, 150, 175];
                                let items: Vec<(String, bool)> = scales
                                    .iter()
                                    .map(|&pct| {
                                        let lbl = if pct == 100 {
                                            "100% (Recommended)".to_string()
                                        } else {
                                            format!("{}%", pct)
                                        };
                                        (lbl, pct == cur)
                                    })
                                    .collect();
                                if let Some(pick) = show_dropdown(hwnd, anchor, &items) {
                                    let msg = apply_scale_pct(scales[pick]);
                                    STATE.with(|s| s.borrow_mut().status_note = msg);
                                }
                                ""
                            }
                            CardAction::CheckUpdates => {
                                ShellExecuteW(
                                    null_mut(),
                                    wide("open").as_ptr(),
                                    wide("UsoClient.exe").as_ptr(),
                                    wide("StartInteractiveScan").as_ptr(),
                                    null_mut(),
                                    SW_HIDE,
                                );
                                "Windows Update scan started (UsoClient)"
                            }
                            CardAction::ToggleNightLight => {
                                let next = !NIGHT_LIGHT_ON.load(std::sync::atomic::Ordering::Relaxed);
                                if apply_night_light(next) {
                                    NIGHT_LIGHT_ON.store(next, std::sync::atomic::Ordering::Relaxed);
                                    if next { "Night light turned on" } else { "Night light turned off" }
                                } else {
                                    "Night light not supported on this display"
                                }
                            }
                            CardAction::CycleResolution => {
                                let anchor = STATE.with(|s| {
                                    let s = s.borrow();
                                    card_rect_for(s.page, s.search.trim().is_empty(), rc.right, vi, s.scroll)
                                });
                                let (modes, cur) = list_resolutions();
                                let items: Vec<(String, bool)> = modes
                                    .iter()
                                    .map(|&(mw, mh)| {
                                        let lbl = if (mw, mh) == modes[0] {
                                            format!("{} × {} (Recommended)", mw, mh)
                                        } else {
                                            format!("{} × {}", mw, mh)
                                        };
                                        (lbl, (mw, mh) == cur)
                                    })
                                    .collect();
                                if let Some(pick) = show_dropdown(hwnd, anchor, &items) {
                                    let (nw, nh) = modes[pick];
                                    let msg = apply_resolution(nw, nh);
                                    STATE.with(|s| s.borrow_mut().status_note = msg);
                                }
                                ""
                            }
                            CardAction::CycleOrientation => {
                                let anchor = STATE.with(|s| {
                                    let s = s.borrow();
                                    card_rect_for(s.page, s.search.trim().is_empty(), rc.right, vi, s.scroll)
                                });
                                let cur = current_orientation();
                                let items: Vec<(String, bool)> = (0u32..4)
                                    .map(|o| (orientation_label(o).to_string(), o == cur))
                                    .collect();
                                if let Some(pick) = show_dropdown(hwnd, anchor, &items) {
                                    let msg = apply_orientation(pick as u32);
                                    STATE.with(|s| s.borrow_mut().status_note = msg);
                                }
                                ""
                            }
                            CardAction::CycleRefreshRate => {
                                let anchor = STATE.with(|s| {
                                    let s = s.borrow();
                                    card_rect_for(s.page, s.search.trim().is_empty(), rc.right, vi, s.scroll)
                                });
                                let (freqs, cur) = list_refresh_rates();
                                let items: Vec<(String, bool)> = freqs
                                    .iter()
                                    .map(|&f| (format!("{} Hz", f), f == cur))
                                    .collect();
                                if let Some(pick) = show_dropdown(hwnd, anchor, &items) {
                                    let msg = apply_refresh_rate(freqs[pick]);
                                    STATE.with(|s| s.borrow_mut().status_note = msg);
                                }
                                ""
                            }
                            CardAction::ToggleFastMenus => {
                                let next_fast = !fast_menu_enabled();
                                reg_write_string(
                                    HKEY_CURRENT_USER,
                                    DESKTOP_KEY,
                                    "MenuShowDelay",
                                    if next_fast { "0" } else { "400" },
                                );
                                broadcast_setting_change("Desktop");
                                if next_fast { "Instant menu response enabled (0ms)" } else { "Default menu delay restored (400ms)" }
                            }
                            CardAction::ToggleZeroStartupDelay => {
                                let next_zero = !zero_startup_delay_enabled();
                                reg_write_dword(
                                    HKEY_CURRENT_USER,
                                    SERIALIZE_KEY,
                                    "StartupDelayInMSec",
                                    if next_zero { 0 } else { 10000 },
                                );
                                if next_zero { "Zero boot startup delay enabled" } else { "Default boot startup delay restored" }
                            }
                            CardAction::LockPc => {
                                ShellExecuteW(
                                    null_mut(),
                                    wide("open").as_ptr(),
                                    wide("rundll32.exe").as_ptr(),
                                    wide("user32.dll,LockWorkStation").as_ptr(),
                                    null_mut(),
                                    SW_HIDE,
                                );
                                "Locking PC..."
                            }
                            CardAction::FlushDns => {
                                ShellExecuteW(
                                    null_mut(),
                                    wide("open").as_ptr(),
                                    wide("ipconfig.exe").as_ptr(),
                                    wide("/flushdns").as_ptr(),
                                    null_mut(),
                                    SW_HIDE,
                                );
                                "DNS cache flushed"
                            }
                            CardAction::RunCmd(exe, args) => {
                                let (real_exe, real_args) = if exe.to_ascii_lowercase().ends_with(".cpl") {
                                    ("control.exe", exe)
                                } else {
                                    (exe, args)
                                };
                                let wa = if real_args.is_empty() { None } else { Some(wide(real_args)) };
                                let show = if real_exe.eq_ignore_ascii_case("UsoClient.exe") {
                                    SW_HIDE
                                } else {
                                    SW_SHOWNORMAL
                                };
                                ShellExecuteW(
                                    null_mut(),
                                    wide("open").as_ptr(),
                                    wide(real_exe).as_ptr(),
                                    wa.as_ref().map(|v| v.as_ptr()).unwrap_or(null_mut()),
                                    null_mut(),
                                    show,
                                );
                                if real_exe.eq_ignore_ascii_case("UsoClient.exe") {
                                    "Triggered Windows Update install (UsoClient)"
                                } else {
                                    ""
                                }
                            }
                            CardAction::CopySpecs => {
                                let specs = STATE.with(|s| {
                                    let i = &s.borrow().info;
                                    format!(
                                        "Device: {}\nOS: {}\nCPU: {}\nRAM: {:.1} GB ({:.1} GB free)\nC: Drive: {:.1} GB free of {:.1} GB",
                                        i.pc_name, i.os_name, i.cpu, i.ram_total_gb, i.ram_avail_gb, i.disk_free_gb, i.disk_total_gb
                                    )
                                });
                                copy_text_to_clipboard(&specs);
                                "Device specs copied to clipboard"
                            }
                            CardAction::UninstallApp(app_name, cmd) => {
                                let anchor = STATE.with(|s| {
                                    let s = s.borrow();
                                    card_rect_for(s.page, s.search.trim().is_empty(), rc.right, vi, s.scroll)
                                });
                                let opts = vec![
                                    ("Uninstall".to_string(), false),
                                    ("Open Programs and Features".to_string(), false),
                                ];
                                if let Some(pick) = show_dropdown(hwnd, anchor, &opts) {
                                    if pick == 0 {
                                        let fixed_cmd = if cmd.to_ascii_lowercase().contains("msiexec") && cmd.contains("/I") {
                                            cmd.replace("/I", "/X")
                                        } else {
                                            cmd.clone()
                                        };
                                        let args = format!("/s /c \"{}\"", fixed_cmd);
                                        let rc_sh = ShellExecuteW(
                                            hwnd,
                                            wide("open").as_ptr(),
                                            wide("cmd.exe").as_ptr(),
                                            wide(&args).as_ptr(),
                                            null_mut(),
                                            SW_HIDE,
                                        ) as isize;
                                        if rc_sh <= 32 {
                                            ShellExecuteW(
                                                hwnd,
                                                wide("open").as_ptr(),
                                                wide("control.exe").as_ptr(),
                                                wide("appwiz.cpl").as_ptr(),
                                                null_mut(),
                                                SW_SHOWNORMAL,
                                            );
                                        }
                                        STATE.with(|s| {
                                            s.borrow_mut().status_note =
                                                format!("Launching uninstaller for {}", app_name);
                                        });
                                    } else {
                                        ShellExecuteW(
                                            hwnd,
                                            wide("open").as_ptr(),
                                            wide("control.exe").as_ptr(),
                                            wide("appwiz.cpl").as_ptr(),
                                            null_mut(),
                                            SW_SHOWNORMAL,
                                        );
                                    }
                                }
                                ""
                            }
                            CardAction::OpenUri(u) => {
                                open_uri(u);
                                ""
                            }
                            CardAction::LaunchTool(exe) => {
                                launch_tool(exe);
                                ""
                            }
                            CardAction::GoPage(p) => {
                                STATE.with(|s| {
                                    let mut s = s.borrow_mut();
                                    s.page = p;
                                    s.scroll = 0;
                                    s.search.clear();
                                    s.status_note.clear();
                                });
                                ""
                            }
                        };
                        if !note.is_empty() {
                            STATE.with(|s| s.borrow_mut().status_note = note.into());
                        }
                        refresh_state(hwnd);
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
                    s.scroll = 0;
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
            STATE.with(|s| s.borrow_mut().scroll = 0);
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
        let mut h_lg: HICON = null_mut();
        let mut h_sm: HICON = null_mut();
        let _ = ExtractIconExW(
            wide("C:\\Windows\\System32\\imageres.dll").as_ptr(),
            109,
            &mut h_lg,
            &mut h_sm,
            1,
        );
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: h_lg,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null_mut(),
            lpszClassName: cls.as_ptr(),
            hIconSm: h_sm,
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            0,
            cls.as_ptr(),
            wide("Glass Studio Settings").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            980,
            680,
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
