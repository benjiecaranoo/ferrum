#![windows_subsystem = "windows"]
#![allow(non_snake_case)]

//! winrust-explorer: sleek Windows 11 style native Win32 File Explorer in Rust.
//! Features real Shell icons, Home view (Quick Access + Drives with free-space bars),
//! multi-tabs, Back/Forward/Up navigation, clickable breadcrumb bar, Command bar,
//! sortable Name/Date modified/Type/Size columns, custom scrollbar,Recycle Bin delete,
//! Ctrl+C/X/V copy/cut/paste, F2 inline rename, and live folder search.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::time::{SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY_CURRENT_USER, KEY_READ,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK, VK_CONTROL, VK_DELETE,
    VK_DOWN, VK_ESCAPE, VK_F2, VK_MENU, VK_RETURN, VK_SHIFT, VK_UP,
};
use windows_sys::Win32::UI::Shell::{
    ExtractIconExW, SHFileOperationW, SHGetFileInfoW, SHObjectProperties, ShellExecuteW,
    FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_SILENT, FO_DELETE, SHFILEINFOW, SHFILEOPSTRUCTW,
    SHGFI_ICON, SHGFI_SMALLICON, SHGFI_TYPENAME, SHGFI_USEFILEATTRIBUTES, SHOP_FILEPATH,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_MOUSELEAVE: u32 = 0x02A3;
const TAB_BAR_H: i32 = 36;
const NAV_BAR_H: i32 = 42;
const CMD_BAR_H: i32 = 38;
const SIDEBAR_W: i32 = 180;
const COL_HDR_H: i32 = 28;
const ROW_H: i32 = 28;
const STATUS_H: i32 = 26;

const HIT_NONE: i32 = -1;
const HIT_BACK: i32 = -2;
const HIT_FWD: i32 = -3;
const HIT_UP: i32 = -4;
const HIT_REFRESH: i32 = -5;
const HIT_PATH: i32 = -6;
const HIT_SEARCH: i32 = -7;
const HIT_NEW_TAB: i32 = -8;

const HIT_CMD_NEW: i32 = -20;
const HIT_CMD_CUT: i32 = -21;
const HIT_CMD_COPY: i32 = -22;
const HIT_CMD_PASTE: i32 = -23;
const HIT_CMD_RENAME: i32 = -24;
const HIT_CMD_DELETE: i32 = -25;
const HIT_CMD_SORT: i32 = -26;

const HIT_COL_BASE: i32 = -40;        // -40..-43
const HIT_TAB_BASE: i32 = -100;       // -100 - idx
const HIT_TAB_CLOSE_BASE: i32 = -200; // -200 - idx
const HIT_SIDE_BASE: i32 = -300;      // -300 - idx
const HIT_CRUMB_BASE: i32 = -400;     // -400 - idx
const HIT_HOME_QA_BASE: i32 = -500;   // -500 - idx
const HIT_HOME_DRV_BASE: i32 = -600;  // -600 - idx

const CMD_OPEN: usize = 1;
const CMD_NEW_TAB: usize = 2;
const CMD_TERMINAL: usize = 3;
const CMD_COPY_ITEM: usize = 4;
const CMD_CUT_ITEM: usize = 5;
const CMD_PASTE_ITEM: usize = 6;
const CMD_COPY_PATH: usize = 7;
const CMD_RENAME: usize = 8;
const CMD_DELETE: usize = 9;
const CMD_NEW_FOLDER: usize = 10;
const CMD_NEW_TXT: usize = 11;
const CMD_PROPERTIES: usize = 12;

#[derive(Clone, Copy)]
struct Palette {
    bg: u32,
    surface: u32,
    chrome: u32,
    cmdbar: u32,
    row_alt: u32,
    row_hov: u32,
    row_sel: u32,
    border: u32,
    text: u32,
    dim: u32,
    accent: u32,
    danger: u32,
    folder: u32,
    bar_bg: u32,
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn is_dark_theme() -> bool {
    let mut hkey = null_mut();
    let sub = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
        return true;
    }
    let mut data: u32 = 0;
    let mut size: u32 = 4;
    let mut ty: u32 = 0;
    let ok = RegQueryValueExW(
        hkey,
        wide("AppsUseLightTheme").as_ptr(),
        null_mut(),
        &mut ty,
        &mut data as *mut u32 as *mut u8,
        &mut size,
    );
    RegCloseKey(hkey);
    if ok == 0 { data == 0 } else { true }
}

fn palette_for(dark: bool) -> Palette {
    if dark {
        Palette {
            bg: rgb(25, 25, 25),
            surface: rgb(32, 32, 32),
            chrome: rgb(20, 20, 20),
            cmdbar: rgb(28, 28, 28),
            row_alt: rgb(28, 28, 28),
            row_hov: rgb(44, 44, 44),
            row_sel: rgb(52, 66, 86),
            border: rgb(52, 52, 52),
            text: rgb(244, 244, 244),
            dim: rgb(156, 158, 164),
            accent: rgb(96, 184, 255),
            danger: rgb(232, 86, 86),
            folder: rgb(245, 198, 86),
            bar_bg: rgb(52, 52, 52),
        }
    } else {
        Palette {
            bg: rgb(243, 243, 243),
            surface: rgb(252, 252, 252),
            chrome: rgb(232, 236, 242),
            cmdbar: rgb(247, 248, 250),
            row_alt: rgb(248, 249, 250),
            row_hov: rgb(234, 238, 244),
            row_sel: rgb(208, 228, 252),
            border: rgb(216, 220, 226),
            text: rgb(28, 28, 28),
            dim: rgb(96, 100, 108),
            accent: rgb(0, 103, 192),
            danger: rgb(196, 43, 28),
            folder: rgb(214, 158, 30),
            bar_bg: rgb(224, 228, 234),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortCol { Name, Date, Type, Size }

#[derive(Clone, PartialEq, Eq)]
enum Location {
    Home,
    Dir(PathBuf),
    ShellUri(String),
}

#[derive(Clone)]
struct Entry {
    is_dir: bool,
    name: String,
    path: PathBuf,
    size: u64,
    mtime_secs: u64,
    mtime: String,
    type_name: String,
    icon_key: String,
}

#[derive(Clone)]
struct DriveInfo {
    label: String,
    path: PathBuf,
    free_gb: f64,
    total_gb: f64,
}

#[derive(Clone)]
struct QaInfo {
    label: String,
    path: PathBuf,
    items: usize,
}

#[derive(Clone)]
struct TabState {
    loc: Location,
    back: Vec<Location>,
    fwd: Vec<Location>,
    entries: Vec<Entry>,
    filtered: Vec<usize>,
    search: String,
    selected: i32,
    scroll: i32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FocusMode { List, Path, Search, Rename }

#[derive(Clone)]
struct ClipItem { path: PathBuf, cut: bool }

struct IconEntry {
    hicon: HICON,
    type_name: String,
}

struct ExState {
    pal: Palette,
    tabs: Vec<TabState>,
    active_tab: usize,
    sidebar: Vec<(String, Location)>,
    home_qa: Vec<QaInfo>,
    home_drives: Vec<DriveInfo>,
    sort_col: SortCol,
    sort_desc: bool,
    focus: FocusMode,
    input_buf: String,
    hover: i32,
    clip: Option<ClipItem>,
    status_note: String,
    icons: HashMap<String, IconEntry>,
}

thread_local! {
    static STATE: RefCell<ExState> = RefCell::new(ExState {
        pal: palette_for(true),
        tabs: Vec::new(),
        active_tab: 0,
        sidebar: Vec::new(),
        home_qa: Vec::new(),
        home_drives: Vec::new(),
        sort_col: SortCol::Name,
        sort_desc: false,
        focus: FocusMode::List,
        input_buf: String::new(),
        hover: HIT_NONE,
        clip: None,
        status_note: String::new(),
        icons: HashMap::new(),
    });
}

unsafe fn query_shell_icon(key: &str, is_dir: bool) -> (HICON, String) {
    let mut sfi: SHFILEINFOW = std::mem::zeroed();
    let sample = if key == "__DRIVE__" {
        "C:\\".to_string()
    } else if is_dir {
        "folder".to_string()
    } else if key.is_empty() {
        "file".to_string()
    } else {
        format!("file.{}", key)
    };
    let attrs = if is_dir || key == "__DRIVE__" {
        FILE_ATTRIBUTE_DIRECTORY
    } else {
        FILE_ATTRIBUTE_NORMAL
    };
    let flags = if key == "__DRIVE__" {
        SHGFI_ICON | SHGFI_SMALLICON | SHGFI_TYPENAME
    } else {
        SHGFI_ICON | SHGFI_SMALLICON | SHGFI_TYPENAME | SHGFI_USEFILEATTRIBUTES
    };
    let ok = SHGetFileInfoW(
        wide(&sample).as_ptr(),
        attrs,
        &mut sfi,
        std::mem::size_of::<SHFILEINFOW>() as u32,
        flags,
    );
    if ok != 0 {
        let tlen = sfi.szTypeName.iter().position(|&c| c == 0).unwrap_or(sfi.szTypeName.len());
        let tn = String::from_utf16_lossy(&sfi.szTypeName[..tlen]).trim().to_string();
        (sfi.hIcon, if tn.is_empty() { if is_dir { "File folder".to_string() } else { "File".to_string() } } else { tn })
    } else {
        (null_mut(), if is_dir { "File folder".to_string() } else { "File".to_string() })
    }
}

unsafe fn get_icon_and_type(key: &str, is_dir: bool) -> (HICON, String) {
    let cached = STATE.with(|s| {
        s.borrow().icons.get(key).map(|e| (e.hicon, e.type_name.clone()))
    });
    if let Some(pair) = cached {
        return pair;
    }
    let (hicon, type_name) = query_shell_icon(key, is_dir);
    STATE.with(|s| {
        s.borrow_mut().icons.insert(
            key.to_string(),
            IconEntry { hicon, type_name: type_name.clone() },
        );
    });
    (hicon, type_name)
}

fn fmt_size(bytes: u64) -> String {
    if bytes < 1024 { format!("{} B", bytes) }
    else if bytes < 1024 * 1024 { format!("{:.1} KB", bytes as f64 / 1024.0) }
    else if bytes < 1024 * 1024 * 1024 { format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0)) }
    else { format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0)) }
}

fn fmt_mtime(st: SystemTime) -> (u64, String) {
    let Ok(dur) = st.duration_since(UNIX_EPOCH) else { return (0, String::new()); };
    let secs = dur.as_secs();
    let days = (secs as i64).div_euclid(86_400);
    let rem = (secs as i64).rem_euclid(86_400);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (secs, format!("{:04}-{:02}-{:02} {:02}:{:02}", year, m, d, hh, mm))
}

fn user_sub(sub: &str) -> PathBuf {
    std::env::var("USERPROFILE").map(|p| PathBuf::from(p).join(sub)).unwrap_or_else(|_| PathBuf::from("C:\\"))
}

fn count_items_fast(dir: &Path) -> usize {
    std::fs::read_dir(dir).map(|rd| rd.take(999).count()).unwrap_or(0)
}

unsafe fn disk_space_gb(root: &Path) -> (f64, f64) {
    let mut free_avail = 0u64;
    let mut total = 0u64;
    let mut free_tot = 0u64;
    if GetDiskFreeSpaceExW(
        wide(&root.to_string_lossy()).as_ptr(),
        &mut free_avail,
        &mut total,
        &mut free_tot,
    ) != 0
    {
        let g = 1024.0 * 1024.0 * 1024.0;
        (free_avail as f64 / g, total as f64 / g)
    } else {
        (0.0, 0.0)
    }
}

unsafe fn shell32_small_icon(idx: i32) -> HICON {
    let mut small: HICON = null_mut();
    let n = ExtractIconExW(wide("C:\\Windows\\System32\\shell32.dll").as_ptr(), idx, null_mut(), &mut small, 1);
    if n > 0 && !small.is_null() { small } else { null_mut() }
}

unsafe fn path_small_icon(path: &Path) -> HICON {
    let mut sfi: SHFILEINFOW = std::mem::zeroed();
    if SHGetFileInfoW(
        wide(&path.to_string_lossy()).as_ptr(),
        0,
        &mut sfi,
        std::mem::size_of::<SHFILEINFOW>() as u32,
        SHGFI_ICON | SHGFI_SMALLICON,
    ) != 0
    {
        sfi.hIcon
    } else {
        null_mut()
    }
}

unsafe fn load_places() -> (Vec<(String, Location)>, Vec<QaInfo>, Vec<DriveInfo>) {
    let mut side = vec![("Home".to_string(), Location::Home)];
    let pics = user_sub("Pictures");
    if pics.exists() {
        side.push(("Gallery".to_string(), Location::Dir(pics.clone())));
    }
    let mut qa = Vec::new();
    for label in ["Desktop", "Downloads", "Documents", "Pictures", "Music", "Videos"] {
        let p = user_sub(label);
        if p.exists() {
            side.push((label.to_string(), Location::Dir(p.clone())));
            qa.push(QaInfo { label: label.to_string(), items: count_items_fast(&p), path: p });
        }
    }
    let shots = pics.join("Screenshots");
    if shots.exists() {
        side.push(("Screenshots".to_string(), Location::Dir(shots)));
    }
    side.push(("This PC".to_string(), Location::Home));
    let mut drives = Vec::new();
    for c in b'C'..=b'Z' {
        let p = PathBuf::from(format!("{}:\\", c as char));
        if p.exists() {
            let (free_gb, total_gb) = disk_space_gb(&p);
            let lbl = format!("Local Disk ({}:)", c as char);
            side.push((lbl.clone(), Location::Dir(p.clone())));
            drives.push(DriveInfo { label: lbl, path: p, free_gb, total_gb });
        }
    }
    side.push(("Network".to_string(), Location::ShellUri("shell:NetworkPlacesFolder".to_string())));
    if Path::new("C:\\Windows\\System32\\wsl.exe").exists() {
        side.push(("Linux".to_string(), Location::ShellUri("\\\\wsl$".to_string())));
    }
    side.push(("Recycle Bin".to_string(), Location::ShellUri("shell:RecycleBinFolder".to_string())));
    side.push(("Control Panel".to_string(), Location::ShellUri("control.exe".to_string())));
    (side, qa, drives)
}

fn breadcrumbs(path: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let mut acc = PathBuf::new();
    for comp in path.components() {
        acc.push(comp.as_os_str());
        let label = comp.as_os_str().to_string_lossy().trim_end_matches('\\').to_string();
        if !label.is_empty() {
            let nav = if label.ends_with(':') { PathBuf::from(format!("{}\\", label)) } else { acc.clone() };
            out.push((label, nav));
        }
    }
    out
}

unsafe fn read_entries(dir: &Path) -> Vec<Entry> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new(); };
    let mut out = Vec::new();
    for ent in rd.flatten() {
        let path = ent.path();
        let name = ent.file_name().to_string_lossy().to_string();
        if let Ok(md) = ent.metadata() {
            let is_dir = md.is_dir();
            let (mtime_secs, mtime) = md.modified().map(fmt_mtime).unwrap_or((0, String::new()));
            let icon_key = if is_dir {
                "__DIR__".to_string()
            } else {
                path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
            };
            let (_, type_name) = get_icon_and_type(&icon_key, is_dir);
            out.push(Entry {
                is_dir,
                name,
                path,
                size: if is_dir { 0 } else { md.len() },
                mtime_secs,
                mtime,
                type_name,
                icon_key,
            });
        }
    }
    out
}

