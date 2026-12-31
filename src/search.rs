//! Own search panel.
//!
//! A rounded popup anchored above the Search button: a live query field with
//! results grouped into apps, Windows settings pages, matching files from the
//! user's folders and a web search row. Arrow keys move the selection, Enter
//! opens it and Esc closes the panel. The Windows key hook routes Win+S here.

use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::canvas::Canvas;
use crate::glyphs;
use crate::state::{try_with_state, AppState};
use crate::theme::Theme;
use crate::util::*;

const PANEL_WIDTH: i32 = 600;
const PANEL_MAX_HEIGHT: i32 = 520;
const PANEL_MIN_HEIGHT: i32 = 180;
const HEADER_H: i32 = 58;
const FOOTER_H: i32 = 34;
const ROW_H: i32 = 44;
const HEADING_H: i32 = 26;
const WM_MOUSELEAVE: u32 = 0x02A3;
const MAX_FILES: usize = 8;
const FILE_BUDGET: usize = 4000;

const SETTINGS: &[(&str, &str, &str)] = &[
    ("display", "Display settings", "ms-settings:display"),
    ("night light", "Night light", "ms-settings:nightlight"),
    ("sound", "Sound settings", "ms-settings:sound"),
    ("volume", "Sound settings", "ms-settings:sound"),
    ("bluetooth", "Bluetooth & devices", "ms-settings:bluetooth"),
    ("devices", "Bluetooth & devices", "ms-settings:bluetooth"),
    ("wifi", "Wi-Fi settings", "ms-settings:network-wifi"),
    ("network", "Network & internet", "ms-settings:network"),
    ("vpn", "VPN settings", "ms-settings:network-vpn"),
    ("apps", "Installed apps", "ms-settings:appsfeatures"),
    ("default apps", "Default apps", "ms-settings:defaultapps"),
    ("startup", "Startup apps", "ms-settings:startupapps"),
    ("theme", "Personalization", "ms-settings:personalization"),
    ("personalization", "Personalization", "ms-settings:personalization"),
    ("background", "Background settings", "ms-settings:personalization-background"),
    ("colors", "Colors settings", "ms-settings:personalization-colors"),
    ("taskbar", "Taskbar settings", "ms-settings:taskbar"),
    ("power", "Power & battery", "ms-settings:powersleep"),
    ("battery", "Power & battery", "ms-settings:powersleep"),
    ("storage", "Storage settings", "ms-settings:storagesense"),
    ("update", "Windows Update", "ms-settings:windowsupdate"),
    ("windows update", "Windows Update", "ms-settings:windowsupdate"),
    ("about", "About your PC", "ms-settings:about"),
    ("system", "System settings", "ms-settings:about"),
    ("mouse", "Mouse settings", "ms-settings:mousetouchpad"),
    ("touchpad", "Touchpad settings", "ms-settings:devices-touchpad"),
    ("keyboard", "Typing settings", "ms-settings:typing"),
    ("language", "Language & region", "ms-settings:regionlanguage"),
    ("date", "Date & time", "ms-settings:dateandtime"),
    ("time", "Date & time", "ms-settings:dateandtime"),
    ("notifications", "Notifications settings", "ms-settings:notifications"),
    ("privacy", "Privacy & security", "ms-settings:privacy"),
    ("camera", "Camera privacy", "ms-settings:privacy-webcam"),
    ("microphone", "Microphone privacy", "ms-settings:privacy-microphone"),
    ("location", "Location privacy", "ms-settings:privacy-location"),
    ("accounts", "Accounts", "ms-settings:yourinfo"),
    ("sign-in", "Sign-in options", "ms-settings:signinoptions"),
];

/// Instant Ferrum suite & system commands searchable right from Win+S.
const COMMANDS: &[(&str, &str, &str, &str)] = &[
    ("glass studio", "Glass Studio", "System App", "__GLASS_STUDIO__"),
    ("settings", "Glass Studio", "System App", "__GLASS_STUDIO__"),
    ("ferrum files", "Glass Explorer", "System App", "__FERRUM_FILES__"),
    ("file explorer", "Glass Explorer", "System App", "__FERRUM_FILES__"),
    ("ferrum tasks", "Ferrum Tasks", "System App", "__FERRUM_TASKS__"),
    ("task manager", "Ferrum Tasks", "System App", "__FERRUM_TASKS__"),
    ("ferrum cleaner", "Ferrum Cleaner", "Command", "__FERRUM_CLEANER__"),
    ("disk cleaner", "Ferrum Cleaner", "Command", "__FERRUM_CLEANER__"),
    ("screenshot", "Ferrum Snip", "Command", "__FERRUM_SNIP__"),
    ("snip", "Ferrum Snip", "Command", "__FERRUM_SNIP__"),
    ("terminal", "Lumina Terminal", "System App", "wt.exe"),
    ("powershell", "PowerShell", "System App", "powershell.exe"),
    ("cmd", "Command Prompt", "System App", "cmd.exe"),
    ("control panel", "Control Panel", "System App", "control.exe"),
    ("recycle bin", "Recycle Bin", "System App", "shell:RecycleBinFolder"),
    ("lock", "Lock PC", "Command", "__LOCK__"),
    ("restart", "Restart PC", "Command", "__RESTART__"),
    ("shutdown", "Shut down PC", "Command", "__SHUTDOWN__"),
];

fn looks_like_url(q: &str) -> Option<String> {
    let s = q.trim();
    if s.contains(' ') || s.len() < 4 { return None; }
    if s.starts_with("http://") || s.starts_with("https://") { return Some(s.to_string()); }
    for tld in [".com", ".org", ".net", ".io", ".dev", ".app", ".gg", ".ai", ".co"] {
        if s.ends_with(tld) && !s.starts_with('.') { return Some(format!("https://{}", s)); }
    }
    None
}

fn looks_like_path(q: &str) -> Option<String> {
    let s = q.trim();
    if (s.len() >= 3 && s.as_bytes()[1] == b':' && (s.as_bytes()[2] == b'\\' || s.as_bytes()[2] == b'/')) || s.starts_with("\\\\") {
        if Path::new(s).exists() { return Some(s.to_string()); }
    }
    None
}

fn app_score(key: &str, q: &str) -> u8 {
    if key.starts_with(q) { 0 }
    else if key.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(q)) { 1 }
    else { 2 }
}

pub enum SearchAction {
    None,
    Launch(String),
}

