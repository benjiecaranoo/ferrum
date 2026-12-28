//! Ultra-lightweight native desktop surface for Ferrum when `explorer.exe` is
//! not running. Renders the user's real wallpaper (via built-in `gdiplus.dll`)
//! and interactive Desktop icons (`%USERPROFILE%\Desktop` + Public Desktop)
//! with real `.url` game/app icons, context menu, Recycle Bin delete, and F5 refresh.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY_CURRENT_USER, KEY_READ,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_DELETE, VK_F5, VK_RETURN};
use windows_sys::Win32::UI::Shell::{
    ExtractIconExW, SHFileOperationW, SHGetFileInfoW, ShellExecuteW, FOF_ALLOWUNDO,
    FOF_NOCONFIRMATION, FOF_SILENT, FO_DELETE, SHFILEINFOW, SHFILEOPSTRUCTW, SHGFI_ICON,
    SHGFI_LARGEICON,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::wide;

const CELL_W: i32 = 96;
const CELL_H: i32 = 104;
const GRID_PAD_X: i32 = 14;
const GRID_PAD_Y: i32 = 14;

const CMD_OPEN: usize = 1;
const CMD_OPEN_LOC: usize = 2;
const CMD_COPY_PATH: usize = 3;
const CMD_DELETE: usize = 4;
const CMD_FILES: usize = 5;
const CMD_TERMINAL: usize = 6;
const CMD_NEW_FOLDER: usize = 7;
const CMD_REFRESH: usize = 8;
const CMD_WALLPAPER: usize = 9;
const CMD_DISPLAY: usize = 10;

#[repr(C)]
struct GdiplusStartupInput {
    version: u32,
    debug_event_callback: *mut core::ffi::c_void,
    suppress_background_thread: i32,
    suppress_external_codecs: i32,
}

#[link(name = "gdiplus")]
extern "system" {
    fn GdiplusStartup(
        token: *mut usize,
        input: *const GdiplusStartupInput,
        output: *mut core::ffi::c_void,
    ) -> i32;
    fn GdiplusShutdown(token: usize);
    fn GdipCreateBitmapFromFile(
        filename: *const u16,
        bitmap: *mut *mut core::ffi::c_void,
    ) -> i32;
    fn GdipCreateHBITMAPFromBitmap(
        bitmap: *mut core::ffi::c_void,
        hbm_return: *mut HBITMAP,
        background: u32,
    ) -> i32;
    fn GdipDisposeImage(image: *mut core::ffi::c_void) -> i32;
}

struct DesktopItem {
    name: String,
    path: PathBuf,
    is_dir: bool,
    icon: HICON,
}

struct DeskState {
    hwnd: HWND,
    wallpaper: HBITMAP,
    wp_w: i32,
    wp_h: i32,
    items: Vec<DesktopItem>,
    selected: Option<usize>,
    hover: Option<usize>,
}

thread_local! {
    static DESK: RefCell<DeskState> = RefCell::new(DeskState {
        hwnd: null_mut(),
        wallpaper: null_mut(),
        wp_w: 0,
        wp_h: 0,
        items: Vec::new(),
        selected: None,
        hover: None,
    });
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
    let ok = RegQueryValueExW(
        hkey,
        wide("WallPaper").as_ptr(),
        null_mut(),
        null_mut(),
        buf.as_mut_ptr() as *mut u8,
        &mut bytes,
    );
    RegCloseKey(hkey);
    if ok == 0 && bytes >= 2 {
        let len = (bytes as usize / 2).min(buf.len());
        let s = String::from_utf16_lossy(&buf[..len]).trim_end_matches('\0').trim().to_string();
        if !s.is_empty() {
            let p = PathBuf::from(s);
            if p.exists() {
                return Some(p);
            }
        }
    }
    None
}

unsafe fn load_wallpaper_bmp(path: &Path) -> (HBITMAP, i32, i32) {
    let input = GdiplusStartupInput {
        version: 1,
        debug_event_callback: null_mut(),
        suppress_background_thread: 0,
        suppress_external_codecs: 0,
    };
    let mut token: usize = 0;
    if GdiplusStartup(&mut token, &input, null_mut()) != 0 {
        return (null_mut(), 0, 0);
    }
    let mut gp_bmp: *mut core::ffi::c_void = null_mut();
    let mut hbm: HBITMAP = null_mut();
    if GdipCreateBitmapFromFile(wide(&path.to_string_lossy()).as_ptr(), &mut gp_bmp) == 0 && !gp_bmp.is_null() {
        let _ = GdipCreateHBITMAPFromBitmap(gp_bmp, &mut hbm, 0xFF101824);
        let _ = GdipDisposeImage(gp_bmp);
    }
    GdiplusShutdown(token);
    if hbm.is_null() {
        return (null_mut(), 0, 0);
    }
    let mut bm: BITMAP = std::mem::zeroed();
    if GetObjectW(hbm as HGDIOBJ, std::mem::size_of::<BITMAP>() as i32, &mut bm as *mut BITMAP as *mut core::ffi::c_void) > 0 {
        (hbm, bm.bmWidth, bm.bmHeight)
    } else {
        DeleteObject(hbm as HGDIOBJ);
        (null_mut(), 0, 0)
    }
}

/// Parse `IconFile=` / `IconIndex=` from `.url` internet/Steam game shortcuts.
unsafe fn load_url_icon(path: &Path) -> HICON {
    let Ok(text) = std::fs::read_to_string(path) else { return null_mut(); };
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
    let Some(file) = icon_file else { return null_mut(); };
    if !Path::new(&file).exists() {
        return null_mut();
    }
    let mut large: HICON = null_mut();
    let count = ExtractIconExW(wide(&file).as_ptr(), icon_index, &mut large, null_mut(), 1);
    if count > 0 && !large.is_null() {
        return large;
    }
    let mut sfi: SHFILEINFOW = std::mem::zeroed();
    if SHGetFileInfoW(wide(&file).as_ptr(), 0, &mut sfi, std::mem::size_of::<SHFILEINFOW>() as u32, SHGFI_ICON | SHGFI_LARGEICON) != 0 {
        sfi.hIcon
    } else {
        null_mut()
    }
}

unsafe fn load_desktop_items() -> Vec<DesktopItem> {
    let mut dirs = Vec::new();
    if let Ok(profile) = std::env::var("USERPROFILE") {
        dirs.push(PathBuf::from(profile).join("Desktop"));
    }
    dirs.push(PathBuf::from("C:\\Users\\Public\\Desktop"));

    let mut items = Vec::new();
    for dir in dirs {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for ent in rd.flatten() {
            let path = ent.path();
            let raw_name = ent.file_name().to_string_lossy().to_string();
            let lower = raw_name.to_lowercase();
            if lower == "desktop.ini" || lower.starts_with('.') {
                continue;
            }
            let Ok(md) = ent.metadata() else { continue };
            let is_dir = md.is_dir();
            let is_url = lower.ends_with(".url");
            let display = if lower.ends_with(".lnk") || is_url {
                raw_name[..raw_name.len() - 4].to_string()
            } else {
                raw_name
            };
            let mut icon = if is_url { load_url_icon(&path) } else { null_mut() };
            if icon.is_null() {
                let mut sfi: SHFILEINFOW = std::mem::zeroed();
                if SHGetFileInfoW(
                    wide(&path.to_string_lossy()).as_ptr(),
                    0,
                    &mut sfi,
                    std::mem::size_of::<SHFILEINFOW>() as u32,
                    SHGFI_ICON | SHGFI_LARGEICON,
                ) != 0
                {
                    icon = sfi.hIcon;
                }
            }
            items.push(DesktopItem { name: display, path, is_dir, icon });
        }
    }
    items.sort_by(|a, b| match (a.is_dir, b.is_dir) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
    });
    items
}