fn sort_entries(entries: &mut [Entry], col: SortCol, desc: bool) {
    entries.sort_by(|a, b| {
        // Always keep folders grouped before files
        match (a.is_dir, b.is_dir) {
            (true, false) => return std::cmp::Ordering::Less,
            (false, true) => return std::cmp::Ordering::Greater,
            _ => {}
        }
        let ord = match col {
            SortCol::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            SortCol::Date => a.mtime_secs.cmp(&b.mtime_secs),
            SortCol::Type => a.type_name.to_lowercase().cmp(&b.type_name.to_lowercase()),
            SortCol::Size => a.size.cmp(&b.size),
        };
        if desc { ord.reverse() } else { ord }
    });
}

fn apply_filter(tab: &mut TabState) {
    let q = tab.search.trim().to_lowercase();
    tab.filtered = tab.entries.iter().enumerate()
        .filter(|(_, e)| q.is_empty() || e.name.to_lowercase().contains(&q))
        .map(|(i, _)| i).collect();
    if tab.selected >= tab.filtered.len() as i32 {
        tab.selected = tab.filtered.len() as i32 - 1;
    }
    tab.scroll = 0;
}

fn loc_title(loc: &Location) -> String {
    match loc {
        Location::Home => "Home".to_string(),
        Location::Dir(p) => p.file_name().map(|n| n.to_string_lossy().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| p.to_string_lossy().to_string()),
        Location::ShellUri(u) => u.clone(),
    }
}

unsafe fn navigate_active(loc: Location, push_hist: bool) {
    if let Location::ShellUri(ref uri) = loc {
        let _ = ShellExecuteW(null_mut(), wide("open").as_ptr(), wide(uri).as_ptr(), null_mut(), null_mut(), SW_SHOWNORMAL);
        return;
    }
    let (sort_col, sort_desc) = STATE.with(|s| { let s = s.borrow(); (s.sort_col, s.sort_desc) });
    let mut entries = match &loc {
        Location::Home => Vec::new(),
        Location::Dir(d) => {
            if !d.is_dir() { return; }
            read_entries(d)
        }
        Location::ShellUri(_) => return,
    };
    sort_entries(&mut entries, sort_col, sort_desc);
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let idx = s.active_tab;
        if let Some(tab) = s.tabs.get_mut(idx) {
            if push_hist && tab.loc != loc {
                let old = tab.loc.clone();
                tab.back.push(old);
                tab.fwd.clear();
            }
            tab.loc = loc;
            tab.entries = entries;
            tab.selected = if tab.entries.is_empty() { -1 } else { 0 };
            apply_filter(tab);
        }
        s.focus = FocusMode::List;
    });
}

unsafe fn open_new_tab(loc: Location) {
    let (sort_col, sort_desc) = STATE.with(|s| { let s = s.borrow(); (s.sort_col, s.sort_desc) });
    let mut entries = match &loc {
        Location::Home | Location::ShellUri(_) => Vec::new(),
        Location::Dir(d) => read_entries(d),
    };
    sort_entries(&mut entries, sort_col, sort_desc);
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let mut tab = TabState {
            loc,
            back: Vec::new(),
            fwd: Vec::new(),
            entries,
            filtered: Vec::new(),
            search: String::new(),
            selected: 0,
            scroll: 0,
        };
        apply_filter(&mut tab);
        s.tabs.push(tab);
        s.active_tab = s.tabs.len() - 1;
        s.focus = FocusMode::List;
    });
}