enum Kind {
    App(usize),
    Setting(&'static str),
    File(String),
    Web(String),
    Calc(String),
    Cmd(&'static str),
}

struct Row {
    kind: Kind,
    label: String,
    sub: String,
    section: u8,
}

struct RowGeom {
    rect: RECT,
    heading: Option<u8>,
}

pub unsafe fn create(hinstance: HINSTANCE) -> HWND {
    let class_name = wide("TaskbarRustSearch");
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
        wide("Search").as_ptr(),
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
                if st.search.hover != -1 {
                    st.search.hover = -1;
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
            });
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = point(lparam);
            let action = try_with_state(|st| on_left_down(st, x, y));
            if let Some(SearchAction::Launch(p)) = action {
                launch(&p);
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = (((wparam >> 16) & 0xFFFF) as u16 as i16) as i32;
            try_with_state(|st| on_wheel(st, delta));
            0
        }
        WM_SETCURSOR => {
            let hand = try_with_state(|st| st.search.hover >= 0).unwrap_or(false);
            if hand {
                SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                1
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_KEYDOWN => {
            let action = try_with_state(|st| on_key_down(st, wparam as u16));
            if let Some(SearchAction::Launch(p)) = action {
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
                st.search.visible = false;
                st.search.hwnd = null_mut();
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
        .get(st.search.bar)
        .map(|b| b.scale)
        .unwrap_or(1.0)
        .max(0.5)
}

/// Open the search panel above the Search button, or close it when open.
pub fn toggle(st: &mut AppState, bar_index: usize) {
    unsafe {
        if st.search.hwnd.is_null() {
            return;
        }
        if st.search.visible {
            hide(st);
            return;
        }
        let now = GetTickCount64();
        if st.search.hidden_at != 0 && now.saturating_sub(st.search.hidden_at) < 300 {
            st.search.hidden_at = 0;
            return;
        }
        st.search.hidden_at = 0;
        show(st, bar_index);
    }
}

/// Toggle from the Win+S hotkey; a key press is never the tail of a dismissal.
pub fn toggle_from_key(st: &mut AppState, bar_index: usize) {
    unsafe {
        if st.search.hwnd.is_null() {
            return;
        }
        if st.search.visible {
            hide(st);
            return;
        }
        st.search.hidden_at = 0;
        press_keys(&[VK_MENU]);
        show(st, bar_index);
    }
}

pub fn hide(st: &mut AppState) {
    if st.search.visible {
        unsafe {
            ShowWindow(st.search.hwnd, SW_HIDE);
        }
        st.search.visible = false;
    }
    st.search.hover = -1;
}

fn hide_external(st: &mut AppState) {
    if st.search.visible {
        hide(st);
        st.search.hidden_at = unsafe { GetTickCount64() };
    }
}

#[allow(dead_code)]
pub unsafe fn show(st: &mut AppState, bar_index: usize) {
    if bar_index >= st.bars.len() || st.search.hwnd.is_null() {
        return;
    }
    crate::preview::hide(st);
    crate::flyout::hide(st);
    crate::quick::hide(st);
    crate::start::hide(st);
    crate::widgets::hide(st);
    crate::taskview::hide(st);
    crate::jump::dismiss(st);
    crate::tray::dismiss(st);

    st.search.bar = bar_index;
    st.search.query.clear();
    st.search.files.clear();
    st.search.selected = 0;
    st.search.hover = -1;
    st.search.scroll = 0;
    st.search.visible = true;

    apply_geometry(st);
    ShowWindow(st.search.hwnd, SW_SHOW);
    SetForegroundWindow(st.search.hwnd);
    SetFocus(st.search.hwnd);
    InvalidateRect(st.search.hwnd, null_mut(), FALSE);
}

fn content_rect(width: i32, height: i32, scale: f64) -> RECT {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    RECT {
        left: px(12),
        top: px(HEADER_H),
        right: width - px(12),
        bottom: (height - px(FOOTER_H)).max(px(HEADER_H)),
    }
}

fn rows_height(rows: &[Row], scale: f64, show_headings: bool) -> i32 {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let mut total = px(8) + px(8);
    let mut last = 255u8;
    for row in rows {
        if show_headings && row.section != last {
            total += px(HEADING_H);
            last = row.section;
        }
        total += px(ROW_H);
    }
    total
}

fn max_scroll(rows: &[Row], content: &RECT, scale: f64, show_headings: bool) -> i32 {
    (rows_height(rows, scale, show_headings) - (content.bottom - content.top)).max(0)
}

fn layout_rows(rows: &[Row], content: &RECT, scroll: i32, scale: f64, show_headings: bool) -> Vec<RowGeom> {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let mut out = Vec::with_capacity(rows.len());
    let mut y = content.top + px(8) - scroll;
    let mut last = 255u8;
    for row in rows {
        let mut heading = None;
        if show_headings && row.section != last {
            heading = Some(row.section);
            y += px(HEADING_H);
            last = row.section;
        }
        let rect = RECT {
            left: content.left + px(4),
            top: y,
            right: content.right - px(4),
            bottom: y + px(ROW_H),
        };
        out.push(RowGeom { rect, heading });
        y += px(ROW_H);
    }
    out
}

fn panel_height(rows: &[Row], scale: f64, show_headings: bool) -> i32 {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    px(HEADER_H) + rows_height(rows, scale, show_headings) + px(FOOTER_H)
}

/// Size and place the panel above the Search button, growing and shrinking
/// with the number of results.
unsafe fn apply_geometry(st: &mut AppState) {
    let hwnd = st.search.hwnd;
    let bar_index = st.search.bar;
    if hwnd.is_null() || bar_index >= st.bars.len() {
        return;
    }
    let rows = build_rows(st);
    let scale = st.bars[bar_index].scale.max(0.5);
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let bar_rect = st.bars[bar_index].rc_shown;
    let work = st.bars[bar_index].rc_work;

    let width = px(PANEL_WIDTH);
    let show_headings = !(st.island_mode && st.search.query.trim().is_empty());
    let avail = (bar_rect.top - work.top - px(10)).max(px(PANEL_MIN_HEIGHT));
    let height = panel_height(&rows, scale, show_headings)
        .max(px(PANEL_MIN_HEIGHT))
        .min(px(PANEL_MAX_HEIGHT))
        .min(avail);

    let (mut x, mut y) = if st.menubar_mode || st.island_mode {
        let mon_w = work.right - work.left;
        let mon_h = work.bottom - work.top;
        (
            work.left + (mon_w - width) / 2,
            work.top + (mon_h / 6).max(px(48)),
        )
    } else {
        let center = bar_rect.left + (st.bars[bar_index].search_rect.left + st.bars[bar_index].search_rect.right) / 2;
        (center - width / 2, bar_rect.top - height - px(8))
    };
    let min_x = work.left + px(8);
    let max_x = work.right - width - px(8);
    if max_x >= min_x {
        x = x.clamp(min_x, max_x);
    }
    if y < work.top + px(8) {
        y = work.top + px(8);
    }
    let max_y = bar_rect.top - height - px(8);
    if max_y >= work.top + px(8) {
        y = y.min(max_y);
    }

    crate::util::round_window_smooth(hwnd, false);
    SetWindowPos(
        hwnd,
        HWND_TOPMOST,
        x,
        y,
        width,
        height,
        SWP_NOACTIVATE | SWP_SHOWWINDOW,
    );
}

fn short_path(p: &str) -> String {
    let path = Path::new(p);
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let parent = path
        .parent()
        .and_then(|d| d.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("");
    if parent.is_empty() {
        name.to_string()
    } else {
        format!("{} / {}", parent, name)
    }
}

fn walk_files(dir: &Path, q: &str, out: &mut Vec<(String, String)>, budget: &mut usize, depth: usize) {
    if depth > 3 || *budget == 0 || out.len() >= MAX_FILES {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        if *budget == 0 || out.len() >= MAX_FILES {
            return;
        }
        *budget -= 1;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            let low = name.to_lowercase();
            if low == "node_modules" || low == "$recycle.bin" {
                continue;
            }
            walk_files(&path, q, out, budget, depth + 1);
        } else if name.to_lowercase().contains(q) {
            if let Some(p) = path.to_str() {
                out.push((name, p.to_string()));
            }
        }
    }
}

fn search_files(q: &str) -> Vec<(String, String)> {
    if q.chars().count() < 2 {
        return Vec::new();
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let base = PathBuf::from(profile);
        for name in ["Desktop", "Documents", "Downloads", "Pictures"] {
            let dir = base.join(name);
            if dir.is_dir() {
                roots.push(dir);
            }
        }
    }
    let mut out: Vec<(String, String)> = Vec::new();
    let mut budget = FILE_BUDGET;
    for root in roots {
        walk_files(&root, q, &mut out, &mut budget, 0);
        if out.len() >= MAX_FILES || budget == 0 {
            break;
        }
    }
    out.truncate(MAX_FILES);
    out
}

unsafe fn build_rows(st: &mut AppState) -> Vec<Row> {
    crate::start::ensure_apps_loaded(st);
    let q = st.search.query.trim().to_lowercase();
    let mut rows: Vec<Row> = Vec::new();
    if q.is_empty() {
        if st.island_mode {
            // Compact Lumina 11 Command Palette default actions (matches reference)
            for (target, label, sub) in [
                ("__GLASS_STUDIO__", "Glass Studio", "System App"),
                ("wt.exe", "Lumina Terminal", "System App"),
                ("__FERRUM_FILES__", "Glass Explorer", "System App"),
                ("__FERRUM_SNIP__", "Ferrum Snip", "Command"),
            ] {
                rows.push(Row {
                    kind: Kind::Setting(target),
                    label: label.to_string(),
                    sub: sub.to_string(),
                    section: 0,
                });
            }
            return rows;
        }
        for app_idx in 0..st.start.apps.len().min(6) {
            let app = &st.start.apps[app_idx];
            rows.push(Row {
                kind: Kind::App(app_idx),
                label: app.name.clone(),
                sub: "App".to_string(),
                section: 0,
            });
        }
        for (target, label, sub) in [
            ("__FERRUM_SNIP__", "Ferrum Snip", "Capture region (Win+Shift+S)"),
            ("__FERRUM_FILES__", "Ferrum Files", "Open File Explorer"),
            ("__FERRUM_TASKS__", "Ferrum Tasks", "Open Task Manager"),
            ("__FERRUM_CLEANER__", "Ferrum Cleaner", "Free up disk space"),
        ] {
            rows.push(Row {
                kind: Kind::Setting(target),
                label: label.to_string(),
                sub: sub.to_string(),
                section: 1,
            });
        }
        return rows;
    }

    // Instant built-in calculator (e.g. "12*45", "(5+3)/2").
    if let Some(ans) = eval_calc(q.as_str()) {
        rows.push(Row {
            kind: Kind::Calc(ans.clone()),
            label: format!("= {}", ans),
            sub: "Calculator · Press Enter to copy".to_string(),
            section: 0,
        });
    }

    // Quick Ferrum Command Palette actions.
    for (kw, id, title, sub) in [
        ("store", "store", "Ferrum Store", "Native winget app manager"),
        ("rim rust", "rim_rust", "Edge Rim: Forged Rust", "Apply warm oxidized-rust rims"),
        ("rim ice", "rim_ice", "Edge Rim: Cool Ice", "Apply cool-ice glass rims"),
        ("rim gold", "rim_gold", "Edge Rim: Midnight Gold", "Apply warm gold rims"),
        ("rim emerald", "rim_emerald", "Edge Rim: Emerald", "Apply emerald rims"),
        ("lock", "lock", "Lock PC", "Lock Windows session"),
        ("flush dns", "flush_dns", "Flush DNS Cache", "Run ipconfig /flushdns"),
    ] {
        if kw.contains(q.as_str()) || q.as_str().contains(kw) {
            rows.push(Row {
                kind: Kind::Cmd(id),
                label: title.to_string(),
                sub: sub.to_string(),
                section: 0,
            });
        }
    }

    // Direct URL or local file path detection.
    if let Some(url) = looks_like_url(&st.search.query) {
        rows.push(Row {
            kind: Kind::File(url.clone()),
            label: format!("Open {}", url),
            sub: "URL · Browser".to_string(),
            section: 0,
        });
    } else if let Some(path) = looks_like_path(&st.search.query) {
        rows.push(Row {
            kind: Kind::File(path.clone()),
            label: format!("Open {}", path),
            sub: "Path".to_string(),
            section: 0,
        });
    }

    // Apps: prefix matches first, then word-start, then substring.
    let mut matches: Vec<(u8, usize)> = st
        .start
        .apps
        .iter()
        .enumerate()
        .filter(|(_, a)| a.key.contains(&q))
        .map(|(i, a)| (app_score(&a.key, &q), i))
        .collect();
    matches.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    for (_, i) in matches.into_iter().take(8) {
        rows.push(Row {
            kind: Kind::App(i),
            label: st.start.apps[i].name.clone(),
            sub: if st.start.apps[i].path.starts_with("shell:AppsFolder\\") {
                "Store app".to_string()
            } else {
                "App".to_string()
            },
            section: 0,
        });
    }

    // Ferrum commands & quick actions.
    let mut cmd_n = 0usize;
    for (kw, title, sub, target) in COMMANDS {
        if !kw.contains(q.as_str()) && !title.to_lowercase().contains(q.as_str()) {
            continue;
        }
        if rows.iter().any(|r| matches!(&r.kind, Kind::Setting(u) if *u == *target)) {
            continue;
        }
        rows.push(Row {
            kind: Kind::Setting(target),
            label: title.to_string(),
            sub: sub.to_string(),
            section: 1,
        });
        cmd_n += 1;
        if cmd_n >= 3 { break; }
    }

    // Settings pages (match both keyword and display title).
    let mut settings_n = 0usize;
    for (kw, title, uri) in SETTINGS {
        if !kw.contains(q.as_str()) && !title.to_lowercase().contains(q.as_str()) {
            continue;
        }
        if rows
            .iter()
            .any(|r| matches!(&r.kind, Kind::Setting(u) if *u == *uri))
        {
            continue;
        }
        rows.push(Row {
            kind: Kind::Setting(uri),
            label: title.to_string(),
            sub: "System settings".to_string(),
            section: 1,
        });
        settings_n += 1;
        if settings_n >= 3 {
            break;
        }
    }

    // Matching files from the fast in-memory background index (< 1 ms).
    let indexed = crate::mft::query(&q, MAX_FILES);
    if !indexed.is_empty() {
        for (name, path) in indexed {
            rows.push(Row {
                kind: Kind::File(path.clone()),
                label: name,
                sub: short_path(&path),
                section: 2,
            });
        }
    } else {
        for (name, path) in &st.search.files {
            rows.push(Row {
                kind: Kind::File(path.clone()),
                label: name.clone(),
                sub: short_path(path),
                section: 2,
            });
        }
    }

    // Web search fallback.
    rows.push(Row {
        kind: Kind::Web(q.clone()),
        label: format!("Search the web for \"{}\"", q),
        sub: "Bing".to_string(),
        section: 3,
    });
    rows
}

fn encode_query(q: &str) -> String {
    let mut out = String::new();
    for b in q.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

unsafe fn activate(st: &mut AppState, row: &Row) -> SearchAction {
    match &row.kind {
        Kind::App(idx) => {
            let Some(app) = st.start.apps.get(*idx) else {
                return SearchAction::None;
            };
            let path = app.path.clone();
            hide(st);
            SearchAction::Launch(path)
        }
        Kind::Setting(uri) => {
            let uri = uri.to_string();
            hide(st);
            match uri.as_str() {
                "__GLASS_STUDIO__" => std::env::current_exe()
                    .ok()
                    .and_then(|e| e.parent().map(|d| d.join("winrust-settings.exe")))
                    .filter(|e| e.exists())
                    .map(|p| SearchAction::Launch(p.to_string_lossy().to_string()))
                    .unwrap_or(SearchAction::Launch("ms-settings:personalization".to_string())),
                "__FERRUM_SNIP__" => {
                    let ctrl = FindWindowW(wide("TaskbarRustController").as_ptr(), null_mut());
                    if !ctrl.is_null() {
                        PostMessageW(ctrl, crate::winkey::WM_WINKEY_SNIP, 0, 0);
                    }
                    SearchAction::None
                }
                "__FERRUM_FILES__" => std::env::current_exe()
                    .ok()
                    .and_then(|e| e.parent().map(|d| d.join("winrust-explorer.exe")))
                    .filter(|e| e.exists())
                    .map(|p| SearchAction::Launch(p.to_string_lossy().to_string()))
                    .unwrap_or(SearchAction::None),
                "__FERRUM_TASKS__" => std::env::current_exe()
                    .ok()
                    .and_then(|e| e.parent().map(|d| d.join("winrust-taskmgr.exe")))
                    .filter(|e| e.exists())
                    .map(|p| SearchAction::Launch(p.to_string_lossy().to_string()))
                    .unwrap_or(SearchAction::None),
                "__FERRUM_CLEANER__" => std::env::current_exe()
                    .ok()
                    .and_then(|e| e.parent().map(|d| d.join("winrust-cleaner.exe")))
                    .filter(|e| e.exists())
                    .map(|p| SearchAction::Launch(p.to_string_lossy().to_string()))
                    .unwrap_or(SearchAction::None),
                "__LOCK__" => {
                    let _ = windows_sys::Win32::System::Shutdown::LockWorkStation();
                    SearchAction::None
                }
                "__RESTART__" => {
                    let _ = std::process::Command::new("shutdown.exe").args(["/r", "/t", "0"]).spawn();
                    SearchAction::None
                }
                "__SHUTDOWN__" => {
                    let _ = std::process::Command::new("shutdown.exe").args(["/s", "/t", "0"]).spawn();
                    SearchAction::None
                }
                _ => SearchAction::Launch(uri),
            }
        }
        Kind::File(path) => {
            let path = path.clone();
            hide(st);
            SearchAction::Launch(path)
        }
        Kind::Web(q) => {
            let url = format!("https://www.bing.com/search?q={}", encode_query(q));
            hide(st);
            SearchAction::Launch(url)
        }
        Kind::Calc(ans) => {
            copy_to_clipboard(ans);
            hide(st);
            SearchAction::None
        }
        Kind::Cmd(id) => {
            match *id {
                "store" => {
                    if let Some(p) = std::env::current_exe()
                        .ok()
                        .and_then(|e| e.parent().map(|d| d.join("winrust-store.exe")))
                        .filter(|p| p.exists())
                    {
                        let _ = std::process::Command::new(p).spawn();
                    }
                }
                "rim_rust" => crate::theme::set_rim_preset("rust"),
                "rim_ice" => crate::theme::set_rim_preset("ice"),
                "rim_gold" => crate::theme::set_rim_preset("gold"),
                "rim_emerald" => crate::theme::set_rim_preset("emerald"),
                "lock" => {
                    let _ = windows_sys::Win32::System::Shutdown::LockWorkStation();
                }
                "flush_dns" => {
                    use std::os::windows::process::CommandExt;
                    let _ = std::process::Command::new("ipconfig")
                        .arg("/flushdns")
                        .creation_flags(0x0800_0000)
                        .spawn();
                }
                _ => {}
            }
            hide(st);
            SearchAction::None
        }
    }
}

/// Re-run the query: reset selection, refresh file matches and resize.
unsafe fn query_changed(st: &mut AppState) {
    st.search.selected = 0;
    st.search.hover = -1;
    st.search.scroll = 0;
    let q = st.search.query.trim().to_lowercase();
    st.search.files = if q.chars().count() >= 2 {
        search_files(&q)
    } else {
        Vec::new()
    };
    apply_geometry(st);
    if !st.search.hwnd.is_null() {
        InvalidateRect(st.search.hwnd, null_mut(), FALSE);
    }
}

unsafe fn ensure_selected_visible(st: &mut AppState, rows: &[Row], scale: f64) {
    let hwnd = st.search.hwnd;
    if hwnd.is_null() {
        return;
    }
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut client);
    let content = content_rect(client.right - client.left, client.bottom - client.top, scale);
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let show_headings = !(st.island_mode && st.search.query.trim().is_empty());
    let max = max_scroll(rows, &content, scale, show_headings);
    for _ in 0..4 {
        let geoms = layout_rows(rows, &content, st.search.scroll, scale, show_headings);
        let Some(g) = geoms.get(st.search.selected.max(0) as usize) else {
            return;
        };
        let head = if g.heading.is_some() { px(HEADING_H) } else { 0 };
        let top = g.rect.top - head;
        let bottom = g.rect.bottom;
        if bottom > content.bottom - px(4) {
            st.search.scroll += bottom - (content.bottom - px(4));
        } else if top < content.top + px(2) {
            st.search.scroll -= (content.top + px(2)) - top;
        } else {
            break;
        }
        st.search.scroll = st.search.scroll.clamp(0, max);
    }
}

unsafe fn on_mouse_move(st: &mut AppState, x: i32, y: i32) {
    let hwnd = st.search.hwnd;
    if hwnd.is_null() {
        return;
    }
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut client);
    let scale = scale_of(st);
    let content = content_rect(client.right, client.bottom, scale);
    let show_headings = !(st.island_mode && st.search.query.trim().is_empty());
    let rows = build_rows(st);
    let geoms = layout_rows(&rows, &content, st.search.scroll, scale, show_headings);
    let mut hit = -1;
    for (i, g) in geoms.iter().enumerate() {
        if point_in(&g.rect, x, y) {
            hit = i as i32;
            break;
        }
    }
    if hit != st.search.hover {
        st.search.hover = hit;
        if hit >= 0 {
            st.search.selected = hit;
        }
        InvalidateRect(hwnd, null_mut(), FALSE);
    }
}

unsafe fn on_left_down(st: &mut AppState, x: i32, y: i32) -> SearchAction {
    let hwnd = st.search.hwnd;
    if hwnd.is_null() {
        return SearchAction::None;
    }
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut client);
    let scale = scale_of(st);
    let content = content_rect(client.right, client.bottom, scale);
    let show_headings = !(st.island_mode && st.search.query.trim().is_empty());
    let rows = build_rows(st);
    let geoms = layout_rows(&rows, &content, st.search.scroll, scale, show_headings);
    for (i, g) in geoms.iter().enumerate() {
        if point_in(&g.rect, x, y) {
            if let Some(row) = rows.get(i) {
                return activate(st, row);
            }
        }
    }
    SearchAction::None
}

unsafe fn on_wheel(st: &mut AppState, delta: i32) {
    let hwnd = st.search.hwnd;
    if hwnd.is_null() {
        return;
    }
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut client);
    let scale = scale_of(st);
    let content = content_rect(client.right, client.bottom, scale);
    let show_headings = !(st.island_mode && st.search.query.trim().is_empty());
    let rows = build_rows(st);
    let max = max_scroll(&rows, &content, scale, show_headings);
    let step = (ROW_H as f64 * scale).round().max(1.0) as i32;
    let steps = if delta > 0 {
        (delta + 119) / 120
    } else {
        -((-delta + 119) / 120)
    };
    st.search.scroll = (st.search.scroll - steps * step).clamp(0, max);
    InvalidateRect(hwnd, null_mut(), FALSE);
}

unsafe fn on_key_down(st: &mut AppState, vk: u16) -> SearchAction {
    let hwnd = st.search.hwnd;
    if hwnd.is_null() {
        return SearchAction::None;
    }
    match vk {
        VK_ESCAPE => {
            if !st.search.query.is_empty() {
                st.search.query.clear();
                st.search.files.clear();
                st.search.selected = 0;
                st.search.scroll = 0;
                InvalidateRect(hwnd, null_mut(), FALSE);
            } else {
                hide(st);
            }
            SearchAction::None
        }
        VK_RETURN => {
            let rows = build_rows(st);
            let idx = st.search.selected.max(0) as usize;
            match rows.get(idx) {
                Some(row) => activate(st, row),
                None => SearchAction::None,
            }
        }
        VK_DOWN | VK_UP | VK_NEXT | VK_PRIOR => {
            let rows = build_rows(st);
            if rows.is_empty() {
                return SearchAction::None;
            }
            let step = if vk == VK_NEXT || vk == VK_PRIOR { 3 } else { 1 };
            let last = rows.len() as i32 - 1;
            let cur = st.search.selected.clamp(0, last);
            let next = match vk {
                VK_DOWN | VK_NEXT => (cur + step).min(last),
                _ => (cur - step).max(0),
            };
            st.search.selected = next;
            st.search.hover = -1;
            ensure_selected_visible(st, &rows, scale_of(st));
            InvalidateRect(hwnd, null_mut(), FALSE);
            SearchAction::None
        }
        _ => SearchAction::None,
    }
}

unsafe fn on_char(st: &mut AppState, ch: u32) {
    if ch == 8 {
        if st.search.query.pop().is_some() {
            query_changed(st);
        }
        return;
    }
    if ch == 13 || ch == 27 || ch < 32 || ch == 127 {
        return;
    }
    if let Some(c) = char::from_u32(ch) {
        if st.search.query.chars().count() < 64 {
            st.search.query.push(c);
            query_changed(st);
        }
    }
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
        6, // CLEARTYPE_NATURAL_QUALITY
        DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
        face_w.as_ptr(),
    )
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
    DrawTextW(dc, buf.as_ptr(), buf.len() as i32 - 1, rect, flags | DT_NOPREFIX);
    SelectObject(dc, old_font);
    SetTextColor(dc, old_color);
}

fn section_title(section: u8, q_empty: bool) -> &'static str {
    match section {
        0 => {
            if q_empty {
                "Top apps"
            } else {
                "Apps"
            }
        }
        1 => "Settings",
        2 => "Files",
        _ => "Web",
    }
}

