//! Own Start menu.
//!
//! A dark, rounded popup anchored above the Start button: a search field, a
//! scrollable grid of every shortcut in the Start Menu Programs folders, an
//! alphabetical all-apps list, and a footer with the user name and a power
//! button that locks, signs out, shuts down or restarts the machine.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::rc::Rc;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED, SE_SHUTDOWN_NAME,
    TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows_sys::Win32::System::Shutdown::{
    ExitWindowsEx, LockWorkStation, EWX_FORCEIFHUNG, EWX_LOGOFF, EWX_REBOOT, EWX_SHUTDOWN,
    SHTDN_REASON_FLAG_PLANNED, SHTDN_REASON_MAJOR_OTHER, SHTDN_REASON_MINOR_OTHER,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::System::WindowsProgramming::GetUserNameW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::canvas::Canvas;
use crate::glyphs;
use crate::icons::AppIcon;
use crate::state::{try_with_state, AppState, StartApp};
use crate::util::*;

const WM_MOUSELEAVE: u32 = 0x02A3;

const PANEL_WIDTH: i32 = 780;
const PANEL_MAX_HEIGHT: i32 = 720;

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

const HOVER_NONE: i32 = -1;
const HOVER_SEARCH: i32 = -2;
const HOVER_ALL: i32 = -3;
const HOVER_POWER: i32 = -4;
const HOVER_SETTINGS: i32 = -5;
const HOVER_DOCS: i32 = -6;
const HOVER_DOWNLOADS: i32 = -7;
const HOVER_NETWORK: i32 = -10;
const HOVER_PERSONAL: i32 = -11;
const HOVER_PROFILE: i32 = -12;
const HOVER_EXPLORER: i32 = -8;
const HOVER_OPEN_MATCH: i32 = -9;
const HOVER_WEB_SEARCH: i32 = -13;
const HOVER_REC_BASE: i32 = 10000;
const HOVER_CAT_BASE: i32 = 20000;
const HOVER_POPUP_BASE: i32 = 30000;
const HOVER_SETTING_BASE: i32 = 40000;

const SEARCH_SETTINGS: &[(&str, &str, &str)] = &[
    ("display", "Display settings", "ms-settings:display"),
    ("sound", "Sound settings", "ms-settings:sound"),
    ("volume", "Volume mixer", "ms-settings:apps-volume"),
    ("bluetooth", "Bluetooth & devices", "ms-settings:bluetooth"),
    ("wifi", "Wi-Fi settings", "ms-settings:network-wifi"),
    ("network", "Network & internet", "ms-settings:network"),
    ("update", "Windows Update", "ms-settings:windowsupdate"),
    ("apps", "Installed apps", "ms-settings:appsfeatures"),
    ("personalization", "Personalization", "ms-settings:personalization"),
    ("theme", "Themes", "ms-settings:themes"),
    ("taskbar", "Taskbar settings", "ms-settings:taskbar"),
    ("power", "Power & battery", "ms-settings:powersleep"),
    ("storage", "Storage", "ms-settings:storagesense"),
    ("account", "Your info", "ms-settings:yourinfo"),
    ("time", "Date & time", "ms-settings:dateandtime"),
    ("privacy", "Privacy & security", "ms-settings:privacy"),
    ("night light", "Night light", "ms-settings:nightlight"),
    ("notifications", "Notifications", "ms-settings:notifications"),
];

fn matching_settings(query: &str) -> Vec<(&'static str, &'static str)> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    SEARCH_SETTINGS
        .iter()
        .filter(|(kw, title, _)| kw.contains(&q) || title.to_lowercase().contains(&q))
        .take(3)
        .map(|(_, title, uri)| (*title, *uri))
        .collect()
}

fn web_search_rect(lay: &Layout, scale: f64) -> RECT {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let split = lay.content.left + ((lay.content.right - lay.content.left) * 52) / 100;
    let rx = split + px(24);
    let right = lay.content.right - px(24);
    RECT {
        left: rx,
        top: lay.content.bottom - px(52),
        right,
        bottom: lay.content.bottom - px(16),
    }
}

fn setting_rect_at(lay: &Layout, scale: f64, idx: usize) -> RECT {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let split = lay.content.left + ((lay.content.right - lay.content.left) * 52) / 100;
    let rx = split + px(24);
    let right = lay.content.right - px(24);
    let top = lay.content.top + px(252) + idx as i32 * px(38);
    RECT {
        left: rx,
        top,
        right,
        bottom: top + px(34),
    }
}

const CAT_NAMES: [&str; 4] = [
    "Productivity",
    "Developer Tools",
    "Other",
    "Utilities & Tools",
];

use std::sync::{Mutex, OnceLock};

/// Real recently opened files from `%APPDATA%\Microsoft\Windows\Recent`.
fn recent_files() -> &'static Mutex<Vec<(String, String)>> {
    static RECENT: OnceLock<Mutex<Vec<(String, String)>>> = OnceLock::new();
    RECENT.get_or_init(|| Mutex::new(Vec::new()))
}

fn load_recent_files() {
    let Ok(appdata) = std::env::var("APPDATA") else {
        return;
    };
    let dir = PathBuf::from(appdata).join("Microsoft\\Windows\\Recent");
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut items: Vec<(std::time::SystemTime, String, String)> = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()).map(|s| s.eq_ignore_ascii_case("lnk")) != Some(true) {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let label = stem.trim();
        if label.is_empty() || label.starts_with('.') {
            continue;
        }
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        if let Some(p) = path.to_str() {
            items.push((mtime, label.to_string(), p.to_string()));
        }
    }
    items.sort_by(|a, b| b.0.cmp(&a.0));
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (_, name, path) in items {
        let key = name.to_lowercase();
        if seen.insert(key) {
            out.push((name, path));
            if out.len() >= 3 {
                break;
            }
        }
    }
    if let Ok(mut guard) = recent_files().lock() {
        *guard = out;
    }
}

fn recent_file_at(slot: usize) -> Option<(String, String)> {
    recent_files().lock().ok().and_then(|g| g.get(slot).cloned())
}

/// Currently open category filter in `ViewMode::List` (0 = none, 1..=4 = category).
static SELECTED_CAT: AtomicU8 = AtomicU8::new(0);
/// True when the user clicked the Start menu search pill or started typing.
static SEARCH_FOCUSED: AtomicBool = AtomicBool::new(false);
/// Keyboard-selected result index in Search / List mode.
static SELECTED_MATCH: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// Classify a Start menu app into one of the four Windows 11 25H2 categories:
/// 0 = Productivity, 1 = Developer Tools, 2 = Other, 3 = Utilities & Tools.
fn app_category(key: &str) -> u8 {
    if [
        "antigravity",
        "visual studio",
        "vscode",
        "vs code",
        "android studio",
        "git",
        "wsl",
        "docker",
        "mariadb",
        "mysql",
        "postgres",
        "terminal",
        "powershell",
        "command prompt",
        "python",
        "node",
        "rust",
        "cargo",
        "cc switch",
        "minimax",
        "t3 code",
        "filezilla",
        "heidisql",
        "postman",
        "sdk",
        "cmake",
        "jdk",
        "mingw",
    ]
    .iter()
    .any(|kw| key.contains(kw))
    {
        return 1;
    }
    if [
        "word",
        "excel",
        "powerpoint",
        "outlook",
        "onenote",
        "teams",
        "office",
        "mail",
        "calendar",
        "notepad",
        "sticky",
        "pdf",
        "libreoffice",
        "chrome",
        "edge",
        "brave",
        "firefox",
        "file explorer",
        "remote desktop",
        "acrobat",
        "obsidian",
        "notion",
    ]
    .iter()
    .any(|kw| key.contains(kw))
    {
        return 0;
    }
    if [
        "settings",
        "control panel",
        "task manager",
        "snipping",
        "calculator",
        "character map",
        "administrative",
        "computer management",
        "component services",
        "defrag",
        "dfrgui",
        "disk",
        "registry",
        "paint",
        "photos",
        "camera",
        "sound",
        "defender",
        "security",
        "winrar",
        "7-zip",
        "system",
        "services",
        "event viewer",
        "resource monitor",
        "performance",
        "odbc",
        "recovery",
        "windows backup",
        "magnifier",
        "narrator",
        "on-screen",
    ]
    .iter()
    .any(|kw| key.contains(kw))
    {
        return 3;
    }
    2
}

pub enum StartAction {
    None,
    Launch(String),
    Power,
    Profile,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ViewMode {
    Grid,
    List,
}

struct Layout {
    search: RECT,
    all_btn: RECT,
    heading: RECT,
    content: RECT,
    rec_heading: RECT,
    rec_content: RECT,
    cat_heading: RECT,
    cat_content: RECT,
    footer: RECT,
    docs: RECT,
    downloads: RECT,
    network: RECT,
    personal: RECT,
    explorer: RECT,
    settings: RECT,
    power: RECT,
    avatar: RECT,
    name_rect: RECT,
    pad: i32,
    grid_cols: i32,
    cell_w: i32,
    cell_h: i32,
    row_h: i32,
}

pub unsafe fn create(hinstance: HINSTANCE) -> HWND {
    let class_name = wide("TaskbarRustStart");
    let wnd_class = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: null_mut(),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        hbrBackground: null_mut(),
        lpszMenuName: null_mut(),
        lpszClassName: class_name.as_ptr(),
        hIconSm: null_mut(),
    };
    RegisterClassExW(&wnd_class);

    CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        class_name.as_ptr(),
        wide("Start").as_ptr(),
        WS_POPUP,
        0,
        0,
        PANEL_WIDTH,
        PANEL_MAX_HEIGHT,
        null_mut(),
        null_mut(),
        hinstance,
        null_mut(),
    )
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            try_with_state(|st| paint(hwnd, st));
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEMOVE => {
            let (x, y) = point(lparam);
            try_with_state(|st| on_mouse_move(st, x, y));
            let mut tme: TRACKMOUSEEVENT = std::mem::zeroed();
            tme.cbSize = std::mem::size_of::<TRACKMOUSEEVENT>() as u32;
            tme.dwFlags = TME_LEAVE;
            tme.hwndTrack = hwnd;
            TrackMouseEvent(&mut tme);
            0
        }
        WM_MOUSELEAVE => {
            try_with_state(|st| {
                if st.start.hover != HOVER_NONE {
                    st.start.hover = HOVER_NONE;
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
            });
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = point(lparam);
            let action = try_with_state(|st| on_left_down(st, x, y));
            match action {
                Some(StartAction::Launch(p)) => launch(&p),
                Some(StartAction::Power) => power_menu(hwnd),
                Some(StartAction::Profile) => profile_menu(hwnd),
                Some(StartAction::None) | None => {}
            }
            0
        }
        WM_RBUTTONDOWN => {
            let (x, y) = point(lparam);
            let target = try_with_state(|st| right_click_target(st, x, y)).flatten();
            match target {
                Some(RightTarget::App(name, path)) => app_context_menu(hwnd, &name, &path),
                Some(RightTarget::Recent(path)) => recent_context_menu(hwnd, &path),
                None => {}
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = (((wparam >> 16) & 0xFFFF) as u16 as i16) as i32;
            try_with_state(|st| on_wheel(st, delta));
            0
        }
        WM_SETCURSOR => {
            let hover = try_with_state(|st| st.start.hover).unwrap_or(HOVER_NONE);
            if hover == HOVER_SEARCH {
                SetCursor(LoadCursorW(null_mut(), IDC_IBEAM));
                1
            } else if hover != HOVER_NONE {
                SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                1
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_KEYDOWN => {
            let action = try_with_state(|st| on_key_down(st, wparam as u16));
            if let Some(StartAction::Launch(p)) = action {
                launch(&p);
            }
            0
        }
        WM_CHAR => {
            try_with_state(|st| on_char(st, wparam as u32));
            0
        }
        WM_ACTIVATE => {
            let active = (wparam as u32 & 0xFFFF) != 0;
            if !active {
                try_with_state(|st| hide_external(st));
            }
            0
        }
        WM_CLOSE => {
            try_with_state(|st| hide(st));
            0
        }
        WM_DESTROY => {
            try_with_state(|st| {
                st.start.visible = false;
                st.start.hwnd = null_mut();
            });
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn point(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam as u32 & 0xFFFF) as i32 as i16 as i32;
    let y = ((lparam as u32 >> 16) & 0xFFFF) as i32 as i16 as i32;
    (x, y)
}

fn point_in(rect: &RECT, x: i32, y: i32) -> bool {
    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
}

fn scale_of(st: &AppState) -> f64 {
    st.bars
        .get(st.start.bar)
        .map(|b| b.scale)
        .unwrap_or(1.0)
        .max(0.5)
}

fn compute_layout(width: i32, height: i32, scale: f64) -> Layout {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let margin = px(32);
    let search = RECT {
        left: margin,
        top: px(22),
        right: width - margin,
        bottom: px(58),
    };
    let footer_h = px(60);
    let footer = RECT {
        left: 0,
        top: height - footer_h,
        right: width,
        bottom: height,
    };
    let heading = RECT {
        left: margin,
        top: px(74),
        right: width - px(160),
        bottom: px(100),
    };
    let all_btn = RECT {
        left: width - margin - px(108),
        top: px(72),
        right: width - margin,
        bottom: px(100),
    };
    let pad = px(8);
    let grid_cols = 6;
    let content = RECT {
        left: px(24),
        top: px(102),
        right: width - px(24),
        bottom: px(352),
    };
    let rec_heading = RECT {
        left: margin,
        top: px(360),
        right: width - margin,
        bottom: px(384),
    };
    let rec_content = RECT {
        left: margin,
        top: px(390),
        right: width - margin,
        bottom: px(496),
    };
    let cat_heading = RECT {
        left: margin,
        top: px(504),
        right: width - margin,
        bottom: px(528),
    };
    let cat_content = RECT {
        left: margin,
        top: px(534),
        right: width - margin,
        bottom: (footer.top - px(10)).max(px(546)),
    };
    let cy = footer.top + footer_h / 2;
    let avatar_s = px(30);
    let avatar = RECT {
        left: margin,
        top: cy - avatar_s / 2,
        right: margin + avatar_s,
        bottom: cy - avatar_s / 2 + avatar_s,
    };
    let btn_s = px(34);
    let gap = px(8);
    let power = RECT {
        left: width - margin - btn_s,
        top: cy - btn_s / 2,
        right: width - margin,
        bottom: cy - btn_s / 2 + btn_s,
    };
    let settings = RECT {
        left: power.left - gap - btn_s,
        top: cy - btn_s / 2,
        right: power.left - gap,
        bottom: cy - btn_s / 2 + btn_s,
    };
    let explorer = RECT {
        left: settings.left - gap - btn_s,
        top: cy - btn_s / 2,
        right: settings.left - gap,
        bottom: cy - btn_s / 2 + btn_s,
    };
    let personal = RECT {
        left: explorer.left - gap - btn_s,
        top: cy - btn_s / 2,
        right: explorer.left - gap,
        bottom: cy - btn_s / 2 + btn_s,
    };
    let network = RECT {
        left: personal.left - gap - btn_s,
        top: cy - btn_s / 2,
        right: personal.left - gap,
        bottom: cy - btn_s / 2 + btn_s,
    };
    let downloads = RECT {
        left: network.left - gap - btn_s,
        top: cy - btn_s / 2,
        right: network.left - gap,
        bottom: cy - btn_s / 2 + btn_s,
    };
    let docs = RECT {
        left: downloads.left - gap - btn_s,
        top: cy - btn_s / 2,
        right: downloads.left - gap,
        bottom: cy - btn_s / 2 + btn_s,
    };
    let name_rect = RECT {
        left: avatar.right + px(12),
        top: footer.top,
        right: docs.left - px(12),
        bottom: footer.bottom,
    };
    let cell_w = ((content.right - content.left - pad * 2) / grid_cols).max(px(40));
    let cell_h = px(80);
    let row_h = px(40);

    Layout {
        search,
        all_btn,
        heading,
        content,
        rec_heading,
        rec_content,
        cat_heading,
        cat_content,
        footer,
        docs,
        downloads,
        network,
        personal,
        explorer,
        settings,
        power,
        avatar,
        name_rect,
        pad,
        grid_cols,
        cell_w,
        cell_h,
        row_h,
    }
}

fn view_mode(st: &AppState) -> ViewMode {
    if !st.start.query.is_empty() || (st.start.all_apps && SELECTED_CAT.load(Ordering::Relaxed) == 0)
    {
        ViewMode::List
    } else {
        ViewMode::Grid
    }
}

/// Centered floating category popup card rect (matches Windows 11 25H2).
fn cat_popup_rect(width: i32, height: i32, scale: f64) -> RECT {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let pw = px(520).min(width - px(48));
    let ph = px(440).min(height - px(120));
    let left = (width - pw) / 2;
    let top = (height - ph) / 2 - px(10);
    RECT {
        left,
        top,
        right: left + pw,
        bottom: top + ph,
    }
}

/// Rect of the "Open" button inside the right-hand Search preview pane.
fn search_open_rect(lay: &Layout, scale: f64) -> RECT {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let split = lay.content.left + ((lay.content.right - lay.content.left) * 52) / 100;
    let rx = split + px(24);
    let rw = lay.content.right - px(24) - rx;
    let btn_w = px(112).min(rw);
    let btn_x = rx + (rw - btn_w) / 2;
    RECT {
        left: btn_x,
        top: lay.content.top + px(176),
        right: btn_x + btn_w,
        bottom: lay.content.top + px(210),
    }
}

fn app_matches_filter(app: &StartApp, q: &str, cat: u8) -> bool {
    if !q.is_empty() {
        return app.key.contains(q);
    }
    if cat > 0 {
        return app_category(&app.key) == (cat - 1);
    }
    true
}

/// Unfiltered app lookup used by the background Grid view so opening a
/// floating Category popup never scrambles the Pinned/Recommended apps behind it.
fn raw_app_idx(st: &AppState, pos: usize) -> Option<usize> {
    if pos < st.start.apps.len() {
        Some(pos)
    } else {
        None
    }
}

fn match_count(st: &AppState) -> usize {
    let q = st.start.query.to_lowercase();
    let cat = SELECTED_CAT.load(Ordering::Relaxed);
    if q.is_empty() && cat == 0 {
        st.start.apps.len()
    } else {
        st.start
            .apps
            .iter()
            .filter(|a| app_matches_filter(a, &q, cat))
            .count()
    }
}

/// App index of the pos-th visible item in the current view.
fn match_at(st: &AppState, pos: usize) -> Option<usize> {
    let q = st.start.query.to_lowercase();
    let cat = SELECTED_CAT.load(Ordering::Relaxed);
    if q.is_empty() && cat == 0 {
        return if pos < st.start.apps.len() {
            Some(pos)
        } else {
            None
        };
    }
    let mut n = 0usize;
    for (i, app) in st.start.apps.iter().enumerate() {
        if app_matches_filter(app, &q, cat) {
            if n == pos {
                return Some(i);
            }
            n += 1;
        }
    }
    None
}

fn max_scroll(lay: &Layout, mode: ViewMode, count: usize) -> i32 {
    match mode {
        // The Grid view shows fixed Pinned (6x3), Recommended (3x2) and All
        // category sections, so it must never scroll or drift hit-testing.
        ViewMode::Grid => 0,
        ViewMode::List => {
            let total = count as i32 * lay.row_h + lay.pad * 2;
            let view_h = lay.content.bottom - lay.content.top;
            (total - view_h).max(0)
        }
    }
}

fn item_at(lay: &Layout, st: &AppState, x: i32, y: i32, count: usize) -> Option<usize> {
    if count == 0 || !point_in(&lay.content, x, y) {
        return None;
    }
    let left = lay.content.left + lay.pad;
    let right = lay.content.right - lay.pad;
    if x < left || x >= right {
        return None;
    }
    let scroll = if view_mode(st) == ViewMode::List {
        st.start.scroll
    } else {
        0
    };
    let ry = y - lay.content.top - lay.pad + scroll;
    if ry < 0 {
        return None;
    }
    match view_mode(st) {
        ViewMode::Grid => {
            let col = (x - left) / lay.cell_w;
            if col < 0 || col >= lay.grid_cols {
                return None;
            }
            let row = ry / lay.cell_h;
            let pos = row * lay.grid_cols + col;
            if pos >= 0 && (pos as usize) < count {
                Some(pos as usize)
            } else {
                None
            }
        }
        ViewMode::List => {
            let row = ry / lay.row_h;
            if row >= 0 && (row as usize) < count {
                Some(row as usize)
            } else {
                None
            }
        }
    }
}

unsafe fn layout_for(hwnd: HWND, st: &AppState) -> Option<(i32, i32, Layout)> {
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut client);
    let width = client.right - client.left;
    let height = client.bottom - client.top;
    if width <= 0 || height <= 0 {
        return None;
    }
    let mut lay = compute_layout(width, height, scale_of(st));
    if view_mode(st) == ViewMode::List {
        lay.content.bottom = (lay.footer.top - (8.0 * scale_of(st)).round() as i32)
            .max(lay.content.top + 40);
    }
    Some((width, height, lay))
}

fn rec_all_btn(lay: &Layout, scale: f64) -> RECT {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    RECT {
        left: lay.rec_heading.right - px(92),
        top: lay.rec_heading.top - px(2),
        right: lay.rec_heading.right,
        bottom: lay.rec_heading.bottom + px(2),
    }
}

fn hit(lay: &Layout, st: &AppState, x: i32, y: i32) -> i32 {
    let scale = scale_of(st);
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let active_cat = SELECTED_CAT.load(Ordering::Relaxed);

    // Floating Category Popup intercepts hits while open.
    if active_cat > 0 && st.start.query.is_empty() {
        let mut client_w = 0;
        let mut client_h = 0;
        unsafe {
            let mut rc: RECT = std::mem::zeroed();
            if GetClientRect(st.start.hwnd, &mut rc) != 0 {
                client_w = rc.right - rc.left;
                client_h = rc.bottom - rc.top;
            }
        }
        if client_w > 0 && client_h > 0 {
            let pr = cat_popup_rect(client_w, client_h, scale);
            if !point_in(&pr, x, y) {
                return HOVER_NONE;
            }
            let grid_l = pr.left + px(24);
            let grid_r = pr.right - px(24);
            let grid_t = pr.top + px(68);
            let cell_w = ((grid_r - grid_l) / 4).max(1);
            let cell_h = px(92);
            if x >= grid_l && x < grid_r && y >= grid_t && y < pr.bottom - px(16) {
                let col = (x - grid_l) / cell_w;
                let row = (y - grid_t) / cell_h;
                if (0..4).contains(&col) && row >= 0 {
                    let pos = (row * 4 + col) as usize;
                    if pos < match_count(st).min(12) {
                        return HOVER_POPUP_BASE + pos as i32;
                    }
                }
            }
            return HOVER_NONE;
        }
    }

    if point_in(&lay.search, x, y) {
        return HOVER_SEARCH;
    }
    if !st.start.query.is_empty() {
        if point_in(&search_open_rect(lay, scale), x, y) && match_count(st) > 0 {
            return HOVER_OPEN_MATCH;
        }
        let s_matches = matching_settings(&st.start.query);
        for i in 0..s_matches.len() {
            if point_in(&setting_rect_at(lay, scale, i), x, y) {
                return HOVER_SETTING_BASE + i as i32;
            }
        }
        if point_in(&web_search_rect(lay, scale), x, y) {
            return HOVER_WEB_SEARCH;
        }
        let split = lay.content.left + ((lay.content.right - lay.content.left) * 52) / 100;
        if x >= lay.content.left && x < split && y >= lay.content.top && y < lay.content.bottom {
            let count = match_count(st);
            let ry = y - lay.content.top - px(28) + st.start.scroll;
            if ry >= 0 {
                let pos = (ry / lay.row_h.max(1)) as usize;
                if pos < count {
                    return pos as i32;
                }
            }
        }
        return HOVER_NONE;
    }
    if st.start.query.is_empty() && point_in(&lay.all_btn, x, y) {
        return HOVER_ALL;
    }
    if view_mode(st) == ViewMode::Grid
        && st.start.query.is_empty()
        && point_in(&rec_all_btn(lay, scale_of(st)), x, y)
    {
        return HOVER_ALL;
    }
    if point_in(&lay.avatar, x, y) || point_in(&lay.name_rect, x, y) {
        return HOVER_PROFILE;
    }
    if point_in(&lay.docs, x, y) {
        return HOVER_DOCS;
    }
    if point_in(&lay.downloads, x, y) {
        return HOVER_DOWNLOADS;
    }
    if point_in(&lay.network, x, y) {
        return HOVER_NETWORK;
    }
    if point_in(&lay.personal, x, y) {
        return HOVER_PERSONAL;
    }
    if point_in(&lay.explorer, x, y) {
        return HOVER_EXPLORER;
    }
    if point_in(&lay.settings, x, y) {
        return HOVER_SETTINGS;
    }
    if point_in(&lay.power, x, y) {
        return HOVER_POWER;
    }
    let count = match_count(st);
    let mode = view_mode(st);
    if mode == ViewMode::Grid {
        let pinned_count = count.min(18);
        if let Some(pos) = item_at(lay, st, x, y, pinned_count) {
            return pos as i32;
        }
        // Recommended 3x2 section: row 0 = apps (18..21), row 1 = real recent files (0..3).
        if point_in(&lay.rec_content, x, y) {
            let rec_w = (lay.rec_content.right - lay.rec_content.left) / 3;
            let rec_h = (lay.rec_content.bottom - lay.rec_content.top) / 2;
            if rec_w > 0 && rec_h > 0 {
                let col = (x - lay.rec_content.left) / rec_w;
                let row = (y - lay.rec_content.top) / rec_h;
                if (0..3).contains(&col) && (0..2).contains(&row) {
                    let slot = (row * 3 + col) as usize;
                    if row == 1 && recent_file_at(col as usize).is_some() {
                        return HOVER_REC_BASE + 500 + col;
                    }
                    let idx = 18 + slot;
                    if idx < count {
                        return HOVER_REC_BASE + idx as i32;
                    }
                }
            }
        }
        // All category cards: hit-test each of the 4 cards individually.
        if point_in(&lay.cat_content, x, y) {
            let gap = (12.0 * scale_of(st)).round() as i32;
            let card_w = ((lay.cat_content.right - lay.cat_content.left - gap * 3) / 4).max(1);
            let rel = x - lay.cat_content.left;
            let idx = rel / (card_w + gap);
            if (0..4).contains(&idx) {
                return HOVER_CAT_BASE + idx;
            }
        }
        if point_in(&lay.cat_heading, x, y) {
            return HOVER_ALL;
        }
    } else if let Some(pos) = item_at(lay, st, x, y, count) {
        return pos as i32;
    }
    HOVER_NONE
}

/// Open the Start menu above the Start button, or close it when open.
pub fn toggle(st: &mut AppState, bar_index: usize) {
    unsafe {
        if st.start.hwnd.is_null() {
            return;
        }
        if st.start.visible {
            hide(st);
            return;
        }
        // A click on the bar moves activation away from the menu first, which
        // closes it; that same click must not reopen it straight away.
        let now = GetTickCount64();
        if st.start.hidden_at != 0 && now.saturating_sub(st.start.hidden_at) < 300 {
            st.start.hidden_at = 0;
            return;
        }
        st.start.hidden_at = 0;
        show(st, bar_index);
    }
}

/// Toggle the Start menu from the Windows key. A key press is never the tail
/// of a dismissal, so the click-reopen guard does not apply; other popups are
/// put away first, like a click on the Start button does.
pub fn toggle_from_key(st: &mut AppState, bar_index: usize) {
    unsafe {
        if st.start.hwnd.is_null() {
            return;
        }
        if st.start.visible {
            hide(st);
            return;
        }
        crate::preview::hide(st);
        crate::jump::dismiss(st);
        crate::tray::dismiss(st);
        crate::widgets::hide(st);
        crate::search::hide(st);
        st.start.hidden_at = 0;
        // A key press does not hand us the foreground the way a click on the
        // bar does, so unlock SetForegroundWindow before showing the menu.
        crate::util::press_keys(&[VK_MENU]);
        show(st, bar_index);
    }
}

pub fn hide(st: &mut AppState) {
    if st.start.visible {
        unsafe {
            ShowWindow(st.start.hwnd, SW_HIDE);
        }
        st.start.visible = false;
    }
    st.start.hover = HOVER_NONE;
}

fn hide_external(st: &mut AppState) {
    if st.start.visible {
        hide(st);
        st.start.hidden_at = unsafe { GetTickCount64() };
    }
}

pub unsafe fn show(st: &mut AppState, bar_index: usize) {
    if bar_index >= st.bars.len() {
        return;
    }
    ensure_loaded(st);
    load_recent_files();
    crate::search::hide(st);
    st.start.bar = bar_index;
    st.start.query.clear();
    SELECTED_CAT.store(0, Ordering::Relaxed);
    SEARCH_FOCUSED.store(false, Ordering::Relaxed);
    st.start.all_apps = false;
    st.start.scroll = 0;
    st.start.hover = HOVER_NONE;
    st.start.visible = true;

    let bar = &st.bars[bar_index];
    let scale = bar.scale.max(0.5);
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let bar_rect = bar.rc_shown;
    let work = bar.rc_work;

    let width = px(PANEL_WIDTH);
    let avail = (bar_rect.top - work.top - px(12)).max(px(260));
    let height = px(PANEL_MAX_HEIGHT).min(avail);
    let mut x = if st.align_left {
        work.left + px(12)
    } else {
        // Real Windows 11 centers the Start menu on the monitor when centered.
        work.left + (work.right - work.left - width) / 2
    };
    let min_x = work.left + px(8);
    let max_x = work.right - width - px(8);
    if max_x >= min_x {
        x = x.clamp(min_x, max_x);
    }
    let mut y = bar_rect.top - height - px(12);
    if y < work.top + px(8) {
        y = work.top + px(8);
    }

    let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, px(10) * 2, px(10) * 2);
    if !region.is_null() {
        SetWindowRgn(st.start.hwnd, region, TRUE);
    }
    SetWindowPos(
        st.start.hwnd,
        HWND_TOPMOST,
        x,
        y,
        width,
        height,
        SWP_SHOWWINDOW,
    );
    ShowWindow(st.start.hwnd, SW_SHOW);
    SetForegroundWindow(st.start.hwnd);
    SetFocus(st.start.hwnd);
    InvalidateRect(st.start.hwnd, null_mut(), FALSE);
}

/// Ensure the app list is populated; used by the Start menu and by Search.
pub unsafe fn ensure_apps_loaded(st: &mut AppState) {
    ensure_loaded(st);
    merge_pending_uwp_apps(st);
}

static UWP_REFRESH_STARTED: AtomicBool = AtomicBool::new(false);
static UWP_PENDING: std::sync::Mutex<Option<Vec<(String, String)>>> = std::sync::Mutex::new(None);

fn uwp_cache_path() -> Option<PathBuf> {
    std::env::var("APPDATA")
        .ok()
        .map(|a| PathBuf::from(a).join("winrust-taskbar").join("uwp-apps.tsv"))
}

fn load_uwp_cache() -> Vec<(String, String)> {
    let Some(path) = uwp_cache_path() else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| {
            let (name, app_id) = line.split_once('\t')?;
            let name = name.trim();
            let app_id = app_id.trim();
            if name.is_empty() || app_id.is_empty() {
                return None;
            }
            Some((name.to_string(), format!("shell:AppsFolder\\{}", app_id)))
        })
        .collect()
}

fn spawn_uwp_refresh() {
    if UWP_REFRESH_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                "Get-StartApps | Where-Object { $_.AppID -like '*!*' } | ForEach-Object { $_.Name + [char]9 + $_.AppID }",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        let Ok(out) = out else {
            return;
        };
        if !out.status.success() {
            return;
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        let mut parsed: Vec<(String, String)> = Vec::new();
        let mut cache_lines: Vec<String> = Vec::new();
        for line in stdout.lines() {
            let Some((name, app_id)) = line.split_once('\t') else {
                continue;
            };
            let name = name.trim();
            let app_id = app_id.trim();
            if name.is_empty() || app_id.is_empty() {
                continue;
            }
            cache_lines.push(format!("{}\t{}", name, app_id));
            parsed.push((name.to_string(), format!("shell:AppsFolder\\{}", app_id)));
        }
        if !parsed.is_empty() {
            if let Some(cache) = uwp_cache_path() {
                if let Some(parent) = cache.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(cache, cache_lines.join("\n"));
            }
            if let Ok(mut pending) = UWP_PENDING.lock() {
                *pending = Some(parsed);
            }
        }
    });
}

