#![windows_subsystem = "windows"]
#![allow(non_snake_case)]

//! winrust-explorer: ultra-fast native Win32 File Explorer in Rust.
//! Theme-aware double-buffered Windows 11 UI with multi-tabs, clickable
//! breadcrumb path bar, Modified date column, Recycle Bin delete,
//! Ctrl+C/X/V copy/cut/paste, Quick Access sidebar, instant search filter,
//! F2 inline rename, and right-click context menu.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::time::{SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY_CURRENT_USER, KEY_READ,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK, VK_CONTROL, VK_DELETE,
    VK_DOWN, VK_ESCAPE, VK_F2, VK_RETURN, VK_SHIFT, VK_UP,
};
use windows_sys::Win32::UI::Shell::{
    SHFileOperationW, ShellExecuteW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_SILENT, FO_DELETE,
    SHFILEOPSTRUCTW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_MOUSELEAVE: u32 = 0x02A3;
const TAB_BAR_H: i32 = 34;
const TOOL_BAR_H: i32 = 44;
const SIDEBAR_W: i32 = 164;
const COL_HDR_H: i32 = 24;
const ROW_H: i32 = 29;
const STATUS_H: i32 = 26;

const HIT_NONE: i32 = -1;
const HIT_BACK: i32 = -2;
const HIT_UP: i32 = -3;
const HIT_REFRESH: i32 = -4;
const HIT_NEWDIR: i32 = -5;
const HIT_PATH: i32 = -6;
const HIT_SEARCH: i32 = -7;
const HIT_NEW_TAB: i32 = -8;
const HIT_TAB_BASE: i32 = -100;
const HIT_TAB_CLOSE_BASE: i32 = -200;
const HIT_SIDE_BASE: i32 = -300;
const HIT_CRUMB_BASE: i32 = -400;

const CMD_OPEN: usize = 1;
const CMD_NEW_TAB: usize = 2;
const CMD_TERMINAL: usize = 3;
const CMD_COPY_ITEM: usize = 4;
const CMD_CUT_ITEM: usize = 5;
const CMD_PASTE_ITEM: usize = 6;
const CMD_COPY_PATH: usize = 7;
const CMD_RENAME: usize = 8;
const CMD_DELETE: usize = 9;

#[derive(Clone, Copy)]
struct Palette {
    bg: u32,
    card: u32,
    chrome: u32,
    row_alt: u32,
    row_hov: u32,
    row_sel: u32,
    border: u32,
    text: u32,
    dim: u32,
    accent: u32,
    folder: u32,
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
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
    let ok = RegQueryValueExW(hkey, wide("AppsUseLightTheme").as_ptr(), null_mut(), &mut ty, &mut data as *mut u32 as *mut u8, &mut size);
    RegCloseKey(hkey);
    if ok == 0 { data == 0 } else { true }
}

fn palette_for(dark: bool) -> Palette {
    if dark {
        Palette {
            bg: rgb(24, 24, 24), card: rgb(32, 32, 32), chrome: rgb(28, 28, 28),
            row_alt: rgb(29, 29, 29), row_hov: rgb(44, 44, 44), row_sel: rgb(52, 62, 76),
            border: rgb(54, 54, 54), text: rgb(244, 244, 244), dim: rgb(156, 156, 156),
            accent: rgb(60, 154, 255), folder: rgb(245, 198, 86),
        }
    } else {
        Palette {
            bg: rgb(243, 243, 243), card: rgb(252, 252, 252), chrome: rgb(236, 238, 241),
            row_alt: rgb(248, 248, 249), row_hov: rgb(234, 238, 244), row_sel: rgb(216, 232, 250),
            border: rgb(216, 220, 226), text: rgb(28, 28, 28), dim: rgb(100, 104, 112),
            accent: rgb(0, 103, 192), folder: rgb(214, 158, 30),
        }
    }
}

#[derive(Clone)]
struct Entry {
    is_dir: bool,
    name: String,
    path: PathBuf,
    size: u64,
    mtime: String,
}

#[derive(Clone)]
struct TabState {
    path: PathBuf,
    history: Vec<PathBuf>,
    entries: Vec<Entry>,
    filtered: Vec<usize>,
    search: String,
    selected: i32,
    scroll: i32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FocusMode { List, Path, Search, Rename }

#[derive(Clone)]
struct ClipItem {
    path: PathBuf,
    cut: bool,
}

struct ExState {
    pal: Palette,
    tabs: Vec<TabState>,
    active_tab: usize,
    sidebar: Vec<(String, PathBuf)>,
    focus: FocusMode,
    input_buf: String,
    hover: i32,
    clip: Option<ClipItem>,
    status_note: String,
}

thread_local! {
    static STATE: RefCell<ExState> = RefCell::new(ExState {
        pal: palette_for(true),
        tabs: Vec::new(),
        active_tab: 0,
        sidebar: Vec::new(),
        focus: FocusMode::List,
        input_buf: String::new(),
        hover: HIT_NONE,
        clip: None,
        status_note: String::new(),
    });
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn fmt_size(bytes: u64) -> String {
    if bytes < 1024 { format!("{} B", bytes) }
    else if bytes < 1024 * 1024 { format!("{:.1} KB", bytes as f64 / 1024.0) }
    else if bytes < 1024 * 1024 * 1024 { format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0)) }
    else { format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0)) }
}