unsafe fn row_icon(
    canvas: &mut Canvas,
    row: &Row,
    st: &mut AppState,
    th: &Theme,
    x: i32,
    y: i32,
    size: i32,
    px: &dyn Fn(i32) -> i32,
) {
    let cx = x + size / 2;
    let cy = y + size / 2;
    match &row.kind {
        Kind::App(idx) => {
            let (_name, icon) = crate::start::app_icon_for(st, *idx);
            if let Some(icon) = icon {
                let pixels = icon.bitmap(size);
                canvas.blend_icon(&pixels, size, x, y);
            } else {
                glyphs::paint(
                    canvas,
                    glyphs::PLACEHOLDER,
                    cx,
                    cy,
                    size - px(4),
                    th.text_dim,
                );
            }
        }
        Kind::Setting(uri) => match *uri {
            "__FERRUM_FILES__" => glyphs::paint(canvas, glyphs::FOLDER, cx, cy, px(20), rgb(251, 191, 36)),
            "wt.exe" | "powershell.exe" | "cmd.exe" => {
                let badge = RECT {
                    left: x + px(2),
                    top: y + px(3),
                    right: x + size - px(2),
                    bottom: y + size - px(3),
                };
                canvas.blend_round_rect(&badge, px(4), rgb(30, 41, 59), 0.95);
                canvas.stroke_round_rect_aa(&badge, px(4), rgb(148, 163, 184), 0.55);
                let mut tr = badge;
                let f = make_font(8, 96, 700, "Cascadia Mono");
                draw_text_flags(canvas.dc, ">_", &mut tr, f, rgb(248, 250, 252), DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                DeleteObject(f as HGDIOBJ);
            }
            "__FERRUM_SNIP__" => glyphs::paint(canvas, glyphs::WIDGETS, cx, cy, px(19), rgb(56, 189, 248)),
            _ => glyphs::paint(canvas, glyphs::GEAR, cx, cy, px(20), th.accent),
        },
        Kind::File(_) => glyphs::paint(canvas, glyphs::FOLDER, cx, cy, px(20), th.text_dim),
        Kind::Web(_) => glyphs::paint(canvas, glyphs::MAGNIFY, cx, cy, px(19), th.text_dim),
        Kind::Calc(_) | Kind::Cmd(_) => glyphs::paint(canvas, glyphs::DOT, cx, cy, px(18), th.accent),
    }
}

/// Tiny zero-dependency arithmetic evaluator for instant Search calculator.
fn eval_calc(input: &str) -> Option<String> {
    let s = input.trim();
    if s.is_empty() || !s.bytes().any(|b| matches!(b, b'+' | b'-' | b'*' | b'/')) {
        return None;
    }
    if !s
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'*' | b'/' | b'(' | b')' | b'.' | b' '))
    {
        return None;
    }
    let bytes: Vec<u8> = s.bytes().filter(|b| *b != b' ').collect();
    let mut pos = 0usize;
    let val = parse_expr(&bytes, &mut pos)?;
    if pos != bytes.len() || !val.is_finite() {
        return None;
    }
    if (val - val.round()).abs() < 1e-9 && val.abs() < 1e15 {
        Some(format!("{}", val.round() as i64))
    } else {
        let formatted = format!("{:.6}", val);
        Some(formatted.trim_end_matches('0').trim_end_matches('.').to_string())
    }
}