fn merge_pending_uwp_apps(st: &mut AppState) {
    let items = {
        let Ok(mut pending) = UWP_PENDING.lock() else {
            return;
        };
        pending.take()
    };
    let Some(items) = items else {
        return;
    };
    let mut seen: HashSet<String> = st.start.apps.iter().map(|a| a.key.clone()).collect();
    let mut added = false;
    for (name, path) in items {
        let key = name.to_lowercase();
        if !seen.insert(key.clone()) {
            continue;
        }
        st.start.apps.push(StartApp {
            name,
            key,
            path,
            icon: None,
            icon_tried: false,
        });
        added = true;
    }
    if added {
        st.start.apps.truncate(800);
    }
}

/// Enumerate every shortcut in the per-user and all-users Start Menu folders,
/// Desktop shortcuts, and cached Microsoft Store / UWP apps.
unsafe fn ensure_loaded(st: &mut AppState) {
    if st.start.loaded {
        return;
    }
    st.start.loaded = true;
    st.start.user = user_name();

    let mut raw: Vec<(String, String)> = Vec::new();
    if let Ok(appdata) = std::env::var("APPDATA") {
        let dir = PathBuf::from(appdata).join("Microsoft\\Windows\\Start Menu\\Programs");
        collect_shortcuts(&dir, &mut raw, 0);
    }
    if let Ok(programdata) = std::env::var("ProgramData") {
        let dir = PathBuf::from(programdata).join("Microsoft\\Windows\\Start Menu\\Programs");
        collect_shortcuts(&dir, &mut raw, 0);
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let dir = PathBuf::from(profile).join("Desktop");
        collect_shortcuts(&dir, &mut raw, 6);
    }
    if let Ok(public) = std::env::var("PUBLIC") {
        let dir = PathBuf::from(public).join("Desktop");
        collect_shortcuts(&dir, &mut raw, 6);
    }
    raw.extend(load_uwp_cache());
    spawn_uwp_refresh();

    let mut seen: HashSet<String> = HashSet::new();
    let mut apps: Vec<StartApp> = Vec::new();
    // Place the user's pinned taskbar apps first so Pinned matches their real
    // Windows 11 taskbar (Start_Layout = 1, "More pins").
    for pin in &st.pins {
        let key = pin.label.to_lowercase();
        if !seen.insert(key.clone()) {
            continue;
        }
        apps.push(StartApp {
            name: pin.label.clone(),
            key,
            path: pin.path.clone(),
            icon: pin.icon.clone(),
            icon_tried: pin.icon.is_some(),
        });
    }
    let mut rest: Vec<StartApp> = Vec::new();
    for (name, path) in raw {
        let key = name.to_lowercase();
        // Skip noisy shortcut items (manuals, uninstallers, readme, help docs)
        // so Pinned, Recommended and All stay clean like Windows 11.
        if key.contains("uninstall")
            || key.contains("manual")
            || key.contains("readme")
            || key.contains("release notes")
            || key.contains("documentation")
            || key.ends_with(" help")
            || key == "help"
            || key.contains("website")
            || key.contains("changelog")
        {
            continue;
        }
        if !seen.insert(key.clone()) {
            continue;
        }
        rest.push(StartApp {
            name,
            key,
            path,
            icon: None,
            icon_tried: false,
        });
    }
    rest.sort_by(|a, b| a.key.cmp(&b.key));
    apps.extend(rest);
    apps.truncate(800);
    st.start.apps = apps;
}

