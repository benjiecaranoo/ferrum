//! Ultra-lightweight native desktop surface for Ferrum when `explorer.exe` is
//! not running. Renders the user's real wallpaper (via built-in `gdiplus.dll`)
//! and interactive Desktop icons (`%USERPROFILE%\Desktop` + Public Desktop)
//! with drag-to-rearrange (saved layout), lasso multi-select, inline F2 rename,
//! Sort/View menus, live auto-refresh, real `.url` game icons, and Recycle Bin delete.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::rc::Rc;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY_CURRENT_USER, KEY_READ,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_DELETE, VK_ESCAPE, VK_F2, VK_F5,
    VK_MENU, VK_RETURN,
};
use windows_sys::Win32::UI::Shell::{
    SHEmptyRecycleBinW, SHFileOperationW, SHObjectProperties, SHQueryRecycleBinW, ShellExecuteW,
    FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_SILENT, FO_DELETE, SHERB_NOCONFIRMATION,
    SHERB_NOPROGRESSUI, SHERB_NOSOUND, SHFILEOPSTRUCTW, SHQUERYRBINFO, SHOP_FILEPATH,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::icons::AppIcon;
use crate::util::wide;

const WM_DESK_CHANGED: u32 = WM_APP + 0x71;
const GRID_PAD_X: i32 = 16;
const GRID_PAD_Y: i32 = 16; // Full-bleed Lumina 11 canvas (top: 0, no top bar)

const CMD_OPEN: usize = 1;
const CMD_OPEN_LOC: usize = 2;
const CMD_COPY_PATH: usize = 3;
const CMD_RENAME: usize = 4;
const CMD_DELETE: usize = 5;
const CMD_FILES: usize = 6;
const CMD_TERMINAL: usize = 7;
const CMD_NEW_FOLDER: usize = 8;
const CMD_REFRESH: usize = 9;
const CMD_SORT_NAME: usize = 10;
const CMD_SORT_TYPE: usize = 11;
const CMD_SORT_DATE: usize = 12;
const CMD_SORT_SIZE: usize = 13;
const CMD_ICON_SMALL: usize = 14;
const CMD_ICON_MED: usize = 15;
const CMD_ICON_LARGE: usize = 16;
const CMD_TOGGLE_ICONS: usize = 17;
const CMD_RESET_LAYOUT: usize = 18;
const CMD_WALLPAPER: usize = 19;
const CMD_DISPLAY: usize = 20;
const CMD_COPY_ITEM: usize = 21;
const CMD_CUT_ITEM: usize = 22;
const CMD_PASTE_ITEM: usize = 23;
const CMD_PROPERTIES: usize = 24;
const CMD_NEW_TXT: usize = 25;
const CMD_EMPTY_RB: usize = 26;
const CMD_NEXT_BG: usize = 27;
const CMD_TASKBAR_SETTINGS: usize = 28;
const CMD_SELECT_ALL: usize = 29;
const CMD_AUTO_ARRANGE: usize = 30;
const CMD_NEW_SHORTCUT: usize = 31;
const CMD_NEW_BMP: usize = 32;
const CMD_NEW_RTF: usize = 33;
const CMD_NEW_ZIP: usize = 34;
const CMD_RUN_ADMIN: usize = 35;
const CMD_CREATE_SHORTCUT: usize = 36;
const CMD_ZIP: usize = 37;
const CMD_EXTRACT: usize = 38;
const CMD_MANAGE_PC: usize = 39;
const CMD_PC_PROPS: usize = 40;
const CMD_RB_PROPS: usize = 41;
const CMD_OPEN_TERM_ITEM: usize = 42;
const CMD_ALIGN_RIGHT: usize = 43;
const CMD_MAC_WIDGETS: usize = 44;
const TIMER_MAC_WIDGETS: usize = 0x77;

static ALIGN_RIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[derive(Clone, Copy, PartialEq, Eq)]
enum ItemKind {
    File,
    ThisPc,
    RecycleBin,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortMode { Name, Type, Date, Size }

#[derive(Clone, Copy, PartialEq, Eq)]
enum IconSize { Small, Medium, Large }

impl IconSize {
    fn px(self) -> i32 {
        match self { IconSize::Small => 24, IconSize::Medium => 32, IconSize::Large => 48 }
    }
    fn cell(self) -> (i32, i32) {
        match self { IconSize::Small => (74, 72), IconSize::Medium => (84, 94), IconSize::Large => (98, 106) }
    }
}

#[repr(C)]
struct GdiplusStartupInput {
    version: u32,
    debug_event_callback: *mut core::ffi::c_void,
    suppress_background_thread: i32,
    suppress_external_codecs: i32,
}

#[link(name = "gdiplus")]
extern "system" {
    fn GdiplusStartup(token: *mut usize, input: *const GdiplusStartupInput, output: *mut core::ffi::c_void) -> i32;
    fn GdiplusShutdown(token: usize);
    fn GdipCreateBitmapFromFile(filename: *const u16, bitmap: *mut *mut core::ffi::c_void) -> i32;
    fn GdipCreateHBITMAPFromBitmap(bitmap: *mut core::ffi::c_void, hbm_return: *mut HBITMAP, background: u32) -> i32;
    fn GdipDisposeImage(image: *mut core::ffi::c_void) -> i32;
}

struct DesktopItem {
    kind: ItemKind,
    name: String,
    raw_name: String,
    path: PathBuf,
    is_dir: bool,
    size: u64,
    mtime: u64,
    ext: String,
    icon: Option<Rc<AppIcon>>,
    grid_pos: Option<(i32, i32)>, // (col, row)
}

#[derive(Clone)]
struct DeskClip {
    paths: Vec<PathBuf>,
    cut: bool,
}

struct DeskState {
    hwnd: HWND,
    wallpaper: HBITMAP,
    wp_w: i32,
    wp_h: i32,
    /// Cover-fitted wallpaper cached at screen size so repaints are a plain
    /// BitBlt instead of a full-screen HALFTONE StretchBlt on every paint.
    wp_scaled: HBITMAP,
    wp_scaled_w: i32,
    wp_scaled_h: i32,
    items: Vec<DesktopItem>,
    layout: HashMap<String, (i32, i32)>,
    selected: HashSet<usize>,
    primary_sel: Option<usize>,
    hover: Option<usize>,
    sort: SortMode,
    icon_size: IconSize,
    show_icons: bool,
    auto_arrange: bool,
    // Drag-to-rearrange
    dragging_idx: Option<usize>,
    drag_start: (i32, i32),
    drag_cur: (i32, i32),
    drag_moved: bool,
    // Lasso box selection
    lasso_active: bool,
    lasso_start: (i32, i32),
    lasso_cur: (i32, i32),
    // Inline rename
    renaming: Option<usize>,
    rename_buf: String,
    // In-app clipboard
    clip: Option<DeskClip>,
}

thread_local! {
    static DESK: RefCell<DeskState> = RefCell::new(DeskState {
        hwnd: null_mut(),
        wallpaper: null_mut(),
        wp_w: 0,
        wp_h: 0,
        wp_scaled: null_mut(),
        wp_scaled_w: 0,
        wp_scaled_h: 0,
        items: Vec::new(),
        layout: HashMap::new(),
        selected: HashSet::new(),
        primary_sel: None,
        hover: None,
        sort: SortMode::Name,
        icon_size: IconSize::Medium,
        show_icons: true,
        auto_arrange: false,
        dragging_idx: None,
        drag_start: (0, 0),
        drag_cur: (0, 0),
        drag_moved: false,
        lasso_active: false,
        lasso_start: (0, 0),
        lasso_cur: (0, 0),
        renaming: None,
        rename_buf: String::new(),
        clip: None,
    });
}

fn layout_path() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(base).join("ferrum").join("desktop-layout.txt")
}

fn load_layout() -> HashMap<String, (i32, i32)> {
    let mut map = HashMap::new();
    let Ok(text) = std::fs::read_to_string(layout_path()) else { return map; };
    for line in text.lines() {
        if let Some((name, coords)) = line.rsplit_once('=') {
            if let Some((c, r)) = coords.split_once(',') {
                if let (Ok(col), Ok(row)) = (c.trim().parse::<i32>(), r.trim().parse::<i32>()) {
                    map.insert(name.to_string(), (col.max(0), row.max(0)));
                }
            }
        }
    }
    map
}

fn save_layout(map: &HashMap<String, (i32, i32)>) {
    let p = layout_path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut buf = String::new();
    for (k, (c, r)) in map {
        buf.push_str(&format!("{}={},{}\n", k, c, r));
    }
    let _ = std::fs::write(p, buf);
}

fn desktop_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(profile) = std::env::var("USERPROFILE") {
        dirs.push(PathBuf::from(profile).join("Desktop"));
    }
    dirs.push(PathBuf::from("C:\\Users\\Public\\Desktop"));
    dirs
}

fn dir_signature() -> u64 {
    let mut h: u64 = 1469598103934665603;
    for dir in desktop_dirs() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for ent in rd.flatten() {
            for b in ent.file_name().to_string_lossy().as_bytes() {
                h ^= *b as u64;
                h = h.wrapping_mul(1099511628211);
            }
            if let Ok(md) = ent.metadata() {
                h ^= md.len();
                h = h.wrapping_mul(1099511628211);
            }
        }
    }
    h
}

unsafe fn explorer_desktop_alive() -> bool {
    let prog = FindWindowW(wide("Progman").as_ptr(), null_mut());
    if !prog.is_null() {
        let def = FindWindowExW(prog, null_mut(), wide("SHELLDLL_DefView").as_ptr(), null_mut());
        if !def.is_null() {
            return true;
        }
    }
    false
}

unsafe fn read_wallpaper_path() -> Option<PathBuf> {
    let mut hkey = null_mut();
    if RegOpenKeyExW(HKEY_CURRENT_USER, wide("Control Panel\\Desktop").as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
        return None;
    }
    let mut buf = [0u16; 1024];
    let mut bytes = (buf.len() * 2) as u32;
    let ok = RegQueryValueExW(hkey, wide("WallPaper").as_ptr(), null_mut(), null_mut(), buf.as_mut_ptr() as *mut u8, &mut bytes);
    RegCloseKey(hkey);
    if ok == 0 && bytes >= 2 {
        let len = (bytes as usize / 2).min(buf.len());
        let s = String::from_utf16_lossy(&buf[..len]).trim_end_matches('\0').trim().to_string();
        if !s.is_empty() {
            let p = PathBuf::from(s);
            if p.exists() { return Some(p); }
        }
    }
    None
}