fn parse_expr(b: &[u8], pos: &mut usize) -> Option<f64> {
    let mut acc = parse_term(b, pos)?;
    while *pos < b.len() {
        match b[*pos] {
            b'+' => {
                *pos += 1;
                acc += parse_term(b, pos)?;
            }
            b'-' => {
                *pos += 1;
                acc -= parse_term(b, pos)?;
            }
            _ => break,
        }
    }
    Some(acc)
}

fn parse_term(b: &[u8], pos: &mut usize) -> Option<f64> {
    let mut acc = parse_factor(b, pos)?;
    while *pos < b.len() {
        match b[*pos] {
            b'*' => {
                *pos += 1;
                acc *= parse_factor(b, pos)?;
            }
            b'/' => {
                *pos += 1;
                let rhs = parse_factor(b, pos)?;
                if rhs.abs() < 1e-12 {
                    return None;
                }
                acc /= rhs;
            }
            _ => break,
        }
    }
    Some(acc)
}

fn parse_factor(b: &[u8], pos: &mut usize) -> Option<f64> {
    if *pos >= b.len() {
        return None;
    }
    if b[*pos] == b'-' {
        *pos += 1;
        return Some(-parse_factor(b, pos)?);
    }
    if b[*pos] == b'(' {
        *pos += 1;
        let v = parse_expr(b, pos)?;
        if *pos < b.len() && b[*pos] == b')' {
            *pos += 1;
            return Some(v);
        }
        return None;
    }
    let start = *pos;
    while *pos < b.len() && (b[*pos].is_ascii_digit() || b[*pos] == b'.') {
        *pos += 1;
    }
    if *pos == start {
        return None;
    }
    std::str::from_utf8(&b[start..*pos]).ok()?.parse::<f64>().ok()
}

