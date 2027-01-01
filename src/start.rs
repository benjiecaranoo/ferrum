//! Own Start menu.
//!
//! A dark, rounded popup anchored above the Start button: a search field, the
//! two sections real Windows 11 24H2 has ("Pinned" and "Recommended" plus an
//! "All apps >" button), an alphabetical all-apps list, and a footer with the
//! user avatar and name on the left and a single power button on the right.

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

const PANEL_WIDTH: i32 = 580;
const PANEL_MAX_HEIGHT: i32 = 556;

/// Top of the Recommended grid, and the height of one of its rows.
const REC_TOP: i32 = 342;
const REC_ROW_H: i32 = 52;

use std::sync::atomic::{AtomicBool, Ordering};

const HOVER_NONE: i32 = -1;
const HOVER_SEARCH: i32 = -2;
const HOVER_POWER: i32 = -4;
const HOVER_PROFILE: i32 = -12;
const HOVER_OPEN_MATCH: i32 = -9;
const HOVER_WEB_SEARCH: i32 = -13;
/// "All apps >" button in the Pinned header.
const HOVER_ALL_APPS: i32 = -14;
/// Back chevron shown at the top-left of the All apps list.
const HOVER_BACK: i32 = -15;
/// "More >" / "Less <" toggle in the Recommended header.
const HOVER_REC_MORE: i32 = -16;
/// Settings gear button next to Power in the Lumina 11 footer.
const HOVER_SETTINGS_BTN: i32 = -17;
const HOVER_REC_BASE: i32 = 10000;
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