fn item_rect(h: i32, idx: usize) -> RECT {
    let rows = ((h - GRID_PAD_Y * 2 - 56) / CELL_H).max(1) as usize;
    let col = (idx / rows) as i32;
    let row = (idx % rows) as i32;
    let left = GRID_PAD_X + col * CELL_W;
    let top = GRID_PAD_Y + row * CELL_H;
    RECT { left, top, right: left + CELL_W - 6, bottom: top + CELL_H - 4 }
}

fn hit_item(h: i32, x: i32, y: i32) -> Option<usize> {
    DESK.with(|d| {
        let d = d.borrow();
        for i in 0..d.items.len() {
            let r = item_rect(h, i);
            if x >= r.left && x < r.right && y >= r.top && y < r.bottom {
                return Some(i);
            }
        }
        None
    })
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

unsafe fn recycle_item(hwnd: HWND, path: &Path) -> bool {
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

unsafe fn reload_all(hwnd: HWND) {
    let (wp, w, h) = read_wallpaper_path()
        .map(|p| load_wallpaper_bmp(&p))
        .unwrap_or((null_mut(), 0, 0));
    let items = load_desktop_items();
    DESK.with(|d| {
        let mut d = d.borrow_mut();
        if !d.wallpaper.is_null() { DeleteObject(d.wallpaper as HGDIOBJ); }
        for old in d.items.drain(..) {
            if !old.icon.is_null() { let _ = DestroyIcon(old.icon); }
        }
        d.wallpaper = wp;
        d.wp_w = w;
        d.wp_h = h;
        d.items = items;
        d.selected = None;
    });
    InvalidateRect(hwnd, null_mut(), FALSE);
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

    let font = CreateFontW(
        -12, 0, 0, 0, 400, 0, 0, 0,
        DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32,
        CLEARTYPE_QUALITY as u32, DEFAULT_PITCH as u32, wide("Segoe UI").as_ptr(),
    );

    DESK.with(|d| {
        let d = d.borrow();
        if !d.wallpaper.is_null() && d.wp_w > 0 && d.wp_h > 0 {
            let src_dc = CreateCompatibleDC(mem);
            let old_s = SelectObject(src_dc, d.wallpaper as HGDIOBJ);
            let scale = (w as f64 / d.wp_w as f64).max(h as f64 / d.wp_h as f64);
            let crop_w = (w as f64 / scale).round() as i32;
            let crop_h = (h as f64 / scale).round() as i32;
            let sx = ((d.wp_w - crop_w) / 2).max(0);
            let sy = ((d.wp_h - crop_h) / 2).max(0);
            SetStretchBltMode(mem, HALFTONE as i32);
            StretchBlt(mem, 0, 0, w, h, src_dc, sx, sy, crop_w, crop_h, SRCCOPY);
            SelectObject(src_dc, old_s);
            DeleteDC(src_dc);
        } else {
            let bg = CreateSolidBrush(0x00241810);
            FillRect(mem, &rc, bg);
            DeleteObject(bg as HGDIOBJ);
        }

        let of = SelectObject(mem, font as HGDIOBJ);
        SetBkMode(mem, TRANSPARENT as i32);

        for (i, item) in d.items.iter().enumerate() {
            let r = item_rect(h, i);
            let is_sel = d.selected == Some(i);
            let is_hov = d.hover == Some(i);
            if is_sel || is_hov {
                let col = if is_sel { 0x00523A24 } else { 0x003A2E22 };
                let bc = if is_sel { 0x00FFA050 } else { 0x00786858 };
                let br = CreateSolidBrush(col);
                let pen = CreatePen(PS_SOLID, 1, bc);
                let ob = SelectObject(mem, br as HGDIOBJ);
                let op = SelectObject(mem, pen as HGDIOBJ);
                Rectangle(mem, r.left, r.top, r.right, r.bottom);
                SelectObject(mem, op);
                SelectObject(mem, ob);
                DeleteObject(br as HGDIOBJ);
                DeleteObject(pen as HGDIOBJ);
            }
            if !item.icon.is_null() {
                let ix = r.left + (r.right - r.left - 32) / 2;
                let iy = r.top + 8;
                DrawIconEx(mem, ix, iy, item.icon, 32, 32, 0, null_mut(), DI_NORMAL);
            }
            let lbl = wide(&item.name);
            let mut sh_r = RECT { left: r.left + 3, top: r.top + 45, right: r.right - 1, bottom: r.bottom - 1 };
            SetTextColor(mem, 0x00000000);
            DrawTextW(mem, lbl.as_ptr(), lbl.len() as i32 - 1, &mut sh_r, DT_CENTER | DT_WORDBREAK | DT_END_ELLIPSIS | DT_NOPREFIX);
            let mut tx_r = RECT { left: r.left + 2, top: r.top + 44, right: r.right - 2, bottom: r.bottom - 2 };
            SetTextColor(mem, 0x00FFFFFF);
            DrawTextW(mem, lbl.as_ptr(), lbl.len() as i32 - 1, &mut tx_r, DT_CENTER | DT_WORDBREAK | DT_END_ELLIPSIS | DT_NOPREFIX);
        }

        SelectObject(mem, of);
    });

    BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
    DeleteObject(font as HGDIOBJ);
    SelectObject(mem, old_bmp);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem);
    EndPaint(hwnd, &ps);
}

unsafe fn show_menu(hwnd: HWND, idx: Option<usize>) {
    let menu = CreatePopupMenu();
    if menu.is_null() { return; }
    if idx.is_some() {
        AppendMenuW(menu, MF_STRING, CMD_OPEN, wide("Open").as_ptr());
        AppendMenuW(menu, MF_STRING, CMD_OPEN_LOC, wide("Open folder in Ferrum Files").as_ptr());
        AppendMenuW(menu, MF_STRING, CMD_COPY_PATH, wide("Copy path").as_ptr());
        AppendMenuW(menu, MF_STRING, CMD_DELETE, wide("Move to Recycle Bin").as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    }
    AppendMenuW(menu, MF_STRING, CMD_FILES, wide("Open Ferrum Files").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_TERMINAL, wide("Open terminal here").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_NEW_FOLDER, wide("New folder").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(menu, MF_STRING, CMD_REFRESH, wide("Refresh  (F5)").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_DISPLAY, wide("Display settings").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_WALLPAPER, wide("Personalize").as_ptr());

    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, null_mut()) as usize;
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);

    let item_path = idx.and_then(|i| DESK.with(|d| d.borrow().items.get(i).map(|it| (it.path.clone(), it.is_dir))));
    match cmd {
        CMD_OPEN => if let Some((p, _)) = item_path { crate::util::launch(&p.to_string_lossy()); },
        CMD_OPEN_LOC => if let Some((p, is_dir)) = item_path {
            let dir = if is_dir { p } else { p.parent().map(|pp| pp.to_path_buf()).unwrap_or_else(|| PathBuf::from("C:\\")) };
            if let Some(exe) = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("winrust-explorer.exe"))).filter(|e| e.exists()) {
                let _ = std::process::Command::new(exe).arg(dir).spawn();
            }
        },
        CMD_COPY_PATH => if let Some((p, _)) = item_path { copy_text(&p.to_string_lossy()); },
        CMD_DELETE => if let Some((p, _)) = item_path {
            if recycle_item(hwnd, &p) { reload_all(hwnd); }
        },
        CMD_FILES => crate::launch_winrust_explorer(),
        CMD_TERMINAL => if let Ok(profile) = std::env::var("USERPROFILE") {
            let d = format!("{}\\Desktop", profile);
            ShellExecuteW(null_mut(), wide("open").as_ptr(), wide("cmd.exe").as_ptr(), null_mut(), wide(&d).as_ptr(), SW_SHOWNORMAL);
        },
        CMD_NEW_FOLDER => if let Ok(profile) = std::env::var("USERPROFILE") {
            let dir = PathBuf::from(profile).join("Desktop");
            let mut name = "New folder".to_string();
            let mut n = 2;
            while dir.join(&name).exists() { name = format!("New folder ({})", n); n += 1; }
            let _ = std::fs::create_dir(dir.join(&name));
            reload_all(hwnd);
        },
        CMD_REFRESH => reload_all(hwnd),
        CMD_DISPLAY => crate::util::open_uri("ms-settings:display"),
        CMD_WALLPAPER => crate::util::open_uri("ms-settings:personalization-background"),
        _ => {}
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            reload_all(hwnd);
            SetWindowPos(hwnd, HWND_BOTTOM, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            0
        }
        WM_WINDOWPOSCHANGING => {
            let wp = &mut *(lparam as *mut WINDOWPOS);
            wp.hwndInsertAfter = HWND_BOTTOM;
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => { paint(hwnd); 0 }
        WM_SETTINGCHANGE => { reload_all(hwnd); 0 }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let h = hit_item(rc.bottom, x, y);
            let changed = DESK.with(|d| { let mut d = d.borrow_mut(); if d.hover != h { d.hover = h; true } else { false } });
            if changed { InvalidateRect(hwnd, null_mut(), FALSE); }
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let h = hit_item(rc.bottom, x, y);
            DESK.with(|d| d.borrow_mut().selected = h);
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_LBUTTONDBLCLK => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            if let Some(i) = hit_item(rc.bottom, x, y) {
                if let Some(p) = DESK.with(|d| d.borrow().items.get(i).map(|it| it.path.clone())) {
                    crate::util::launch(&p.to_string_lossy());
                }
            }
            0
        }
        WM_RBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let h = hit_item(rc.bottom, x, y);
            DESK.with(|d| d.borrow_mut().selected = h);
            InvalidateRect(hwnd, null_mut(), FALSE);
            show_menu(hwnd, h);
            0
        }
        WM_KEYDOWN => {
            let vk = wparam as u16;
            if vk == VK_F5 {
                reload_all(hwnd);
            } else if vk == VK_RETURN {
                if let Some(p) = DESK.with(|d| { let d = d.borrow(); d.selected.and_then(|i| d.items.get(i).map(|it| it.path.clone())) }) {
                    crate::util::launch(&p.to_string_lossy());
                }
            } else if vk == VK_DELETE {
                if let Some(p) = DESK.with(|d| { let d = d.borrow(); d.selected.and_then(|i| d.items.get(i).map(|it| it.path.clone())) }) {
                    if recycle_item(hwnd, &p) { reload_all(hwnd); }
                }
            }
            0
        }
        WM_DESTROY => {
            DESK.with(|d| {
                let mut d = d.borrow_mut();
                if !d.wallpaper.is_null() { DeleteObject(d.wallpaper as HGDIOBJ); d.wallpaper = null_mut(); }
                for it in d.items.drain(..) { if !it.icon.is_null() { let _ = DestroyIcon(it.icon); } }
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
    if explorer_desktop_alive() {
        return false;
    }
    let already = DESK.with(|d| !d.borrow().hwnd.is_null());
    if already {
        return true;
    }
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

    let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
    let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
    let w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
    let h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        cls.as_ptr(),
        wide("Ferrum Desktop").as_ptr(),
        WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN,
        x, y, w, h,
        null_mut(), null_mut(), hinst, null_mut(),
    );
    if !hwnd.is_null() {
        DESK.with(|d| d.borrow_mut().hwnd = hwnd);
        true
    } else {
        false
    }
}