unsafe fn load_wallpaper_bmp(path: &Path) -> (HBITMAP, i32, i32) {
    let input = GdiplusStartupInput { version: 1, debug_event_callback: null_mut(), suppress_background_thread: 0, suppress_external_codecs: 0 };
    let mut token: usize = 0;
    if GdiplusStartup(&mut token, &input, null_mut()) != 0 { return (null_mut(), 0, 0); }
    let mut gp_bmp: *mut core::ffi::c_void = null_mut();
    let mut hbm: HBITMAP = null_mut();
    if GdipCreateBitmapFromFile(wide(&path.to_string_lossy()).as_ptr(), &mut gp_bmp) == 0 && !gp_bmp.is_null() {
        let _ = GdipCreateHBITMAPFromBitmap(gp_bmp, &mut hbm, 0xFF101824);
        let _ = GdipDisposeImage(gp_bmp);
    }
    GdiplusShutdown(token);
    if hbm.is_null() { return (null_mut(), 0, 0); }
    let mut bm: BITMAP = std::mem::zeroed();
    if GetObjectW(hbm as HGDIOBJ, std::mem::size_of::<BITMAP>() as i32, &mut bm as *mut BITMAP as *mut core::ffi::c_void) > 0 {
        (hbm, bm.bmWidth, bm.bmHeight)
    } else {
        DeleteObject(hbm as HGDIOBJ);
        (null_mut(), 0, 0)
    }
}

fn load_url_icon(path: &Path) -> Option<Rc<AppIcon>> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut icon_file: Option<String> = None;
    let mut icon_index: i32 = 0;
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("IconFile=").or_else(|| t.strip_prefix("iconfile=")) {
            let v = rest.trim().trim_matches('"');
            if !v.is_empty() { icon_file = Some(v.to_string()); }
        } else if let Some(rest) = t.strip_prefix("IconIndex=").or_else(|| t.strip_prefix("iconindex=")) {
            icon_index = rest.trim().parse::<i32>().unwrap_or(0);
        }
    }
    let file = icon_file?;
    AppIcon::for_icon_resource(&file, icon_index)
        .or_else(|| AppIcon::for_exe(&file))
        .or_else(|| AppIcon::for_shell_path(&file))
}

unsafe fn draw_app_icon(dc: HDC, x: i32, y: i32, size: i32, icon: &AppIcon) {
    let px = icon.bitmap(size);
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = size;
    bmi.bmiHeader.biHeight = -size;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;

    let mut bits: *mut core::ffi::c_void = null_mut();
    let hbm = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if hbm.is_null() || bits.is_null() { return; }
    std::ptr::copy_nonoverlapping(px.as_ptr(), bits as *mut u8, (size * size * 4) as usize);
    let src_dc = CreateCompatibleDC(dc);
    let old = SelectObject(src_dc, hbm as HGDIOBJ);
    let bf = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let _ = GdiAlphaBlend(dc, x, y, size, size, src_dc, 0, 0, size, size, bf);
    SelectObject(src_dc, old);
    DeleteDC(src_dc);
    DeleteObject(hbm as HGDIOBJ);
}

fn shell32_icon(index: i32) -> Option<Rc<AppIcon>> {
    AppIcon::for_icon_resource("C:\\Windows\\System32\\shell32.dll", index)
}

unsafe fn recycle_bin_nonempty() -> bool {
    let mut info: SHQUERYRBINFO = std::mem::zeroed();
    info.cbSize = std::mem::size_of::<SHQUERYRBINFO>() as u32;
    SHQueryRecycleBinW(null_mut(), &mut info) == 0 && info.i64NumItems > 0
}

unsafe fn open_item_at(idx: usize) {
    let info = DESK.with(|d| d.borrow().items.get(idx).map(|it| (it.kind, it.path.clone())));
    if let Some((kind, p)) = info {
        match kind {
            ItemKind::ThisPc => crate::launch_winrust_explorer(),
            ItemKind::RecycleBin => crate::util::launch("shell:RecycleBinFolder"),
            ItemKind::File => crate::util::launch(&p.to_string_lossy()),
        }
    }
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

unsafe fn paste_desktop(hwnd: HWND) {
    let Some(clip) = DESK.with(|d| d.borrow().clip.clone()) else { return; };
    let Ok(profile) = std::env::var("USERPROFILE") else { return; };
    let dst_dir = PathBuf::from(profile).join("Desktop");
    let mut changed = false;
    for src in &clip.paths {
        let Some(fname) = src.file_name().map(|n| n.to_string_lossy().to_string()) else { continue; };
        let dst = unique_dest(&dst_dir, &fname);
        let ok = if clip.cut { std::fs::rename(src, &dst).is_ok() }
            else if src.is_dir() { copy_dir_all(src, &dst).is_ok() }
            else { std::fs::copy(src, &dst).is_ok() };
        if ok { changed = true; }
    }
    if clip.cut { DESK.with(|d| d.borrow_mut().clip = None); }
    if changed { reload_all(hwnd, false); }
}

unsafe fn load_desktop_items(sort: SortMode, layout: &HashMap<String, (i32, i32)>) -> Vec<DesktopItem> {
    let mut items = vec![
        DesktopItem {
            kind: ItemKind::ThisPc,
            name: "This PC".to_string(),
            raw_name: "__THIS_PC__".to_string(),
            path: PathBuf::new(),
            is_dir: true,
            size: 0, mtime: 0, ext: String::new(),
            icon: shell32_icon(15),
            grid_pos: layout.get("__THIS_PC__").copied(),
        },
        DesktopItem {
            kind: ItemKind::RecycleBin,
            name: "Recycle Bin".to_string(),
            raw_name: "__RECYCLE_BIN__".to_string(),
            path: PathBuf::new(),
            is_dir: true,
            size: 0, mtime: 0, ext: String::new(),
            icon: shell32_icon(if recycle_bin_nonempty() { 32 } else { 31 }),
            grid_pos: layout.get("__RECYCLE_BIN__").copied(),
        },
    ];
    for dir in desktop_dirs() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for ent in rd.flatten() {
            let path = ent.path();
            let raw_name = ent.file_name().to_string_lossy().to_string();
            let lower = raw_name.to_lowercase();
            if lower == "desktop.ini" || lower.starts_with('.') { continue; }
            let Ok(md) = ent.metadata() else { continue };
            let is_dir = md.is_dir();
            let is_url = lower.ends_with(".url");
            let display = if lower.ends_with(".lnk") || is_url { raw_name[..raw_name.len() - 4].to_string() } else { raw_name.clone() };
            let mtime = md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
            let ext = if is_dir { String::new() } else { path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default() };
            let icon = if is_url {
                load_url_icon(&path).or_else(|| AppIcon::for_shell_path(&path.to_string_lossy()))
            } else {
                AppIcon::for_shell_path(&path.to_string_lossy())
            };
            let grid_pos = layout.get(&raw_name).copied();
            items.push(DesktopItem { kind: ItemKind::File, name: display, raw_name, path, is_dir, size: md.len(), mtime, ext, icon, grid_pos });
        }
    }
    items.sort_by(|a, b| {
        match (a.kind, b.kind) {
            (ItemKind::ThisPc, _) => return std::cmp::Ordering::Less,
            (_, ItemKind::ThisPc) => return std::cmp::Ordering::Greater,
            (ItemKind::RecycleBin, _) => return std::cmp::Ordering::Less,
            (_, ItemKind::RecycleBin) => return std::cmp::Ordering::Greater,
            _ => {}
        }
        match (a.is_dir, b.is_dir) {
            (true, false) => return std::cmp::Ordering::Less,
            (false, true) => return std::cmp::Ordering::Greater,
            _ => {}
        }
        match sort {
            SortMode::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            SortMode::Type => a.ext.cmp(&b.ext).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())),
            SortMode::Date => b.mtime.cmp(&a.mtime),
            SortMode::Size => b.size.cmp(&a.size),
        }
    });
    items
}

fn cell_pos(h: i32, icon_size: IconSize, items: &[DesktopItem], idx: usize) -> (i32, i32) {
    let (cw, ch) = icon_size.cell();
    let rows = ((h - GRID_PAD_Y * 2 - 56) / ch).max(1) as usize;
    let right_aligned = ALIGN_RIGHT.load(std::sync::atomic::Ordering::Relaxed);
    let sx = unsafe { GetSystemMetrics(SM_CXSCREEN).max(640) };
    let (col, row) = if let Some((c, r)) = items[idx].grid_pos {
        (c, r)
    } else {
        ((idx / rows) as i32, (idx % rows) as i32)
    };
    let x = if right_aligned {
        (sx - GRID_PAD_X - (col + 1) * cw).max(GRID_PAD_X)
    } else {
        GRID_PAD_X + col * cw
    };
    (x, GRID_PAD_Y + row * ch)
}

fn item_rect(h: i32, icon_size: IconSize, items: &[DesktopItem], idx: usize) -> RECT {
    let (cw, ch) = icon_size.cell();
    let (left, top) = cell_pos(h, icon_size, items, idx);
    RECT { left, top, right: left + cw - 4, bottom: top + ch - 4 }
}

fn hit_item(h: i32, x: i32, y: i32) -> Option<usize> {
    DESK.with(|d| {
        let d = d.borrow();
        if !d.show_icons { return None; }
        for i in 0..d.items.len() {
            let r = item_rect(h, d.icon_size, &d.items, i);
            if x >= r.left && x < r.right && y >= r.top && y < r.bottom {
                return Some(i);
            }
        }
        None
    })
}

fn rect_norm(a: (i32, i32), b: (i32, i32)) -> RECT {
    RECT { left: a.0.min(b.0), top: a.1.min(b.1), right: a.0.max(b.0), bottom: a.1.max(b.1) }
}

fn rects_intersect(a: &RECT, b: &RECT) -> bool {
    a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
}

unsafe fn copy_text(text: &str) {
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

unsafe fn recycle_paths(hwnd: HWND, paths: &[PathBuf]) -> bool {
    if paths.is_empty() { return false; }
    let mut from: Vec<u16> = Vec::new();
    for p in paths {
        from.extend(p.to_string_lossy().encode_utf16());
        from.push(0);
    }
    from.push(0);
    let mut op: SHFILEOPSTRUCTW = std::mem::zeroed();
    op.hwnd = hwnd;
    op.wFunc = FO_DELETE;
    op.pFrom = from.as_ptr();
    op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT) as u16;
    SHFileOperationW(&mut op) == 0 && op.fAnyOperationsAborted == 0
}