/// True when the user clicked the Start menu search pill or started typing.
static SEARCH_FOCUSED: AtomicBool = AtomicBool::new(false);
static SUBMENU_OPEN: AtomicBool = AtomicBool::new(false);
/// Keyboard-selected result index in Search / List mode.
static SELECTED_MATCH: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
/// True when the Recommended section is expanded ("More >" was clicked).
static REC_EXPANDED: AtomicBool = AtomicBool::new(false);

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
    rec_more_btn: RECT,
    footer: RECT,
    power: RECT,
    settings: RECT,
    avatar: RECT,
    name_rect: RECT,
    back_btn: RECT,
    pad: i32,
    grid_cols: i32,
    cell_w: i32,
    cell_h: i32,
    row_h: i32,
    /// Number of rows the Recommended grid shows (2 collapsed, 4 expanded).
    rec_rows: i32,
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
            if !active && !SUBMENU_OPEN.load(Ordering::SeqCst) {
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

/// One entry of the Recommended grid: a pinned app or a recent document.
#[derive(Clone, Copy)]
enum RecItem {
    App(usize),
    Recent(usize),
}

/// Windows 11 shows two rows of Recommended items by default; "More >"
/// expands the section to four rows.
fn rec_row_count() -> i32 {
    if REC_EXPANDED.load(Ordering::Relaxed) {
        4
    } else {
        2
    }
}

/// The Recommended grid contents, two columns wide (matches Lumina 11 spec).
fn rec_items(st: &AppState, rows: i32) -> Vec<Option<RecItem>> {
    let mut out: Vec<Option<RecItem>> = Vec::with_capacity((rows * 2) as usize);
    for slot in 0..(rows * 2) as usize {
        if slot < 3 {
            if recent_file_at(slot).is_some() {
                out.push(Some(RecItem::Recent(slot)));
                continue;
            }
        }
        let idx = 12 + slot;
        if idx < st.start.apps.len() {
            out.push(Some(RecItem::App(idx)));
        } else {
            out.push(None);
        }
    }
    out
}

/// The All apps list is alphabetical; the Pinned grid keeps the taskbar
/// pin order, so the two views index the app list differently.
fn list_order(st: &AppState) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..st.start.apps.len()).collect();
    idx.sort_by(|&a, &b| st.start.apps[a].key.cmp(&st.start.apps[b].key));
    idx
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
    // Header row: the section title on the left, the "All apps >" button on
    // the far right, exactly like Windows 11.
    let heading = RECT {
        left: margin,
        top: px(74),
        right: width - px(160),
        bottom: px(100),
    };
    let all_btn = RECT {
        left: width - margin - px(78),
        top: px(73),
        right: width - margin,
        bottom: px(99),
    };
    // Back chevron, shown at the top-left of the All apps list.
    let back_btn = RECT {
        left: margin,
        top: px(22),
        right: margin + px(28),
        bottom: px(58),
    };
    let pad = px(6);
    let grid_cols = 6;
    let content = RECT {
        left: px(22),
        top: px(102),
        right: width - px(22),
        bottom: px(296),
    };
    let rec_heading = RECT {
        left: margin,
        top: px(312),
        right: width - margin,
        bottom: px(336),
    };
    let rec_more_btn = RECT {
        left: width - margin - px(66),
        top: px(311),
        right: width - margin,
        bottom: px(337),
    };
    // The Recommended grid grows from two rows to four when "More >" is
    // clicked, so its height follows the row count; on a short panel the
    // grid is clipped to the space above the footer.
    let rec_space = (footer.top - px(10) - px(REC_TOP)).max(px(REC_ROW_H));
    let rec_rows = rec_row_count().min((rec_space / px(REC_ROW_H)).max(1));
    let rec_content = RECT {
        left: margin,
        top: px(REC_TOP),
        right: width - margin,
        bottom: px(REC_TOP + rec_rows * REC_ROW_H),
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
    let settings = RECT {
        left: width - margin - btn_s,
        top: cy - btn_s / 2,
        right: width - margin,
        bottom: cy - btn_s / 2 + btn_s,
    };
    let power = RECT {
        left: settings.left - px(6) - btn_s,
        top: cy - btn_s / 2,
        right: settings.left - px(6),
        bottom: cy - btn_s / 2 + btn_s,
    };
    let name_rect = RECT {
        left: avatar.right + px(12),
        top: footer.top,
        right: (avatar.right + px(12) + px(210)).min(power.left - px(16)),
        bottom: footer.bottom,
    };
    let cell_w = ((content.right - content.left - pad * 2) / grid_cols).max(px(40));
    let cell_h = px(80);
    let row_h = px(40);

    Layout {
        search,
        all_btn,
        back_btn,
        heading,
        content,
        rec_heading,
        rec_more_btn,
        rec_content,
        footer,
        power,
        settings,
        avatar,
        name_rect,
        pad,
        grid_cols,
        cell_w,
        cell_h,
        row_h,
        rec_rows,
    }
}