fn fmt_mtime(st: SystemTime) -> String {
    let Ok(dur) = st.duration_since(UNIX_EPOCH) else { return String::new(); };
    let secs = dur.as_secs() as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    // Civil date from days since 1970-01-01 (Howard Hinnant algorithm)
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
    format!("{:04}-{:02}-{:02} {:02}:{:02}", year, m, d, hh, mm)
}

fn user_sub(sub: &str) -> PathBuf {
    std::env::var("USERPROFILE").map(|p| PathBuf::from(p).join(sub)).unwrap_or_else(|_| PathBuf::from("C:\\"))
}

fn build_sidebar() -> Vec<(String, PathBuf)> {
    let mut out = vec![
        ("Desktop".to_string(), user_sub("Desktop")),
        ("Documents".to_string(), user_sub("Documents")),
        ("Downloads".to_string(), user_sub("Downloads")),
        ("Pictures".to_string(), user_sub("Pictures")),
    ];
    for c in b'C'..=b'Z' {
        let p = PathBuf::from(format!("{}:\\", c as char));
        if p.exists() { out.push((format!("Local Disk ({}:)", c as char), p)); }
    }
    out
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

fn read_entries(dir: &PathBuf) -> Vec<Entry> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new(); };
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for ent in rd.flatten() {
        let path = ent.path();
        let name = ent.file_name().to_string_lossy().to_string();
        if let Ok(md) = ent.metadata() {
            let mtime = md.modified().map(fmt_mtime).unwrap_or_default();
            if md.is_dir() { dirs.push(Entry { is_dir: true, name, path, size: 0, mtime }); }
            else { files.push(Entry { is_dir: false, name, path, size: md.len(), mtime }); }
        }
    }
    dirs.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    files.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    dirs.extend(files);
    dirs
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

fn tab_title(p: &PathBuf) -> String {
    p.file_name().map(|n| n.to_string_lossy().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| p.to_string_lossy().to_string())
}

fn navigate_active(dir: PathBuf, push_hist: bool) {
    if !dir.is_dir() { return; }
    let entries = read_entries(&dir);
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let idx = s.active_tab;
        if let Some(tab) = s.tabs.get_mut(idx) {
            if push_hist && tab.path != dir {
                let old = tab.path.clone();
                tab.history.push(old);
            }
            tab.path = dir;
            tab.entries = entries;
            tab.selected = 0;
            apply_filter(tab);
        }
        s.focus = FocusMode::List;
    });
}

fn open_new_tab(dir: PathBuf) {
    let entries = read_entries(&dir);
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let mut tab = TabState { path: dir, history: Vec::new(), entries, filtered: Vec::new(), search: String::new(), selected: 0, scroll: 0 };
        apply_filter(&mut tab);
        s.tabs.push(tab);
        s.active_tab = s.tabs.len() - 1;
        s.focus = FocusMode::List;
    });
}

unsafe fn recycle_delete(hwnd: HWND, path: &Path) -> bool {
    let mut from: Vec<u16> = path.to_string_lossy().encode_utf16().collect();
    from.push(0);
    from.push(0); // double-null terminated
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
        let ty = entry.file_type()?;
        if ty.is_dir() { copy_dir_all(&entry.path(), &dst.join(entry.file_name()))?; }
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
    let Some(dst_dir) = STATE.with(|s| s.borrow().tabs.get(s.borrow().active_tab).map(|t| t.path.clone())) else { return; };
    let Some(fname) = clip.path.file_name().map(|n| n.to_string_lossy().to_string()) else { return; };
    let dst = unique_dest(&dst_dir, &fname);
    let ok = if clip.cut {
        std::fs::rename(&clip.path, &dst).is_ok()
    } else if clip.path.is_dir() {
        copy_dir_all(&clip.path, &dst).is_ok()
    } else {
        std::fs::copy(&clip.path, &dst).is_ok()
    };
    if ok {
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            s.status_note = if clip.cut { format!("Moved {}", fname) } else { format!("Copied {}", fname) };
            if clip.cut { s.clip = None; }
        });
        navigate_active(dst_dir, false);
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
    if e.is_dir { navigate_active(e.path.clone(), true); }
    else { let _ = ShellExecuteW(null_mut(), wide("open").as_ptr(), wide(&e.path.to_string_lossy()).as_ptr(), null_mut(), null_mut(), SW_SHOWNORMAL); }
}