unsafe fn copy_to_clipboard(text: &str) {
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    let w = wide(text);
    let bytes = w.len() * 2;
    if OpenClipboard(null_mut()) == 0 {
        return;
    }
    EmptyClipboard();
    let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
    if !hmem.is_null() {
        let dst = GlobalLock(hmem) as *mut u16;
        if !dst.is_null() {
            std::ptr::copy_nonoverlapping(w.as_ptr(), dst, w.len());
            GlobalUnlock(hmem);
            SetClipboardData(13, hmem as _); // CF_UNICODETEXT
        }
    }
    CloseClipboard();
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
    let px = move |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let content = content_rect(width, height, scale);

    let rows = build_rows(st);
    let q_empty = st.search.query.trim().is_empty();
    let show_headings = !(st.island_mode && q_empty);
    let max = max_scroll(&rows, &content, scale, show_headings);
    let scroll = st.search.scroll.clamp(0, max);
    st.search.scroll = scroll;
    let geoms = layout_rows(&rows, &content, scroll, scale, show_headings);

    let Some(mut canvas) = Canvas::new(width, height) else {
        EndPaint(hwnd, &ps);
        return;
    };
    let dc = canvas.dc;
    let th = crate::theme::current();

    let font_body = make_font(9, dpi, 400, "Segoe UI");
    let font_small = make_font(8, dpi, 400, "Segoe UI");
    let font_med = make_font(10, dpi, 400, "Segoe UI");
    let font_semi = make_font(10, dpi, 600, "Segoe UI Semibold");
    let font_head = make_font(10, dpi, 600, "Segoe UI Semibold");

    let is_lumina = st.island_mode;
    // Match DWM DWMWCP_ROUND exact 8px hardware corner radius so no double corners ever appear.
    let corner_r = px(8);

    // Panel background: Lumina 11 refractive translucent glass (#181E2C).
    if is_lumina {
        let bg = rgb(22, 28, 42);
        canvas.paint_acrylic_panel(hwnd, &client, corner_r, 0.56, 0.68);
        canvas.blend_round_rect(&client, 0, bg, 0.24);
        // Subtle luminous top rim highlight (inset past 8px DWM corners)
        canvas.blend_hline(
            corner_r,
            width - corner_r,
            px(1),
            rgb(255, 255, 255),
            0.30,
        );
        // Subtle divider below header
        canvas.blend_hline(px(14), width - px(14), px(HEADER_H) - px(1), rgb(255, 255, 255), 0.10);
    } else {
        canvas.paint_acrylic_panel(hwnd, &client, corner_r, 0.76, 0.82);
    }

    // Search field.
    let field = RECT {
        left: px(20),
        top: px(14),
        right: width - px(20),
        bottom: px(50),
    };
    if !is_lumina {
        fill_round_rect(dc, &field, px(18), th.panel_field);
    }
    let fcx = field.left + px(16);
    let fcy = (field.top + field.bottom) / 2;
    glyphs::paint(
        &mut canvas,
        glyphs::MAGNIFY,
        fcx,
        fcy,
        px(16),
        if is_lumina { rgb(148, 163, 184) } else { th.text_dim },
    );
    let badge_w = if is_lumina { px(62) } else { 0 };
    if is_lumina {
        let badge = RECT {
            left: field.right - badge_w,
            top: fcy - px(12),
            right: field.right - px(4),
            bottom: fcy + px(12),
        };
        canvas.blend_round_rect(&badge, px(6), rgb(255, 255, 255), 0.06);
        canvas.stroke_round_rect_aa(&badge, px(6), rgb(255, 255, 255), 0.14);
        let mut br = badge;
        draw_text_flags(
            dc,
            "[Ctrl+K]",
            &mut br,
            font_small,
            rgb(148, 163, 184),
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
    }
    let text_left = field.left + px(38);
    let mut tr = RECT {
        left: text_left,
        top: field.top,
        right: field.right - px(14) - badge_w,
        bottom: field.bottom,
    };
    if st.search.query.is_empty() {
        if is_lumina {
            let caret_brush = CreateSolidBrush(rgb(96, 165, 250));
            let caret = RECT {
                left: text_left,
                top: field.top + px(9),
                right: text_left + px(2).max(1),
                bottom: field.bottom - px(9),
            };
            FillRect(dc, &caret, caret_brush);
            DeleteObject(caret_brush as HGDIOBJ);
            tr.left += px(5);
        }
        draw_text_flags(
            dc,
            if is_lumina {
                "Search apps, commands, files, or calculate..."
            } else {
                "Search for apps, settings, and documents"
            },
            &mut tr,
            font_med,
            if is_lumina { rgb(148, 163, 184) } else { th.text_dim },
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
        );
    } else {
        let query = st.search.query.clone();
        draw_text_flags(
            dc,
            &query,
            &mut tr,
            font_med,
            th.text,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
        );
        let old_font = SelectObject(dc, font_med as HGDIOBJ);
        let wq = wide(&query);
        let mut sz: SIZE = std::mem::zeroed();
        GetTextExtentPoint32W(dc, wq.as_ptr(), wq.len() as i32 - 1, &mut sz);
        SelectObject(dc, old_font);
        let caret_x = (text_left + sz.cx + px(1)).min(field.right - px(12) - badge_w);
        let caret_brush = CreateSolidBrush(if is_lumina { rgb(96, 165, 250) } else { th.text });
        let caret = RECT {
            left: caret_x,
            top: field.top + px(9),
            right: caret_x + px(2).max(1),
            bottom: field.bottom - px(9),
        };
        FillRect(dc, &caret, caret_brush);
        DeleteObject(caret_brush as HGDIOBJ);
    }

    // Rows.
    let saved = SaveDC(dc);
    IntersectClipRect(dc, content.left, content.top, content.right, content.bottom);
    for (i, row) in rows.iter().enumerate() {
        let Some(g) = geoms.get(i) else {
            continue;
        };
        if g.rect.bottom < content.top || g.rect.top - px(HEADING_H) > content.bottom {
            continue;
        }
        if let Some(sec) = g.heading {
            let mut hr = RECT {
                left: g.rect.left + px(12),
                top: g.rect.top - px(HEADING_H),
                right: g.rect.right - px(12),
                bottom: g.rect.top,
            };
            draw_text_flags(
                dc,
                section_title(sec, q_empty),
                &mut hr,
                font_head,
                if is_lumina { rgb(148, 163, 184) } else { th.heading },
                DT_SINGLELINE | DT_VCENTER | DT_LEFT,
            );
        }
        let is_selected = i as i32 == st.search.selected;
        let is_hover = i as i32 == st.search.hover;
        if is_selected && is_lumina {
            // Luminous glowing sky-blue / cyan selection pill + crisp border
            canvas.blend_round_rect(&g.rect, px(10), rgb(56, 189, 248), 0.16);
            let inner = RECT {
                left: g.rect.left + px(1),
                top: g.rect.top + px(1),
                right: g.rect.right - px(1),
                bottom: g.rect.bottom - px(1),
            };
            canvas.blend_round_rect(&inner, px(9), rgb(96, 165, 250), 0.10);
            canvas.blend_hline(
                g.rect.left + px(14),
                g.rect.right - px(14),
                g.rect.top + px(1),
                rgb(186, 230, 253),
                0.35,
            );
            canvas.stroke_round_rect_aa(&g.rect, px(10), rgb(96, 165, 250), 0.72);
        } else if is_selected || is_hover {
            if is_lumina {
                canvas.blend_round_rect(&g.rect, px(10), rgb(255, 255, 255), 0.07);
            } else {
                fill_round_rect(dc, &g.rect, px(6), th.panel_item_hover);
            }
        }
        let icon_size = px(24);
        let icon_x = g.rect.left + px(12);
        let icon_y = (g.rect.top + g.rect.bottom) / 2 - icon_size / 2;
        row_icon(&mut canvas, row, st, &th, icon_x, icon_y, icon_size, &px);
        if is_lumina {
            // Inline "Title · Type" formatting matching the Lumina 11 Command Palette
            let text_x = icon_x + icon_size + px(12);
            let right_limit = g.rect.right - if is_selected { px(36) } else { px(14) };
            let mut lr = RECT {
                left: text_x,
                top: g.rect.top,
                right: right_limit,
                bottom: g.rect.bottom,
            };
            draw_text_flags(
                dc,
                &row.label,
                &mut lr,
                if is_selected { font_semi } else { font_med },
                rgb(248, 250, 252),
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
            );
            let old_f = SelectObject(dc, (if is_selected { font_semi } else { font_med }) as HGDIOBJ);
            let wlbl = wide(&row.label);
            let mut sz: SIZE = std::mem::zeroed();
            GetTextExtentPoint32W(dc, wlbl.as_ptr(), wlbl.len() as i32 - 1, &mut sz);
            SelectObject(dc, old_f);
            let sub_x = text_x + sz.cx + px(8);
            if sub_x + px(24) < right_limit && !row.sub.is_empty() {
                let mut sr = RECT {
                    left: sub_x,
                    top: g.rect.top,
                    right: right_limit,
                    bottom: g.rect.bottom,
                };
                let sub_txt = format!("·  {}", row.sub);
                draw_text_flags(
                    dc,
                    &sub_txt,
                    &mut sr,
                    font_body,
                    if is_selected { rgb(186, 230, 253) } else { rgb(148, 163, 184) },
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
                );
            }
            if is_selected {
                let mut ret = RECT {
                    left: g.rect.right - px(32),
                    top: g.rect.top,
                    right: g.rect.right - px(12),
                    bottom: g.rect.bottom,
                };
                draw_text_flags(
                    dc,
                    "↵",
                    &mut ret,
                    font_med,
                    rgb(186, 230, 253),
                    DT_SINGLELINE | DT_VCENTER | DT_RIGHT,
                );
            }
        } else {
            let mut lr = RECT {
                left: icon_x + icon_size + px(12),
                top: g.rect.top,
                right: g.rect.right - px(196),
                bottom: g.rect.bottom,
            };
            draw_text_flags(
                dc,
                &row.label,
                &mut lr,
                font_med,
                th.text_item,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
            );
            let mut sr = RECT {
                left: g.rect.right - px(196),
                top: g.rect.top,
                right: g.rect.right - px(14),
                bottom: g.rect.bottom,
            };
            draw_text_flags(
                dc,
                &row.sub,
                &mut sr,
                font_small,
                th.text_dim,
                DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_END_ELLIPSIS,
            );
        }
    }
    RestoreDC(dc, saved);

    // Thin scrollbar when the list overflows.
    if max > 0 {
        let track_left = content.right - px(5);
        let track_right = track_left + px(3);
        let track_top = content.top + px(4);
        let track_bottom = content.bottom - px(4);
        let track_h = (track_bottom - track_top).max(1);
        let view_h = (content.bottom - content.top).max(1);
        let total_h = view_h + max;
        let thumb_h = (((view_h as f64 / total_h as f64) * track_h as f64).round() as i32)
            .max(px(24))
            .min(track_h);
        let travel = (track_h - thumb_h).max(1);
        let thumb_top =
            track_top + ((scroll as f64 / max as f64) * travel as f64).round() as i32;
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

    // Footer bar: subtle keyboard navigation hints in Lumina 11 mode.
    let footer = RECT {
        left: 0,
        top: height - px(FOOTER_H),
        right: width,
        bottom: height,
    };
    if is_lumina {
        canvas.blend_round_rect(&footer, 0, rgb(10, 14, 22), 0.38);
        canvas.blend_hline(px(14), width - px(14), footer.top, rgb(255, 255, 255), 0.10);
        let mut fr = RECT {
            left: px(22),
            top: footer.top,
            right: width - px(22),
            bottom: footer.bottom,
        };
        let hint = if rows.is_empty() {
            "No matches"
        } else {
            "↑↓ Navigate    ↵ Open    Esc Close"
        };
        draw_text_flags(
            dc,
            hint,
            &mut fr,
            font_small,
            rgb(148, 163, 184),
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
        );
    } else {
        let fb = CreateSolidBrush(th.panel_footer);
        FillRect(dc, &footer, fb);
        DeleteObject(fb as HGDIOBJ);
        if rows.is_empty() {
            let mut fr = RECT {
                left: px(24),
                top: footer.top,
                right: width - px(24),
                bottom: footer.bottom,
            };
            draw_text_flags(
                dc,
                "No matches",
                &mut fr,
                font_body,
                th.text_dim,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
            );
        }
    }
    let _ = font_semi;

    // Final crisp 1px specular border aligned exactly to DWM's 8px rounded corners
    // (drawn last so the footer never overwrites the bottom-left/bottom-right corners).
    if is_lumina {
        canvas.stroke_round_rect_aa(&client, corner_r, rgb(255, 255, 255), 0.20);
    }

    BitBlt(hdc, 0, 0, width, height, dc, 0, 0, SRCCOPY);
    drop(canvas);
    for f in [font_body, font_small, font_med, font_semi, font_head] {
        DeleteObject(f as HGDIOBJ);
    }
    EndPaint(hwnd, &ps);
}