fn collect_shortcuts(dir: &Path, out: &mut Vec<(String, String)>, depth: usize) {
    if depth > 6 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let file_name = entry.file_name();
        let fname = file_name.to_string_lossy();
        if path.is_dir() {
            if fname.eq_ignore_ascii_case("Startup") {
                continue;
            }
            collect_shortcuts(&path, out, depth + 1);
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();
        if ext != "lnk" && ext != "url" && ext != "appref-ms" {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let label = stem.trim();
        if label.is_empty() {
            continue;
        }
        let low = label.to_lowercase();
        if low.contains("uninstall")
            || low.starts_with("unins")
            || low.contains("readme")
            || low.contains("release notes")
        {
            continue;
        }
        if let Some(p) = path.to_str() {
            out.push((label.to_string(), p.to_string()));
        }
    }
}

unsafe fn user_name() -> String {
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    if GetUserNameW(buf.as_mut_ptr(), &mut len) != 0 && len > 1 {
        String::from_utf16_lossy(&buf[..(len as usize - 1)])
    } else {
        "User".to_string()
    }
}

pub fn app_icon_for(st: &mut AppState, idx: usize) -> (String, Option<Rc<AppIcon>>) {
    let app = match st.start.apps.get_mut(idx) {
        Some(app) => app,
        None => return (String::new(), None),
    };
    if !app.icon_tried {
        app.icon_tried = true;
        app.icon = AppIcon::for_shell_path(&app.path);
    }
    (app.name.clone(), app.icon.clone())
}

pub unsafe fn on_mouse_move(st: &mut AppState, x: i32, y: i32) {
    let hwnd = st.start.hwnd;
    let Some((_, _, lay)) = layout_for(hwnd, st) else {
        return;
    };
    let h = hit(&lay, st, x, y);
    if h != st.start.hover {
        st.start.hover = h;
        InvalidateRect(hwnd, null_mut(), FALSE);
    }
}

pub unsafe fn on_left_down(st: &mut AppState, x: i32, y: i32) -> StartAction {
    let hwnd = st.start.hwnd;
    let Some((_, _, lay)) = layout_for(hwnd, st) else {
        return StartAction::None;
    };
    let h = hit(&lay, st, x, y);
    // Clicking outside the floating Category popup closes just the popup.
    if SELECTED_CAT.load(Ordering::Relaxed) > 0 && st.start.query.is_empty() && h == HOVER_NONE {
        SELECTED_CAT.store(0, Ordering::Relaxed);
        st.start.all_apps = false;
        st.start.hover = HOVER_NONE;
        InvalidateRect(hwnd, null_mut(), FALSE);
        return StartAction::None;
    }
    match h {
        HOVER_OPEN_MATCH => {
            let count = match_count(st);
            let sel = (SELECTED_MATCH.load(Ordering::Relaxed).max(0) as usize)
                .min(count.saturating_sub(1));
            if let Some(app_idx) = match_at(st, sel) {
                let path = st.start.apps[app_idx].path.clone();
                hide(st);
                return StartAction::Launch(path);
            }
        }
        HOVER_WEB_SEARCH => {
            let q = st.start.query.trim().replace(' ', "+");
            hide(st);
            if !q.is_empty() {
                open_uri(&format!("https://www.bing.com/search?q={}", q));
            }
        }
        p if (HOVER_SETTING_BASE..HOVER_SETTING_BASE + 100).contains(&p) => {
            let idx = (p - HOVER_SETTING_BASE) as usize;
            let s_matches = matching_settings(&st.start.query);
            if let Some((_, uri)) = s_matches.get(idx) {
                hide(st);
                open_uri(uri);
            }
        }
        p if (HOVER_POPUP_BASE..HOVER_REC_BASE.max(HOVER_POPUP_BASE + 1000)).contains(&p) => {
            let pos = (p - HOVER_POPUP_BASE) as usize;
            if let Some(app_idx) = match_at(st, pos) {
                let path = st.start.apps[app_idx].path.clone();
                hide(st);
                return StartAction::Launch(path);
            }
        }
        HOVER_SEARCH => {
            // Focus the inline search pill visually and for keyboard input.
            SEARCH_FOCUSED.store(true, Ordering::Relaxed);
            SetForegroundWindow(hwnd);
            SetFocus(hwnd);
            InvalidateRect(hwnd, null_mut(), FALSE);
        }
        HOVER_ALL => {
            SELECTED_CAT.store(0, Ordering::Relaxed);
            st.start.all_apps = !st.start.all_apps;
            st.start.scroll = 0;
            st.start.hover = HOVER_NONE;
            InvalidateRect(hwnd, null_mut(), FALSE);
        }
        c if (HOVER_CAT_BASE..HOVER_CAT_BASE + 4).contains(&c) => {
            let cat_idx = (c - HOVER_CAT_BASE) as u8;
            SELECTED_CAT.store(cat_idx + 1, Ordering::Relaxed);
            st.start.all_apps = false;
            st.start.scroll = 0;
            st.start.hover = HOVER_NONE;
            InvalidateRect(hwnd, null_mut(), FALSE);
        }
        HOVER_DOCS => {
            hide(st);
            if let Ok(profile) = std::env::var("USERPROFILE") {
                open_explorer(&format!("{}\\Documents", profile));
            } else {
                open_explorer("shell:Personal");
            }
        }
        HOVER_DOWNLOADS => {
            hide(st);
            if let Ok(profile) = std::env::var("USERPROFILE") {
                open_explorer(&format!("{}\\Downloads", profile));
            } else {
                open_explorer("shell:Downloads");
            }
        }
        HOVER_NETWORK => {
            hide(st);
            open_explorer("shell:NetworkPlacesFolder");
        }
        HOVER_PERSONAL => {
            hide(st);
            if let Ok(profile) = std::env::var("USERPROFILE") {
                open_explorer(&profile);
            }
        }
        HOVER_EXPLORER => {
            hide(st);
            crate::launch_winrust_explorer();
        }
        HOVER_SETTINGS => {
            hide(st);
            open_uri("ms-settings:");
        }
        HOVER_PROFILE => {
            return StartAction::Profile;
        }
        HOVER_POWER => {
            // The modal menu pumps messages, so release the state borrow
            // before showing it.
            return StartAction::Power;
        }
        p if p >= HOVER_REC_BASE + 500 && p < HOVER_REC_BASE + 600 => {
            let slot = (p - HOVER_REC_BASE - 500) as usize;
            if let Some((_, path)) = recent_file_at(slot) {
                hide(st);
                return StartAction::Launch(path);
            }
        }
        p if p >= HOVER_REC_BASE => {
            let idx = (p - HOVER_REC_BASE) as usize;
            if let Some(app_idx) = match_at(st, idx) {
                let path = st.start.apps[app_idx].path.clone();
                hide(st);
                return StartAction::Launch(path);
            }
        }
        p if p >= 0 => {
            if let Some(app_idx) = match_at(st, p as usize) {
                let path = st.start.apps[app_idx].path.clone();
                hide(st);
                return StartAction::Launch(path);
            }
        }
        _ => {}
    }
    StartAction::None
}

pub fn on_wheel(st: &mut AppState, delta: i32) {
    unsafe {
        let hwnd = st.start.hwnd;
        let Some((_, _, lay)) = layout_for(hwnd, st) else {
            return;
        };
        let mode = view_mode(st);
        if mode == ViewMode::Grid {
            st.start.scroll = 0;
            return;
        }
        let count = match_count(st);
        let max = max_scroll(&lay, mode, count);
        if max <= 0 {
            st.start.scroll = 0;
            return;
        }
        let step = if mode == ViewMode::Grid {
            lay.cell_h
        } else {
            lay.row_h
        };
        let steps = if delta > 0 {
            (delta + 119) / 120
        } else {
            -((-delta + 119) / 120)
        };
        st.start.scroll = (st.start.scroll - steps * step).clamp(0, max);
        st.start.hover = HOVER_NONE;
        InvalidateRect(hwnd, null_mut(), FALSE);
    }
}

pub unsafe fn on_key_down(st: &mut AppState, vk: u16) -> StartAction {
    match vk {
        VK_ESCAPE => {
            if !st.start.query.is_empty() {
                st.start.query.clear();
                st.start.scroll = 0;
                st.start.hover = HOVER_NONE;
                SELECTED_MATCH.store(0, Ordering::Relaxed);
                InvalidateRect(st.start.hwnd, null_mut(), FALSE);
            } else if SELECTED_CAT.load(Ordering::Relaxed) > 0 {
                SELECTED_CAT.store(0, Ordering::Relaxed);
                st.start.all_apps = false;
                st.start.hover = HOVER_NONE;
                InvalidateRect(st.start.hwnd, null_mut(), FALSE);
            } else {
                hide(st);
            }
        }
        VK_RETURN => {
            if !st.start.query.is_empty() {
                let count = match_count(st);
                let sel = (SELECTED_MATCH.load(Ordering::Relaxed).max(0) as usize)
                    .min(count.saturating_sub(1));
                if let Some(app_idx) = match_at(st, sel) {
                    let path = st.start.apps[app_idx].path.clone();
                    hide(st);
                    return StartAction::Launch(path);
                }
            }
        }
        VK_DOWN => {
            if !st.start.query.is_empty() {
                let count = match_count(st) as i32;
                if count > 0 {
                    let cur = SELECTED_MATCH.load(Ordering::Relaxed);
                    let next = (cur + 1).clamp(0, count - 1);
                    SELECTED_MATCH.store(next, Ordering::Relaxed);
                    InvalidateRect(st.start.hwnd, null_mut(), FALSE);
                }
            } else {
                on_wheel(st, -120);
            }
        }
        VK_UP => {
            if !st.start.query.is_empty() {
                let count = match_count(st) as i32;
                if count > 0 {
                    let cur = SELECTED_MATCH.load(Ordering::Relaxed);
                    let next = (cur - 1).clamp(0, count - 1);
                    SELECTED_MATCH.store(next, Ordering::Relaxed);
                    InvalidateRect(st.start.hwnd, null_mut(), FALSE);
                }
            } else {
                on_wheel(st, 120);
            }
        }
        _ => {}
    }
    StartAction::None
}

pub fn on_char(st: &mut AppState, ch: u32) {
    unsafe {
        let hwnd = st.start.hwnd;
        if ch == 8 {
            if st.start.query.pop().is_some() {
                st.start.scroll = 0;
                st.start.hover = HOVER_NONE;
                SELECTED_MATCH.store(0, Ordering::Relaxed);
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            return;
        }
        if ch == 13 || ch == 27 || ch < 32 {
            return;
        }
        if let Some(c) = char::from_u32(ch) {
            if st.start.query.chars().count() < 64 {
                SEARCH_FOCUSED.store(true, Ordering::Relaxed);
                st.start.query.push(c);
                st.start.scroll = 0;
                st.start.hover = HOVER_NONE;
                SELECTED_MATCH.store(0, Ordering::Relaxed);
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
        }
    }
}

enum RightTarget {
    App(String, String),
    Recent(String),
}

unsafe fn right_click_target(st: &AppState, x: i32, y: i32) -> Option<RightTarget> {
    let (_, _, lay) = layout_for(st.start.hwnd, st)?;
    let h = hit(&lay, st, x, y);
    if h >= HOVER_POPUP_BASE && h < HOVER_REC_BASE.max(HOVER_POPUP_BASE + 1000) {
        let cat = SELECTED_CAT.load(Ordering::Relaxed);
        let pos = (h - HOVER_POPUP_BASE) as usize;
        if cat > 0 {
            let target_cat = cat - 1;
            if let Some(app_idx) = (0..st.start.apps.len())
                .filter(|&i| app_category(&st.start.apps[i].key) == target_cat)
                .nth(pos)
            {
                let app = &st.start.apps[app_idx];
                return Some(RightTarget::App(app.name.clone(), app.path.clone()));
            }
        }
        return None;
    }
    if h >= HOVER_REC_BASE && h < HOVER_REC_BASE + 100 {
        let rec_idx = (h - HOVER_REC_BASE) as usize;
        if let Some((_, path)) = recent_file_at(rec_idx) {
            return Some(RightTarget::Recent(path));
        }
        return None;
    }
    if h >= 0 {
        let mode = view_mode(st);
        let app_idx = if mode == ViewMode::Grid {
            raw_app_idx(st, h as usize)
        } else {
            match_at(st, h as usize)
        };
        if let Some(idx) = app_idx {
            let app = &st.start.apps[idx];
            return Some(RightTarget::App(app.name.clone(), app.path.clone()));
        }
    }
    None
}

unsafe fn open_file_location(path: &str) {
    if let Some(dir) = std::path::Path::new(path).parent() {
        if let Some(exe) = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("winrust-explorer.exe")))
            .filter(|p| p.exists())
        {
            let _ = std::process::Command::new(exe).arg(dir).spawn();
            return;
        }
    }
    let args = format!("/select,\"{}\"", path);
    windows_sys::Win32::UI::Shell::ShellExecuteW(
        null_mut(),
        wide("open").as_ptr(),
        wide("explorer.exe").as_ptr(),
        wide(&args).as_ptr(),
        std::ptr::null(),
        SW_SHOWNORMAL,
    );
}

unsafe fn app_context_menu(hwnd: HWND, name: &str, path: &str) {
    let pinned = try_with_state(|st| {
        st.pins
            .iter()
            .position(|p| p.path.eq_ignore_ascii_case(path) || p.label.eq_ignore_ascii_case(name))
    })
    .flatten();
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let pin_label = if pinned.is_some() {
        "Unpin from taskbar"
    } else {
        "Pin to taskbar"
    };
    AppendMenuW(menu, MF_STRING, 1, wide(pin_label).as_ptr());
    AppendMenuW(menu, MF_STRING, 2, wide("Run as administrator").as_ptr());
    AppendMenuW(menu, MF_STRING, 3, wide("Open file location").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    AppendMenuW(menu, MF_STRING, 4, wide("Uninstall").as_ptr());

    let mut pt: POINT = std::mem::zeroed();
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        0,
        hwnd,
        std::ptr::null(),
    );
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);

    match cmd as usize {
        1 => {
            try_with_state(|st| {
                if let Some(idx) = pinned {
                    if idx < st.pins.len() {
                        st.pins.remove(idx);
                    }
                } else {
                    let icon = crate::icons::AppIcon::for_shell_path(path);
                    st.pins.push(crate::state::Pin {
                        label: name.to_string(),
                        path: path.to_string(),
                        icon,
                    });
                }
                st.save_pins();
                st.rebuild_entries();
                for b in &st.bars {
                    if !b.hwnd.is_null() {
                        InvalidateRect(b.hwnd, null_mut(), FALSE);
                    }
                }
            });
        }
        2 => {
            try_with_state(|st| hide(st));
            windows_sys::Win32::UI::Shell::ShellExecuteW(
                null_mut(),
                wide("runas").as_ptr(),
                wide(path).as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            );
        }
        3 => {
            try_with_state(|st| hide(st));
            open_file_location(path);
        }
        4 => {
            try_with_state(|st| hide(st));
            open_uri("ms-settings:appsfeatures");
        }
        _ => {}
    }
}