fn pt_in(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn tool_rects(w: i32) -> (RECT, RECT, RECT, RECT, RECT, RECT) {
    let t = TAB_BAR_H + 7;
    let b = TAB_BAR_H + TOOL_BAR_H - 7;
    let search_w = 190.min((w / 4).max(120));
    let r_search = RECT { left: w - search_w - 10, top: t, right: w - 10, bottom: b };
    (
        RECT { left: 10, top: t, right: 40, bottom: b },
        RECT { left: 46, top: t, right: 76, bottom: b },
        RECT { left: 82, top: t, right: 112, bottom: b },
        RECT { left: 118, top: t, right: 196, bottom: b },
        RECT { left: 204, top: t, right: (r_search.left - 8).max(260), bottom: b },
        r_search,
    )
}

fn crumb_rects(path_r: &RECT, path: &Path) -> Vec<(RECT, String, PathBuf)> {
    let mut out = Vec::new();
    let mut x = path_r.left + 8;
    for (label, nav) in breadcrumbs(path) {
        let cw = (label.len() as i32 * 7 + 16).clamp(32, 140);
        if x + cw > path_r.right - 8 { break; }
        out.push((RECT { left: x, top: path_r.top + 3, right: x + cw, bottom: path_r.bottom - 3 }, label, nav));
        x += cw + 12;
    }
    out
}

fn tab_rects(w: i32, count: usize) -> (Vec<(RECT, RECT)>, RECT) {
    let max_avail = (w - 52).max(120);
    let tw = (max_avail / count.max(1) as i32).clamp(96, 190);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let l = 10 + i as i32 * (tw + 4);
        let r = l + tw;
        out.push((RECT { left: l, top: 5, right: r, bottom: TAB_BAR_H }, RECT { left: r - 24, top: 10, right: r - 6, bottom: TAB_BAR_H - 6 }));
    }
    let pl = 10 + count as i32 * (tw + 4) + 2;
    (out, RECT { left: pl, top: 7, right: pl + 28, bottom: TAB_BAR_H - 4 })
}

fn side_rect(i: usize) -> RECT {
    let top = TAB_BAR_H + TOOL_BAR_H + 10 + i as i32 * 32;
    RECT { left: 10, top, right: SIDEBAR_W - 10, bottom: top + 28 }
}