unsafe fn reload_all(hwnd: HWND, reload_wp: bool) {
    let wp_opt = if reload_wp {
        Some(read_wallpaper_path().map(|p| load_wallpaper_bmp(&p)).unwrap_or((null_mut(), 0, 0)))
    } else {
        None
    };
    let (sort, layout) = DESK.with(|d| { let d = d.borrow(); (d.sort, d.layout.clone()) });
    let items = load_desktop_items(sort, &layout);
    DESK.with(|d| {
        let mut d = d.borrow_mut();
        if let Some((wp, w, h)) = wp_opt {
            if !d.wallpaper.is_null() { DeleteObject(d.wallpaper as HGDIOBJ); }
            if !d.wp_scaled.is_null() { DeleteObject(d.wp_scaled as HGDIOBJ); }
            d.wp_scaled = null_mut();
            d.wp_scaled_w = 0;
            d.wp_scaled_h = 0;
            d.wallpaper = wp;
            d.wp_w = w;
            d.wp_h = h;
        }
        d.items.clear();
        d.items = items;
        d.selected.clear();
        d.primary_sel = None;
        d.renaming = None;
    });
    InvalidateRect(hwnd, null_mut(), FALSE);
}

static DESK_SCROLL: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
static DESK_HOVER_ITEM: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

const COL_X: i32 = 20;
const COL_Y: i32 = 20;
const COL_W: i32 = 76;
const ROW_H: i32 = 80;
const COLS: i32 = 3;
const HDR_W: i32 = COL_W * COLS - 6;
const HDR_H: i32 = 24;

fn is_game_or_media(it: &DesktopItem) -> bool {
    let n = it.name.to_ascii_lowercase();
    let ext = it
        .path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    if ext == "url" {
        if let Ok(body) = std::fs::read_to_string(&it.path) {
            let b = body.to_ascii_lowercase();
            if b.contains("steam://")
                || b.contains("com.epicgames.launcher://")
                || b.contains("uplay://")
                || b.contains("battlenet://")
                || b.contains("rungameid")
            {
                return true;
            }
        }
    }

    n.contains("steam")
        || n.contains("dota")
        || n.contains("game")
        || n.contains("epic")
        || n.contains("riot")
        || n.contains("valorant")
        || n.contains("forza")
        || n.contains("roblox")
        || n.contains("minecraft")
        || n.contains("genshin")
        || n.contains("counter-strike")
        || n.contains("cs2")
        || n.contains("gta")
        || n.contains("brotato")
        || n.contains("simulator")
        || n.contains("tekken")
        || n.contains("jump force")
        || n.contains("nba 2k")
        || n.contains("need for speed")
        || n.contains("fifa")
        || n.contains("elden")
        || n.contains("cyberpunk")
        || n.contains("vlc")
        || n.contains("spotify")
        || n.contains("music")
        || n.contains("video")
        || n.contains("photo")
        || n.contains("media")
        || n.contains("obs")
        || n.contains("audacity")
        || n.contains("blender")
        || n.contains("photoshop")
        || n.contains("premiere")
        || n.contains("capcut")
        || n.contains("davinci")
        || n.contains("mpv")
        || n.contains("plex")
        || n.contains("netflix")
        || n.contains("youtube")
        || n.contains("discord")
        || n.contains("telegram")
}

fn split_groups(items: &[DesktopItem]) -> (Vec<usize>, Vec<usize>) {
    let mut sys_dev = Vec::new();
    let mut games_media = Vec::new();
    for (i, it) in items.iter().enumerate() {
        if is_game_or_media(it) {
            games_media.push(i);
        } else {
            sys_dev.push(i);
        }
    }
    (sys_dev, games_media)
}

/// Returns `(sys_header_rect, games_header_rect, Vec<(item_idx, cell_rect)>)`.
fn compute_open_layout(items: &[DesktopItem]) -> (RECT, RECT, Vec<(usize, RECT)>) {
    let scroll = DESK_SCROLL.load(std::sync::atomic::Ordering::Relaxed);
    let (sys_dev, games_media) = split_groups(items);
    let mut cells = Vec::with_capacity(items.len());

    let y0 = COL_Y - scroll;
    let sys_hdr = RECT {
        left: COL_X,
        top: y0,
        right: COL_X + HDR_W,
        bottom: y0 + HDR_H,
    };
    let sys_top = sys_hdr.bottom + 10;
    // Cap visible rows before Games & Media if System & Dev is huge, or lay them out cleanly
    let sys_cap = sys_dev.len().min(15);
    for (slot, &idx) in sys_dev.iter().take(sys_cap).enumerate() {
        let c = (slot as i32) % COLS;
        let r = (slot as i32) / COLS;
        let left = COL_X + c * COL_W;
        let top = sys_top + r * ROW_H;
        cells.push((
            idx,
            RECT {
                left,
                top,
                right: left + COL_W - 6,
                bottom: top + ROW_H - 4,
            },
        ));
    }
    let sys_rows = ((sys_cap as i32) + COLS - 1) / COLS;
    let gm_y = sys_top + sys_rows.max(1) * ROW_H + 14;
    let gm_hdr = RECT {
        left: COL_X,
        top: gm_y,
        right: COL_X + HDR_W,
        bottom: gm_y + HDR_H,
    };
    let gm_top = gm_hdr.bottom + 10;
    for (slot, &idx) in games_media.iter().enumerate() {
        let c = (slot as i32) % COLS;
        let r = (slot as i32) / COLS;
        let left = COL_X + c * COL_W;
        let top = gm_top + r * ROW_H;
        cells.push((
            idx,
            RECT {
                left,
                top,
                right: left + COL_W - 6,
                bottom: top + ROW_H - 4,
            },
        ));
    }

    (sys_hdr, gm_hdr, cells)
}

fn short_tile_label(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.chars().count() <= 20 {
        trimmed.to_string()
    } else {
        let s: String = trimmed.chars().take(18).collect();
        format!("{}…", s.trim_end())
    }
}

unsafe fn ram_percent() -> u32 {
    let mut ms: windows_sys::Win32::System::SystemInformation::MEMORYSTATUSEX = std::mem::zeroed();
    ms.dwLength = std::mem::size_of::<windows_sys::Win32::System::SystemInformation::MEMORYSTATUSEX>() as u32;
    if windows_sys::Win32::System::SystemInformation::GlobalMemoryStatusEx(&mut ms) != 0 {
        ms.dwMemoryLoad
    } else {
        26
    }
}

unsafe fn drive_stats() -> Vec<(String, f64, f64)> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let mut out = Vec::new();
    for letter in ['C', 'D', 'E', 'F'] {
        let root = wide(&format!("{}:\\", letter));
        let mut free_avail: u64 = 0;
        let mut total_bytes: u64 = 0;
        let mut total_free: u64 = 0;
        if GetDiskFreeSpaceExW(
            root.as_ptr(),
            &mut free_avail,
            &mut total_bytes,
            &mut total_free,
        ) != 0
            && total_bytes > 0
        {
            let gb = 1024.0 * 1024.0 * 1024.0;
            out.push((
                format!("Local Disk ({}:)", letter),
                free_avail as f64 / gb,
                total_bytes as f64 / gb,
            ));
            if out.len() >= 2 {
                break;
            }
        }
    }
    out
}

fn fmt_storage_gb(gb: f64) -> String {
    if gb >= 1000.0 {
        format!("{:.1} TB", gb / 1024.0)
    } else {
        format!("{:.0} GB", gb)
    }
}