fn view_mode(st: &AppState) -> ViewMode {
    // Real Windows 11 has no category browser: the flyout either shows the
    // Pinned/Recommended grid or the flat alphabetical All apps list.
    if !st.start.query.is_empty() || st.start.all_apps {
        ViewMode::List
    } else {
        ViewMode::Grid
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

fn app_matches_filter(app: &StartApp, q: &str) -> bool {
    q.is_empty() || app.key.contains(q)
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
    if q.is_empty() {
        st.start.apps.len()
    } else {
        st.start
            .apps
            .iter()
            .filter(|a| app_matches_filter(a, &q))
            .count()
    }
}

/// App index of the pos-th visible item in the current view.
fn match_at(st: &AppState, pos: usize) -> Option<usize> {
    let q = st.start.query.to_lowercase();
    if !q.is_empty() {
        let mut n = 0usize;
        for (i, app) in st.start.apps.iter().enumerate() {
            if app_matches_filter(app, &q) {
                if n == pos {
                    return Some(i);
                }
                n += 1;
            }
        }
        return None;
    }
    match view_mode(st) {
        // The All apps list is alphabetical.
        ViewMode::List => list_order(st).get(pos).copied(),
        // The Pinned grid follows the taskbar pin order.
        ViewMode::Grid => {
            if pos < st.start.apps.len() {
                Some(pos)
            } else {
                None
            }
        }
    }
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

/// Layout for the current state: the list view claims the whole content
/// area, and the All apps page shifts the search pill right to make room
/// for the back chevron.
fn layout_for_state(st: &AppState, width: i32, height: i32) -> Layout {
    let scale = scale_of(st);
    let mut lay = compute_layout(width, height, scale);
    if view_mode(st) == ViewMode::List {
        lay.content.bottom =
            (lay.footer.top - (8.0 * scale).round() as i32).max(lay.content.top + 40);
    }
    if st.start.all_apps {
        lay.search.left = lay.back_btn.right + (8.0 * scale).round() as i32;
    }
    lay
}

unsafe fn layout_for(hwnd: HWND, st: &AppState) -> Option<(i32, i32, Layout)> {
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut client);
    let width = client.right - client.left;
    let height = client.bottom - client.top;
    if width <= 0 || height <= 0 {
        return None;
    }
    let lay = layout_for_state(st, width, height);
    Some((width, height, lay))
}

fn hit(lay: &Layout, st: &AppState, x: i32, y: i32) -> i32 {
    let scale = scale_of(st);
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };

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

    // The All apps page carries a back chevron at the top-left; the Pinned
    // grid carries the "All apps >" button in its header instead.
    if st.start.all_apps {
        if point_in(&lay.back_btn, x, y) {
            return HOVER_BACK;
        }
    } else {
        if point_in(&lay.all_btn, x, y) {
            return HOVER_ALL_APPS;
        }
        if point_in(&lay.rec_more_btn, x, y) {
            return HOVER_REC_MORE;
        }
    }
    if point_in(&lay.avatar, x, y) || point_in(&lay.name_rect, x, y) {
        return HOVER_PROFILE;
    }
    if point_in(&lay.power, x, y) {
        return HOVER_POWER;
    }
    if point_in(&lay.settings, x, y) {
        return HOVER_SETTINGS_BTN;
    }

    let count = match_count(st);
    match view_mode(st) {
        ViewMode::Grid => {
            let pinned_count = count.min(12);
            if let Some(pos) = item_at(lay, st, x, y, pinned_count) {
                return pos as i32;
            }
            // Recommended grid: two columns of apps and recent documents.
            if point_in(&lay.rec_content, x, y) {
                let rec_w = (lay.rec_content.right - lay.rec_content.left) / 2;
                let rec_h = (lay.rec_content.bottom - lay.rec_content.top) / lay.rec_rows.max(1);
                if rec_w > 0 && rec_h > 0 {
                    let col = (x - lay.rec_content.left) / rec_w;
                    let row = (y - lay.rec_content.top) / rec_h;
                    if (0..2).contains(&col) && (0..lay.rec_rows).contains(&row) {
                        let slot = (row * 2 + col) as usize;
                        let items = rec_items(st, lay.rec_rows);
                        match items.get(slot).copied().flatten() {
                            Some(RecItem::App(idx)) => return HOVER_REC_BASE + idx as i32,
                            Some(RecItem::Recent(slot)) => {
                                return HOVER_REC_BASE + 500 + slot as i32
                            }
                            None => {}
                        }
                    }
                }
            }
            HOVER_NONE
        }
        ViewMode::List => {
            if let Some(pos) = item_at(lay, st, x, y, count) {
                return pos as i32;
            }
            HOVER_NONE
        }
    }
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
    SEARCH_FOCUSED.store(false, Ordering::Relaxed);
    REC_EXPANDED.store(false, Ordering::Relaxed);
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
    // Real Windows 11 centres the Start menu horizontally on the monitor in
    // the default centred taskbar mode, and hugs the left side of the Start
    // button when the taskbar is left-aligned.
    let mut start_left = bar_rect.left + bar.start_rect.left;
    let mut start_right = bar_rect.left + bar.start_rect.right;
    if start_right <= start_left {
        // The bar has not been laid out yet; fall back to the work area.
        start_left = work.left;
        start_right = work.left + px(44);
    }
    let _ = start_right;
    let mut x = if st.align_left {
        // Left-aligned taskbar: the panel hugs the Start button.
        start_left
    } else {
        // Centred taskbar: centre the panel on the monitor's work area.
        (work.left + work.right) / 2 - width / 2
    };
    // Never let the panel run off the monitor.
    let min_x = work.left + px(8);
    let max_x = (work.right - width - px(8)).max(min_x);
    x = x.clamp(min_x, max_x);
    let mut y = bar_rect.top - height - px(12);
    if y < work.top + px(8) {
        y = work.top + px(8);
    }

    crate::util::round_window_smooth(st.start.hwnd, false);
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
        HOVER_SEARCH => {
            // Focus the inline search pill visually and for keyboard input.
            SEARCH_FOCUSED.store(true, Ordering::Relaxed);
            SetForegroundWindow(hwnd);
            SetFocus(hwnd);
            InvalidateRect(hwnd, null_mut(), FALSE);
        }
        HOVER_ALL_APPS => {
            // "All apps >" opens the flat alphabetical list.
            st.start.all_apps = true;
            st.start.scroll = 0;
            st.start.hover = HOVER_NONE;
            InvalidateRect(hwnd, null_mut(), FALSE);
        }
        HOVER_BACK => {
            // The back chevron returns to the Pinned / Recommended grid.
            st.start.all_apps = false;
            st.start.scroll = 0;
            st.start.hover = HOVER_NONE;
            InvalidateRect(hwnd, null_mut(), FALSE);
        }
        HOVER_REC_MORE => {
            // "More >" / "Less <" expands the Recommended section in place.
            REC_EXPANDED.store(!REC_EXPANDED.load(Ordering::Relaxed), Ordering::Relaxed);
            st.start.hover = HOVER_NONE;
            InvalidateRect(hwnd, null_mut(), FALSE);
        }
        HOVER_PROFILE => {
            return StartAction::Profile;
        }
        HOVER_POWER => {
            // The modal menu pumps messages, so release the state borrow
            // before showing it.
            return StartAction::Power;
        }
        HOVER_SETTINGS_BTN => {
            hide(st);
            if let Some(p) = std::env::current_exe()
                .ok()
                .and_then(|e| e.parent().map(|d| d.join("winrust-settings.exe")))
                .filter(|p| p.exists())
            {
                return StartAction::Launch(p.to_string_lossy().to_string());
            }
            open_uri("ms-settings:personalization");
            return StartAction::None;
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
            } else if st.start.all_apps {
                st.start.all_apps = false;
                st.start.scroll = 0;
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
    // Recommended grid: recently opened documents first, then apps.
    if h >= HOVER_REC_BASE + 500 && h < HOVER_REC_BASE + 600 {
        let slot = (h - HOVER_REC_BASE - 500) as usize;
        if let Some((_, path)) = recent_file_at(slot) {
            return Some(RightTarget::Recent(path));
        }
        return None;
    }
    if h >= HOVER_REC_BASE && h < HOVER_REC_BASE + 500 {
        let idx = (h - HOVER_REC_BASE) as usize;
        if let Some(app) = st.start.apps.get(idx) {
            return Some(RightTarget::App(app.name.clone(), app.path.clone()));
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

    SUBMENU_OPEN.store(true, Ordering::SeqCst);
    let cmd = crate::menu::track_popup_menu(hwnd, menu, false) as i32;
    SUBMENU_OPEN.store(false, Ordering::SeqCst);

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
    SUBMENU_OPEN.store(true, Ordering::SeqCst);
    let cmd = crate::menu::track_popup_menu(hwnd, menu, false) as i32;
    SUBMENU_OPEN.store(false, Ordering::SeqCst);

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

    SUBMENU_OPEN.store(true, Ordering::SeqCst);
    let cmd = crate::menu::track_popup_menu(hwnd, menu, true) as i32;
    SUBMENU_OPEN.store(false, Ordering::SeqCst);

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
    SUBMENU_OPEN.store(true, Ordering::SeqCst);
    let cmd = crate::menu::track_popup_menu(hwnd, menu, true) as i32;
    SUBMENU_OPEN.store(false, Ordering::SeqCst);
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
        4, // ANTIALIASED_QUALITY — crisp grayscale AA with zero RGB fringing on dark obsidian
        DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
        face_w.as_ptr(),
    )
}

unsafe fn make_icon_font(px_h: i32) -> HFONT {
    let face_w = wide("Segoe Fluent Icons");
    CreateFontW(
        -px_h,
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        4, // ANTIALIASED_QUALITY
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

    let font_body = make_font(9, dpi, 400, "Segoe UI Variable Small");
    let font_med = make_font(10, dpi, 400, "Segoe UI Variable Text");
    let font_semi = make_font(10, dpi, 500, "Segoe UI Variable Text");
    let font_head = make_font(12, dpi, 500, "Segoe UI Variable Display");
    let font_icon = make_icon_font(px(15));
    let font_chev = make_icon_font(px(10));

    let is_lumina = st.island_mode;
    // Match DWM DWMWCP_ROUND exact 8px hardware corner radius so no double corners ever appear.
    let panel_r = px(8);

    // Obsidian Frosted Glass UI: Smoked Obsidian (#181B22) solid surface
    if is_lumina {
        canvas.blend_round_rect(&client, panel_r, rgb(24, 27, 34), 1.0);
    } else {
        canvas.paint_acrylic_panel(hwnd, &client, panel_r, 0.72, 0.80);
    }

    // Top search pill: Frosted Slate (#2B2E36) capsule with Electric Cyan (#68E8FA) rim + Ctrl+K badge
    {
        let pill_r = px(18);
        let hovered = st.start.hover == HOVER_SEARCH;
        let focused = SEARCH_FOCUSED.load(Ordering::Relaxed);
        if is_lumina {
            canvas.blend_round_rect(
                &lay.search,
                pill_r,
                if focused || hovered { rgb(48, 52, 62) } else { rgb(38, 42, 50) },
                1.0,
            );
            canvas.stroke_round_rect_aa(
                &lay.search,
                pill_r,
                rgb(104, 232, 250),
                if focused { 0.85 } else if hovered { 0.65 } else { 0.45 },
            );
        } else {
            let fill_a = if th.light {
                if focused { 0.98 } else if hovered { 0.95 } else { 0.90 }
            } else {
                if focused { 0.16 } else if hovered { 0.12 } else { 0.08 }
            };
            let pill_col = if th.light { rgb(255, 255, 255) } else { th.bar_hover };
            canvas.blend_round_rect(&lay.search, pill_r, pill_col, fill_a);
            canvas.stroke_round_rect_aa(
                &lay.search,
                pill_r,
                if focused { th.accent } else { th.bar_top_border },
                if focused { 0.85 } else if hovered { 0.22 } else { 0.14 },
            );
        }
        let mut ic_r = RECT {
            left: lay.search.left + px(12),
            top: lay.search.top,
            right: lay.search.left + px(34),
            bottom: lay.search.bottom,
        };
        draw_text_flags(
            dc,
            "\u{E721}",
            &mut ic_r,
            font_icon,
            if is_lumina { rgb(164, 174, 192) } else { th.accent },
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
        // Right-aligned Ctrl+K badge pill
        let kbd_r = RECT {
            left: lay.search.right - px(58),
            top: lay.search.top + px(5),
            right: lay.search.right - px(10),
            bottom: lay.search.bottom - px(5),
        };
        if is_lumina {
            canvas.blend_round_rect(&kbd_r, px(6), rgb(24, 27, 34), 1.0);
            canvas.stroke_round_rect_aa(&kbd_r, px(6), rgb(255, 255, 255), 0.16);
            let mut kr = kbd_r;
            draw_text_flags(
                dc,
                "Ctrl+K",
                &mut kr,
                font_body,
                rgb(176, 184, 200),
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
        }
        let placeholder = if is_lumina {
            "Type here to search apps, files, settings..."
        } else {
            "Search for apps, settings, and documents"
        };
        let mut tr = RECT {
            left: lay.search.left + px(40),
            top: lay.search.top,
            right: if is_lumina { kbd_r.left - px(8) } else { lay.search.right - px(16) },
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
                    placeholder,
                    &mut ph,
                    font_med,
                    if is_lumina { rgb(148, 163, 184) } else { th.text_dim },
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
                );
            } else {
                draw_text_flags(
                    dc,
                    placeholder,
                    &mut tr,
                    font_med,
                    if is_lumina { rgb(148, 163, 184) } else { th.text_dim },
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

    // Section heading, plus the "All apps >" button in the Pinned header.
    let heading = if !st.start.query.is_empty() {
        "Search results".to_string()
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
    if st.start.query.is_empty() && !st.start.all_apps {
        let r = lay.all_btn;
        let hov = st.start.hover == HOVER_ALL_APPS;
        if is_lumina {
            canvas.blend_round_rect(&r, px(7), if hov { rgb(54, 58, 70) } else { rgb(43, 46, 54) }, 1.0);
            canvas.stroke_round_rect_aa(&r, px(7), rgb(255, 255, 255), if hov { 0.28 } else { 0.16 });
        } else if hov {
            canvas.blend_round_rect(&r, px(5), th.bar_hover, 0.12);
        }
        let col = if hov || is_lumina { rgb(224, 230, 240) } else { th.text_dim };
        let mut br = RECT {
            left: r.left + px(8),
            top: r.top,
            right: r.right - px(20),
            bottom: r.bottom,
        };
        draw_text_flags(dc, "All apps", &mut br, font_body, col, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
        let mut cr = RECT {
            left: r.right - px(20),
            top: r.top,
            right: r.right - px(6),
            bottom: r.bottom,
        };
        draw_text_flags(dc, "\u{E76C}", &mut cr, font_chev, col, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
    }

    // Back chevron at the top-left of the All apps page.
    if st.start.all_apps && st.start.query.is_empty() {
        let r = lay.back_btn;
        let hov = st.start.hover == HOVER_BACK;
        if hov {
            canvas.blend_round_rect(&r, px(5), th.bar_hover, 0.12);
        }
        let col = if hov { th.text } else { th.text_dim };
        draw_inline_chevron(dc, (r.left + r.right) / 2, (r.top + r.bottom) / 2, px(5), col, 2);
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
                let pinned_count = st.start.apps.len().min(12);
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
                            if is_lumina {
                                canvas.blend_round_rect(&tr, px(8), rgb(43, 46, 54), 1.0);
                                canvas.blend_round_rect(&tr, px(8), rgb(104, 232, 250), 0.10);
                                canvas.stroke_round_rect_aa(&tr, px(8), rgb(104, 232, 250), 0.85);
                            } else {
                                canvas.blend_round_rect(&tr, px(6), th.bar_hover, 0.09);
                                canvas.stroke_round_rect_aa(&tr, px(6), th.bar_top_border, 0.08);
                            }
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

    // Recommended section: a 2-column grid of apps and recent documents,
    // with a "More >" / "Less <" toggle in its header.
    if mode == ViewMode::Grid && (st.start.apps.len() > 12 || recent_file_at(0).is_some()) {
        let mut rh = lay.rec_heading;
        draw_text_flags(
            dc,
            "Recommended",
            &mut rh,
            font_semi,
            th.text,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT,
        );
        let mut r_more = lay.rec_more_btn;
        let hov = st.start.hover == HOVER_REC_MORE;
        if is_lumina {
            canvas.blend_round_rect(&r_more, px(7), if hov { rgb(54, 58, 70) } else { rgb(43, 46, 54) }, 1.0);
            canvas.stroke_round_rect_aa(&r_more, px(7), rgb(255, 255, 255), if hov { 0.28 } else { 0.16 });
        } else if hov {
            canvas.blend_round_rect(&r_more, px(5), th.bar_hover, 0.12);
        }
        let col = if hov || is_lumina { rgb(224, 230, 240) } else { th.text_dim };
        let expanded = REC_EXPANDED.load(Ordering::Relaxed);
        let mut br = RECT {
            left: r_more.left + px(10),
            top: r_more.top,
            right: r_more.right - px(20),
            bottom: r_more.bottom,
        };
        draw_text_flags(
            dc,
            if expanded { "Less" } else { "More" },
            &mut br,
            font_body,
            col,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT,
        );
        let mut cr = RECT {
            left: r_more.right - px(20),
            top: r_more.top,
            right: r_more.right - px(6),
            bottom: r_more.bottom,
        };
        draw_text_flags(
            dc,
            if expanded { "\u{E76B}" } else { "\u{E76C}" },
            &mut cr,
            font_chev,
            col,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );

        let rec_w = (lay.rec_content.right - lay.rec_content.left) / 2;
        let rec_h = (lay.rec_content.bottom - lay.rec_content.top) / lay.rec_rows.max(1);
        let items = rec_items(st, lay.rec_rows);
        for (slot, item) in items.iter().enumerate() {
            let Some(item) = *item else {
                continue;
            };
            let col_i = (slot % 2) as i32;
            let row_i = (slot / 2) as i32;
            let cell = RECT {
                left: lay.rec_content.left + col_i * rec_w,
                top: lay.rec_content.top + row_i * rec_h + px(2),
                right: lay.rec_content.left + (col_i + 1) * rec_w - px(8),
                bottom: lay.rec_content.top + (row_i + 1) * rec_h - px(2),
            };
            let icon_size = px(32);
            let icon_x = cell.left + px(8);
            let icon_y = (cell.top + cell.bottom) / 2 - icon_size / 2;
            let (name, sub_text, icon_opt, hover_id) = match item {
                RecItem::Recent(slot) => {
                    let Some((rname, rpath)) = recent_file_at(slot) else {
                        continue;
                    };
                    (
                        rname,
                        "Recently opened",
                        AppIcon::for_shell_path(&rpath),
                        HOVER_REC_BASE + 500 + slot as i32,
                    )
                }
                RecItem::App(idx) => {
                    let Some(app_idx) = raw_app_idx(st, idx) else {
                        continue;
                    };
                    let (aname, aicon) = app_icon_for(st, app_idx);
                    (aname, "Recently added", aicon, HOVER_REC_BASE + idx as i32)
                }
            };
            let rec_hov = st.start.hover == hover_id;
            if rec_hov {
                if is_lumina {
                    canvas.blend_round_rect(&cell, px(8), rgb(43, 46, 54), 1.0);
                    canvas.blend_round_rect(&cell, px(8), rgb(104, 232, 250), 0.09);
                    canvas.stroke_round_rect_aa(&cell, px(8), rgb(104, 232, 250), 0.85);
                } else {
                    canvas.blend_round_rect(&cell, px(6), th.bar_hover, 0.09);
                }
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
                if is_lumina && rec_hov { rgb(104, 232, 250) } else { th.text_dim },
                DT_SINGLELINE | DT_TOP | DT_LEFT | DT_END_ELLIPSIS,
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

    // Footer: translucent darker strip + 1 px top divider. Windows 11 22H2+
    // shows the user avatar and name on the left and a single power button
    // on the right; the Windows 10 quick-launch icon row is gone.
    canvas.blend_round_rect(&lay.footer, 0, rgb(0, 0, 0), if th.light { 0.04 } else { 0.16 });
    canvas.blend_hline(0, width, lay.footer.top, th.bar_top_border, if th.light { 0.08 } else { 0.09 });

    if st.start.hover == HOVER_PROFILE {
        let prof_r = RECT {
            left: lay.avatar.left - px(6),
            top: lay.avatar.top - px(6),
            right: lay.name_rect.right,
            bottom: lay.avatar.bottom + px(6),
        };
        canvas.blend_round_rect(&prof_r, px(6), th.bar_hover, 0.10);
        canvas.stroke_round_rect_aa(&prof_r, px(6), th.bar_top_border, 0.10);
    }
    let av_rad = (lay.avatar.right - lay.avatar.left) / 2;
    let av_bg = if is_lumina {
        rgb(104, 232, 250) // Electric Cyan Glow (#68E8FA) avatar badge
    } else if th.light {
        rgb(210, 214, 222)
    } else {
        rgb(72, 74, 80)
    };
    canvas.blend_round_rect(&lay.avatar, av_rad, av_bg, 1.0);
    canvas.stroke_round_rect_aa(&lay.avatar, av_rad, rgb(255, 255, 255), 0.22);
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
        if is_lumina { rgb(18, 22, 30) } else { th.text },
        DT_SINGLELINE | DT_VCENTER | DT_CENTER,
    );
    let mut nr = lay.name_rect;
    let user_label = if is_lumina {
        format!("{} · Admin", st.start.user)
    } else {
        st.start.user.clone()
    };
    draw_text_flags(
        dc,
        &user_label,
        &mut nr,
        font_semi,
        th.text,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
    );

    // Right footer controls: Frosted Slate (#2B2E36) rounded Power & Settings buttons with Segoe Fluent Icons.
    for (rect, hov, fluent_ic) in [
        (lay.power, st.start.hover == HOVER_POWER, "\u{E7E8}"),
        (lay.settings, st.start.hover == HOVER_SETTINGS_BTN, "\u{E713}"),
    ] {
        let r = RECT {
            left: rect.left + px(1),
            top: rect.top + px(1),
            right: rect.right - px(1),
            bottom: rect.bottom - px(1),
        };
        if is_lumina {
            canvas.blend_round_rect(&r, px(8), if hov { rgb(56, 60, 72) } else { rgb(43, 46, 54) }, 1.0);
            canvas.stroke_round_rect_aa(&r, px(8), if hov { rgb(104, 232, 250) } else { rgb(255, 255, 255) }, if hov { 0.65 } else { 0.16 });
        } else if hov {
            canvas.blend_round_rect(&r, px(8), th.bar_hover, 0.14);
            canvas.stroke_round_rect_aa(&r, px(8), rgb(255, 255, 255), 0.18);
        }
        let mut ir = r;
        draw_text_flags(
            dc,
            fluent_ic,
            &mut ir,
            font_icon,
            if hov { rgb(248, 250, 252) } else { rgb(214, 222, 234) },
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
    }

    // Final crisp 1px specular border aligned exactly to DWM's 8px rounded corners
    // (drawn last so the darker footer never overwrites the bottom corners).
    if is_lumina {
        canvas.stroke_round_rect_aa(&client, panel_r, rgb(255, 255, 255), 0.22);
    }

    BitBlt(hdc, 0, 0, width, height, dc, 0, 0, SRCCOPY);
    drop(canvas);

    DeleteObject(font_body as HGDIOBJ);
    DeleteObject(font_med as HGDIOBJ);
    DeleteObject(font_semi as HGDIOBJ);
    DeleteObject(font_head as HGDIOBJ);
    DeleteObject(font_icon as HGDIOBJ);
    DeleteObject(font_chev as HGDIOBJ);
    EndPaint(hwnd, &ps);
}