unsafe fn recent_context_menu(hwnd: HWND, path: &str) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    AppendMenuW(menu, MF_STRING, 1, wide("Open").as_ptr());
    AppendMenuW(menu, MF_STRING, 2, wide("Open file location").as_ptr());
    let mut pt: POINT = std::mem::zeroed();
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        0,
        hwnd,
        std::ptr::null(),
    );
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);

    match cmd as usize {
        1 => {
            try_with_state(|st| hide(st));
            launch(path);
        }
        2 => {
            try_with_state(|st| hide(st));
            open_file_location(path);
        }
        _ => {}
    }
}

unsafe fn open_explorer(target: &str) {
    let trimmed = target.trim();
    if !trimmed.to_ascii_lowercase().starts_with("shell:") {
        if let Some(p) = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("winrust-explorer.exe")))
            .filter(|p| p.exists())
        {
            let _ = std::process::Command::new(p).arg(trimmed).spawn();
            return;
        }
    }
    windows_sys::Win32::UI::Shell::ShellExecuteW(
        null_mut(),
        wide("open").as_ptr(),
        wide("explorer.exe").as_ptr(),
        wide(target).as_ptr(),
        std::ptr::null(),
        SW_SHOWNORMAL,
    );
}

/// Popup menu anchored above the Start menu user profile button, matching
/// real Windows 11 (Change account settings, Lock, Sign out).
unsafe fn profile_menu(hwnd: HWND) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let w_acct = wide("Change account settings");
    let w_lock = wide("Lock");
    let w_signout = wide("Sign out");
    let w_switch = wide("Switch user");
    AppendMenuW(menu, MF_STRING, 1, w_acct.as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    AppendMenuW(menu, MF_STRING, 2, w_lock.as_ptr());
    AppendMenuW(menu, MF_STRING, 3, w_signout.as_ptr());
    AppendMenuW(menu, MF_STRING, 4, w_switch.as_ptr());

    let mut pt: POINT = std::mem::zeroed();
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_BOTTOMALIGN | TPM_LEFTALIGN | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        0,
        hwnd,
        null_mut(),
    );
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);

    match cmd {
        1 => {
            try_with_state(|st| hide(st));
            open_uri("ms-settings:yourinfo");
        }
        2 => {
            try_with_state(|st| hide(st));
            LockWorkStation();
        }
        3 => {
            try_with_state(|st| hide(st));
            ExitWindowsEx(EWX_LOGOFF | EWX_FORCEIFHUNG, shutdown_reason());
        }
        4 => {
            try_with_state(|st| hide(st));
            LockWorkStation();
        }
        _ => {}
    }
}

fn shutdown_reason() -> u32 {
    SHTDN_REASON_MAJOR_OTHER | SHTDN_REASON_MINOR_OTHER | SHTDN_REASON_FLAG_PLANNED
}

unsafe fn enable_shutdown_privilege() {
    let mut token: HANDLE = null_mut();
    if OpenProcessToken(
        GetCurrentProcess(),
        TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
        &mut token,
    ) == 0
        || token.is_null()
    {
        return;
    }
    let mut luid: LUID = std::mem::zeroed();
    if LookupPrivilegeValueW(std::ptr::null(), SE_SHUTDOWN_NAME, &mut luid) != 0 {
        let mut tp: TOKEN_PRIVILEGES = std::mem::zeroed();
        tp.PrivilegeCount = 1;
        tp.Privileges[0].Luid = luid;
        tp.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        AdjustTokenPrivileges(token, 0, &tp, 0, null_mut(), null_mut());
    }
    CloseHandle(token);
}

unsafe fn suspend_system() {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    let lib = LoadLibraryW(wide("PowrProf.dll").as_ptr());
    if !lib.is_null() {
        if let Some(sym) = GetProcAddress(lib, b"SetSuspendState\0".as_ptr()) {
            let f: unsafe extern "system" fn(i32, i32, i32) -> i32 = std::mem::transmute(sym);
            let _ = f(0, 0, 0);
        }
    }
}

unsafe fn power_menu(hwnd: HWND) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    for (id, label) in [
        (1usize, "Sleep"),
        (2, "Shut down"),
        (3, "Restart"),
    ] {
        AppendMenuW(menu, MF_STRING, id, wide(label).as_ptr());
    }
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    AppendMenuW(menu, MF_STRING, 4, wide("Lock").as_ptr());
    AppendMenuW(menu, MF_STRING, 5, wide("Sign out").as_ptr());
    let mut pt: POINT = std::mem::zeroed();
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
        pt.x,
        pt.y,
        0,
        hwnd,
        std::ptr::null(),
    );
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);
    if cmd == 0 {
        return;
    }
    try_with_state(|st| hide(st));
    match cmd as usize {
        1 => suspend_system(),
        2 => {
            enable_shutdown_privilege();
            let _ = ExitWindowsEx(EWX_SHUTDOWN | EWX_FORCEIFHUNG, shutdown_reason());
        }
        3 => {
            enable_shutdown_privilege();
            let _ = ExitWindowsEx(EWX_REBOOT | EWX_FORCEIFHUNG, shutdown_reason());
        }
        4 => {
            let _ = LockWorkStation();
        }
        5 => {
            enable_shutdown_privilege();
            let _ = ExitWindowsEx(EWX_LOGOFF, shutdown_reason());
        }
        _ => {}
    }
}

unsafe fn draw_text_flags(
    dc: HDC,
    text: &str,
    rect: &mut RECT,
    font: HFONT,
    color: u32,
    flags: u32,
) {
    let buf = wide(text);
    let old_font = SelectObject(dc, font as HGDIOBJ);
    let old_color = SetTextColor(dc, color);
    SetBkMode(dc, TRANSPARENT as i32);
    DrawTextW(
        dc,
        buf.as_ptr(),
        buf.len() as i32 - 1,
        rect,
        flags | DT_NOPREFIX,
    );
    SelectObject(dc, old_font);
    SetTextColor(dc, old_color);
}

/// Split a label into at most two lines that fit the cell width.
unsafe fn wrap_two_lines(dc: HDC, text: &str, font: HFONT, max_w: i32) -> (String, String) {
    let old = SelectObject(dc, font as HGDIOBJ);
    let width_of = |s: &str| -> i32 {
        let w = wide(s);
        let mut sz: SIZE = std::mem::zeroed();
        GetTextExtentPoint32W(dc, w.as_ptr(), w.len() as i32 - 1, &mut sz);
        sz.cx
    };
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut line1 = String::new();
    let mut line2 = String::new();
    let mut i = 0usize;
    while i < words.len() {
        let cand = if line1.is_empty() {
            words[i].to_string()
        } else {
            format!("{} {}", line1, words[i])
        };
        if width_of(&cand) <= max_w || line1.is_empty() {
            line1 = cand;
            i += 1;
        } else {
            break;
        }
    }
    while i < words.len() {
        let cand = if line2.is_empty() {
            words[i].to_string()
        } else {
            format!("{} {}", line2, words[i])
        };
        if width_of(&cand) <= max_w || line2.is_empty() {
            line2 = cand;
        } else {
            line2.push(' ');
            line2.push_str(words[i]);
        }
        i += 1;
    }
    SelectObject(dc, old);
    if line1.is_empty() && !line2.is_empty() {
        std::mem::swap(&mut line1, &mut line2);
    }
    (line1, line2)
}