unsafe fn recycle_delete(hwnd: HWND, path: &Path) -> bool {
    let mut from: Vec<u16> = path.to_string_lossy().encode_utf16().collect();
    from.push(0);
    from.push(0);
    let mut op: SHFILEOPSTRUCTW = std::mem::zeroed();
    op.hwnd = hwnd;
    op.wFunc = FO_DELETE;
    op.pFrom = from.as_ptr();
    op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT) as u16;
    SHFileOperationW(&mut op) == 0 && op.fAnyOperationsAborted == 0
}

fn copy_dir_all(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() { copy_dir_all(&entry.path(), &dst.join(entry.file_name()))?; }
        else { std::fs::copy(entry.path(), dst.join(entry.file_name()))?; }
    }
    Ok(())
}

fn unique_dest(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    if !p.exists() { return p; }
    let path = Path::new(name);
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| name.to_string());
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    for i in 2..1000 {
        let cand = dir.join(format!("{} ({}){}", stem, i, ext));
        if !cand.exists() { return cand; }
    }
    p
}

unsafe fn paste_clip(hwnd: HWND) {
    let Some(clip) = STATE.with(|s| s.borrow().clip.clone()) else { return; };
    let Some(dst_dir) = STATE.with(|s| match s.borrow().tabs.get(s.borrow().active_tab).map(|t| &t.loc) {
        Some(Location::Dir(d)) => Some(d.clone()),
        _ => None,
    }) else { return; };
    let Some(fname) = clip.path.file_name().map(|n| n.to_string_lossy().to_string()) else { return; };
    let dst = unique_dest(&dst_dir, &fname);
    let ok = if clip.cut { std::fs::rename(&clip.path, &dst).is_ok() }
        else if clip.path.is_dir() { copy_dir_all(&clip.path, &dst).is_ok() }
        else { std::fs::copy(&clip.path, &dst).is_ok() };
    if ok {
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            s.status_note = if clip.cut { format!("Moved {}", fname) } else { format!("Copied {}", fname) };
            if clip.cut { s.clip = None; }
        });
        navigate_active(Location::Dir(dst_dir), false);
        InvalidateRect(hwnd, null_mut(), FALSE);
    }
}

unsafe fn apply_theme(hwnd: HWND) {
    let dark = is_dark_theme();
    STATE.with(|s| s.borrow_mut().pal = palette_for(dark));
    let flag: i32 = if dark { 1 } else { 0 };
    let _ = DwmSetWindowAttribute(hwnd, 20, &flag as *const i32 as *const core::ffi::c_void, std::mem::size_of::<i32>() as u32);
}

unsafe fn copy_text_to_clipboard(text: &str) {
    use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    let w = wide(text);
    if OpenClipboard(null_mut()) == 0 { return; }
    EmptyClipboard();
    let hmem = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2);
    if !hmem.is_null() {
        let dst = GlobalLock(hmem) as *mut u16;
        if !dst.is_null() {
            std::ptr::copy_nonoverlapping(w.as_ptr(), dst, w.len());
            GlobalUnlock(hmem);
            SetClipboardData(13, hmem as _);
        }
    }
    CloseClipboard();
}

unsafe fn open_entry(e: &Entry) {
    if e.is_dir { navigate_active(Location::Dir(e.path.clone()), true); }
    else { let _ = ShellExecuteW(null_mut(), wide("open").as_ptr(), wide(&e.path.to_string_lossy()).as_ptr(), null_mut(), null_mut(), SW_SHOWNORMAL); }
}

fn pt_in(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn nav_rects(w: i32) -> (RECT, RECT, RECT, RECT, RECT, RECT) {
    let t = TAB_BAR_H + 6;
    let b = TAB_BAR_H + NAV_BAR_H - 6;
    let search_w = 210.min((w / 4).max(130));
    let r_search = RECT { left: w - search_w - 10, top: t, right: w - 10, bottom: b };
    (
        RECT { left: 10, top: t, right: 38, bottom: b },
        RECT { left: 42, top: t, right: 70, bottom: b },
        RECT { left: 74, top: t, right: 102, bottom: b },
        RECT { left: 106, top: t, right: 134, bottom: b },
        RECT { left: 144, top: t, right: (r_search.left - 8).max(240), bottom: b },
        r_search,
    )
}

fn cmd_rects(w: i32) -> Vec<(RECT, &'static str, i32)> {
    let t = TAB_BAR_H + NAV_BAR_H + 5;
    let b = TAB_BAR_H + NAV_BAR_H + CMD_BAR_H - 5;
    let mut x = 12;
    let items = [
        (78, "+ New", HIT_CMD_NEW),
        (56, "Cut", HIT_CMD_CUT),
        (60, "Copy", HIT_CMD_COPY),
        (64, "Paste", HIT_CMD_PASTE),
        (74, "Rename", HIT_CMD_RENAME),
        (68, "Delete", HIT_CMD_DELETE),
        (66, "Sort", HIT_CMD_SORT),
    ];
    let mut out = Vec::with_capacity(items.len());
    for (cw, lbl, id) in items {
        if x + cw > w - 10 { break; }
        out.push((RECT { left: x, top: t, right: x + cw, bottom: b }, lbl, id));
        x += cw + 6;
    }
    out
}

fn crumb_rects(path_r: &RECT, loc: &Location) -> Vec<(RECT, String, Location)> {
    let mut out = Vec::new();
    let mut x = path_r.left + 10;
    match loc {
        Location::Home | Location::ShellUri(_) => {
            out.push((RECT { left: x, top: path_r.top + 3, right: x + 64, bottom: path_r.bottom - 3 }, "Home".to_string(), Location::Home));
        }
        Location::Dir(p) => {
            for (label, nav) in breadcrumbs(p) {
                let cw = (label.len() as i32 * 7 + 18).clamp(34, 150);
                if x + cw > path_r.right - 8 { break; }
                out.push((RECT { left: x, top: path_r.top + 3, right: x + cw, bottom: path_r.bottom - 3 }, label, Location::Dir(nav)));
                x += cw + 12;
            }
        }
    }
    out
}

fn tab_rects(w: i32, count: usize) -> (Vec<(RECT, RECT)>, RECT) {
    let max_avail = (w - 56).max(120);
    let tw = (max_avail / count.max(1) as i32).clamp(110, 210);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let l = 10 + i as i32 * (tw + 4);
        let r = l + tw;
        out.push((RECT { left: l, top: 6, right: r, bottom: TAB_BAR_H }, RECT { left: r - 24, top: 11, right: r - 6, bottom: TAB_BAR_H - 6 }));
    }
    let pl = 10 + count as i32 * (tw + 4) + 2;
    (out, RECT { left: pl, top: 8, right: pl + 28, bottom: TAB_BAR_H - 4 })
}

fn side_rect(i: usize) -> RECT {
    let top = TAB_BAR_H + NAV_BAR_H + CMD_BAR_H + 8 + i as i32 * 27;
    RECT { left: 8, top, right: SIDEBAR_W - 8, bottom: top + 25 }
}

fn col_bounds(w: i32) -> (i32, i32, i32) {
    // date_x, type_x, size_x
    (w - 370, w - 220, w - 102)
}

fn home_qa_rect(w: i32, idx: usize) -> RECT {
    let cols = 3;
    let cw = ((w - SIDEBAR_W - 56) / cols).clamp(140, 240);
    let gap = 12;
    let r = (idx / cols as usize) as i32;
    let c = (idx % cols as usize) as i32;
    let top = TAB_BAR_H + NAV_BAR_H + CMD_BAR_H + 46 + r * 72;
    let left = SIDEBAR_W + 20 + c * (cw + gap);
    RECT { left, top, right: left + cw, bottom: top + 60 }
}

fn home_drv_rect(w: i32, qa_count: usize, idx: usize) -> RECT {
    let qa_rows = ((qa_count + 2) / 3) as i32;
    let base_y = TAB_BAR_H + NAV_BAR_H + CMD_BAR_H + 46 + qa_rows * 72 + 42;
    let cols = 2;
    let cw = ((w - SIDEBAR_W - 52) / cols).clamp(190, 320);
    let gap = 14;
    let r = (idx / cols as usize) as i32;
    let c = (idx % cols as usize) as i32;
    let top = base_y + r * 78;
    let left = SIDEBAR_W + 20 + c * (cw + gap);
    RECT { left, top, right: left + cw, bottom: top + 66 }
}