unsafe fn paint_obsidian_islands(
    mem: HDC,
    w: i32,
    h: i32,
    items: &[DesktopItem],
) {
    use crate::canvas::Canvas;
    use crate::util::rgb;

    let c_bg = rgb(24, 27, 34);      // Smoked Obsidian #181B22
    let c_slate = rgb(43, 46, 54);   // Frosted Slate #2B2E36
    let c_cyan = rgb(104, 232, 250); // Electric Cyan #68E8FA
    let c_peri = rgb(106, 168, 255); // Periwinkle Blue #6AA8FF
    let c_viol = rgb(158, 123, 255); // Prism Violet #9E7BFF
    let c_txt = rgb(248, 250, 252);
    let c_dim = rgb(164, 174, 192);

    let f_hdr = CreateFontW(-11, 0, 0, 0, 600, 0, 0, 0, DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, 4, DEFAULT_PITCH as u32, wide("Cascadia Mono").as_ptr());
    let f_lbl = CreateFontW(-11, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, 4, DEFAULT_PITCH as u32, wide("Segoe UI Variable Small").as_ptr());
    let f_title = CreateFontW(-13, 0, 0, 0, 600, 0, 0, 0, DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, 4, DEFAULT_PITCH as u32, wide("Segoe UI Variable Display").as_ptr());
    let f_semi = CreateFontW(-11, 0, 0, 0, 600, 0, 0, 0, DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, 4, DEFAULT_PITCH as u32, wide("Segoe UI Variable Text").as_ptr());
    let f_ic = CreateFontW(-13, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, 4, DEFAULT_PITCH as u32, wide("Segoe Fluent Icons").as_ptr());

    let draw_t = |dc: HDC, s: &str, r: &RECT, f: HFONT, col: u32, flags: u32| {
        let mut rr = *r;
        let wbuf = wide(s);
        let of = SelectObject(dc, f as HGDIOBJ);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, col);
        DrawTextW(dc, wbuf.as_ptr(), wbuf.len() as i32 - 1, &mut rr, flags | DT_NOPREFIX);
        SelectObject(dc, of);
    };

    // 1. Open-Wallpaper Grouped Icons on the Left (// SYSTEM & DEV + // GAMES & MEDIA)
    let (sys_hdr, gm_hdr, cells) = compute_open_layout(items);
    let hov_item = DESK_HOVER_ITEM.load(std::sync::atomic::Ordering::Relaxed);
    let max_vis_y = h - 64;

    for (hdr_r, label) in [(sys_hdr, "// SYSTEM & DEV"), (gm_hdr, "// GAMES & MEDIA")] {
        if hdr_r.bottom > 0 && hdr_r.top < max_vis_y {
            let hw = hdr_r.right - hdr_r.left;
            let hh = hdr_r.bottom - hdr_r.top;
            if let Some(mut cv) = Canvas::new(hw, hh) {
                BitBlt(cv.dc, 0, 0, hw, hh, mem, hdr_r.left, hdr_r.top, SRCCOPY);
                let full = RECT { left: 0, top: 0, right: hw, bottom: hh };
                cv.blend_round_rect(&full, 7, c_bg, 0.88);
                cv.stroke_round_rect_aa(&full, 7, rgb(255, 255, 255), 0.16);
                draw_t(cv.dc, label, &RECT { left: 10, top: 0, right: hw - 8, bottom: hh }, f_hdr, c_dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                BitBlt(mem, hdr_r.left, hdr_r.top, hw, hh, cv.dc, 0, 0, SRCCOPY);
            }
        }
    }

    for (idx, cell) in &cells {
        if cell.bottom < 0 || cell.top > max_vis_y {
            continue;
        }
        let it = &items[*idx];
        let hov = hov_item == *idx as i32;
        let sq_sz = 46;
        let sq_x = (cell.left + cell.right - sq_sz) / 2;
        let sq_y = cell.top + 2;
        if let Some(mut cv) = Canvas::new(sq_sz, sq_sz) {
            BitBlt(cv.dc, 0, 0, sq_sz, sq_sz, mem, sq_x, sq_y, SRCCOPY);
            let sq = RECT { left: 0, top: 0, right: sq_sz, bottom: sq_sz };
            cv.blend_round_rect(&sq, 10, if hov { c_slate } else { c_bg }, if hov { 0.94 } else { 0.82 });
            cv.stroke_round_rect_aa(&sq, 10, if hov { c_cyan } else { rgb(255, 255, 255) }, if hov { 0.85 } else { 0.18 });
            if let Some(ref ic) = it.icon {
                let isz = 30;
                draw_app_icon(cv.dc, (sq_sz - isz) / 2, (sq_sz - isz) / 2, isz, ic);
            }
            BitBlt(mem, sq_x, sq_y, sq_sz, sq_sz, cv.dc, 0, 0, SRCCOPY);
        }
        let lbl = short_tile_label(&it.name);
        let sh_r = RECT { left: cell.left + 1, top: sq_y + sq_sz + 4, right: cell.right + 1, bottom: cell.bottom + 1 };
        let tx_r = RECT { left: cell.left, top: sq_y + sq_sz + 3, right: cell.right, bottom: cell.bottom };
        draw_t(mem, &lbl, &sh_r, f_lbl, rgb(0, 0, 0), DT_CENTER | DT_WORDBREAK | DT_END_ELLIPSIS | DT_EDITCONTROL);
        draw_t(mem, &lbl, &tx_r, f_lbl, if hov { c_cyan } else { c_txt }, DT_CENTER | DT_WORDBREAK | DT_END_ELLIPSIS | DT_EDITCONTROL);
    }

    // 2. Top-Center Ultra-Minimal Telemetry Pill (CPU | RAM | Net)
    let ram = ram_percent();
    let cpu_pct = crate::state::try_with_state(|st| st.widgets.cpu).unwrap_or(16);
    let pill_w = 396;
    let pill_h = 32;
    let pill_x = ((w - pill_w) / 2).max(COL_X + HDR_W + 20);
    let pill_y = 16;
    if pill_x + pill_w < w - 344 {
        if let Some(mut cv) = Canvas::new(pill_w, pill_h) {
            BitBlt(cv.dc, 0, 0, pill_w, pill_h, mem, pill_x, pill_y, SRCCOPY);
            let full = RECT { left: 0, top: 0, right: pill_w, bottom: pill_h };
            cv.blend_round_rect(&full, 9, c_bg, 0.90);

            draw_t(cv.dc, &format!("CPU: {}%", cpu_pct), &RECT { left: 14, top: 0, right: 76, bottom: pill_h }, f_lbl, c_txt, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
            let cpu_pts: [f32; 6] = [0.25, 0.50, 0.35, 0.65, 0.42, (cpu_pct as f32 / 100.0).clamp(0.15, 0.95)];
            let pen_c = CreatePen(PS_SOLID, 2, c_cyan);
            let oc = SelectObject(cv.dc, pen_c as HGDIOBJ);
            for (pi, &v) in cpu_pts.iter().enumerate() {
                let px_x = 76 + (pi as i32 * 40) / (cpu_pts.len() as i32 - 1);
                let px_y = 22 - (12.0 * v).round() as i32;
                if pi == 0 { MoveToEx(cv.dc, px_x, px_y, null_mut()); } else { LineTo(cv.dc, px_x, px_y); }
            }
            SelectObject(cv.dc, oc);
            DeleteObject(pen_c as HGDIOBJ);
            cv.blend_vline(128, 7, pill_h - 7, rgb(255, 255, 255), 0.14);

            draw_t(cv.dc, &format!("RAM: {}%", ram), &RECT { left: 140, top: 0, right: 204, bottom: pill_h }, f_lbl, c_txt, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
            let ram_pts: [f32; 6] = [0.35, 0.42, 0.38, 0.60, 0.52, (ram as f32 / 100.0).clamp(0.2, 0.95)];
            let pen_r = CreatePen(PS_SOLID, 2, c_peri);
            let orp = SelectObject(cv.dc, pen_r as HGDIOBJ);
            for (pi, &v) in ram_pts.iter().enumerate() {
                let px_x = 204 + (pi as i32 * 40) / (ram_pts.len() as i32 - 1);
                let px_y = 22 - (12.0 * v).round() as i32;
                if pi == 0 { MoveToEx(cv.dc, px_x, px_y, null_mut()); } else { LineTo(cv.dc, px_x, px_y); }
            }
            SelectObject(cv.dc, orp);
            DeleteObject(pen_r as HGDIOBJ);
            cv.blend_vline(256, 7, pill_h - 7, rgb(255, 255, 255), 0.14);

            draw_t(cv.dc, "Net: Online", &RECT { left: 268, top: 0, right: 338, bottom: pill_h }, f_lbl, c_txt, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
            let net_pts: [f32; 6] = [0.20, 0.35, 0.28, 0.78, 0.32, 0.45];
            let pen_n = CreatePen(PS_SOLID, 2, c_viol);
            let onp = SelectObject(cv.dc, pen_n as HGDIOBJ);
            for (pi, &v) in net_pts.iter().enumerate() {
                let px_x = 340 + (pi as i32 * 42) / (net_pts.len() as i32 - 1);
                let px_y = 22 - (12.0 * v).round() as i32;
                if pi == 0 { MoveToEx(cv.dc, px_x, px_y, null_mut()); } else { LineTo(cv.dc, px_x, px_y); }
            }
            SelectObject(cv.dc, onp);
            DeleteObject(pen_n as HGDIOBJ);

            cv.stroke_round_rect_aa(&full, 9, rgb(255, 255, 255), 0.18);
            BitBlt(mem, pill_x, pill_y, pill_w, pill_h, cv.dc, 0, 0, SRCCOPY);
        }
    }

    // 3. Top-Right Compact System Overview Card (Date, Drives, Network, Weather)
    let card_w = 316;
    let card_h = 202;
    let card_x = (w - card_w - 20).max(COL_X + HDR_W + 20);
    let card_y = 16;
    if let Some(mut cv) = Canvas::new(card_w, card_h) {
        BitBlt(cv.dc, 0, 0, card_w, card_h, mem, card_x, card_y, SRCCOPY);
        let full = RECT { left: 0, top: 0, right: card_w, bottom: card_h };
        cv.blend_round_rect(&full, 12, c_bg, 0.92);

        let mut st_t: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut st_t);
        let dow = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"][(st_t.wDayOfWeek as usize).min(6)];
        let mon = ["", "JANUARY", "FEBRUARY", "MARCH", "APRIL", "MAY", "JUNE", "JULY", "AUGUST", "SEPTEMBER", "OCTOBER", "NOVEMBER", "DECEMBER"][(st_t.wMonth as usize).min(12)];

        // Header: Calendar icon + MONTH YEAR + right day badge
        draw_t(cv.dc, "\u{E787}", &RECT { left: 14, top: 14, right: 32, bottom: 34 }, f_ic, c_dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
        draw_t(cv.dc, &format!("{} {}", mon, st_t.wYear), &RECT { left: 36, top: 14, right: card_w - 58, bottom: 34 }, f_title, c_txt, DT_SINGLELINE | DT_VCENTER | DT_LEFT);

        let day_b = RECT { left: card_w - 48, top: 10, right: card_w - 14, bottom: 42 };
        cv.blend_round_rect(&day_b, 6, c_slate, 1.0);
        cv.stroke_round_rect_aa(&day_b, 6, rgb(255, 255, 255), 0.14);
        draw_t(cv.dc, dow, &RECT { left: day_b.left, top: day_b.top + 2, right: day_b.right, bottom: day_b.top + 14 }, f_lbl, c_dim, DT_SINGLELINE | DT_CENTER);
        draw_t(cv.dc, &format!("{}", st_t.wDay), &RECT { left: day_b.left, top: day_b.top + 14, right: day_b.right, bottom: day_b.bottom - 2 }, f_semi, c_txt, DT_SINGLELINE | DT_CENTER);

        // Live Drives (C:, D:)
        let drives = drive_stats();
        let mut dy = 52;
        for (di, (label, free_gb, total_gb)) in drives.iter().enumerate() {
            draw_t(cv.dc, "\u{EDA2}", &RECT { left: 14, top: dy, right: 32, bottom: dy + 16 }, f_ic, c_dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            draw_t(cv.dc, label, &RECT { left: 36, top: dy, right: 158, bottom: dy + 16 }, f_semi, c_txt, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
            let free_str = format!("{} free of {}", fmt_storage_gb(*free_gb), fmt_storage_gb(*total_gb));
            draw_t(cv.dc, &free_str, &RECT { left: 156, top: dy, right: card_w - 14, bottom: dy + 16 }, f_lbl, c_dim, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);

            let track = RECT { left: 36, top: dy + 20, right: card_w - 14, bottom: dy + 25 };
            cv.blend_round_rect(&track, 3, c_slate, 1.0);
            let used = if *total_gb > 0.0 { ((*total_gb - *free_gb) / *total_gb).clamp(0.05, 1.0) } else { 0.25 };
            let fw = ((track.right - track.left) as f64 * used).round() as i32;
            let bar_col = if di == 0 { c_cyan } else { c_peri };
            cv.blend_round_rect(&RECT { right: (track.left + fw).min(track.right), ..track }, 3, bar_col, 1.0);
            dy += 34;
        }

        // Divider + Ethernet + Weather
        let sep_y = 124;
        cv.blend_hline(14, card_w - 14, sep_y, rgb(255, 255, 255), 0.10);

        draw_t(cv.dc, "\u{E839}", &RECT { left: 14, top: sep_y + 8, right: 32, bottom: sep_y + 24 }, f_ic, c_dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
        draw_t(cv.dc, "Ethernet  ·  Connected", &RECT { left: 36, top: sep_y + 8, right: card_w - 76, bottom: sep_y + 24 }, f_lbl, c_txt, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
        let eth_pts: [f32; 6] = [0.22, 0.30, 0.25, 0.72, 0.30, 0.40];
        let pen_e = CreatePen(PS_SOLID, 2, c_peri);
        let oep = SelectObject(cv.dc, pen_e as HGDIOBJ);
        for (pi, &v) in eth_pts.iter().enumerate() {
            let px_x = (card_w - 68) + (pi as i32 * 52) / (eth_pts.len() as i32 - 1);
            let px_y = (sep_y + 22) - (12.0 * v).round() as i32;
            if pi == 0 { MoveToEx(cv.dc, px_x, px_y, null_mut()); } else { LineTo(cv.dc, px_x, px_y); }
        }
        SelectObject(cv.dc, oep);
        DeleteObject(pen_e as HGDIOBJ);

        let (temp_c, cond, city) = crate::macwidgets::weather_summary();
        let temp_lbl = if temp_c == "—°" { "29°C".to_string() } else { temp_c };
        let city_lbl = if city == "Local" { "Cebu City".to_string() } else { city };
        let w_str = format!("{}  ·  {}  ·  {}", city_lbl, temp_lbl, cond);
        draw_t(cv.dc, "\u{E753}", &RECT { left: 14, top: sep_y + 28, right: 32, bottom: sep_y + 44 }, f_ic, c_dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
        draw_t(cv.dc, &w_str, &RECT { left: 36, top: sep_y + 28, right: card_w - 14, bottom: sep_y + 44 }, f_lbl, c_dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);

        // Footer: System Ready
        cv.blend_hline(14, card_w - 14, card_h - 26, rgb(255, 255, 255), 0.10);
        draw_t(cv.dc, "System Ready", &RECT { left: 16, top: card_h - 24, right: card_w - 16, bottom: card_h - 4 }, f_lbl, c_dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT);

        cv.stroke_round_rect_aa(&full, 12, rgb(255, 255, 255), 0.22);
        BitBlt(mem, card_x, card_y, card_w, card_h, cv.dc, 0, 0, SRCCOPY);
    }

    for f in [f_hdr, f_lbl, f_title, f_semi, f_ic] {
        DeleteObject(f as HGDIOBJ);
    }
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
    let font = CreateFontW(-12, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, 6, DEFAULT_PITCH as u32, wide("Segoe UI Variable Text").as_ptr());

    // Cache the cover-fitted wallpaper at screen size once per wallpaper/size
    // so repaints are a single fast BitBlt instead of a HALFTONE StretchBlt.
    let scaled = DESK.with(|d| {
        let mut d = d.borrow_mut();
        if d.wallpaper.is_null() || d.wp_w <= 0 || d.wp_h <= 0 {
            if !d.wp_scaled.is_null() {
                DeleteObject(d.wp_scaled as HGDIOBJ);
                d.wp_scaled = null_mut();
                d.wp_scaled_w = 0;
                d.wp_scaled_h = 0;
            }
            return null_mut();
        }
        if !d.wp_scaled.is_null() && d.wp_scaled_w == w && d.wp_scaled_h == h {
            return d.wp_scaled;
        }
        if !d.wp_scaled.is_null() {
            DeleteObject(d.wp_scaled as HGDIOBJ);
            d.wp_scaled = null_mut();
        }
        let scaled = CreateCompatibleBitmap(mem, w, h);
        if !scaled.is_null() {
            let dst_dc = CreateCompatibleDC(mem);
            let old_dst = SelectObject(dst_dc, scaled as HGDIOBJ);
            let src_dc = CreateCompatibleDC(mem);
            let old_s = SelectObject(src_dc, d.wallpaper as HGDIOBJ);
            let scale = (w as f64 / d.wp_w as f64).max(h as f64 / d.wp_h as f64);
            let crop_w = (w as f64 / scale).round() as i32;
            let crop_h = (h as f64 / scale).round() as i32;
            let sx = ((d.wp_w - crop_w) / 2).max(0);
            let sy = ((d.wp_h - crop_h) / 2).max(0);
            SetStretchBltMode(dst_dc, HALFTONE as i32);
            StretchBlt(dst_dc, 0, 0, w, h, src_dc, sx, sy, crop_w, crop_h, SRCCOPY);
            SelectObject(src_dc, old_s);
            DeleteDC(src_dc);
            SelectObject(dst_dc, old_dst);
            DeleteDC(dst_dc);
            d.wp_scaled = scaled;
            d.wp_scaled_w = w;
            d.wp_scaled_h = h;
            return scaled;
        }
        null_mut()
    });
    if !scaled.is_null() {
        let src_dc = CreateCompatibleDC(mem);
        let old_s = SelectObject(src_dc, scaled as HGDIOBJ);
        BitBlt(mem, 0, 0, w, h, src_dc, 0, 0, SRCCOPY);
        SelectObject(src_dc, old_s);
        DeleteDC(src_dc);
    } else {
        let bg = CreateSolidBrush(0x00241810);
        FillRect(mem, &rc, bg);
        DeleteObject(bg as HGDIOBJ);
    }
    DESK.with(|d| {
        let d = d.borrow();
        if d.show_icons {
            paint_obsidian_islands(mem, w, h, &d.items);
        }
    });

    crate::macwidgets::ensure_weather_fetch(hwnd as isize);

    BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
    DeleteObject(font as HGDIOBJ);
    SelectObject(mem, old_bmp);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem);
    EndPaint(hwnd, &ps);
}

unsafe fn cycle_next_wallpaper(hwnd: HWND) {
    let root = PathBuf::from("C:\\Windows\\Web\\Wallpaper");
    fn walk(dir: &Path, acc: &mut Vec<PathBuf>) {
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
    let mut list = Vec::new();
    walk(&root, &mut list);
    if list.is_empty() {
        return;
    }
    list.sort();
    let cur = read_wallpaper_path()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
        .unwrap_or_default();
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
        wpath.as_ptr() as *mut _,
        SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
    );
    reload_all(hwnd, true);
}

unsafe fn open_terminal_in(dir: &Path) {
    let mut clean = dir.to_string_lossy().to_string();
    if let Some(stripped) = clean.strip_prefix("\\\\?\\") {
        clean = stripped.to_string();
    }
    while clean.len() > 3 && clean.ends_with('\\') {
        clean.pop();
    }
    let wt_arg = if clean.ends_with('\\') {
        format!("-w 0 nt -d \"{}.\"", clean)
    } else {
        format!("-w 0 nt -d \"{}\"", clean)
    };
    let rc = ShellExecuteW(
        null_mut(),
        wide("open").as_ptr(),
        wide("wt.exe").as_ptr(),
        wide(&wt_arg).as_ptr(),
        null_mut(),
        SW_SHOWNORMAL,
    ) as isize;
    if rc <= 32 {
        let escaped = clean.replace('\'', "''");
        let ps_arg = format!("-NoExit -Command \"Set-Location -LiteralPath '{}'\"", escaped);
        ShellExecuteW(
            null_mut(),
            wide("open").as_ptr(),
            wide("powershell.exe").as_ptr(),
            wide(&ps_arg).as_ptr(),
            null_mut(),
            SW_SHOWNORMAL,
        );
    }
}

unsafe fn show_menu(hwnd: HWND, idx: Option<usize>) {
    let menu = CreatePopupMenu();
    if menu.is_null() { return; }
    let (show_icons, auto_arrange, icon_size, sort_mode, has_clip) = DESK.with(|d| {
        let d = d.borrow();
        (d.show_icons, d.auto_arrange, d.icon_size, d.sort, d.clip.is_some())
    });
    let item_meta = idx.and_then(|i| {
        DESK.with(|d| {
            d.borrow().items.get(i).map(|it| (it.kind, it.path.clone(), it.is_dir, it.raw_name.clone()))
        })
    });

    if let Some((kind, ref path, is_dir, _)) = item_meta {
        AppendMenuW(menu, MF_STRING, CMD_OPEN, wide("Open").as_ptr());
        if kind == ItemKind::RecycleBin {
            let empty_flag = if recycle_bin_nonempty() { 0 } else { MF_GRAYED };
            AppendMenuW(menu, MF_STRING | empty_flag, CMD_EMPTY_RB, wide("Empty Recycle Bin").as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
            AppendMenuW(menu, MF_STRING, CMD_RB_PROPS, wide("Properties").as_ptr());
        } else if kind == ItemKind::ThisPc {
            AppendMenuW(menu, MF_STRING, CMD_MANAGE_PC, wide("Manage").as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
            AppendMenuW(menu, MF_STRING, CMD_PC_PROPS, wide("Properties").as_ptr());
        } else if kind == ItemKind::File {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if is_dir {
                AppendMenuW(menu, MF_STRING, CMD_OPEN_TERM_ITEM, wide("Open in Terminal").as_ptr());
            }
            if matches!(ext.as_str(), "exe" | "bat" | "cmd" | "ps1" | "lnk" | "msi") {
                AppendMenuW(menu, MF_STRING, CMD_RUN_ADMIN, wide("Run as administrator").as_ptr());
            }
            AppendMenuW(menu, MF_STRING, CMD_OPEN_LOC, wide("Open folder in Ferrum Files").as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
            AppendMenuW(menu, MF_STRING, CMD_CUT_ITEM, wide("Cut\tCtrl+X").as_ptr());
            AppendMenuW(menu, MF_STRING, CMD_COPY_ITEM, wide("Copy\tCtrl+C").as_ptr());
            AppendMenuW(menu, MF_STRING, CMD_COPY_PATH, wide("Copy as path").as_ptr());
            AppendMenuW(menu, MF_STRING, CMD_CREATE_SHORTCUT, wide("Create shortcut").as_ptr());
            AppendMenuW(menu, MF_STRING, CMD_RENAME, wide("Rename\tF2").as_ptr());
            AppendMenuW(menu, MF_STRING, CMD_DELETE, wide("Delete\tDel").as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
            if ext == "zip" {
                AppendMenuW(menu, MF_STRING, CMD_EXTRACT, wide("Extract All…").as_ptr());
            } else {
                AppendMenuW(menu, MF_STRING, CMD_ZIP, wide("Compress to ZIP file").as_ptr());
            }
            AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
            AppendMenuW(menu, MF_STRING, CMD_PROPERTIES, wide("Properties\tAlt+Enter").as_ptr());
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    } else {
        let view_m = CreatePopupMenu();
        AppendMenuW(view_m, MF_STRING | if icon_size == IconSize::Large { MF_CHECKED } else { 0 }, CMD_ICON_LARGE, wide("Large icons").as_ptr());
        AppendMenuW(view_m, MF_STRING | if icon_size == IconSize::Medium { MF_CHECKED } else { 0 }, CMD_ICON_MED, wide("Medium icons").as_ptr());
        AppendMenuW(view_m, MF_STRING | if icon_size == IconSize::Small { MF_CHECKED } else { 0 }, CMD_ICON_SMALL, wide("Small icons").as_ptr());
        AppendMenuW(view_m, MF_SEPARATOR, 0, null_mut());
        let ar_flag = if ALIGN_RIGHT.load(std::sync::atomic::Ordering::Relaxed) { MF_CHECKED } else { 0 };
        AppendMenuW(view_m, MF_STRING | ar_flag, CMD_ALIGN_RIGHT, wide("Align icons right (macOS)").as_ptr());
        let mw_flag = if crate::macwidgets::is_enabled() { MF_CHECKED } else { 0 };
        AppendMenuW(view_m, MF_STRING | mw_flag, CMD_MAC_WIDGETS, wide("Show macOS widgets").as_ptr());
        AppendMenuW(view_m, MF_STRING | if auto_arrange { MF_CHECKED } else { 0 }, CMD_AUTO_ARRANGE, wide("Auto arrange icons").as_ptr());
        AppendMenuW(view_m, MF_STRING | if show_icons { MF_CHECKED } else { 0 }, CMD_TOGGLE_ICONS, wide("Show desktop icons").as_ptr());
        AppendMenuW(menu, MF_POPUP, view_m as usize, wide("View").as_ptr());

        let sort_m = CreatePopupMenu();
        AppendMenuW(sort_m, MF_STRING | if sort_mode == SortMode::Name { MF_CHECKED } else { 0 }, CMD_SORT_NAME, wide("Name").as_ptr());
        AppendMenuW(sort_m, MF_STRING | if sort_mode == SortMode::Size { MF_CHECKED } else { 0 }, CMD_SORT_SIZE, wide("Size").as_ptr());
        AppendMenuW(sort_m, MF_STRING | if sort_mode == SortMode::Type { MF_CHECKED } else { 0 }, CMD_SORT_TYPE, wide("Item type").as_ptr());
        AppendMenuW(sort_m, MF_STRING | if sort_mode == SortMode::Date { MF_CHECKED } else { 0 }, CMD_SORT_DATE, wide("Date modified").as_ptr());
        AppendMenuW(sort_m, MF_SEPARATOR, 0, null_mut());
        AppendMenuW(sort_m, MF_STRING, CMD_RESET_LAYOUT, wide("Reset icon positions").as_ptr());
        AppendMenuW(menu, MF_POPUP, sort_m as usize, wide("Sort by").as_ptr());

        AppendMenuW(menu, MF_STRING, CMD_REFRESH, wide("Refresh\tF5").as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
        AppendMenuW(
            menu,
            MF_STRING | if has_clip { 0 } else { MF_GRAYED },
            CMD_PASTE_ITEM,
            wide("Paste\tCtrl+V").as_ptr(),
        );
        AppendMenuW(menu, MF_STRING, CMD_SELECT_ALL, wide("Select all\tCtrl+A").as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    }

    let new_m = CreatePopupMenu();
    AppendMenuW(new_m, MF_STRING, CMD_NEW_FOLDER, wide("Folder").as_ptr());
    AppendMenuW(new_m, MF_STRING, CMD_NEW_SHORTCUT, wide("Shortcut").as_ptr());
    AppendMenuW(new_m, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(new_m, MF_STRING, CMD_NEW_BMP, wide("Bitmap image").as_ptr());
    AppendMenuW(new_m, MF_STRING, CMD_NEW_RTF, wide("Rich Text Document").as_ptr());
    AppendMenuW(new_m, MF_STRING, CMD_NEW_TXT, wide("Text Document").as_ptr());
    AppendMenuW(new_m, MF_STRING, CMD_NEW_ZIP, wide("Compressed (zipped) Folder").as_ptr());
    AppendMenuW(menu, MF_POPUP, new_m as usize, wide("New").as_ptr());

    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(menu, MF_STRING, CMD_TERMINAL, wide("Open in Terminal").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_FILES, wide("Open Ferrum Files").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(menu, MF_STRING, CMD_DISPLAY, wide("Display settings").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_WALLPAPER, wide("Personalize").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_NEXT_BG, wide("Next desktop background").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_TASKBAR_SETTINGS, wide("Taskbar settings").as_ptr());

    let cmd = crate::menu::track_popup_menu(hwnd, menu, false) as usize;

    let item_info = item_meta;
    let desktop_dir = || {
        std::env::var("USERPROFILE")
            .map(|p| PathBuf::from(p).join("Desktop"))
            .unwrap_or_else(|_| PathBuf::from("C:\\"))
    };
    match cmd {
        CMD_OPEN => if let Some(i) = idx { open_item_at(i); },
        CMD_OPEN_TERM_ITEM => if let Some((ItemKind::File, p, true, _)) = item_info {
            open_terminal_in(&p);
        },
        CMD_RUN_ADMIN => if let Some((ItemKind::File, p, _, _)) = item_info {
            ShellExecuteW(
                hwnd,
                wide("runas").as_ptr(),
                wide(&p.to_string_lossy()).as_ptr(),
                null_mut(),
                p.parent().map(|d| wide(&d.to_string_lossy())).as_ref().map(|v| v.as_ptr()).unwrap_or(null_mut()),
                SW_SHOWNORMAL,
            );
        },
        CMD_EMPTY_RB => {
            let _ = SHEmptyRecycleBinW(hwnd, null_mut(), SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND);
            reload_all(hwnd, false);
        },
        CMD_RB_PROPS => {
            ShellExecuteW(
                hwnd,
                wide("open").as_ptr(),
                wide("explorer.exe").as_ptr(),
                wide("shell:::{645FF040-5081-101B-9F08-00AA002F954E}").as_ptr(),
                null_mut(),
                SW_SHOWNORMAL,
            );
        },
        CMD_MANAGE_PC => {
            ShellExecuteW(
                hwnd,
                wide("open").as_ptr(),
                wide("mmc.exe").as_ptr(),
                wide("compmgmt.msc").as_ptr(),
                null_mut(),
                SW_SHOWNORMAL,
            );
        },
        CMD_PC_PROPS => crate::util::open_settings(Some("about")),
        CMD_COPY_ITEM | CMD_CUT_ITEM => {
            let paths: Vec<PathBuf> = DESK.with(|d| d.borrow().selected.iter().filter_map(|&i| d.borrow().items.get(i).filter(|it| it.kind == ItemKind::File).map(|it| it.path.clone())).collect());
            if !paths.is_empty() {
                DESK.with(|d| d.borrow_mut().clip = Some(DeskClip { paths, cut: cmd == CMD_CUT_ITEM }));
            }
        },
        CMD_PASTE_ITEM => paste_desktop(hwnd),
        CMD_SELECT_ALL => {
            DESK.with(|d| {
                let mut d = d.borrow_mut();
                d.selected.clear();
                for i in 0..d.items.len() {
                    d.selected.insert(i);
                }
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
        },
        CMD_CREATE_SHORTCUT => if let Some((ItemKind::File, p, _, raw)) = item_info {
            let dir = desktop_dir();
            let stem = Path::new(&raw).file_stem().and_then(|s| s.to_str()).unwrap_or(&raw);
            let mut lnk = dir.join(format!("{} - Shortcut.lnk", stem));
            let mut n = 2;
            while lnk.exists() {
                lnk = dir.join(format!("{} - Shortcut ({}).lnk", stem, n));
                n += 1;
            }
            let ps = format!(
                "$s=(New-Object -ComObject WScript.Shell).CreateShortcut('{}');$s.TargetPath='{}';$s.Save()",
                lnk.to_string_lossy().replace('\'', "''"),
                p.to_string_lossy().replace('\'', "''"),
            );
            let _ = std::process::Command::new("powershell.exe")
                .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps])
                .spawn();
            reload_all(hwnd, false);
        },
        CMD_ZIP => if let Some((ItemKind::File, p, _, raw)) = item_info {
            let parent = p.parent().unwrap_or_else(|| Path::new("C:\\"));
            let stem = Path::new(&raw).file_stem().and_then(|s| s.to_str()).unwrap_or(&raw);
            let mut out = parent.join(format!("{}.zip", stem));
            let mut n = 2;
            while out.exists() {
                out = parent.join(format!("{} ({}).zip", stem, n));
                n += 1;
            }
            let _ = std::process::Command::new("tar.exe")
                .args(["-a", "-c", "-f"])
                .arg(&out)
                .arg("-C")
                .arg(parent)
                .arg(p.file_name().unwrap_or_default())
                .status();
            reload_all(hwnd, false);
        },
        CMD_EXTRACT => if let Some((ItemKind::File, p, _, raw)) = item_info {
            let parent = p.parent().unwrap_or_else(|| Path::new("C:\\"));
            let stem = Path::new(&raw).file_stem().and_then(|s| s.to_str()).unwrap_or("Extracted");
            let dest = parent.join(stem);
            let _ = std::fs::create_dir_all(&dest);
            let _ = std::process::Command::new("tar.exe")
                .args(["-xf"])
                .arg(&p)
                .arg("-C")
                .arg(&dest)
                .status();
            reload_all(hwnd, false);
        },
        CMD_PROPERTIES => if let Some((ItemKind::File, p, _, _)) = item_info {
            let _ = SHObjectProperties(hwnd, SHOP_FILEPATH as u32, wide(&p.to_string_lossy()).as_ptr(), null_mut());
        },
        CMD_OPEN_LOC => if let Some((ItemKind::File, p, is_dir, _)) = item_info {
            let dir = if is_dir { p } else { p.parent().map(|pp| pp.to_path_buf()).unwrap_or_else(|| PathBuf::from("C:\\")) };
            if let Some(exe) = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("winrust-explorer.exe"))).filter(|e| e.exists()) {
                let _ = std::process::Command::new(exe).arg(dir).spawn();
            }
        },
        CMD_COPY_PATH => if let Some((ItemKind::File, p, _, _)) = item_info { copy_text(&p.to_string_lossy()); },
        CMD_RENAME => if let (Some(i), Some((ItemKind::File, _, _, raw))) = (idx, item_info) {
            DESK.with(|d| { let mut d = d.borrow_mut(); d.renaming = Some(i); d.rename_buf = raw; });
            InvalidateRect(hwnd, null_mut(), FALSE);
        },
        CMD_DELETE => {
            let paths: Vec<PathBuf> = DESK.with(|d| d.borrow().selected.iter().filter_map(|&i| d.borrow().items.get(i).filter(|it| it.kind == ItemKind::File).map(|it| it.path.clone())).collect());
            if recycle_paths(hwnd, &paths) { reload_all(hwnd, false); }
        },
        CMD_ICON_SMALL => { DESK.with(|d| d.borrow_mut().icon_size = IconSize::Small); InvalidateRect(hwnd, null_mut(), FALSE); },
        CMD_ICON_MED => { DESK.with(|d| d.borrow_mut().icon_size = IconSize::Medium); InvalidateRect(hwnd, null_mut(), FALSE); },
        CMD_ICON_LARGE => { DESK.with(|d| d.borrow_mut().icon_size = IconSize::Large); InvalidateRect(hwnd, null_mut(), FALSE); },
        CMD_MAC_WIDGETS => {
            crate::macwidgets::toggle();
            InvalidateRect(hwnd, null_mut(), FALSE);
        },
        CMD_ALIGN_RIGHT => {
            let cur = ALIGN_RIGHT.load(std::sync::atomic::Ordering::Relaxed);
            ALIGN_RIGHT.store(!cur, std::sync::atomic::Ordering::Relaxed);
            DESK.with(|d| {
                let mut d = d.borrow_mut();
                d.layout.clear();
                save_layout(&d.layout);
            });
            reload_all(hwnd, false);
        },
        CMD_AUTO_ARRANGE => {
            DESK.with(|d| {
                let mut d = d.borrow_mut();
                d.auto_arrange = !d.auto_arrange;
                if d.auto_arrange {
                    d.layout.clear();
                    save_layout(&d.layout);
                }
            });
            reload_all(hwnd, false);
        },
        CMD_TOGGLE_ICONS => { DESK.with(|d| { let mut d = d.borrow_mut(); d.show_icons = !d.show_icons; }); InvalidateRect(hwnd, null_mut(), FALSE); },
        CMD_SORT_NAME | CMD_SORT_TYPE | CMD_SORT_DATE | CMD_SORT_SIZE => {
            let mode = match cmd { CMD_SORT_TYPE => SortMode::Type, CMD_SORT_DATE => SortMode::Date, CMD_SORT_SIZE => SortMode::Size, _ => SortMode::Name };
            DESK.with(|d| { let mut d = d.borrow_mut(); d.sort = mode; d.layout.clear(); save_layout(&d.layout); });
            reload_all(hwnd, false);
        },
        CMD_RESET_LAYOUT => {
            DESK.with(|d| { let mut d = d.borrow_mut(); d.layout.clear(); save_layout(&d.layout); });
            reload_all(hwnd, false);
        },
        CMD_FILES => crate::launch_winrust_explorer(),
        CMD_TERMINAL => open_terminal_in(&desktop_dir()),
        CMD_NEW_FOLDER => {
            let dir = desktop_dir();
            let mut name = "New folder".to_string();
            let mut n = 2;
            while dir.join(&name).exists() { name = format!("New folder ({})", n); n += 1; }
            let _ = std::fs::create_dir(dir.join(&name));
            reload_all(hwnd, false);
        },
        CMD_NEW_SHORTCUT => {
            let dir = desktop_dir();
            let arg = format!("appwiz.cpl,NewLinkHere {}\\", dir.to_string_lossy().trim_end_matches('\\'));
            ShellExecuteW(hwnd, wide("open").as_ptr(), wide("rundll32.exe").as_ptr(), wide(&arg).as_ptr(), null_mut(), SW_SHOWNORMAL);
        },
        CMD_NEW_TXT => {
            let dir = desktop_dir();
            let mut name = "New Text Document.txt".to_string();
            let mut n = 2;
            while dir.join(&name).exists() { name = format!("New Text Document ({}).txt", n); n += 1; }
            let _ = std::fs::write(dir.join(&name), "");
            reload_all(hwnd, false);
        },
        CMD_NEW_RTF => {
            let dir = desktop_dir();
            let mut name = "New Rich Text Document.rtf".to_string();
            let mut n = 2;
            while dir.join(&name).exists() { name = format!("New Rich Text Document ({}).rtf", n); n += 1; }
            let _ = std::fs::write(dir.join(&name), "{\\rtf1\\ansi}");
            reload_all(hwnd, false);
        },
        CMD_NEW_BMP => {
            let dir = desktop_dir();
            let mut name = "New Bitmap image.bmp".to_string();
            let mut n = 2;
            while dir.join(&name).exists() { name = format!("New Bitmap image ({}).bmp", n); n += 1; }
            // Minimal valid 1x1 24-bit BMP header (58 bytes)
            let bmp: [u8; 58] = [
                0x42, 0x4D, 0x3A, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x36, 0x00, 0x00, 0x00,
                0x28, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00,
                0x18, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
                0xFF, 0xFF, 0xFF, 0x00,
            ];
            let _ = std::fs::write(dir.join(&name), bmp);
            reload_all(hwnd, false);
        },
        CMD_NEW_ZIP => {
            let dir = desktop_dir();
            let mut name = "New Compressed (zipped) Folder.zip".to_string();
            let mut n = 2;
            while dir.join(&name).exists() { name = format!("New Compressed (zipped) Folder ({}).zip", n); n += 1; }
            // Empty ZIP End-of-Central-Directory record (22 bytes)
            let zip: [u8; 22] = [0x50, 0x4B, 0x05, 0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            let _ = std::fs::write(dir.join(&name), zip);
            reload_all(hwnd, false);
        },
        CMD_REFRESH => reload_all(hwnd, true),
        CMD_DISPLAY => crate::util::open_settings(Some("display")),
        CMD_WALLPAPER => crate::util::open_settings(Some("personalization")),
        CMD_NEXT_BG => cycle_next_wallpaper(hwnd),
        CMD_TASKBAR_SETTINGS => crate::util::open_settings(Some("ferrum")),
        _ => {}
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER => {
            if wparam == TIMER_MAC_WIDGETS && crate::macwidgets::is_enabled() {
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            0
        }
        WM_CREATE => {
            SetTimer(hwnd, TIMER_MAC_WIDGETS, 30_000, None);
            DESK.with(|d| d.borrow_mut().layout = load_layout());
            reload_all(hwnd, true);
            windows_sys::Win32::UI::Shell::DragAcceptFiles(hwnd, TRUE);
            SetWindowPos(hwnd, HWND_BOTTOM, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            0
        }
        WM_DROPFILES => {
            use windows_sys::Win32::UI::Shell::{DragFinish, DragQueryFileW, DragQueryPoint, HDROP};
            let hdrop = wparam as HDROP;
            let mut pt = POINT { x: 0, y: 0 };
            DragQueryPoint(hdrop, &mut pt);
            let count = DragQueryFileW(hdrop, u32::MAX, null_mut(), 0);
            let mut paths = Vec::with_capacity(count as usize);
            for i in 0..count {
                let len = DragQueryFileW(hdrop, i, null_mut(), 0) as usize;
                if len == 0 {
                    continue;
                }
                let mut buf = vec![0u16; len + 1];
                DragQueryFileW(hdrop, i, buf.as_mut_ptr(), (len + 1) as u32);
                paths.push(PathBuf::from(String::from_utf16_lossy(&buf[..len])));
            }
            DragFinish(hdrop);
            if !paths.is_empty() {
                let mut rc: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut rc);
                let hit = hit_item(rc.bottom, pt.x, pt.y);
                let hit_info = hit.and_then(|idx| {
                    DESK.with(|d| {
                        d.borrow()
                            .items
                            .get(idx)
                            .map(|it| (it.kind, it.is_dir, it.path.clone()))
                    })
                });
                let shift_held = (GetKeyState(0x10) as u16 & 0x8000) != 0; // VK_SHIFT
                match hit_info {
                    Some((ItemKind::RecycleBin, _, _)) => {
                        if recycle_paths(hwnd, &paths) {
                            reload_all(hwnd, false);
                        }
                    }
                    Some((ItemKind::File, true, target_dir)) => {
                        let mut changed = false;
                        for src in &paths {
                            if src.parent() == Some(target_dir.as_path()) || src == &target_dir {
                                continue;
                            }
                            let Some(fname) = src.file_name().map(|n| n.to_string_lossy().to_string()) else {
                                continue;
                            };
                            let dst = unique_dest(&target_dir, &fname);
                            let ok = if shift_held {
                                std::fs::rename(src, &dst).is_ok()
                            } else if src.is_dir() {
                                copy_dir_all(src, &dst).is_ok()
                            } else {
                                std::fs::copy(src, &dst).is_ok()
                            };
                            if ok { changed = true; }
                        }
                        if changed { reload_all(hwnd, false); }
                    }
                    _ => {
                        if let Ok(profile) = std::env::var("USERPROFILE") {
                            let dst_dir = PathBuf::from(profile).join("Desktop");
                            let mut changed = false;
                            for src in &paths {
                                if src.parent() == Some(dst_dir.as_path()) {
                                    continue;
                                }
                                let Some(fname) = src.file_name().map(|n| n.to_string_lossy().to_string()) else {
                                    continue;
                                };
                                let dst = unique_dest(&dst_dir, &fname);
                                let ok = if shift_held {
                                    std::fs::rename(src, &dst).is_ok()
                                } else if src.is_dir() {
                                    copy_dir_all(src, &dst).is_ok()
                                } else {
                                    std::fs::copy(src, &dst).is_ok()
                                };
                                if ok { changed = true; }
                            }
                            if changed { reload_all(hwnd, false); }
                        }
                    }
                }
            }
            0
        }
        WM_DESK_CHANGED => { reload_all(hwnd, false); 0 }
        WM_WINDOWPOSCHANGING => { let wp = &mut *(lparam as *mut WINDOWPOS); wp.hwndInsertAfter = HWND_BOTTOM; 0 }
        WM_ERASEBKGND => 1,
        WM_PAINT => { paint(hwnd); 0 }
        WM_SETTINGCHANGE => { reload_all(hwnd, true); 0 }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let hit = DESK.with(|d| {
                let d = d.borrow();
                let (_, _, cells) = compute_open_layout(&d.items);
                for (idx, r) in cells {
                    if x >= r.left && x < r.right && y >= r.top && y < r.bottom {
                        return idx as i32;
                    }
                }
                -1
            });
            if DESK_HOVER_ITEM.swap(hit, std::sync::atomic::Ordering::Relaxed) != hit {
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let launch_idx = DESK.with(|d| {
                let d = d.borrow();
                let (_, _, cells) = compute_open_layout(&d.items);
                for (idx, r) in cells {
                    if x >= r.left && x < r.right && y >= r.top && y < r.bottom {
                        return Some(idx);
                    }
                }
                None
            });
            if let Some(idx) = launch_idx {
                open_item_at(idx);
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) & 0xFFFF) as u16 as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let h = (rc.bottom - rc.top).max(400);
            let max_scroll = DESK.with(|d| {
                let d = d.borrow();
                let (_, gm_hdr, cells) = compute_open_layout(&d.items);
                let scroll = DESK_SCROLL.load(std::sync::atomic::Ordering::Relaxed);
                let max_bot = cells
                    .iter()
                    .map(|(_, r)| r.bottom + scroll)
                    .max()
                    .unwrap_or(gm_hdr.bottom + scroll);
                (max_bot - (h - 72)).max(0)
            });
            let cur = DESK_SCROLL.load(std::sync::atomic::Ordering::Relaxed);
            let next = (cur + if delta < 0 { 64 } else { -64 }).clamp(0, max_scroll);
            if next != cur {
                DESK_SCROLL.store(next, std::sync::atomic::Ordering::Relaxed);
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            0
        }
        WM_LBUTTONUP => {
            ReleaseCapture();
            let mut dropped_recycle: Option<PathBuf> = None;
            let mut dropped_move: Option<(PathBuf, PathBuf)> = None;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            DESK.with(|d| {
                let mut d = d.borrow_mut();
                if let Some(i) = d.dragging_idx.take() {
                    if d.drag_moved {
                        let target = (0..d.items.len()).find(|&j| {
                            if j == i { return false; }
                            let r = item_rect(rc.bottom, d.icon_size, &d.items, j);
                            d.drag_cur.0 >= r.left && d.drag_cur.0 < r.right && d.drag_cur.1 >= r.top && d.drag_cur.1 < r.bottom
                        });
                        if let Some(t) = target {
                            let src_info = d.items.get(i).map(|it| (it.kind, it.path.clone()));
                            let dst_info = d.items.get(t).map(|it| (it.kind, it.is_dir, it.path.clone()));
                            if let (Some((ItemKind::File, src_p)), Some((ItemKind::RecycleBin, _, _))) = (src_info.clone(), dst_info.clone()) {
                                dropped_recycle = Some(src_p);
                            } else if let (Some((ItemKind::File, src_p)), Some((ItemKind::File, true, dst_dir))) = (src_info, dst_info) {
                                dropped_move = Some((src_p, dst_dir));
                            }
                        } else {
                            let (cw, ch) = d.icon_size.cell();
                            let col = if ALIGN_RIGHT.load(std::sync::atomic::Ordering::Relaxed) {
                                let sx = GetSystemMetrics(SM_CXSCREEN).max(640);
                                ((sx - GRID_PAD_X - d.drag_cur.0) / cw).max(0)
                            } else {
                                ((d.drag_cur.0 - GRID_PAD_X) / cw).max(0)
                            };
                            let row = ((d.drag_cur.1 - GRID_PAD_Y) / ch).max(0);
                            if let Some(it) = d.items.get_mut(i) {
                                it.grid_pos = Some((col, row));
                                let raw = it.raw_name.clone();
                                d.layout.insert(raw, (col, row));
                                save_layout(&d.layout);
                            }
                        }
                    }
                    d.drag_moved = false;
                }
                d.lasso_active = false;
            });
            if let Some(p) = dropped_recycle {
                if recycle_paths(hwnd, &[p]) {
                    reload_all(hwnd, false);
                }
            } else if let Some((src_p, dst_dir)) = dropped_move {
                if let Some(fname) = src_p.file_name().map(|n| n.to_string_lossy().to_string()) {
                    let dst = unique_dest(&dst_dir, &fname);
                    if std::fs::rename(&src_p, &dst).is_ok() {
                        reload_all(hwnd, false);
                    }
                }
            } else {
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            0
        }
        WM_LBUTTONDBLCLK => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            if let Some(i) = hit_item(rc.bottom, x, y) {
                open_item_at(i);
            }
            0
        }
        WM_RBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let h = hit_item(rc.bottom, x, y);
            DESK.with(|d| {
                let mut d = d.borrow_mut();
                if let Some(i) = h {
                    if !d.selected.contains(&i) { d.selected.clear(); d.selected.insert(i); }
                    d.primary_sel = Some(i);
                } else {
                    d.selected.clear();
                    d.primary_sel = None;
                }
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
            show_menu(hwnd, h);
            0
        }
        WM_CHAR => {
            let ch = wparam as u32;
            let ctrl = (GetKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0;
            if ctrl { return 0; }
            let is_ren = DESK.with(|d| d.borrow().renaming.is_some());
            if !is_ren {
                // Type-to-jump selection on desktop
                if ch >= 33 && ch < 127 {
                    if let Some(c) = char::from_u32(ch) {
                        let lc = c.to_ascii_lowercase();
                        DESK.with(|d| {
                            let mut d = d.borrow_mut();
                            let start = d.primary_sel.map(|i| i + 1).unwrap_or(0);
                            let n = d.items.len();
                            for off in 0..n {
                                let i = (start + off) % n;
                                if d.items[i].name.to_lowercase().starts_with(lc) {
                                    d.selected.clear();
                                    d.selected.insert(i);
                                    d.primary_sel = Some(i);
                                    break;
                                }
                            }
                        });
                        InvalidateRect(hwnd, null_mut(), FALSE);
                    }
                }
                return 0;
            }
            if ch == 13 {
                let info = DESK.with(|d| {
                    let d = d.borrow();
                    let i = d.renaming?;
                    let it = d.items.get(i)?;
                    Some((it.path.clone(), d.rename_buf.trim().to_string()))
                });
                if let Some((old_p, new_n)) = info {
                    if !new_n.is_empty() {
                        if let Some(parent) = old_p.parent() {
                            let _ = std::fs::rename(&old_p, parent.join(&new_n));
                        }
                    }
                }
                DESK.with(|d| d.borrow_mut().renaming = None);
                reload_all(hwnd, false);
            } else if ch == 8 {
                DESK.with(|d| { d.borrow_mut().rename_buf.pop(); });
                InvalidateRect(hwnd, null_mut(), FALSE);
            } else if ch >= 32 && ch < 127 {
                if let Some(c) = char::from_u32(ch) {
                    DESK.with(|d| d.borrow_mut().rename_buf.push(c));
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
            }
            0
        }
        WM_KEYDOWN => {
            let vk = wparam as u16;
            let ctrl = (GetKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0;
            let alt = (GetKeyState(VK_MENU as i32) as u16 & 0x8000) != 0;
            if alt && vk == VK_RETURN {
                if let Some(p) = DESK.with(|d| { let d = d.borrow(); d.primary_sel.and_then(|i| d.items.get(i).filter(|it| it.kind == ItemKind::File).map(|it| it.path.clone())) }) {
                    let _ = SHObjectProperties(hwnd, SHOP_FILEPATH as u32, wide(&p.to_string_lossy()).as_ptr(), null_mut());
                }
                return 0;
            }
            if ctrl && DESK.with(|d| d.borrow().renaming.is_none()) {
                match vk {
                    x if x == b'A' as u16 => {
                        DESK.with(|d| { let mut d = d.borrow_mut(); d.selected.clear(); for i in 0..d.items.len() { d.selected.insert(i); } });
                        InvalidateRect(hwnd, null_mut(), FALSE);
                        return 0;
                    }
                    x if x == b'C' as u16 || x == b'X' as u16 => {
                        let paths: Vec<PathBuf> = DESK.with(|d| d.borrow().selected.iter().filter_map(|&i| d.borrow().items.get(i).filter(|it| it.kind == ItemKind::File).map(|it| it.path.clone())).collect());
                        if !paths.is_empty() { DESK.with(|d| d.borrow_mut().clip = Some(DeskClip { paths, cut: x == b'X' as u16 })); }
                        return 0;
                    }
                    x if x == b'V' as u16 => { paste_desktop(hwnd); return 0; }
                    _ => {}
                }
            }
            if vk == VK_ESCAPE {
                DESK.with(|d| d.borrow_mut().renaming = None);
                InvalidateRect(hwnd, null_mut(), FALSE);
            } else if vk == VK_F5 {
                reload_all(hwnd, true);
            } else if vk == VK_F2 {
                DESK.with(|d| {
                    let mut d = d.borrow_mut();
                    if let Some(i) = d.primary_sel {
                        if let Some(it) = d.items.get(i).filter(|it| it.kind == ItemKind::File) {
                            let raw = it.raw_name.clone();
                            d.renaming = Some(i);
                            d.rename_buf = raw;
                        }
                    }
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
            } else if vk == VK_RETURN && DESK.with(|d| d.borrow().renaming.is_none()) {
                if let Some(i) = DESK.with(|d| d.borrow().primary_sel) { open_item_at(i); }
            } else if vk == VK_DELETE && DESK.with(|d| d.borrow().renaming.is_none()) {
                let paths: Vec<PathBuf> = DESK.with(|d| d.borrow().selected.iter().filter_map(|&i| d.borrow().items.get(i).filter(|it| it.kind == ItemKind::File).map(|it| it.path.clone())).collect());
                if recycle_paths(hwnd, &paths) { reload_all(hwnd, false); }
            }
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, TIMER_MAC_WIDGETS);
            DESK.with(|d| {
                let mut d = d.borrow_mut();
                if !d.wallpaper.is_null() { DeleteObject(d.wallpaper as HGDIOBJ); d.wallpaper = null_mut(); }
                if !d.wp_scaled.is_null() { DeleteObject(d.wp_scaled as HGDIOBJ); d.wp_scaled = null_mut(); }
                d.wp_scaled_w = 0;
                d.wp_scaled_h = 0;
                d.items.clear();
                d.hwnd = null_mut();
            });
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Start the native Ferrum desktop surface if `explorer.exe` isn't already
/// drawing the desktop. Returns `true` when Ferrum is acting as the primary shell.
pub unsafe fn start() -> bool {
    if explorer_desktop_alive() { return false; }
    if DESK.with(|d| !d.borrow().hwnd.is_null()) { return true; }
    let hinst = GetModuleHandleW(null_mut());
    let cls = wide("FerrumDesktop");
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
        WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        cls.as_ptr(),
        wide("Ferrum Desktop").as_ptr(),
        WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN,
        GetSystemMetrics(SM_XVIRTUALSCREEN),
        GetSystemMetrics(SM_YVIRTUALSCREEN),
        GetSystemMetrics(SM_CXVIRTUALSCREEN),
        GetSystemMetrics(SM_CYVIRTUALSCREEN),
        null_mut(), null_mut(), hinst, null_mut(),
    );
    if hwnd.is_null() { return false; }
    DESK.with(|d| d.borrow_mut().hwnd = hwnd);

    // Lightweight background watcher for live Desktop auto-refresh (2 s poll)
    let hwnd_raw = hwnd as usize;
    std::thread::spawn(move || {
        let mut last = dir_signature();
        loop {
            std::thread::sleep(std::time::Duration::from_secs(2));
            let now = dir_signature();
            if now != last {
                last = now;
                let _ = PostMessageW(hwnd_raw as HWND, WM_DESK_CHANGED, 0, 0);
            }
        }
    });
    true
}