fn hit_test(w: i32, h: i32, x: i32, y: i32) -> i32 {
    let (tab_count, side_count, scroll, flen, focus, cur_path) = STATE.with(|s| {
        let s = s.borrow();
        let (sc, fl, cp) = s.tabs.get(s.active_tab).map(|t| (t.scroll, t.filtered.len() as i32, t.path.clone())).unwrap_or((0, 0, PathBuf::from("C:\\")));
        (s.tabs.len(), s.sidebar.len(), sc, fl, s.focus, cp)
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
    if y < TAB_BAR_H + TOOL_BAR_H {
        let (rb, ru, rr, rn, rp, rs) = tool_rects(w);
        if pt_in(&rb, x, y) { return HIT_BACK; }
        if pt_in(&ru, x, y) { return HIT_UP; }
        if pt_in(&rr, x, y) { return HIT_REFRESH; }
        if pt_in(&rn, x, y) { return HIT_NEWDIR; }
        if pt_in(&rs, x, y) { return HIT_SEARCH; }
        if pt_in(&rp, x, y) {
            if focus != FocusMode::Path {
                for (i, (cr, _, _)) in crumb_rects(&rp, &cur_path).iter().enumerate() {
                    if pt_in(cr, x, y) { return HIT_CRUMB_BASE - i as i32; }
                }
            }
            return HIT_PATH;
        }
        return HIT_NONE;
    }
    if x < SIDEBAR_W {
        for i in 0..side_count {
            if pt_in(&side_rect(i), x, y) { return HIT_SIDE_BASE - i as i32; }
        }
        return HIT_NONE;
    }
    let list_top = TAB_BAR_H + TOOL_BAR_H + COL_HDR_H + 8;
    let list_bot = h - STATUS_H - 6;
    if y >= list_top && y < list_bot && x >= SIDEBAR_W + 6 && x < w - 10 {
        let idx = (y - list_top) / ROW_H + scroll;
        if idx >= 0 && idx < flen { return idx; }
    }
    HIT_NONE
}

unsafe fn round_rect_fill(dc: HDC, r: &RECT, rad: i32, fill: u32, border: Option<u32>) {
    let br = CreateSolidBrush(fill);
    let pen = match border { Some(bc) => CreatePen(PS_SOLID, 1, bc), None => GetStockObject(NULL_PEN) as HPEN };
    let ob = SelectObject(dc, br as HGDIOBJ);
    let op = SelectObject(dc, pen as HGDIOBJ);
    RoundRect(dc, r.left, r.top, r.right, r.bottom, rad * 2, rad * 2);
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

    let mem = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, w, h);
    let old_bmp = SelectObject(mem, bmp as HGDIOBJ);

    let f_ui = make_font(13, 400, "Segoe UI");
    let f_semi = make_font(13, 600, "Segoe UI");
    let f_small = make_font(12, 400, "Segoe UI");
    let f_mono = make_font(12, 400, "Consolas");

    STATE.with(|s| {
        let s = s.borrow();
        let pal = s.pal;
        let bg = CreateSolidBrush(pal.bg);
        FillRect(mem, &rc, bg);
        DeleteObject(bg as HGDIOBJ);

        let cbr = CreateSolidBrush(pal.chrome);
        FillRect(mem, &RECT { left: 0, top: 0, right: w, bottom: TAB_BAR_H + TOOL_BAR_H }, cbr);
        DeleteObject(cbr as HGDIOBJ);

        let (trs, plus_r) = tab_rects(w, s.tabs.len());
        for (i, (tr, cr)) in trs.iter().enumerate() {
            let act = i == s.active_tab;
            let hov = s.hover == HIT_TAB_BASE - i as i32 || s.hover == HIT_TAB_CLOSE_BASE - i as i32;
            round_rect_fill(mem, tr, 6, if act { pal.card } else if hov { pal.row_hov } else { pal.chrome }, if act { Some(pal.border) } else { None });
            draw_text(mem, &tab_title(&s.tabs[i].path), &RECT { left: tr.left + 10, top: tr.top, right: tr.right - 26, bottom: tr.bottom }, if act { f_semi } else { f_ui }, if act { pal.text } else { pal.dim }, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
            if s.tabs.len() > 1 {
                let chov = s.hover == HIT_TAB_CLOSE_BASE - i as i32;
                if chov { round_rect_fill(mem, cr, 4, pal.row_sel, None); }
                draw_text(mem, "×", cr, f_ui, if chov { pal.text } else { pal.dim }, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            }
        }
        round_rect_fill(mem, &plus_r, 5, if s.hover == HIT_NEW_TAB { pal.row_hov } else { pal.chrome }, None);
        draw_text(mem, "+", &plus_r, f_semi, pal.text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

        let (rb, ru, rr, rn, rp, rs) = tool_rects(w);
        for (r, lbl, hid) in [(&rb, "←", HIT_BACK), (&ru, "↑", HIT_UP), (&rr, "↻", HIT_REFRESH), (&rn, "+ Folder", HIT_NEWDIR)] {
            round_rect_fill(mem, r, 6, if s.hover == hid { pal.row_hov } else { pal.card }, Some(pal.border));
            draw_text(mem, lbl, r, if hid == HIT_NEWDIR { f_small } else { f_semi }, pal.text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
        }

        // Address bar: editable OR clickable breadcrumbs
        round_rect_fill(mem, &rp, 6, pal.card, Some(if s.focus == FocusMode::Path { pal.accent } else { pal.border }));
        if s.focus == FocusMode::Path {
            let txt = format!("{}|", s.input_buf);
            draw_text(mem, &txt, &RECT { left: rp.left + 10, top: rp.top, right: rp.right - 10, bottom: rp.bottom }, f_ui, pal.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
        } else if let Some(tab) = s.tabs.get(s.active_tab) {
            let crumbs = crumb_rects(&rp, &tab.path);
            let n = crumbs.len();
            for (i, (cr, label, _)) in crumbs.iter().enumerate() {
                if s.hover == HIT_CRUMB_BASE - i as i32 {
                    round_rect_fill(mem, cr, 4, pal.row_hov, None);
                }
                draw_text(mem, label, cr, if i + 1 == n { f_semi } else { f_ui }, if i + 1 == n { pal.text } else { pal.dim }, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_END_ELLIPSIS);
                if i + 1 < n {
                    draw_text(mem, "›", &RECT { left: cr.right, top: rp.top, right: cr.right + 12, bottom: rp.bottom }, f_ui, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                }
            }
        }

        // Search box
        let search_val = s.tabs.get(s.active_tab).map(|t| t.search.as_str()).unwrap_or("");
        let s_owned;
        let s_txt = if s.focus == FocusMode::Search { s_owned = format!("{}|", search_val); &s_owned } else if search_val.is_empty() { "Search folder…" } else { search_val };
        round_rect_fill(mem, &rs, 6, pal.card, Some(if s.focus == FocusMode::Search { pal.accent } else { pal.border }));
        draw_text(mem, s_txt, &RECT { left: rs.left + 10, top: rs.top, right: rs.right - 10, bottom: rs.bottom }, f_ui, if search_val.is_empty() && s.focus != FocusMode::Search { pal.dim } else { pal.text }, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);

        let div_p = CreatePen(PS_SOLID, 1, pal.border);
        let op = SelectObject(mem, div_p as HGDIOBJ);
        MoveToEx(mem, 0, TAB_BAR_H + TOOL_BAR_H, null_mut());
        LineTo(mem, w, TAB_BAR_H + TOOL_BAR_H);
        MoveToEx(mem, SIDEBAR_W, TAB_BAR_H + TOOL_BAR_H, null_mut());
        LineTo(mem, SIDEBAR_W, h - STATUS_H);
        SelectObject(mem, op);
        DeleteObject(div_p as HGDIOBJ);

        let cur_pb = s.tabs.get(s.active_tab).map(|t| &t.path);
        for (i, (label, path)) in s.sidebar.iter().enumerate() {
            let sr = side_rect(i);
            let act = cur_pb == Some(path);
            let hov = s.hover == HIT_SIDE_BASE - i as i32;
            if act {
                round_rect_fill(mem, &sr, 6, pal.row_sel, None);
                round_rect_fill(mem, &RECT { left: sr.left + 2, top: sr.top + 6, right: sr.left + 5, bottom: sr.bottom - 6 }, 2, pal.accent, None);
            } else if hov { round_rect_fill(mem, &sr, 6, pal.row_hov, None); }
            draw_text(mem, label, &RECT { left: sr.left + 12, top: sr.top, right: sr.right - 8, bottom: sr.bottom }, if act { f_semi } else { f_ui }, pal.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
        }

        let date_x = w - 246;
        let size_x = w - 108;
        let hdr_y = TAB_BAR_H + TOOL_BAR_H + 4;
        draw_text(mem, "Name", &RECT { left: SIDEBAR_W + 44, top: hdr_y, right: date_x, bottom: hdr_y + COL_HDR_H }, f_small, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
        draw_text(mem, "Date modified", &RECT { left: date_x, top: hdr_y, right: size_x, bottom: hdr_y + COL_HDR_H }, f_small, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
        draw_text(mem, "Size", &RECT { left: size_x, top: hdr_y, right: w - 20, bottom: hdr_y + COL_HDR_H }, f_small, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);

        let list_top = TAB_BAR_H + TOOL_BAR_H + COL_HDR_H + 8;
        let list_bot = h - STATUS_H - 6;
        let panel = RECT { left: SIDEBAR_W + 8, top: list_top - 2, right: w - 10, bottom: list_bot + 2 };
        round_rect_fill(mem, &panel, 8, pal.card, Some(pal.border));

        if let Some(tab) = s.tabs.get(s.active_tab) {
            let vis = ((list_bot - list_top) / ROW_H).max(1) as usize;
            for (slot, (fidx, &eidx)) in tab.filtered.iter().enumerate().skip(tab.scroll.max(0) as usize).take(vis).enumerate() {
                let e = &tab.entries[eidx];
                let top = list_top + slot as i32 * ROW_H + 1;
                let bot = top + ROW_H - 2;
                let rr = RECT { left: SIDEBAR_W + 12, top, right: w - 14, bottom: bot };
                let sel = tab.selected == fidx as i32;
                let hov = s.hover == fidx as i32;
                if sel { round_rect_fill(mem, &rr, 5, pal.row_sel, None); }
                else if hov { round_rect_fill(mem, &rr, 5, pal.row_hov, None); }
                else if slot % 2 == 1 { round_rect_fill(mem, &rr, 4, pal.row_alt, None); }

                let badge = RECT { left: rr.left + 8, top: top + 7, right: rr.left + 24, bottom: bot - 7 };
                round_rect_fill(mem, &badge, 3, if e.is_dir { pal.folder } else { pal.accent }, None);
                let d_owned;
                let display = if sel && s.focus == FocusMode::Rename { d_owned = format!("{}|", s.input_buf); &d_owned } else { &e.name };
                draw_text(mem, display, &RECT { left: badge.right + 10, top, right: date_x - 10, bottom: bot }, if sel { f_semi } else { f_ui }, pal.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
                draw_text(mem, &e.mtime, &RECT { left: date_x, top, right: size_x - 8, bottom: bot }, f_mono, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                draw_text(mem, &if e.is_dir { "Folder".to_string() } else { fmt_size(e.size) }, &RECT { left: size_x, top, right: rr.right - 10, bottom: bot }, f_mono, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
            }
            if tab.filtered.is_empty() {
                draw_text(mem, "This folder is empty.", &panel, f_ui, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            }
            let note = if !s.status_note.is_empty() { format!("   •   {}", s.status_note) } else { String::new() };
            let status_txt = format!("{} items   •   {}{}", tab.filtered.len(), tab.path.to_string_lossy(), note);
            draw_text(mem, &status_txt, &RECT { left: 12, top: h - STATUS_H, right: w - 12, bottom: h }, f_small, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
        }
    });

    BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
    for f in [f_ui, f_semi, f_small, f_mono] { DeleteObject(f as HGDIOBJ); }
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
    let Some(entry) = picked else { return };
    let has_clip = STATE.with(|s| s.borrow().clip.is_some());

    let menu = CreatePopupMenu();
    if menu.is_null() { return; }
    AppendMenuW(menu, MF_STRING, CMD_OPEN, wide("Open").as_ptr());
    if entry.is_dir { AppendMenuW(menu, MF_STRING, CMD_NEW_TAB, wide("Open in new tab").as_ptr()); }
    AppendMenuW(menu, MF_STRING, CMD_TERMINAL, wide("Open terminal here").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(menu, MF_STRING, CMD_COPY_ITEM, wide("Copy  (Ctrl+C)").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_CUT_ITEM, wide("Cut  (Ctrl+X)").as_ptr());
    if has_clip { AppendMenuW(menu, MF_STRING, CMD_PASTE_ITEM, wide("Paste  (Ctrl+V)").as_ptr()); }
    AppendMenuW(menu, MF_STRING, CMD_COPY_PATH, wide("Copy path").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_RENAME, wide("Rename  (F2)").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(menu, MF_STRING, CMD_DELETE, wide("Move to Recycle Bin  (Del)").as_ptr());

    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, null_mut()) as usize;
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);

    match cmd {
        CMD_OPEN => { open_entry(&entry); InvalidateRect(hwnd, null_mut(), FALSE); }
        CMD_NEW_TAB => { open_new_tab(entry.path); InvalidateRect(hwnd, null_mut(), FALSE); }
        CMD_TERMINAL => {
            let dir = if entry.is_dir { entry.path } else { entry.path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("C:\\")) };
            let _ = ShellExecuteW(null_mut(), wide("open").as_ptr(), wide("cmd.exe").as_ptr(), null_mut(), wide(&dir.to_string_lossy()).as_ptr(), SW_SHOWNORMAL);
        }
        CMD_COPY_ITEM => STATE.with(|s| { let mut s = s.borrow_mut(); s.status_note = format!("Ready to copy {}", entry.name); s.clip = Some(ClipItem { path: entry.path, cut: false }); }),
        CMD_CUT_ITEM => STATE.with(|s| { let mut s = s.borrow_mut(); s.status_note = format!("Ready to move {}", entry.name); s.clip = Some(ClipItem { path: entry.path, cut: true }); }),
        CMD_PASTE_ITEM => paste_clip(hwnd),
        CMD_COPY_PATH => copy_text_to_clipboard(&entry.path.to_string_lossy()),
        CMD_RENAME => { STATE.with(|s| { let mut s = s.borrow_mut(); s.focus = FocusMode::Rename; s.input_buf = entry.name; }); InvalidateRect(hwnd, null_mut(), FALSE); }
        CMD_DELETE => {
            if recycle_delete(hwnd, &entry.path) {
                STATE.with(|s| s.borrow_mut().status_note = format!("Recycled {}", entry.name));
                if let Some(cur) = STATE.with(|s| s.borrow().tabs.get(s.borrow().active_tab).map(|t| t.path.clone())) {
                    navigate_active(cur, false);
                }
            }
            InvalidateRect(hwnd, null_mut(), FALSE);
        }
        _ => {}
    }
}

unsafe fn create_new_folder(hwnd: HWND) {
    let cur = STATE.with(|s| s.borrow().tabs.get(s.borrow().active_tab).map(|t| t.path.clone()));
    if let Some(dir) = cur {
        let mut name = "New folder".to_string();
        let mut i = 2;
        while dir.join(&name).exists() { name = format!("New folder ({})", i); i += 1; }
        let _ = std::fs::create_dir(dir.join(&name));
        navigate_active(dir, false);
        InvalidateRect(hwnd, null_mut(), FALSE);
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            apply_theme(hwnd);
            STATE.with(|s| s.borrow_mut().sidebar = build_sidebar());
            let start = std::env::args().nth(1).map(PathBuf::from).or_else(|| std::env::var("USERPROFILE").ok().map(PathBuf::from)).unwrap_or_else(|| PathBuf::from("C:\\"));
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
                HIT_NEW_TAB => {
                    let cur = STATE.with(|s| s.borrow().tabs.get(s.borrow().active_tab).map(|t| t.path.clone())).unwrap_or_else(|| PathBuf::from("C:\\"));
                    open_new_tab(cur);
                }
                c if c <= HIT_CRUMB_BASE && c > HIT_CRUMB_BASE - 32 => {
                    let idx = (HIT_CRUMB_BASE - c) as usize;
                    let (_, _, _, _, rp, _) = tool_rects(rc.right);
                    let cur = STATE.with(|s| s.borrow().tabs.get(s.borrow().active_tab).map(|t| t.path.clone()));
                    if let Some(p) = cur {
                        if let Some((_, _, nav)) = crumb_rects(&rp, &p).into_iter().nth(idx) {
                            navigate_active(nav, true);
                        }
                    }
                }
                c if c <= HIT_TAB_CLOSE_BASE && c > HIT_TAB_CLOSE_BASE - 64 => {
                    let idx = (HIT_TAB_CLOSE_BASE - c) as usize;
                    STATE.with(|s| {
                        let mut s = s.borrow_mut();
                        if s.tabs.len() > 1 && idx < s.tabs.len() {
                            s.tabs.remove(idx);
                            if s.active_tab >= s.tabs.len() { s.active_tab = s.tabs.len() - 1; }
                        }
                    });
                }
                c if c <= HIT_TAB_BASE && c > HIT_TAB_BASE - 64 => {
                    let idx = (HIT_TAB_BASE - c) as usize;
                    STATE.with(|s| { let mut s = s.borrow_mut(); if idx < s.tabs.len() { s.active_tab = idx; s.focus = FocusMode::List; } });
                }
                c if c <= HIT_SIDE_BASE && c > HIT_SIDE_BASE - 64 => {
                    let idx = (HIT_SIDE_BASE - c) as usize;
                    if let Some(p) = STATE.with(|s| s.borrow().sidebar.get(idx).map(|(_, p)| p.clone())) {
                        navigate_active(p, true);
                    }
                }
                HIT_BACK => {
                    let prev = STATE.with(|s| { let mut s = s.borrow_mut(); let ai = s.active_tab; s.tabs.get_mut(ai).and_then(|t| t.history.pop()) });
                    if let Some(p) = prev { navigate_active(p, false); }
                }
                HIT_UP => {
                    let parent = STATE.with(|s| { let s = s.borrow(); s.tabs.get(s.active_tab).and_then(|t| t.path.parent().map(|p| p.to_path_buf())) });
                    if let Some(p) = parent { navigate_active(p, true); }
                }
                HIT_REFRESH => { if let Some(p) = STATE.with(|s| s.borrow().tabs.get(s.borrow().active_tab).map(|t| t.path.clone())) { navigate_active(p, false); } }
                HIT_NEWDIR => create_new_folder(hwnd),
                HIT_PATH => { STATE.with(|s| { let mut s = s.borrow_mut(); if let Some(t) = s.tabs.get(s.active_tab) { s.input_buf = t.path.to_string_lossy().to_string(); } s.focus = FocusMode::Path; }); }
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
                let picked = STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    let ai = s.active_tab;
                    let t = s.tabs.get_mut(ai)?;
                    t.selected = h;
                    let eidx = *t.filtered.get(h as usize)?;
                    t.entries.get(eidx).cloned()
                });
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

            if ctrl && vk == b'T' as u16 {
                let cur = STATE.with(|s| s.borrow().tabs.get(s.borrow().active_tab).map(|t| t.path.clone())).unwrap_or_else(|| PathBuf::from("C:\\"));
                open_new_tab(cur); InvalidateRect(hwnd, null_mut(), FALSE); return 0;
            }
            if ctrl && vk == b'W' as u16 {
                STATE.with(|s| { let mut s = s.borrow_mut(); if s.tabs.len() > 1 { let i = s.active_tab; s.tabs.remove(i); if s.active_tab >= s.tabs.len() { s.active_tab = s.tabs.len() - 1; } } });
                InvalidateRect(hwnd, null_mut(), FALSE); return 0;
            }
            if ctrl && vk == b'L' as u16 {
                STATE.with(|s| { let mut s = s.borrow_mut(); if let Some(t) = s.tabs.get(s.active_tab) { s.input_buf = t.path.to_string_lossy().to_string(); } s.focus = FocusMode::Path; });
                InvalidateRect(hwnd, null_mut(), FALSE); return 0;
            }
            if ctrl && shift && vk == b'N' as u16 { create_new_folder(hwnd); return 0; }
            if ctrl && (vk == b'C' as u16 || vk == b'X' as u16) {
                let picked = STATE.with(|s| { let s = s.borrow(); let t = s.tabs.get(s.active_tab)?; let eidx = *t.filtered.get(t.selected.max(0) as usize)?; t.entries.get(eidx).cloned() });
                if let Some(e) = picked {
                    let cut = vk == b'X' as u16;
                    STATE.with(|s| { let mut s = s.borrow_mut(); s.status_note = if cut { format!("Cut {}", e.name) } else { format!("Copied {}", e.name) }; s.clip = Some(ClipItem { path: e.path, cut }); });
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                return 0;
            }
            if ctrl && vk == b'V' as u16 { paste_clip(hwnd); return 0; }

            let mode = STATE.with(|s| s.borrow().focus);
            if vk == VK_ESCAPE {
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    if s.focus == FocusMode::Search { let ai = s.active_tab; if let Some(t) = s.tabs.get_mut(ai) { t.search.clear(); apply_filter(t); } }
                    s.focus = FocusMode::List;
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            if mode == FocusMode::List {
                match vk {
                    VK_UP => { STATE.with(|s| { let mut s = s.borrow_mut(); let ai = s.active_tab; if let Some(t) = s.tabs.get_mut(ai) { if t.selected > 0 { t.selected -= 1; } if t.selected < t.scroll { t.scroll = t.selected; } } }); InvalidateRect(hwnd, null_mut(), FALSE); }
                    VK_DOWN => { STATE.with(|s| { let mut s = s.borrow_mut(); let ai = s.active_tab; if let Some(t) = s.tabs.get_mut(ai) { if t.selected < t.filtered.len() as i32 - 1 { t.selected += 1; } } }); InvalidateRect(hwnd, null_mut(), FALSE); }
                    VK_RETURN => {
                        let picked = STATE.with(|s| { let s = s.borrow(); let t = s.tabs.get(s.active_tab)?; let eidx = *t.filtered.get(t.selected.max(0) as usize)?; t.entries.get(eidx).cloned() });
                        if let Some(e) = picked { open_entry(&e); InvalidateRect(hwnd, null_mut(), FALSE); }
                    }
                    VK_BACK => {
                        let parent = STATE.with(|s| { let s = s.borrow(); s.tabs.get(s.active_tab).and_then(|t| t.path.parent().map(|p| p.to_path_buf())) });
                        if let Some(p) = parent { navigate_active(p, true); InvalidateRect(hwnd, null_mut(), FALSE); }
                    }
                    VK_DELETE => {
                        let picked = STATE.with(|s| { let s = s.borrow(); let t = s.tabs.get(s.active_tab)?; let eidx = *t.filtered.get(t.selected.max(0) as usize)?; t.entries.get(eidx).cloned() });
                        if let Some(e) = picked {
                            if recycle_delete(hwnd, &e.path) {
                                STATE.with(|s| s.borrow_mut().status_note = format!("Recycled {}", e.name));
                                if let Some(cur) = STATE.with(|s| s.borrow().tabs.get(s.borrow().active_tab).map(|t| t.path.clone())) { navigate_active(cur, false); }
                            }
                            InvalidateRect(hwnd, null_mut(), FALSE);
                        }
                    }
                    VK_F2 => {
                        STATE.with(|s| {
                            let mut s = s.borrow_mut();
                            if let Some(n) = s.tabs.get(s.active_tab).and_then(|t| { let eidx = *t.filtered.get(t.selected.max(0) as usize)?; t.entries.get(eidx).map(|e| e.name.clone()) }) {
                                s.input_buf = n; s.focus = FocusMode::Rename;
                            }
                        });
                        InvalidateRect(hwnd, null_mut(), FALSE);
                    }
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
                    if ch == 13 { let p = STATE.with(|s| PathBuf::from(s.borrow().input_buf.trim())); navigate_active(p, true); }
                    else if ch == 8 { STATE.with(|s| { s.borrow_mut().input_buf.pop(); }); }
                    else if ch >= 32 && ch < 127 { if let Some(c) = char::from_u32(ch) { STATE.with(|s| s.borrow_mut().input_buf.push(c)); } }
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                FocusMode::Rename => {
                    if ch == 13 {
                        let info = STATE.with(|s| { let s = s.borrow(); let t = s.tabs.get(s.active_tab)?; let eidx = *t.filtered.get(t.selected.max(0) as usize)?; let e = t.entries.get(eidx)?; Some((t.path.clone(), e.path.clone(), s.input_buf.trim().to_string())) });
                        if let Some((dir, old_p, new_n)) = info { if !new_n.is_empty() { let _ = std::fs::rename(&old_p, dir.join(&new_n)); navigate_active(dir, false); } }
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
        WM_DESTROY => { PostQuitMessage(0); 0 }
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
            0, cls.as_ptr(), wide("WinRust Explorer").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT, CW_USEDEFAULT, 920, 580,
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