fn hit_test(w: i32, h: i32, x: i32, y: i32) -> i32 {
    let (tab_count, side_count, qa_count, drv_count, scroll, flen, focus, loc) = STATE.with(|s| {
        let s = s.borrow();
        let (sc, fl, lc) = s.tabs.get(s.active_tab).map(|t| (t.scroll, t.filtered.len() as i32, t.loc.clone())).unwrap_or((0, 0, Location::Home));
        (s.tabs.len(), s.sidebar.len(), s.home_qa.len(), s.home_drives.len(), sc, fl, s.focus, lc)
    });

    if y < TAB_BAR_H {
        let (trs, plus_r) = tab_rects(w, tab_count);
        if pt_in(&plus_r, x, y) { return HIT_NEW_TAB; }
        for (i, (tr, cr)) in trs.iter().enumerate() {
            if tab_count > 1 && pt_in(cr, x, y) { return HIT_TAB_CLOSE_BASE - i as i32; }
            if pt_in(tr, x, y) { return HIT_TAB_BASE - i as i32; }
        }
        return HIT_NONE;
    }
    if y < TAB_BAR_H + NAV_BAR_H {
        let (rb, rf, ru, rr, rp, rs) = nav_rects(w);
        if pt_in(&rb, x, y) { return HIT_BACK; }
        if pt_in(&rf, x, y) { return HIT_FWD; }
        if pt_in(&ru, x, y) { return HIT_UP; }
        if pt_in(&rr, x, y) { return HIT_REFRESH; }
        if pt_in(&rs, x, y) { return HIT_SEARCH; }
        if pt_in(&rp, x, y) {
            if focus != FocusMode::Path {
                for (i, (cr, _, _)) in crumb_rects(&rp, &loc).iter().enumerate() {
                    if pt_in(cr, x, y) { return HIT_CRUMB_BASE - i as i32; }
                }
            }
            return HIT_PATH;
        }
        return HIT_NONE;
    }
    if y < TAB_BAR_H + NAV_BAR_H + CMD_BAR_H {
        for (r, _, id) in cmd_rects(w) {
            if pt_in(&r, x, y) { return id; }
        }
        return HIT_NONE;
    }
    if x < SIDEBAR_W {
        for i in 0..side_count {
            if pt_in(&side_rect(i), x, y) { return HIT_SIDE_BASE - i as i32; }
        }
        return HIT_NONE;
    }
    if loc == Location::Home {
        for i in 0..qa_count {
            if pt_in(&home_qa_rect(w, i), x, y) { return HIT_HOME_QA_BASE - i as i32; }
        }
        for i in 0..drv_count {
            if pt_in(&home_drv_rect(w, qa_count, i), x, y) { return HIT_HOME_DRV_BASE - i as i32; }
        }
        return HIT_NONE;
    }
    let hdr_y = TAB_BAR_H + NAV_BAR_H + CMD_BAR_H;
    if y >= hdr_y && y < hdr_y + COL_HDR_H {
        let (date_x, type_x, size_x) = col_bounds(w);
        if x < date_x { return HIT_COL_BASE; }
        if x < type_x { return HIT_COL_BASE - 1; }
        if x < size_x { return HIT_COL_BASE - 2; }
        return HIT_COL_BASE - 3;
    }
    let list_top = hdr_y + COL_HDR_H;
    let list_bot = h - STATUS_H;
    if y >= list_top && y < list_bot && x >= SIDEBAR_W && x < w - 12 {
        let idx = (y - list_top) / ROW_H + scroll;
        if idx >= 0 && idx < flen { return idx; }
    }
    HIT_NONE
}