unsafe fn draw_grid_label(
    dc: HDC,
    text: &str,
    left: i32,
    right: i32,
    top: i32,
    line_h: i32,
    font: HFONT,
    color: u32,
) {
    let max_w = (right - left).max(10);
    let (line1, line2) = wrap_two_lines(dc, text, font, max_w);
    let mut r1 = RECT {
        left,
        top,
        right,
        bottom: top + line_h,
    };
    draw_text_flags(
        dc,
        &line1,
        &mut r1,
        font,
        color,
        DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_END_ELLIPSIS,
    );
    if !line2.is_empty() {
        let mut r2 = RECT {
            left,
            top: top + line_h,
            right,
            bottom: top + line_h * 2,
        };
        draw_text_flags(
            dc,
            &line2,
            &mut r2,
            font,
            color,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_END_ELLIPSIS,
        );
    }
}

/// Draw a crisp 1.25 px chevron icon centred on (cx, cy) so it aligns
/// pixel-perfectly with single-line text at every DPI (unlike U+2304).
unsafe fn draw_inline_chevron(dc: HDC, cx: i32, cy: i32, s: i32, color: u32, mode: u8) {
    let pen = CreatePen(PS_SOLID, (s / 4).max(1), color);
    let old = SelectObject(dc, pen as HGDIOBJ);
    let hw = s;
    let hh = (s * 5) / 8;
    match mode {
        // Down chevron.
        0 => {
            MoveToEx(dc, cx - hw, cy - hh / 2, null_mut());
            LineTo(dc, cx, cy + hh - hh / 2);
            LineTo(dc, cx + hw + 1, cy - hh / 2 - 1);
        }
        // Right chevron.
        1 => {
            MoveToEx(dc, cx - hh / 2, cy - hw, null_mut());
            LineTo(dc, cx + hh - hh / 2, cy);
            LineTo(dc, cx - hh / 2 - 1, cy + hw + 1);
        }
        // Left chevron.
        _ => {
            MoveToEx(dc, cx + hh / 2, cy - hw, null_mut());
            LineTo(dc, cx - hh + hh / 2, cy);
            LineTo(dc, cx + hh / 2 + 1, cy + hw + 1);
        }
    }
    SelectObject(dc, old);
    DeleteObject(pen as HGDIOBJ);
}

#[allow(dead_code)]
unsafe fn fill_ellipse(dc: HDC, rect: &RECT, color: u32) {
    let brush = CreateSolidBrush(color);
    let old_b = SelectObject(dc, brush as HGDIOBJ);
    let old_p = SelectObject(dc, GetStockObject(NULL_PEN) as HGDIOBJ);
    Ellipse(dc, rect.left, rect.top, rect.right, rect.bottom);
    SelectObject(dc, old_p);
    SelectObject(dc, old_b);
    DeleteObject(brush as HGDIOBJ);
}

unsafe fn make_font(pt: i32, dpi: i32, weight: i32, face: &str) -> HFONT {
    let face_w = wide(face);
    CreateFontW(
        -(pt * dpi / 72),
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
        DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
        face_w.as_ptr(),
    )
}