unsafe fn round_rect_fill(dc: HDC, r: &RECT, _rad: i32, fill: u32, border: Option<u32>) {
    let br = CreateSolidBrush(fill);
    let pen = match border { Some(bc) => CreatePen(PS_SOLID, 1, bc), None => GetStockObject(NULL_PEN) as HPEN };
    let ob = SelectObject(dc, br as HGDIOBJ);
    let op = SelectObject(dc, pen as HGDIOBJ);
    Rectangle(dc, r.left, r.top, r.right, r.bottom);
    SelectObject(dc, op);
    SelectObject(dc, ob);
    DeleteObject(br as HGDIOBJ);
    if border.is_some() { DeleteObject(pen as HGDIOBJ); }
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
    CreateFontW(-px, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, CLEARTYPE_QUALITY as u32, DEFAULT_PITCH as u32, wide(face).as_ptr())
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() { return; }
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w <= 0 || h <= 0 { EndPaint(hwnd, &ps); return; }

    let (dir_icon, _) = get_icon_and_type("__DIR__", true);
    let (drv_icon, _) = get_icon_and_type("__DRIVE__", true);
    let pc_icon = shell32_small_icon(15);
    let net_icon = shell32_small_icon(17);
    let linux_icon = {
        let mut small: HICON = null_mut();
        let n = ExtractIconExW(wide("C:\\Windows\\System32\\wsl.exe").as_ptr(), 0, null_mut(), &mut small, 1);
        if n > 0 && !small.is_null() { small } else { shell32_small_icon(14) }
    };
    let bin_icon = shell32_small_icon(31);
    let cp_icon = shell32_small_icon(21);

    let mem = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, w, h);
    let old_bmp = SelectObject(mem, bmp as HGDIOBJ);

    let f_ui = make_font(13, 400, "Segoe UI");
    let f_semi = make_font(13, 600, "Segoe UI");
    let f_hdr = make_font(14, 600, "Segoe UI");
    let f_small = make_font(12, 400, "Segoe UI");
    let f_mono = make_font(12, 400, "Consolas");

    STATE.with(|s| {
        let s = s.borrow();
        let pal = s.pal;
        let bg = CreateSolidBrush(pal.bg);
        FillRect(mem, &rc, bg);
        DeleteObject(bg as HGDIOBJ);

        // Tab strip background
        let cbr = CreateSolidBrush(pal.chrome);
        FillRect(mem, &RECT { left: 0, top: 0, right: w, bottom: TAB_BAR_H }, cbr);
        DeleteObject(cbr as HGDIOBJ);

        let nbr = CreateSolidBrush(pal.surface);
        FillRect(mem, &RECT { left: 0, top: TAB_BAR_H, right: w, bottom: TAB_BAR_H + NAV_BAR_H }, nbr);
        DeleteObject(nbr as HGDIOBJ);

        let cmbr = CreateSolidBrush(pal.cmdbar);
        FillRect(mem, &RECT { left: 0, top: TAB_BAR_H + NAV_BAR_H, right: w, bottom: TAB_BAR_H + NAV_BAR_H + CMD_BAR_H }, cmbr);
        DeleteObject(cmbr as HGDIOBJ);

        // Tabs
        let (trs, plus_r) = tab_rects(w, s.tabs.len());
        for (i, (tr, cr)) in trs.iter().enumerate() {
            let act = i == s.active_tab;
            let hov = s.hover == HIT_TAB_BASE - i as i32 || s.hover == HIT_TAB_CLOSE_BASE - i as i32;
            round_rect_fill(mem, tr, 6, if act { pal.surface } else if hov { pal.row_hov } else { pal.chrome }, None);
            if act && !dir_icon.is_null() {
                DrawIconEx(mem, tr.left + 8, tr.top + 7, dir_icon, 16, 16, 0, null_mut(), DI_NORMAL);
            }
            let title_l = if act && !dir_icon.is_null() { tr.left + 29 } else { tr.left + 10 };
            draw_text(mem, &loc_title(&s.tabs[i].loc), &RECT { left: title_l, top: tr.top, right: tr.right - 26, bottom: tr.bottom }, if act { f_semi } else { f_ui }, if act { pal.text } else { pal.dim }, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
            if s.tabs.len() > 1 {
                let chov = s.hover == HIT_TAB_CLOSE_BASE - i as i32;
                if chov { round_rect_fill(mem, cr, 4, pal.row_sel, None); }
                draw_text(mem, "×", cr, f_ui, if chov { pal.text } else { pal.dim }, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            }
        }
        round_rect_fill(mem, &plus_r, 5, if s.hover == HIT_NEW_TAB { pal.row_hov } else { pal.chrome }, None);
        draw_text(mem, "+", &plus_r, f_semi, pal.text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

        // Nav bar
        let (rb, rf, ru, rr, rp, rs) = nav_rects(w);
        let can_back = s.tabs.get(s.active_tab).map(|t| !t.back.is_empty()).unwrap_or(false);
        let can_fwd = s.tabs.get(s.active_tab).map(|t| !t.fwd.is_empty()).unwrap_or(false);
        for (r, lbl, hid, en) in [(&rb, "←", HIT_BACK, can_back), (&rf, "→", HIT_FWD, can_fwd), (&ru, "↑", HIT_UP, true), (&rr, "↻", HIT_REFRESH, true)] {
            if en && s.hover == hid { round_rect_fill(mem, r, 5, pal.row_hov, None); }
            draw_text(mem, lbl, r, f_semi, if en { pal.text } else { pal.dim }, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
        }

        // Address bar
        round_rect_fill(mem, &rp, 6, pal.bg, Some(if s.focus == FocusMode::Path { pal.accent } else { pal.border }));
        if s.focus == FocusMode::Path {
            let txt = format!("{}|", s.input_buf);
            draw_text(mem, &txt, &RECT { left: rp.left + 10, top: rp.top, right: rp.right - 10, bottom: rp.bottom }, f_ui, pal.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
        } else if let Some(tab) = s.tabs.get(s.active_tab) {
            let crumbs = crumb_rects(&rp, &tab.loc);
            let n = crumbs.len();
            for (i, (cr, label, _)) in crumbs.iter().enumerate() {
                if s.hover == HIT_CRUMB_BASE - i as i32 { round_rect_fill(mem, cr, 4, pal.row_hov, None); }
                draw_text(mem, label, cr, if i + 1 == n { f_semi } else { f_ui }, if i + 1 == n { pal.text } else { pal.dim }, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_END_ELLIPSIS);
                if i + 1 < n {
                    draw_text(mem, "›", &RECT { left: cr.right, top: rp.top, right: cr.right + 12, bottom: rp.bottom }, f_ui, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                }
            }
        }

        // Search box
        let search_val = s.tabs.get(s.active_tab).map(|t| t.search.as_str()).unwrap_or("");
        let s_owned;
        let s_txt = if s.focus == FocusMode::Search { s_owned = format!("{}|", search_val); &s_owned } else if search_val.is_empty() { "Search folder" } else { search_val };
        round_rect_fill(mem, &rs, 6, pal.bg, Some(if s.focus == FocusMode::Search { pal.accent } else { pal.border }));
        draw_text(mem, s_txt, &RECT { left: rs.left + 10, top: rs.top, right: rs.right - 10, bottom: rs.bottom }, f_ui, if search_val.is_empty() && s.focus != FocusMode::Search { pal.dim } else { pal.text }, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);

        // Command bar
        let has_sel = s.tabs.get(s.active_tab).map(|t| t.selected >= 0 && t.loc != Location::Home).unwrap_or(false);
        let has_clip = s.clip.is_some();
        for (r, lbl, id) in cmd_rects(w) {
            let en = match id {
                HIT_CMD_CUT | HIT_CMD_COPY | HIT_CMD_RENAME | HIT_CMD_DELETE => has_sel,
                HIT_CMD_PASTE => has_clip && s.tabs.get(s.active_tab).map(|t| t.loc != Location::Home).unwrap_or(false),
                _ => true,
            };
            if en && s.hover == id { round_rect_fill(mem, &r, 5, pal.row_hov, None); }
            let fg = if !en { pal.dim } else if id == HIT_CMD_NEW { pal.accent } else if id == HIT_CMD_DELETE && s.hover == id { pal.danger } else { pal.text };
            draw_text(mem, lbl, &r, if id == HIT_CMD_NEW { f_semi } else { f_ui }, fg, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
        }

        // Dividers
        let top_y = TAB_BAR_H + NAV_BAR_H + CMD_BAR_H;
        let dp = CreatePen(PS_SOLID, 1, pal.border);
        let op = SelectObject(mem, dp as HGDIOBJ);
        MoveToEx(mem, 0, TAB_BAR_H + NAV_BAR_H, null_mut());
        LineTo(mem, w, TAB_BAR_H + NAV_BAR_H);
        MoveToEx(mem, 0, top_y, null_mut());
        LineTo(mem, w, top_y);
        MoveToEx(mem, SIDEBAR_W, top_y, null_mut());
        LineTo(mem, SIDEBAR_W, h - STATUS_H);
        MoveToEx(mem, 0, h - STATUS_H, null_mut());
        LineTo(mem, w, h - STATUS_H);
        SelectObject(mem, op);
        DeleteObject(dp as HGDIOBJ);

        // Sidebar matching Windows 11 Explorer layout: Home/Gallery | Pinned | Tree (This PC, Drives, Network, Linux, Recycle Bin)
        let cur_loc = s.tabs.get(s.active_tab).map(|t| &t.loc);
        let div_p2 = CreatePen(PS_SOLID, 1, pal.border);
        let op2 = SelectObject(mem, div_p2 as HGDIOBJ);
        for (i, (label, loc)) in s.sidebar.iter().enumerate() {
            let sr = side_rect(i);
            if sr.bottom > h - STATUS_H { break; }
            let is_top_sep = label == "Desktop" || label == "This PC";
            if is_top_sep {
                MoveToEx(mem, sr.left + 8, sr.top - 2, null_mut());
                LineTo(mem, sr.right - 8, sr.top - 2);
            }
            let act = cur_loc == Some(loc) && label != "This PC" && label != "Gallery";
            let hov = s.hover == HIT_SIDE_BASE - i as i32;
            if act {
                round_rect_fill(mem, &sr, 5, pal.row_sel, None);
                round_rect_fill(mem, &RECT { left: sr.left + 2, top: sr.top + 6, right: sr.left + 5, bottom: sr.bottom - 6 }, 2, pal.accent, None);
            } else if hov { round_rect_fill(mem, &sr, 5, pal.row_hov, None); }

            let is_drive = matches!(loc, Location::Dir(p) if p.to_string_lossy().len() <= 3);
            let indent = if is_drive { 14 } else { 0 };
            if label == "This PC" {
                draw_text(mem, "⌄", &RECT { left: sr.left + 3, top: sr.top, right: sr.left + 15, bottom: sr.bottom }, f_small, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            } else if is_drive || label == "Network" || label == "Linux" {
                draw_text(mem, "›", &RECT { left: sr.left + indent + 2, top: sr.top, right: sr.left + indent + 12, bottom: sr.bottom }, f_small, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            }

            let custom_ic = match loc {
                Location::Dir(p) if !is_drive && label != "Screenshots" => path_small_icon(p),
                _ => null_mut(),
            };
            let ic = if !custom_ic.is_null() {
                custom_ic
            } else if label == "This PC" {
                pc_icon
            } else if label == "Network" {
                net_icon
            } else if label == "Linux" {
                linux_icon
            } else if label == "Recycle Bin" {
                bin_icon
            } else if label == "Control Panel" {
                cp_icon
            } else if is_drive {
                drv_icon
            } else {
                dir_icon
            };
            let ic_x = sr.left + indent + if label == "This PC" || is_drive || label == "Network" || label == "Linux" { 14 } else { 10 };
            if !ic.is_null() {
                DrawIconEx(mem, ic_x, sr.top + 5, ic, 16, 16, 0, null_mut(), DI_NORMAL);
            }
            if !custom_ic.is_null() {
                let _ = DestroyIcon(custom_ic);
            }
            draw_text(mem, label, &RECT { left: ic_x + 22, top: sr.top, right: sr.right - 8, bottom: sr.bottom }, if act { f_semi } else { f_ui }, pal.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
        }
        SelectObject(mem, op2);
        DeleteObject(div_p2 as HGDIOBJ);

        // Main pane
        if let Some(tab) = s.tabs.get(s.active_tab) {
            if tab.loc == Location::Home {
                draw_text(mem, "Quick access", &RECT { left: SIDEBAR_W + 20, top: top_y + 14, right: w - 20, bottom: top_y + 38 }, f_hdr, pal.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                for (i, qa) in s.home_qa.iter().enumerate() {
                    let r = home_qa_rect(w, i);
                    let hov = s.hover == HIT_HOME_QA_BASE - i as i32;
                    round_rect_fill(mem, &r, 8, if hov { pal.row_hov } else { pal.surface }, Some(pal.border));
                    if !dir_icon.is_null() {
                        DrawIconEx(mem, r.left + 14, r.top + 22, dir_icon, 16, 16, 0, null_mut(), DI_NORMAL);
                    }
                    draw_text(mem, &qa.label, &RECT { left: r.left + 38, top: r.top + 10, right: r.right - 10, bottom: r.top + 30 }, f_semi, pal.text, DT_SINGLELINE | DT_LEFT | DT_END_ELLIPSIS);
                    draw_text(mem, &format!("{} items", qa.items), &RECT { left: r.left + 38, top: r.top + 30, right: r.right - 10, bottom: r.bottom - 10 }, f_small, pal.dim, DT_SINGLELINE | DT_LEFT);
                }

                let qa_rows = ((s.home_qa.len() + 2) / 3) as i32;
                let drv_hdr_y = top_y + 46 + qa_rows * 72 + 12;
                draw_text(mem, "Devices and drives", &RECT { left: SIDEBAR_W + 20, top: drv_hdr_y, right: w - 20, bottom: drv_hdr_y + 24 }, f_hdr, pal.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                for (i, drv) in s.home_drives.iter().enumerate() {
                    let r = home_drv_rect(w, s.home_qa.len(), i);
                    let hov = s.hover == HIT_HOME_DRV_BASE - i as i32;
                    round_rect_fill(mem, &r, 8, if hov { pal.row_hov } else { pal.surface }, Some(pal.border));
                    if !drv_icon.is_null() {
                        DrawIconEx(mem, r.left + 14, r.top + 24, drv_icon, 16, 16, 0, null_mut(), DI_NORMAL);
                    }
                    draw_text(mem, &drv.label, &RECT { left: r.left + 38, top: r.top + 8, right: r.right - 12, bottom: r.top + 26 }, f_semi, pal.text, DT_SINGLELINE | DT_LEFT);
                    let track = RECT { left: r.left + 38, top: r.top + 30, right: r.right - 14, bottom: r.top + 40 };
                    round_rect_fill(mem, &track, 4, pal.bar_bg, None);
                    let used_frac = if drv.total_gb > 0.0 { ((drv.total_gb - drv.free_gb) / drv.total_gb).clamp(0.0, 1.0) } else { 0.0 };
                    let fw = ((track.right - track.left) as f64 * used_frac).round() as i32;
                    if fw > 0 {
                        let fill_c = if used_frac > 0.9 { pal.danger } else { pal.accent };
                        round_rect_fill(mem, &RECT { right: (track.left + fw).min(track.right), ..track }, 4, fill_c, None);
                    }
                    draw_text(mem, &format!("{:.1} GB free of {:.1} GB", drv.free_gb, drv.total_gb), &RECT { left: r.left + 38, top: r.top + 44, right: r.right - 12, bottom: r.bottom - 6 }, f_small, pal.dim, DT_SINGLELINE | DT_LEFT);
                }
            } else {
                // Sortable column header
                let (date_x, type_x, size_x) = col_bounds(w);
                let col_lbl = |lbl: &str, c: SortCol| -> String {
                    if s.sort_col == c { format!("{} {}", lbl, if s.sort_desc { "▼" } else { "▲" }) } else { lbl.to_string() }
                };
                let c_col = |c: SortCol, idx: i32| {
                    if s.sort_col == c { pal.accent } else if s.hover == HIT_COL_BASE - idx { pal.text } else { pal.dim }
                };
                draw_text(mem, &col_lbl("Name", SortCol::Name), &RECT { left: SIDEBAR_W + 38, top: top_y, right: date_x, bottom: top_y + COL_HDR_H }, f_small, c_col(SortCol::Name, 0), DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                draw_text(mem, &col_lbl("Date modified", SortCol::Date), &RECT { left: date_x, top: top_y, right: type_x, bottom: top_y + COL_HDR_H }, f_small, c_col(SortCol::Date, 1), DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                draw_text(mem, &col_lbl("Type", SortCol::Type), &RECT { left: type_x, top: top_y, right: size_x, bottom: top_y + COL_HDR_H }, f_small, c_col(SortCol::Type, 2), DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                draw_text(mem, &col_lbl("Size", SortCol::Size), &RECT { left: size_x, top: top_y, right: w - 20, bottom: top_y + COL_HDR_H }, f_small, c_col(SortCol::Size, 3), DT_SINGLELINE | DT_VCENTER | DT_RIGHT);

                let list_top = top_y + COL_HDR_H;
                let list_bot = h - STATUS_H;
                let vis = ((list_bot - list_top) / ROW_H).max(1) as usize;
                for (slot, (fidx, &eidx)) in tab.filtered.iter().enumerate().skip(tab.scroll.max(0) as usize).take(vis).enumerate() {
                    let e = &tab.entries[eidx];
                    let top = list_top + slot as i32 * ROW_H + 1;
                    let bot = top + ROW_H - 1;
                    let rr = RECT { left: SIDEBAR_W + 6, top, right: w - 14, bottom: bot };
                    let sel = tab.selected == fidx as i32;
                    let hov = s.hover == fidx as i32;
                    if sel { round_rect_fill(mem, &rr, 4, pal.row_sel, None); }
                    else if hov { round_rect_fill(mem, &rr, 4, pal.row_hov, None); }
                    else if slot % 2 == 1 { round_rect_fill(mem, &rr, 3, pal.row_alt, None); }

                    if let Some(ic) = s.icons.get(&e.icon_key).map(|i| i.hicon).filter(|h| !h.is_null()) {
                        DrawIconEx(mem, rr.left + 8, top + 5, ic, 16, 16, 0, null_mut(), DI_NORMAL);
                    } else {
                        round_rect_fill(mem, &RECT { left: rr.left + 8, top: top + 6, right: rr.left + 22, bottom: bot - 6 }, 3, if e.is_dir { pal.folder } else { pal.accent }, None);
                    }

                    let d_owned;
                    let display = if sel && s.focus == FocusMode::Rename { d_owned = format!("{}|", s.input_buf); &d_owned } else { &e.name };
                    draw_text(mem, display, &RECT { left: rr.left + 32, top, right: date_x - 8, bottom: bot }, if sel { f_semi } else { f_ui }, pal.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
                    draw_text(mem, &e.mtime, &RECT { left: date_x, top, right: type_x - 8, bottom: bot }, f_mono, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                    draw_text(mem, &e.type_name, &RECT { left: type_x, top, right: size_x - 8, bottom: bot }, f_small, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
                    draw_text(mem, &if e.is_dir { String::new() } else { fmt_size(e.size) }, &RECT { left: size_x, top, right: rr.right - 6, bottom: bot }, f_mono, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                }
                if tab.filtered.is_empty() {
                    draw_text(mem, "This folder is empty.", &RECT { left: SIDEBAR_W, top: list_top, right: w, bottom: list_bot }, f_ui, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                }

                // Custom scrollbar thumb
                let total = tab.filtered.len();
                if total > vis {
                    let track_h = (list_bot - list_top - 8).max(20);
                    let thumb_h = ((vis as f32 / total as f32) * track_h as f32).round().max(24.0) as i32;
                    let max_scroll = (total - vis).max(1) as f32;
                    let thumb_y = list_top + 4 + ((tab.scroll as f32 / max_scroll) * (track_h - thumb_h) as f32).round() as i32;
                    round_rect_fill(mem, &RECT { left: w - 9, top: thumb_y, right: w - 4, bottom: thumb_y + thumb_h }, 2, pal.dim, None);
                }
            }

            // Status bar
            let status_txt = match &tab.loc {
                Location::Home | Location::ShellUri(_) => format!("{} pinned folders  |  {} drives", s.home_qa.len(), s.home_drives.len()),
                Location::Dir(_) => {
                    let sel_info = if tab.selected >= 0 {
                        tab.filtered.get(tab.selected as usize).and_then(|&ei| tab.entries.get(ei)).map(|e| {
                            if e.is_dir { "  |  1 item selected".to_string() } else { format!("  |  1 item selected  ({})", fmt_size(e.size)) }
                        }).unwrap_or_default()
                    } else { String::new() };
                    let note = if !s.status_note.is_empty() { format!("  |  {}", s.status_note) } else { String::new() };
                    format!("{} items{}{}", tab.filtered.len(), sel_info, note)
                }
            };
            draw_text(mem, &status_txt, &RECT { left: 12, top: h - STATUS_H, right: w - 12, bottom: h }, f_small, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
        }
    });

    for ic in [pc_icon, net_icon, linux_icon, bin_icon, cp_icon] { if !ic.is_null() { let _ = DestroyIcon(ic); } }
    BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
    for f in [f_ui, f_semi, f_hdr, f_small, f_mono] { DeleteObject(f as HGDIOBJ); }
    SelectObject(mem, old_bmp);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem);
    EndPaint(hwnd, &ps);
}

unsafe fn show_context_menu(hwnd: HWND) {
    let picked = STATE.with(|s| {
        let s = s.borrow();
        let tab = s.tabs.get(s.active_tab)?;
        let eidx = *tab.filtered.get(tab.selected.max(0) as usize)?;
        tab.entries.get(eidx).cloned()
    });
    let has_clip = STATE.with(|s| s.borrow().clip.is_some());
    let menu = CreatePopupMenu();
    if menu.is_null() { return; }

    if let Some(ref entry) = picked {
        AppendMenuW(menu, MF_STRING, CMD_OPEN, wide("Open").as_ptr());
        if entry.is_dir { AppendMenuW(menu, MF_STRING, CMD_NEW_TAB, wide("Open in new tab").as_ptr()); }
        AppendMenuW(menu, MF_STRING, CMD_TERMINAL, wide("Open terminal here").as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
        AppendMenuW(menu, MF_STRING, CMD_COPY_ITEM, wide("Copy  (Ctrl+C)").as_ptr());
        AppendMenuW(menu, MF_STRING, CMD_CUT_ITEM, wide("Cut  (Ctrl+X)").as_ptr());
        if has_clip { AppendMenuW(menu, MF_STRING, CMD_PASTE_ITEM, wide("Paste  (Ctrl+V)").as_ptr()); }
        AppendMenuW(menu, MF_STRING, CMD_COPY_PATH, wide("Copy as path").as_ptr());
        AppendMenuW(menu, MF_STRING, CMD_RENAME, wide("Rename  (F2)").as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
        AppendMenuW(menu, MF_STRING, CMD_DELETE, wide("Move to Recycle Bin  (Del)").as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
        AppendMenuW(menu, MF_STRING, CMD_PROPERTIES, wide("Properties  (Alt+Enter)").as_ptr());
    } else {
        AppendMenuW(menu, MF_STRING, CMD_NEW_FOLDER, wide("New folder").as_ptr());
        AppendMenuW(menu, MF_STRING, CMD_NEW_TXT, wide("New Text Document").as_ptr());
        if has_clip { AppendMenuW(menu, MF_STRING, CMD_PASTE_ITEM, wide("Paste  (Ctrl+V)").as_ptr()); }
    }

    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, null_mut()) as usize;
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);

    match (cmd, picked) {
        (CMD_NEW_FOLDER, _) => create_new_folder(hwnd),
        (CMD_NEW_TXT, _) => create_new_txt(hwnd),
        (CMD_PROPERTIES, Some(e)) => {
            let _ = SHObjectProperties(hwnd, SHOP_FILEPATH as u32, wide(&e.path.to_string_lossy()).as_ptr(), null_mut());
        }
        (CMD_PASTE_ITEM, _) => paste_clip(hwnd),
        (CMD_OPEN, Some(e)) => { open_entry(&e); InvalidateRect(hwnd, null_mut(), FALSE); }
        (CMD_NEW_TAB, Some(e)) => { open_new_tab(Location::Dir(e.path)); InvalidateRect(hwnd, null_mut(), FALSE); }
        (CMD_TERMINAL, Some(e)) => {
            let dir = if e.is_dir { e.path } else { e.path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("C:\\")) };
            let _ = ShellExecuteW(null_mut(), wide("open").as_ptr(), wide("cmd.exe").as_ptr(), null_mut(), wide(&dir.to_string_lossy()).as_ptr(), SW_SHOWNORMAL);
        }
        (CMD_COPY_ITEM, Some(e)) => STATE.with(|s| { let mut s = s.borrow_mut(); s.status_note = format!("Copied {}", e.name); s.clip = Some(ClipItem { path: e.path, cut: false }); }),
        (CMD_CUT_ITEM, Some(e)) => STATE.with(|s| { let mut s = s.borrow_mut(); s.status_note = format!("Cut {}", e.name); s.clip = Some(ClipItem { path: e.path, cut: true }); }),
        (CMD_COPY_PATH, Some(e)) => copy_text_to_clipboard(&e.path.to_string_lossy()),
        (CMD_RENAME, Some(e)) => { STATE.with(|s| { let mut s = s.borrow_mut(); s.focus = FocusMode::Rename; s.input_buf = e.name; }); InvalidateRect(hwnd, null_mut(), FALSE); }
        (CMD_DELETE, Some(e)) => {
            if recycle_delete(hwnd, &e.path) {
                STATE.with(|s| s.borrow_mut().status_note = format!("Recycled {}", e.name));
                if let Some(cur) = STATE.with(|s| s.borrow().tabs.get(s.borrow().active_tab).map(|t| t.loc.clone())) {
                    navigate_active(cur, false);
                }
            }
            InvalidateRect(hwnd, null_mut(), FALSE);
        }
        _ => {}
    }
}

unsafe fn create_new_txt(hwnd: HWND) {
    let cur = STATE.with(|s| match s.borrow().tabs.get(s.borrow().active_tab).map(|t| &t.loc) {
        Some(Location::Dir(d)) => Some(d.clone()),
        _ => None,
    });
    if let Some(dir) = cur {
        let mut name = "New Text Document.txt".to_string();
        let mut i = 2;
        while dir.join(&name).exists() { name = format!("New Text Document ({}).txt", i); i += 1; }
        let _ = std::fs::write(dir.join(&name), "");
        navigate_active(Location::Dir(dir), false);
        InvalidateRect(hwnd, null_mut(), FALSE);
    }
}

unsafe fn create_new_folder(hwnd: HWND) {
    let cur = STATE.with(|s| match s.borrow().tabs.get(s.borrow().active_tab).map(|t| &t.loc) {
        Some(Location::Dir(d)) => Some(d.clone()),
        _ => None,
    });
    if let Some(dir) = cur {
        let mut name = "New folder".to_string();
        let mut i = 2;
        while dir.join(&name).exists() { name = format!("New folder ({})", i); i += 1; }
        let _ = std::fs::create_dir(dir.join(&name));
        navigate_active(Location::Dir(dir), false);
        InvalidateRect(hwnd, null_mut(), FALSE);
    }
}

unsafe fn cmd_action(hwnd: HWND, id: i32) {
    let picked = STATE.with(|s| {
        let s = s.borrow();
        let tab = s.tabs.get(s.active_tab)?;
        let eidx = *tab.filtered.get(tab.selected.max(0) as usize)?;
        tab.entries.get(eidx).cloned()
    });
    match id {
        HIT_CMD_NEW => create_new_folder(hwnd),
        HIT_CMD_CUT => if let Some(e) = picked { STATE.with(|s| { let mut s = s.borrow_mut(); s.status_note = format!("Cut {}", e.name); s.clip = Some(ClipItem { path: e.path, cut: true }); }); },
        HIT_CMD_COPY => if let Some(e) = picked { STATE.with(|s| { let mut s = s.borrow_mut(); s.status_note = format!("Copied {}", e.name); s.clip = Some(ClipItem { path: e.path, cut: false }); }); },
        HIT_CMD_PASTE => paste_clip(hwnd),
        HIT_CMD_RENAME => if let Some(e) = picked { STATE.with(|s| { let mut s = s.borrow_mut(); s.focus = FocusMode::Rename; s.input_buf = e.name; }); },
        HIT_CMD_DELETE => if let Some(e) = picked {
            if recycle_delete(hwnd, &e.path) {
                STATE.with(|s| s.borrow_mut().status_note = format!("Recycled {}", e.name));
                if let Some(cur) = STATE.with(|s| s.borrow().tabs.get(s.borrow().active_tab).map(|t| t.loc.clone())) { navigate_active(cur, false); }
            }
        },
        HIT_CMD_SORT => {
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                s.sort_col = match s.sort_col { SortCol::Name => SortCol::Date, SortCol::Date => SortCol::Type, SortCol::Type => SortCol::Size, SortCol::Size => SortCol::Name };
                s.sort_desc = matches!(s.sort_col, SortCol::Date | SortCol::Size);
                let (col, desc, ai) = (s.sort_col, s.sort_desc, s.active_tab);
                if let Some(t) = s.tabs.get_mut(ai) {
                    sort_entries(&mut t.entries, col, desc);
                    apply_filter(t);
                }
            });
        }
        _ => {}
    }
    InvalidateRect(hwnd, null_mut(), FALSE);
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            apply_theme(hwnd);
            let (side, qa, drv) = load_places();
            STATE.with(|s| { let mut s = s.borrow_mut(); s.sidebar = side; s.home_qa = qa; s.home_drives = drv; });
            let start = std::env::args().nth(1).map(|p| Location::Dir(PathBuf::from(p))).unwrap_or(Location::Home);
            open_new_tab(start);
            0
        }
        WM_SETTINGCHANGE => { apply_theme(hwnd); InvalidateRect(hwnd, null_mut(), FALSE); 0 }
        WM_ERASEBKGND => 1,
        WM_PAINT => { paint(hwnd); 0 }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let h = hit_test(rc.right, rc.bottom, x, y);
            let changed = STATE.with(|s| { let mut s = s.borrow_mut(); if s.hover != h { s.hover = h; true } else { false } });
            if changed { InvalidateRect(hwnd, null_mut(), FALSE); }
            let mut tme: TRACKMOUSEEVENT = std::mem::zeroed();
            tme.cbSize = std::mem::size_of::<TRACKMOUSEEVENT>() as u32;
            tme.dwFlags = TME_LEAVE;
            tme.hwndTrack = hwnd;
            TrackMouseEvent(&mut tme);
            0
        }
        WM_MOUSELEAVE => { STATE.with(|s| s.borrow_mut().hover = HIT_NONE); InvalidateRect(hwnd, null_mut(), FALSE); 0 }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let h = hit_test(rc.right, rc.bottom, x, y);
            match h {
                c if c <= HIT_CMD_NEW && c >= HIT_CMD_SORT => { cmd_action(hwnd, c); return 0; }
                HIT_NEW_TAB => {
                    let cur = STATE.with(|s| s.borrow().tabs.get(s.borrow().active_tab).map(|t| t.loc.clone())).unwrap_or(Location::Home);
                    open_new_tab(cur);
                }
                c if c <= HIT_HOME_DRV_BASE && c > HIT_HOME_DRV_BASE - 32 => {
                    let idx = (HIT_HOME_DRV_BASE - c) as usize;
                    if let Some(p) = STATE.with(|s| s.borrow().home_drives.get(idx).map(|d| d.path.clone())) { navigate_active(Location::Dir(p), true); }
                }
                c if c <= HIT_HOME_QA_BASE && c > HIT_HOME_QA_BASE - 32 => {
                    let idx = (HIT_HOME_QA_BASE - c) as usize;
                    if let Some(p) = STATE.with(|s| s.borrow().home_qa.get(idx).map(|q| q.path.clone())) { navigate_active(Location::Dir(p), true); }
                }
                c if c <= HIT_COL_BASE && c > HIT_COL_BASE - 4 => {
                    let target = match HIT_COL_BASE - c { 0 => SortCol::Name, 1 => SortCol::Date, 2 => SortCol::Type, _ => SortCol::Size };
                    STATE.with(|s| {
                        let mut s = s.borrow_mut();
                        if s.sort_col == target { s.sort_desc = !s.sort_desc; } else { s.sort_col = target; s.sort_desc = matches!(target, SortCol::Date | SortCol::Size); }
                        let (col, desc, ai) = (s.sort_col, s.sort_desc, s.active_tab);
                        if let Some(t) = s.tabs.get_mut(ai) { sort_entries(&mut t.entries, col, desc); apply_filter(t); }
                    });
                }
                c if c <= HIT_CRUMB_BASE && c > HIT_CRUMB_BASE - 32 => {
                    let idx = (HIT_CRUMB_BASE - c) as usize;
                    let (_, _, _, _, rp, _) = nav_rects(rc.right);
                    if let Some(loc) = STATE.with(|s| s.borrow().tabs.get(s.borrow().active_tab).map(|t| t.loc.clone())) {
                        if let Some((_, _, nav)) = crumb_rects(&rp, &loc).into_iter().nth(idx) { navigate_active(nav, true); }
                    }
                }
                c if c <= HIT_TAB_CLOSE_BASE && c > HIT_TAB_CLOSE_BASE - 64 => {
                    let idx = (HIT_TAB_CLOSE_BASE - c) as usize;
                    STATE.with(|s| { let mut s = s.borrow_mut(); if s.tabs.len() > 1 && idx < s.tabs.len() { s.tabs.remove(idx); if s.active_tab >= s.tabs.len() { s.active_tab = s.tabs.len() - 1; } } });
                }
                c if c <= HIT_TAB_BASE && c > HIT_TAB_BASE - 64 => {
                    let idx = (HIT_TAB_BASE - c) as usize;
                    STATE.with(|s| { let mut s = s.borrow_mut(); if idx < s.tabs.len() { s.active_tab = idx; s.focus = FocusMode::List; } });
                }
                c if c <= HIT_SIDE_BASE && c > HIT_SIDE_BASE - 64 => {
                    let idx = (HIT_SIDE_BASE - c) as usize;
                    if let Some(loc) = STATE.with(|s| s.borrow().sidebar.get(idx).map(|(_, l)| l.clone())) { navigate_active(loc, true); }
                }
                HIT_BACK => {
                    let target = STATE.with(|s| {
                        let mut s = s.borrow_mut();
                        let ai = s.active_tab;
                        let t = s.tabs.get_mut(ai)?;
                        let prev = t.back.pop()?;
                        let cur = t.loc.clone();
                        t.fwd.push(cur);
                        Some(prev)
                    });
                    if let Some(l) = target { navigate_active(l, false); }
                }
                HIT_FWD => {
                    let target = STATE.with(|s| {
                        let mut s = s.borrow_mut();
                        let ai = s.active_tab;
                        let t = s.tabs.get_mut(ai)?;
                        let next = t.fwd.pop()?;
                        let cur = t.loc.clone();
                        t.back.push(cur);
                        Some(next)
                    });
                    if let Some(l) = target { navigate_active(l, false); }
                }
                HIT_UP => {
                    let parent = STATE.with(|s| match s.borrow().tabs.get(s.borrow().active_tab).map(|t| &t.loc) {
                        Some(Location::Dir(p)) => Some(p.parent().map(|pp| Location::Dir(pp.to_path_buf())).unwrap_or(Location::Home)),
                        _ => None,
                    });
                    if let Some(l) = parent { navigate_active(l, true); }
                }
                HIT_REFRESH => { if let Some(l) = STATE.with(|s| s.borrow().tabs.get(s.borrow().active_tab).map(|t| t.loc.clone())) { navigate_active(l, false); } }
                HIT_PATH => {
                    STATE.with(|s| {
                        let mut s = s.borrow_mut();
                        if let Some(t) = s.tabs.get(s.active_tab) {
                            s.input_buf = match &t.loc { Location::Home | Location::ShellUri(_) => String::new(), Location::Dir(p) => p.to_string_lossy().to_string() };
                        }
                        s.focus = FocusMode::Path;
                    });
                }
                HIT_SEARCH => { STATE.with(|s| s.borrow_mut().focus = FocusMode::Search); }
                idx if idx >= 0 => { STATE.with(|s| { let mut s = s.borrow_mut(); s.focus = FocusMode::List; let ai = s.active_tab; if let Some(t) = s.tabs.get_mut(ai) { t.selected = idx; } }); }
                _ => { STATE.with(|s| s.borrow_mut().focus = FocusMode::List); }
            }
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_LBUTTONDBLCLK => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let h = hit_test(rc.right, rc.bottom, x, y);
            if h >= 0 {
                let picked = STATE.with(|s| { let mut s = s.borrow_mut(); let ai = s.active_tab; let t = s.tabs.get_mut(ai)?; t.selected = h; let ei = *t.filtered.get(h as usize)?; t.entries.get(ei).cloned() });
                if let Some(e) = picked { open_entry(&e); InvalidateRect(hwnd, null_mut(), FALSE); }
            }
            0
        }
        WM_RBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let h = hit_test(rc.right, rc.bottom, x, y);
            if h >= 0 {
                STATE.with(|s| { let mut s = s.borrow_mut(); let ai = s.active_tab; if let Some(t) = s.tabs.get_mut(ai) { t.selected = h; } });
                InvalidateRect(hwnd, null_mut(), FALSE);
                show_context_menu(hwnd);
            } else if y > TAB_BAR_H + NAV_BAR_H + CMD_BAR_H && x > SIDEBAR_W {
                show_context_menu(hwnd);
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) & 0xFFFF) as u16 as i16 as i32;
            let step = if delta > 0 { -3 } else { 3 };
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                let ai = s.active_tab;
                if let Some(t) = s.tabs.get_mut(ai) {
                    let max_s = (t.filtered.len() as i32 - 10).max(0);
                    t.scroll = (t.scroll + step).clamp(0, max_s);
                }
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_KEYDOWN => {
            let vk = wparam as u16;
            let ctrl = (GetKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0;
            let shift = (GetKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0;
            if ctrl && vk == b'T' as u16 { open_new_tab(Location::Home); InvalidateRect(hwnd, null_mut(), FALSE); return 0; }
            if ctrl && vk == b'W' as u16 { STATE.with(|s| { let mut s = s.borrow_mut(); if s.tabs.len() > 1 { let i = s.active_tab; s.tabs.remove(i); if s.active_tab >= s.tabs.len() { s.active_tab = s.tabs.len() - 1; } } }); InvalidateRect(hwnd, null_mut(), FALSE); return 0; }
            if ctrl && vk == b'L' as u16 { STATE.with(|s| { let mut s = s.borrow_mut(); if let Some(t) = s.tabs.get(s.active_tab) { s.input_buf = match &t.loc { Location::Home | Location::ShellUri(_) => String::new(), Location::Dir(p) => p.to_string_lossy().to_string() }; } s.focus = FocusMode::Path; }); InvalidateRect(hwnd, null_mut(), FALSE); return 0; }
            if ctrl && shift && vk == b'N' as u16 { create_new_folder(hwnd); return 0; }
            if ctrl && vk == b'C' as u16 { cmd_action(hwnd, HIT_CMD_COPY); return 0; }
            if ctrl && vk == b'X' as u16 { cmd_action(hwnd, HIT_CMD_CUT); return 0; }
            if ctrl && vk == b'V' as u16 { cmd_action(hwnd, HIT_CMD_PASTE); return 0; }

            let mode = STATE.with(|s| s.borrow().focus);
            if vk == VK_ESCAPE {
                STATE.with(|s| { let mut s = s.borrow_mut(); if s.focus == FocusMode::Search { let ai = s.active_tab; if let Some(t) = s.tabs.get_mut(ai) { t.search.clear(); apply_filter(t); } } s.focus = FocusMode::List; });
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            if mode == FocusMode::List {
                match vk {
                    VK_UP => { STATE.with(|s| { let mut s = s.borrow_mut(); let ai = s.active_tab; if let Some(t) = s.tabs.get_mut(ai) { if t.selected > 0 { t.selected -= 1; } if t.selected < t.scroll { t.scroll = t.selected; } } }); InvalidateRect(hwnd, null_mut(), FALSE); }
                    VK_DOWN => { STATE.with(|s| { let mut s = s.borrow_mut(); let ai = s.active_tab; if let Some(t) = s.tabs.get_mut(ai) { if t.selected < t.filtered.len() as i32 - 1 { t.selected += 1; } } }); InvalidateRect(hwnd, null_mut(), FALSE); }
                    VK_RETURN => {
                        let alt = (GetKeyState(VK_MENU as i32) as u16 & 0x8000) != 0;
                        let picked = STATE.with(|s| { let s = s.borrow(); let t = s.tabs.get(s.active_tab)?; let ei = *t.filtered.get(t.selected.max(0) as usize)?; t.entries.get(ei).cloned() });
                        if let Some(e) = picked {
                            if alt {
                                let _ = SHObjectProperties(hwnd, SHOP_FILEPATH as u32, wide(&e.path.to_string_lossy()).as_ptr(), null_mut());
                            } else {
                                open_entry(&e);
                                InvalidateRect(hwnd, null_mut(), FALSE);
                            }
                        }
                    }
                    VK_BACK => {
                        let parent = STATE.with(|s| match s.borrow().tabs.get(s.borrow().active_tab).map(|t| &t.loc) {
                            Some(Location::Dir(p)) => Some(p.parent().map(|pp| Location::Dir(pp.to_path_buf())).unwrap_or(Location::Home)),
                            _ => None,
                        });
                        if let Some(l) = parent { navigate_active(l, true); InvalidateRect(hwnd, null_mut(), FALSE); }
                    }
                    VK_DELETE => cmd_action(hwnd, HIT_CMD_DELETE),
                    VK_F2 => cmd_action(hwnd, HIT_CMD_RENAME),
                    _ => {}
                }
            }
            0
        }
        WM_CHAR => {
            if (GetKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0 { return 0; }
            let ch = wparam as u32;
            let mode = STATE.with(|s| s.borrow().focus);
            match mode {
                FocusMode::Path => {
                    if ch == 13 { let raw = STATE.with(|s| s.borrow().input_buf.trim().to_string()); let l = if raw.is_empty() || raw.eq_ignore_ascii_case("home") { Location::Home } else { Location::Dir(PathBuf::from(raw)) }; navigate_active(l, true); }
                    else if ch == 8 { STATE.with(|s| { s.borrow_mut().input_buf.pop(); }); }
                    else if ch >= 32 && ch < 127 { if let Some(c) = char::from_u32(ch) { STATE.with(|s| s.borrow_mut().input_buf.push(c)); } }
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                FocusMode::Rename => {
                    if ch == 13 {
                        let info = STATE.with(|s| { let s = s.borrow(); let t = s.tabs.get(s.active_tab)?; let Location::Dir(ref dir) = t.loc else { return None; }; let ei = *t.filtered.get(t.selected.max(0) as usize)?; let e = t.entries.get(ei)?; Some((dir.clone(), e.path.clone(), s.input_buf.trim().to_string())) });
                        if let Some((dir, old_p, new_n)) = info { if !new_n.is_empty() { let _ = std::fs::rename(&old_p, dir.join(&new_n)); navigate_active(Location::Dir(dir), false); } }
                        STATE.with(|s| s.borrow_mut().focus = FocusMode::List);
                    } else if ch == 8 { STATE.with(|s| { s.borrow_mut().input_buf.pop(); }); }
                    else if ch >= 32 && ch < 127 { if let Some(c) = char::from_u32(ch) { STATE.with(|s| s.borrow_mut().input_buf.push(c)); } }
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                FocusMode::Search => {
                    if ch == 8 { STATE.with(|s| { let mut s = s.borrow_mut(); let ai = s.active_tab; if let Some(t) = s.tabs.get_mut(ai) { t.search.pop(); apply_filter(t); } }); }
                    else if ch >= 32 && ch < 127 { if let Some(c) = char::from_u32(ch) { STATE.with(|s| { let mut s = s.borrow_mut(); let ai = s.active_tab; if let Some(t) = s.tabs.get_mut(ai) { t.search.push(c); apply_filter(t); } }); } }
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                FocusMode::List => {}
            }
            0
        }
        WM_DESTROY => {
            STATE.with(|s| {
                for (_, entry) in s.borrow_mut().icons.drain() {
                    if !entry.hicon.is_null() { let _ = DestroyIcon(entry.hicon); }
                }
            });
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn main() {
    unsafe {
        let hinst = GetModuleHandleW(null_mut());
        let cls = wide("WinRustExplorer");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0, cbWndExtra: 0, hInstance: hinst,
            hIcon: null_mut(), hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(), lpszMenuName: null_mut(),
            lpszClassName: cls.as_ptr(), hIconSm: null_mut(),
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            0, cls.as_ptr(), wide("Ferrum Files").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT, CW_USEDEFAULT, 980, 660,
            null_mut(), null_mut(), hinst, null_mut(),
        );
        if hwnd.is_null() { return; }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