pub unsafe fn paint(hwnd: HWND, st: &mut AppState) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() {
        return;
    }
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut client);
    let width = client.right - client.left;
    let height = client.bottom - client.top;
    if width <= 0 || height <= 0 {
        EndPaint(hwnd, &ps);
        return;
    }

    let scale = scale_of(st);
    let dpi = (96.0 * scale).round().max(48.0) as i32;
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let mut lay = compute_layout(width, height, scale);
    if view_mode(st) == ViewMode::List {
        lay.content.bottom = (lay.footer.top - px(8)).max(lay.content.top + px(40));
    }

    let Some(mut canvas) = Canvas::new(width, height) else {
        EndPaint(hwnd, &ps);
        return;
    };
    let dc = canvas.dc;
    let th = crate::theme::current();

    let font_body = make_font(9, dpi, 400, "Segoe UI");
    let font_med = make_font(10, dpi, 400, "Segoe UI");
    let font_semi = make_font(10, dpi, 600, "Segoe UI Semibold");
    let font_head = make_font(12, dpi, 600, "Segoe UI Semibold");

    // Acrylic frosted-glass backdrop matching Windows 11 Start menu.
    canvas.paint_acrylic_panel(hwnd, &client, px(10), 0.72, 0.80);

    // Top search pill: "Search for apps, settings, and documents".
    {
        let pill_r = px(18);
        let hovered = st.start.hover == HOVER_SEARCH;
        let focused = SEARCH_FOCUSED.load(Ordering::Relaxed);
        let fill_a = if th.light {
            if focused { 0.98 } else if hovered { 0.95 } else { 0.90 }
        } else {
            if focused { 0.16 } else if hovered { 0.14 } else { 0.11 }
        };
        let pill_col = if th.light { rgb(255, 255, 255) } else { th.bar_hover };
        canvas.blend_round_rect(&lay.search, pill_r, pill_col, fill_a);
        if focused {
            canvas.stroke_round_rect_aa(&lay.search, pill_r, th.accent, 0.85);
        } else {
            canvas.stroke_round_rect_aa(&lay.search, pill_r, th.bar_top_border, if hovered { 0.22 } else { 0.16 });
        }
        let scx = lay.search.left + px(20);
        let scy = (lay.search.top + lay.search.bottom) / 2;
        glyphs::paint(&mut canvas, glyphs::MAGNIFY, scx, scy, px(15), th.accent);
        let mut tr = RECT {
            left: lay.search.left + px(40),
            top: lay.search.top,
            right: lay.search.right - px(16),
            bottom: lay.search.bottom,
        };
        if st.start.query.is_empty() {
            if focused {
                let caret_brush = CreateSolidBrush(th.text);
                let caret_rect = RECT {
                    left: lay.search.left + px(40),
                    top: lay.search.top + px(9),
                    right: lay.search.left + px(40) + px(1).max(1),
                    bottom: lay.search.bottom - px(9),
                };
                FillRect(dc, &caret_rect, caret_brush);
                DeleteObject(caret_brush as HGDIOBJ);
                let mut ph = tr;
                ph.left += px(3);
                draw_text_flags(
                    dc,
                    "Search for apps, settings, and documents",
                    &mut ph,
                    font_med,
                    th.text_dim,
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
                );
            } else {
                draw_text_flags(
                    dc,
                    "Search for apps, settings, and documents",
                    &mut tr,
                    font_med,
                    th.text_dim,
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
                );
            }
        } else {
            let query = st.start.query.clone();
            draw_text_flags(
                dc,
                &query,
                &mut tr,
                font_med,
                th.text,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
            );
            // Draw text caret after the query so inline typing feels responsive.
            let old_font = SelectObject(dc, font_med as HGDIOBJ);
            let wq = wide(&query);
            let mut sz: SIZE = std::mem::zeroed();
            GetTextExtentPoint32W(dc, wq.as_ptr(), wq.len() as i32 - 1, &mut sz);
            SelectObject(dc, old_font);
            let caret_x = (lay.search.left + px(40) + sz.cx + px(1)).min(lay.search.right - px(14));
            let caret_brush = CreateSolidBrush(th.text);
            let caret_rect = RECT {
                left: caret_x,
                top: lay.search.top + px(9),
                right: caret_x + px(1).max(1),
                bottom: lay.search.bottom - px(9),
            };
            FillRect(dc, &caret_rect, caret_brush);
            DeleteObject(caret_brush as HGDIOBJ);
        }
    }

    // Heading and the Show all toggle button.
    let active_cat = SELECTED_CAT.load(Ordering::Relaxed);
    let heading = if !st.start.query.is_empty() {
        "Search results".to_string()
    } else if st.start.all_apps && active_cat > 0 && (active_cat as usize) <= CAT_NAMES.len() {
        CAT_NAMES[(active_cat - 1) as usize].to_string()
    } else if st.start.all_apps {
        "All apps".to_string()
    } else {
        "Pinned".to_string()
    };
    let mut hr = lay.heading;
    draw_text_flags(
        dc,
        &heading,
        &mut hr,
        font_semi,
        th.text,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
    );
    if st.start.query.is_empty() {
        let r = lay.all_btn;
        let hov = st.start.hover == HOVER_ALL;
        if hov {
            canvas.blend_round_rect(&r, px(5), th.bar_hover, 0.12);
        }
        let col = if hov { th.text } else { th.text_dim };
        let cy = (r.top + r.bottom) / 2;
        if st.start.all_apps {
            let mut br = RECT {
                left: r.left + px(22),
                top: r.top,
                right: r.right - px(10),
                bottom: r.bottom,
            };
            draw_text_flags(dc, "Back", &mut br, font_body, col, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
            draw_inline_chevron(dc, r.right - px(46), cy, px(4), col, 2);
        } else {
            let mut br = RECT {
                left: r.left + px(4),
                top: r.top,
                right: r.right - px(24),
                bottom: r.bottom,
            };
            draw_text_flags(dc, "Show all", &mut br, font_body, col, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
            draw_inline_chevron(dc, r.right - px(13), cy, px(4), col, 0);
        }
    }

    // Content: grid of apps, alphabetical list, or search results.
    let mode = view_mode(st);
    let count = match_count(st);
    let max_scroll = max_scroll(&lay, mode, count);
    let scroll = st.start.scroll.clamp(0, max_scroll);
    st.start.scroll = scroll;

    if count == 0 {
        let msg = if st.start.query.is_empty() {
            "No apps found".to_string()
        } else {
            format!("No results for \"{}\"", st.start.query)
        };
        let mut r = lay.content;
        draw_text_flags(
            dc,
            &msg,
            &mut r,
            font_med,
            th.text_dim,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_END_ELLIPSIS,
        );
    } else {
        let saved = SaveDC(dc);
        IntersectClipRect(
            dc,
            lay.content.left,
            lay.content.top,
            lay.content.right,
            lay.content.bottom,
        );
        match mode {
            ViewMode::Grid => {
                let pinned_count = st.start.apps.len().min(18);
                let rows = (pinned_count as i32 + lay.grid_cols - 1) / lay.grid_cols;
                for row in 0..rows {
                    for col in 0..lay.grid_cols {
                        let pos = (row * lay.grid_cols + col) as usize;
                        if pos >= pinned_count {
                            break;
                        }
                        let Some(app_idx) = raw_app_idx(st, pos) else {
                            continue;
                        };
                        let left = lay.content.left + lay.pad + col * lay.cell_w + px(4);
                        let right = left + lay.cell_w - px(8);
                        let top = lay.content.top + lay.pad + row * lay.cell_h + px(2);
                        let bottom = top + lay.cell_h - px(6);
                        if st.start.hover == pos as i32 {
                            let tr = RECT { left, top, right, bottom };
                            canvas.blend_round_rect(&tr, px(6), th.bar_hover, 0.09);
                            canvas.stroke_round_rect_aa(&tr, px(6), th.bar_top_border, 0.08);
                        }
                        let icon_size = px(36);
                        let icon_x = (left + right) / 2 - icon_size / 2;
                        let icon_y = top + px(5);
                        let (name, icon) = app_icon_for(st, app_idx);
                        if let Some(icon) = icon {
                            let pixels = icon.bitmap(icon_size);
                            canvas.blend_icon(&pixels, icon_size, icon_x, icon_y);
                        } else {
                            glyphs::paint(
                                &mut canvas,
                                glyphs::PLACEHOLDER,
                                icon_x + icon_size / 2,
                                icon_y + icon_size / 2,
                                icon_size - px(4),
                                th.text_dim,
                            );
                        }
                        draw_grid_label(
                            dc,
                            &name,
                            left + px(2),
                            right - px(2),
                            icon_y + icon_size + px(4),
                            px(16),
                            font_body,
                            th.text,
                        );
                    }
                }
            }
            ViewMode::List if !st.start.query.is_empty() => {
                // Two-pane Windows 11 25H2 Search view: Best match + Apps on the
                // left, rich icon preview + Open button on the right.
                let split = lay.content.left + ((lay.content.right - lay.content.left) * 52) / 100;
                canvas.blend_vline(
                    split + px(8),
                    lay.content.top + px(4),
                    lay.content.bottom - px(4),
                    th.bar_top_border,
                    0.09,
                );
                let mut bm_hdr = RECT {
                    left: lay.content.left + px(16),
                    top: lay.content.top,
                    right: split - px(8),
                    bottom: lay.content.top + px(24),
                };
                draw_text_flags(dc, "Best match", &mut bm_hdr, font_semi, th.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT);

                let row_h = lay.row_h.max(1);
                let list_top = lay.content.top + px(28);
                let max_vis = ((lay.content.bottom - list_top) / row_h).max(1) as usize;
                let last = count.min(max_vis);
                let sel = (SELECTED_MATCH.load(Ordering::Relaxed).max(0) as usize)
                    .min(count.saturating_sub(1));
                for pos in 0..last {
                    let Some(app_idx) = match_at(st, pos) else {
                        continue;
                    };
                    let left = lay.content.left + px(12);
                    let right = split - px(6);
                    let top = list_top + pos as i32 * row_h + px(1);
                    let bottom = top + row_h - px(2);
                    let is_best = pos == sel;
                    let hov = st.start.hover == pos as i32;
                    if is_best || hov {
                        let r = RECT { left, top, right, bottom };
                        canvas.blend_round_rect(&r, px(6), th.bar_hover, if is_best { 0.11 } else { 0.08 });
                    }
                    if is_best {
                        let bar_r = RECT {
                            left: left + px(2),
                            top: top + px(8),
                            right: left + px(5),
                            bottom: bottom - px(8),
                        };
                        canvas.blend_round_rect(&bar_r, px(2), th.accent, 1.0);
                    }
                    let icon_size = px(24);
                    let icon_x = left + px(12);
                    let icon_y = (top + bottom) / 2 - icon_size / 2;
                    let (name, icon) = app_icon_for(st, app_idx);
                    if let Some(icon) = icon {
                        let pixels = icon.bitmap(icon_size);
                        canvas.blend_icon_clipped(&pixels, icon_size, icon_x, icon_y, list_top, lay.content.bottom);
                    }
                    let mut lr = RECT {
                        left: icon_x + icon_size + px(12),
                        top,
                        right: right - px(10),
                        bottom,
                    };
                    draw_text_flags(
                        dc,
                        &name,
                        &mut lr,
                        if is_best { font_semi } else { font_med },
                        th.text,
                        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
                    );
                }

                // Right preview pane for the selected match.
                if let Some(app_idx) = match_at(st, sel) {
                    let rx = split + px(24);
                    let rw = lay.content.right - px(24) - rx;
                    let (name, icon) = app_icon_for(st, app_idx);
                    let card = RECT {
                        left: rx,
                        top: lay.content.top + px(16),
                        right: rx + rw,
                        bottom: lay.content.top + px(236),
                    };
                    canvas.blend_round_rect(&card, px(10), th.bar_hover, if th.light { 0.55 } else { 0.05 });
                    canvas.stroke_round_rect_aa(&card, px(10), th.bar_top_border, 0.09);

                    let big = px(56);
                    let ix = rx + (rw - big) / 2;
                    let iy = lay.content.top + px(40);
                    if let Some(icon) = icon {
                        let pixels = icon.bitmap(big);
                        canvas.blend_icon(&pixels, big, ix, iy);
                    }
                    let mut nr = RECT {
                        left: rx + px(12),
                        top: iy + big + px(14),
                        right: rx + rw - px(12),
                        bottom: iy + big + px(40),
                    };
                    draw_text_flags(dc, &name, &mut nr, font_head, th.text, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_END_ELLIPSIS);
                    let mut sub = RECT {
                        left: rx + px(12),
                        top: nr.bottom - px(2),
                        right: rx + rw - px(12),
                        bottom: nr.bottom + px(18),
                    };
                    draw_text_flags(dc, "App", &mut sub, font_body, th.text_dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

                    let open_r = search_open_rect(&lay, scale);
                    let ohov = st.start.hover == HOVER_OPEN_MATCH;
                    canvas.blend_round_rect(&open_r, px(6), th.accent, if ohov { 1.0 } else { 0.90 });
                    let mut obr = open_r;
                    draw_text_flags(dc, "Open", &mut obr, font_semi, th.accent_contrast, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                }

                // Matching Windows Settings pages inside Start search.
                let s_matches = matching_settings(&st.start.query);
                for (i, (title, _)) in s_matches.iter().enumerate() {
                    let sr = setting_rect_at(&lay, scale, i);
                    let shov = st.start.hover == HOVER_SETTING_BASE + i as i32;
                    canvas.blend_round_rect(
                        &sr,
                        px(6),
                        th.bar_hover,
                        if shov { 0.14 } else { 0.06 },
                    );
                    glyphs::paint(
                        &mut canvas,
                        glyphs::GEAR,
                        sr.left + px(18),
                        (sr.top + sr.bottom) / 2,
                        px(14),
                        th.text_secondary,
                    );
                    let mut tr = RECT {
                        left: sr.left + px(34),
                        top: sr.top,
                        right: sr.right - px(10),
                        bottom: sr.bottom,
                    };
                    draw_text_flags(
                        dc,
                        title,
                        &mut tr,
                        font_med,
                        th.text,
                        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
                    );
                }

                // "Search the web" action row at the bottom of the right pane.
                if !st.start.query.trim().is_empty() {
                    let wr = web_search_rect(&lay, scale);
                    let whov = st.start.hover == HOVER_WEB_SEARCH;
                    canvas.blend_round_rect(
                        &wr,
                        px(6),
                        th.bar_hover,
                        if whov { 0.14 } else { 0.06 },
                    );
                    glyphs::paint(
                        &mut canvas,
                        glyphs::GLOBE,
                        wr.left + px(18),
                        (wr.top + wr.bottom) / 2,
                        px(14),
                        th.accent,
                    );
                    let label = format!("Search the web for \"{}\"", st.start.query.trim());
                    let mut tr = RECT {
                        left: wr.left + px(34),
                        top: wr.top,
                        right: wr.right - px(10),
                        bottom: wr.bottom,
                    };
                    draw_text_flags(
                        dc,
                        &label,
                        &mut tr,
                        font_med,
                        th.text,
                        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
                    );
                }
            }
            ViewMode::List => {
                let row_h = lay.row_h.max(1);
                let first = ((scroll - lay.pad).max(0) / row_h) as usize;
                let visible = ((lay.content.bottom - lay.content.top) / row_h) as usize + 2;
                let last = (first + visible).min(count);
                for pos in first..last {
                    let Some(app_idx) = match_at(st, pos) else {
                        continue;
                    };
                    let left = lay.content.left + lay.pad + px(4);
                    let right = lay.content.right - lay.pad - px(4);
                    let top = lay.content.top + lay.pad + pos as i32 * row_h - scroll + px(1);
                    let bottom = top + row_h - px(2);
                    if bottom < lay.content.top || top > lay.content.bottom {
                        continue;
                    }
                    if st.start.hover == pos as i32 {
                        fill_round_rect(
                            dc,
                            &RECT { left, top, right, bottom },
                            px(5),
                            th.panel_item_hover,
                        );
                    }
                    let icon_size = px(24);
                    let icon_x = left + px(10);
                    let icon_y = (top + bottom) / 2 - icon_size / 2;
                    let (name, icon) = app_icon_for(st, app_idx);
                    if let Some(icon) = icon {
                        let pixels = icon.bitmap(icon_size);
                        canvas.blend_icon_clipped(
                            &pixels,
                            icon_size,
                            icon_x,
                            icon_y,
                            lay.content.top,
                            lay.content.bottom,
                        );
                    } else {
                        glyphs::paint(
                            &mut canvas,
                            glyphs::PLACEHOLDER,
                            icon_x + icon_size / 2,
                            icon_y + icon_size / 2,
                            icon_size - px(4),
                            th.text_dim,
                        );
                    }
                    let mut lr = RECT {
                        left: icon_x + icon_size + px(12),
                        top,
                        right: right - px(10),
                        bottom,
                    };
                    draw_text_flags(
                        dc,
                        &name,
                        &mut lr,
                        font_med,
                        th.text_item,
                        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
                    );
                }
            }
        }
        RestoreDC(dc, saved);
    }

    // Recommended 2x2 section + All Category cards (new Windows 11 Start layout).
    if mode == ViewMode::Grid && st.start.apps.len() > 18 {
        let mut rh = lay.rec_heading;
        draw_text_flags(
            dc,
            "Recommended",
            &mut rh,
            font_semi,
            th.text,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT,
        );
        let mut r_all = rec_all_btn(&lay, scale);
        let hov = st.start.hover == HOVER_ALL;
        if hov {
            canvas.blend_round_rect(&r_all, px(5), th.bar_hover, 0.12);
        }
        let col = if hov { th.text } else { th.text_dim };
        let cy = (r_all.top + r_all.bottom) / 2;
        r_all.right -= px(24);
        draw_text_flags(
            dc,
            "Show all",
            &mut r_all,
            font_body,
            col,
            DT_SINGLELINE | DT_VCENTER | DT_RIGHT,
        );
        draw_inline_chevron(dc, lay.rec_heading.right - px(13), cy, px(4), col, 1);
        let rec_w = (lay.rec_content.right - lay.rec_content.left) / 3;
        let rec_h = (lay.rec_content.bottom - lay.rec_content.top) / 2;
        for slot in 0..6usize {
            let col = (slot % 3) as i32;
            let row = (slot / 3) as i32;
            let recent_opt = if row == 1 {
                recent_file_at(col as usize)
            } else {
                None
            };
            let cell = RECT {
                left: lay.rec_content.left + col * rec_w,
                top: lay.rec_content.top + row * rec_h + px(2),
                right: lay.rec_content.left + (col + 1) * rec_w - px(8),
                bottom: lay.rec_content.top + (row + 1) * rec_h - px(2),
            };
            let icon_size = px(32);
            let icon_x = cell.left + px(8);
            let icon_y = (cell.top + cell.bottom) / 2 - icon_size / 2;
            let (name, sub_text, icon_opt, hover_id) = if let Some((rname, rpath)) = recent_opt {
                (
                    rname,
                    "Recently opened",
                    AppIcon::for_shell_path(&rpath),
                    HOVER_REC_BASE + 500 + col,
                )
            } else {
                let idx = 18 + slot;
                if idx >= st.start.apps.len() {
                    break;
                }
                let Some(app_idx) = raw_app_idx(st, idx) else {
                    continue;
                };
                let (aname, aicon) = app_icon_for(st, app_idx);
                (aname, "Recently added", aicon, HOVER_REC_BASE + idx as i32)
            };
            if st.start.hover == hover_id {
                canvas.blend_round_rect(&cell, px(6), th.bar_hover, 0.09);
            }
            if let Some(icon) = icon_opt {
                let pixels = icon.bitmap(icon_size);
                canvas.blend_icon(&pixels, icon_size, icon_x, icon_y);
            } else {
                glyphs::paint(
                    &mut canvas,
                    glyphs::DOC,
                    icon_x + icon_size / 2,
                    icon_y + icon_size / 2,
                    icon_size - px(6),
                    th.text_dim,
                );
            }
            let tx = icon_x + icon_size + px(12);
            let cy = (cell.top + cell.bottom) / 2;
            let mut tr_title = RECT {
                left: tx,
                top: cy - px(16),
                right: cell.right - px(8),
                bottom: cy + px(1),
            };
            draw_text_flags(
                dc,
                &name,
                &mut tr_title,
                font_semi,
                th.text,
                DT_SINGLELINE | DT_BOTTOM | DT_LEFT | DT_END_ELLIPSIS,
            );
            let mut tr_sub = RECT {
                left: tx,
                top: cy + px(1),
                right: cell.right - px(8),
                bottom: cy + px(16),
            };
            draw_text_flags(
                dc,
                sub_text,
                &mut tr_sub,
                font_body,
                th.text_dim,
                DT_SINGLELINE | DT_TOP | DT_LEFT | DT_END_ELLIPSIS,
            );
        }

        // All section with 3-column translucent Category preview cards.
        let mut ch = lay.cat_heading;
        draw_text_flags(
            dc,
            "All",
            &mut ch,
            font_semi,
            th.text,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT,
        );
        let mut c_view = RECT {
            left: lay.cat_heading.right - px(140),
            top: lay.cat_heading.top,
            right: lay.cat_heading.right - px(24),
            bottom: lay.cat_heading.bottom,
        };
        draw_text_flags(
            dc,
            "View: Category",
            &mut c_view,
            font_body,
            th.text_dim,
            DT_SINGLELINE | DT_VCENTER | DT_RIGHT,
        );
        draw_inline_chevron(
            dc,
            lay.cat_heading.right - px(13),
            (lay.cat_heading.top + lay.cat_heading.bottom) / 2,
            px(4),
            th.text_dim,
            0,
        );
        let card_gap = px(12);
        let card_w = ((lay.cat_content.right - lay.cat_content.left - card_gap * 3) / 4).max(px(60));
        let card_h = (lay.cat_content.bottom - lay.cat_content.top - px(20)).max(px(54));
        for c_idx in 0..4i32 {
            let card = RECT {
                left: lay.cat_content.left + c_idx * (card_w + card_gap),
                top: lay.cat_content.top,
                right: lay.cat_content.left + c_idx * (card_w + card_gap) + card_w,
                bottom: lay.cat_content.top + card_h,
            };
            let card_hov = st.start.hover == HOVER_CAT_BASE + c_idx;
            let bg_a = if th.light { 0.62 } else { 0.075 } + if card_hov { 0.055 } else { 0.0 };
            canvas.blend_round_rect(&card, px(12), th.bar_hover, bg_a);
            canvas.stroke_round_rect_aa(&card, px(12), th.bar_top_border, if card_hov { 0.14 } else { 0.06 });

            // Real 2x2 icons belonging to THIS category; when > 4 apps exist,
            // the 4th slot becomes a tiny 2x2 mini-cluster like Windows 11 25H2.
            let cat_apps: Vec<usize> = st
                .start
                .apps
                .iter()
                .enumerate()
                .filter(|(_, a)| app_category(&a.key) == c_idx as u8)
                .map(|(i, _)| i)
                .take(7)
                .collect();
            let mini = px(28);
            let cell_cw = (card.right - card.left) / 2;
            let cell_ch = (card.bottom - card.top) / 2;
            let has_cluster = cat_apps.len() > 4;
            let single_count = if has_cluster { 3 } else { cat_apps.len().min(4) };
            for (sub, &app_idx) in cat_apps.iter().take(single_count).enumerate() {
                let sc = (sub % 2) as i32;
                let sr = (sub / 2) as i32;
                let ix = card.left + sc * cell_cw + (cell_cw - mini) / 2;
                let iy = card.top + sr * cell_ch + (cell_ch - mini) / 2;
                let (_, icon) = app_icon_for(st, app_idx);
                if let Some(icon) = icon {
                    let pixels = icon.bitmap(mini);
                    canvas.blend_icon(&pixels, mini, ix, iy);
                }
            }
            if has_cluster {
                let tiny = px(13);
                let cgap = px(2);
                let base_x = card.left + cell_cw + (cell_cw - (tiny * 2 + cgap)) / 2;
                let base_y = card.top + cell_ch + (cell_ch - (tiny * 2 + cgap)) / 2;
                for (k, &app_idx) in cat_apps.iter().skip(3).take(4).enumerate() {
                    let kc = (k % 2) as i32;
                    let kr = (k / 2) as i32;
                    let (_, icon) = app_icon_for(st, app_idx);
                    if let Some(icon) = icon {
                        let pixels = icon.bitmap(tiny);
                        canvas.blend_icon(&pixels, tiny, base_x + kc * (tiny + cgap), base_y + kr * (tiny + cgap));
                    }
                }
            }
            // Subtle category caption under each card.
            let mut lr = RECT {
                left: card.left,
                top: card.bottom + px(2),
                right: card.right,
                bottom: card.bottom + px(18),
            };
            draw_text_flags(
                dc,
                CAT_NAMES[c_idx as usize],
                &mut lr,
                font_body,
                if card_hov { th.text } else { th.text_dim },
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
        }
    }

    // Thin scrollbar on the right edge of the content when it overflows.
    if mode == ViewMode::List && max_scroll > 0 {
        let track_left = lay.content.right - px(5);
        let track_right = track_left + px(3);
        let track_top = lay.content.top + px(2);
        let track_bottom = lay.content.bottom - px(2);
        let track_h = (track_bottom - track_top).max(1);
        let view_h = (lay.content.bottom - lay.content.top).max(1);
        let total_h = view_h + max_scroll;
        let thumb_h = (((view_h as f64 / total_h as f64) * track_h as f64).round() as i32)
            .max(px(24))
            .min(track_h);
        let travel = (track_h - thumb_h).max(1);
        let thumb_top =
            track_top + ((scroll as f64 / max_scroll as f64) * travel as f64).round() as i32;
        fill_round_rect(
            dc,
            &RECT {
                left: track_left,
                top: thumb_top,
                right: track_right,
                bottom: thumb_top + thumb_h,
            },
            px(1),
            mix(th.panel_bg, th.text, 0.35),
        );
    }

    // Footer: translucent darker strip + 1 px top divider + avatar + Settings + Power.
    canvas.blend_round_rect(&lay.footer, 0, rgb(0, 0, 0), if th.light { 0.04 } else { 0.16 });
    canvas.blend_hline(0, width, lay.footer.top, th.bar_top_border, if th.light { 0.08 } else { 0.09 });

    if st.start.hover == HOVER_PROFILE {
        let prof_r = RECT {
            left: lay.avatar.left - px(6),
            top: lay.avatar.top - px(6),
            right: (lay.name_rect.right).min(lay.docs.left - px(8)),
            bottom: lay.avatar.bottom + px(6),
        };
        canvas.blend_round_rect(&prof_r, px(6), th.bar_hover, 0.10);
        canvas.stroke_round_rect_aa(&prof_r, px(6), th.bar_top_border, 0.10);
    }
    let av_rad = (lay.avatar.right - lay.avatar.left) / 2;
    let av_bg = if th.light { rgb(210, 214, 222) } else { rgb(72, 74, 80) };
    canvas.blend_round_rect(&lay.avatar, av_rad, av_bg, 1.0);
    canvas.stroke_round_rect_aa(&lay.avatar, av_rad, th.bar_top_border, 0.18);
    let initial = st
        .start
        .user
        .chars()
        .next()
        .and_then(|c| c.to_uppercase().next())
        .unwrap_or('U')
        .to_string();
    let mut ar = lay.avatar;
    draw_text_flags(
        dc,
        &initial,
        &mut ar,
        font_semi,
        th.text,
        DT_SINGLELINE | DT_VCENTER | DT_CENTER,
    );
    let mut nr = lay.name_rect;
    let user = st.start.user.clone();
    draw_text_flags(
        dc,
        &user,
        &mut nr,
        font_semi,
        th.text,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
    );
    // All 7 footer quick-launch icons matching original Windows 11 25H2 Start.
    for (hover_id, rect, glyph_id) in [
        (HOVER_DOCS, lay.docs, glyphs::DOC),
        (HOVER_DOWNLOADS, lay.downloads, glyphs::DOWNLOAD),
        (HOVER_NETWORK, lay.network, glyphs::GLOBE),
        (HOVER_PERSONAL, lay.personal, glyphs::USER_FOLDER),
        (HOVER_EXPLORER, lay.explorer, glyphs::FOLDER),
        (HOVER_SETTINGS, lay.settings, glyphs::GEAR),
        (HOVER_POWER, lay.power, glyphs::POWER),
    ] {
        let hov = st.start.hover == hover_id;
        if hov {
            let r = RECT {
                left: rect.left + px(1),
                top: rect.top + px(1),
                right: rect.right - px(1),
                bottom: rect.bottom - px(1),
            };
            canvas.blend_round_rect(&r, px(6), th.bar_hover, 0.12);
            canvas.stroke_round_rect_aa(&r, px(6), th.bar_top_border, 0.12);
        }
        glyphs::paint(
            &mut canvas,
            glyph_id,
            (rect.left + rect.right) / 2,
            (rect.top + rect.bottom) / 2,
            px(16),
            if hov { th.text } else { th.text_secondary },
        );
    }

    // Floating Category Popup overlay (matches Windows 11 25H2).
    if active_cat > 0 && st.start.query.is_empty() && (active_cat as usize) <= CAT_NAMES.len() {
        canvas.blend_round_rect(&client, px(10), rgb(0, 0, 0), 0.45);
        let pr = cat_popup_rect(width, height, scale);
        let card_bg = if th.light { rgb(245, 245, 248) } else { rgb(38, 38, 42) };
        canvas.blend_round_rect(&pr, px(12), card_bg, 1.0);
        canvas.stroke_round_rect_aa(&pr, px(12), th.bar_top_border, 0.16);

        let mut phr = RECT {
            left: pr.left + px(24),
            top: pr.top + px(18),
            right: pr.right - px(24),
            bottom: pr.top + px(54),
        };
        draw_text_flags(
            dc,
            CAT_NAMES[(active_cat - 1) as usize],
            &mut phr,
            font_head,
            th.text,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );

        let grid_l = pr.left + px(24);
        let grid_r = pr.right - px(24);
        let grid_t = pr.top + px(68);
        let cell_w = ((grid_r - grid_l) / 4).max(1);
        let cell_h = px(92);
        let pop_count = count.min(12);
        for pos in 0..pop_count {
            let Some(app_idx) = match_at(st, pos) else {
                continue;
            };
            let col = (pos % 4) as i32;
            let row = (pos / 4) as i32;
            let left = grid_l + col * cell_w + px(4);
            let right = left + cell_w - px(8);
            let top = grid_t + row * cell_h + px(4);
            let bottom = top + cell_h - px(8);
            if st.start.hover == HOVER_POPUP_BASE + pos as i32 {
                let hr = RECT { left, top, right, bottom };
                canvas.blend_round_rect(&hr, px(8), th.bar_hover, 0.10);
                canvas.stroke_round_rect_aa(&hr, px(8), th.bar_top_border, 0.08);
            }
            let icon_size = px(36);
            let ix = (left + right) / 2 - icon_size / 2;
            let iy = top + px(8);
            let (name, icon) = app_icon_for(st, app_idx);
            if let Some(icon) = icon {
                let pixels = icon.bitmap(icon_size);
                canvas.blend_icon(&pixels, icon_size, ix, iy);
            }
            draw_grid_label(dc, &name, left + px(2), right - px(2), iy + icon_size + px(4), px(16), font_body, th.text);
        }
    }

    BitBlt(hdc, 0, 0, width, height, dc, 0, 0, SRCCOPY);
    drop(canvas);

    DeleteObject(font_body as HGDIOBJ);
    DeleteObject(font_med as HGDIOBJ);
    DeleteObject(font_semi as HGDIOBJ);
    DeleteObject(font_head as HGDIOBJ);
    EndPaint(hwnd, &ps);
}
