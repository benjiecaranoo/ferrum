#![windows_subsystem = "windows"]
#![allow(non_snake_case)]

//! winrust-store: Lightweight native Win32 Ferrum App Store backed by `winget`.
//! Search, install, and upgrade real Windows apps with zero `explorer.exe` dependency.

#[path = "../../rim.rs"]
mod rim;

use std::cell::RefCell;
use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY_CURRENT_USER, KEY_READ,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_RETURN,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_STORE_RESULTS: u32 = WM_APP + 0x61;
const WM_STORE_DONE: u32 = WM_APP + 0x62;

const HDR_H: i32 = 72;
const ROW_H: i32 = 52;
const FOOTER_H: i32 = 40;
const ID_SEARCH_EDIT: isize = 201;

const HIT_NONE: i32 = -1;
const HIT_SEARCH: i32 = -2;
const HIT_UPGRADE_ALL: i32 = -3;
const HIT_FEATURED: i32 = -4;

#[derive(Clone)]
struct AppItem {
    name: String,
    id: String,
    version: String,
}

#[derive(Clone, Copy)]
struct Palette {
    bg: u32,
    card: u32,
    hov: u32,
    border: u32,
    text: u32,
    dim: u32,
    accent: u32,
}

struct StoreState {
    items: Vec<AppItem>,
    hover: i32,
    scroll: i32,
    busy: bool,
    status: String,
    edit_hwnd: HWND,
    pal: Palette,
}

thread_local! {
    static STATE: RefCell<StoreState> = RefCell::new(StoreState {
        items: featured_apps(),
        hover: HIT_NONE,
        scroll: 0,
        busy: false,
        status: "Showing popular apps  ·  Type above to search winget".to_string(),
        edit_hwnd: null_mut(),
        pal: palette_for(true),
    });
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn featured_apps() -> Vec<AppItem> {
    vec![
        ("Visual Studio Code", "Microsoft.VisualStudioCode", "Developer"),
        ("Google Chrome", "Google.Chrome", "Browser"),
        ("Brave Browser", "Brave.Brave", "Browser"),
        ("Discord", "Discord.Discord", "Communication"),
        ("Spotify", "Spotify.Spotify", "Media"),
        ("Git", "Git.Git", "Developer"),
        ("7-Zip", "7zip.7zip", "Utilities"),
        ("VLC media player", "VideoLAN.VLC", "Media"),
        ("OBS Studio", "OBSProject.OBSStudio", "Streaming"),
        ("Notepad++", "Notepad++.Notepad++", "Editor"),
        ("PowerToys", "Microsoft.PowerToys", "Utilities"),
        ("Windows Terminal", "Microsoft.WindowsTerminal", "Terminal"),
    ]
    .into_iter()
    .map(|(n, id, cat)| AppItem {
        name: n.to_string(),
        id: id.to_string(),
        version: cat.to_string(),
    })
    .collect()
}

unsafe fn is_dark_theme() -> bool {
    let mut hkey = null_mut();
    if RegOpenKeyExW(
        HKEY_CURRENT_USER,
        wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize").as_ptr(),
        0,
        KEY_READ,
        &mut hkey,
    ) != 0
    {
        return true;
    }
    let mut val = 0u32;
    let mut sz = 4u32;
    let mut ty = 0u32;
    let ok = RegQueryValueExW(
        hkey,
        wide("AppsUseLightTheme").as_ptr(),
        null_mut(),
        &mut ty,
        &mut val as *mut u32 as *mut u8,
        &mut sz,
    );
    RegCloseKey(hkey);
    ok != 0 || val == 0
}

fn palette_for(dark: bool) -> Palette {
    if dark {
        Palette {
            bg: rgb(22, 23, 28),
            card: rgb(32, 34, 42),
            hov: rgb(44, 47, 58),
            border: rgb(56, 60, 74),
            text: rgb(242, 244, 248),
            dim: rgb(156, 162, 178),
            accent: rgb(198, 108, 62),
        }
    } else {
        Palette {
            bg: rgb(244, 245, 248),
            card: rgb(255, 255, 255),
            hov: rgb(232, 236, 244),
            border: rgb(212, 218, 228),
            text: rgb(24, 26, 32),
            dim: rgb(96, 104, 118),
            accent: rgb(186, 96, 52),
        }
    }
}

unsafe fn apply_theme(hwnd: HWND) {
    let dark = is_dark_theme();
    STATE.with(|s| s.borrow_mut().pal = palette_for(dark));
    let flag: i32 = if dark { 1 } else { 0 };
    let _ = DwmSetWindowAttribute(hwnd, 20, &flag as *const i32 as *const c_void, 4);
    let backdrop: i32 = 4;
    let _ = DwmSetWindowAttribute(hwnd, 38, &backdrop as *const i32 as *const c_void, 4);
    let border = rim::dwm_border_color();
    let _ = DwmSetWindowAttribute(hwnd, 34, &border as *const u32 as *const c_void, 4);
}

fn parse_winget_search(stdout: &str) -> Vec<AppItem> {
    let mut out = Vec::new();
    let mut header_seen = false;
    let mut id_col = 0usize;
    let mut ver_col = 0usize;
    for raw in stdout.lines() {
        let line = raw.trim_end();
        if line.is_empty() {
            continue;
        }
        if !header_seen {
            if line.starts_with("Name") && line.contains("Id") {
                id_col = line.find("Id").unwrap_or(0);
                ver_col = line.find("Version").unwrap_or(line.len());
                header_seen = true;
            }
            continue;
        }
        if line.starts_with('-') {
            continue;
        }
        if line.len() <= id_col {
            continue;
        }
        let name = line.get(0..id_col).unwrap_or("").trim().to_string();
        let rest_end = ver_col.min(line.len());
        let id = line
            .get(id_col..rest_end)
            .unwrap_or("")
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_string();
        let version = line
            .get(rest_end..)
            .unwrap_or("")
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_string();
        if !name.is_empty() && !id.is_empty() {
            out.push(AppItem { name, id, version });
            if out.len() >= 40 {
                break;
            }
        }
    }
    out
}

unsafe fn get_query_text(edit: HWND) -> String {
    if edit.is_null() {
        return String::new();
    }
    let len = GetWindowTextLengthW(edit) as usize;
    if len == 0 {
        return String::new();
    }
    let mut buf = vec![0u16; len + 1];
    GetWindowTextW(edit, buf.as_mut_ptr(), (len + 1) as i32);
    String::from_utf16_lossy(&buf[..len]).trim().to_string()
}

unsafe fn run_search(hwnd: HWND) {
    let (edit, busy) = STATE.with(|s| {
        let s = s.borrow();
        (s.edit_hwnd, s.busy)
    });
    if busy {
        return;
    }
    let q = get_query_text(edit);
    if q.is_empty() {
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            s.items = featured_apps();
            s.scroll = 0;
            s.status = "Showing popular apps  ·  Type above to search winget".to_string();
        });
        InvalidateRect(hwnd, null_mut(), FALSE);
        return;
    }
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.busy = true;
        s.status = format!("Searching winget for \"{}\"…", q);
    });
    InvalidateRect(hwnd, null_mut(), FALSE);

    let hw = hwnd as usize;
    std::thread::spawn(move || {
        let res = Command::new("winget")
            .args([
                "search",
                "--query",
                &q,
                "--source",
                "winget",
                "--accept-source-agreements",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        let items = match res {
            Ok(out) => {
                let txt = String::from_utf8_lossy(&out.stdout);
                parse_winget_search(&txt)
            }
            Err(_) => Vec::new(),
        };
        let ptr = Box::into_raw(Box::new((q, items)));
        let h = hw as HWND;
        if IsWindow(h) != 0 {
            PostMessageW(h, WM_STORE_RESULTS, 0, ptr as LPARAM);
        } else {
            let _ = Box::from_raw(ptr);
        }
    });
}

unsafe fn run_install(hwnd: HWND, id: String, name: String) {
    if STATE.with(|s| s.borrow().busy) {
        return;
    }
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.busy = true;
        s.status = format!("Installing {} ({}) via winget…", name, id);
    });
    InvalidateRect(hwnd, null_mut(), FALSE);

    let hw = hwnd as usize;
    std::thread::spawn(move || {
        let ok = Command::new("winget")
            .args([
                "install",
                "--id",
                &id,
                "--exact",
                "--source",
                "winget",
                "--accept-package-agreements",
                "--accept-source-agreements",
                "--silent",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        let msg = if ok {
            format!("Installed {} successfully!", name)
        } else {
            format!("Install finished with notice for {} (may already be installed)", name)
        };
        let ptr = Box::into_raw(Box::new((ok, msg)));
        let h = hw as HWND;
        if IsWindow(h) != 0 {
            PostMessageW(h, WM_STORE_DONE, 0, ptr as LPARAM);
        } else {
            let _ = Box::from_raw(ptr);
        }
    });
}

unsafe fn run_upgrade_all(hwnd: HWND) {
    if STATE.with(|s| s.borrow().busy) {
        return;
    }
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.busy = true;
        s.status = "Upgrading all installed apps via winget…".to_string();
    });
    InvalidateRect(hwnd, null_mut(), FALSE);

    let hw = hwnd as usize;
    std::thread::spawn(move || {
        let ok = Command::new("winget")
            .args([
                "upgrade",
                "--all",
                "--accept-package-agreements",
                "--accept-source-agreements",
                "--silent",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        let msg = if ok {
            "All apps upgraded!".to_string()
        } else {
            "Upgrade check complete (no updates pending or elevated prompt needed)".to_string()
        };
        let ptr = Box::into_raw(Box::new((ok, msg)));
        let h = hw as HWND;
        if IsWindow(h) != 0 {
            PostMessageW(h, WM_STORE_DONE, 0, ptr as LPARAM);
        } else {
            let _ = Box::from_raw(ptr);
        }
    });
}

fn header_btns(w: i32) -> (RECT, RECT, RECT) {
    let search_r = RECT { left: w - 294, top: 20, right: w - 206, bottom: 52 };
    let feat_r = RECT { left: w - 198, top: 20, right: w - 118, bottom: 52 };
    let upg_r = RECT { left: w - 110, top: 20, right: w - 16, bottom: 52 };
    (search_r, feat_r, upg_r)
}

fn row_install_btn(r: &RECT) -> RECT {
    RECT {
        left: r.right - 96,
        top: r.top + 10,
        right: r.right - 12,
        bottom: r.bottom - 10,
    }
}

fn pt_in(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn hit_test(w: i32, h: i32, x: i32, y: i32) -> i32 {
    let (search_r, feat_r, upg_r) = header_btns(w);
    if pt_in(&search_r, x, y) { return HIT_SEARCH; }
    if pt_in(&feat_r, x, y) { return HIT_FEATURED; }
    if pt_in(&upg_r, x, y) { return HIT_UPGRADE_ALL; }
    let list_top = HDR_H + 6;
    let list_bot = h - FOOTER_H;
    if y >= list_top && y < list_bot && x >= 16 && x < w - 16 {
        let (scroll, len) = STATE.with(|s| {
            let s = s.borrow();
            (s.scroll, s.items.len() as i32)
        });
        let idx = (y - list_top) / ROW_H + scroll;
        if idx >= 0 && idx < len {
            return idx;
        }
    }
    HIT_NONE
}

unsafe fn round_fill(dc: HDC, r: &RECT, rad: i32, fill: u32, border: Option<u32>) {
    let br = CreateSolidBrush(fill);
    let pen = match border {
        Some(c) => CreatePen(PS_SOLID, 1, c),
        None => GetStockObject(NULL_PEN) as HPEN,
    };
    let ob = SelectObject(dc, br as HGDIOBJ);
    let op = SelectObject(dc, pen as HGDIOBJ);
    RoundRect(dc, r.left, r.top, r.right + 1, r.bottom + 1, rad * 2, rad * 2);
    SelectObject(dc, op);
    SelectObject(dc, ob);
    DeleteObject(br as HGDIOBJ);
    if border.is_some() { DeleteObject(pen as HGDIOBJ); }
}

unsafe fn draw_txt(dc: HDC, s: &str, r: &RECT, f: HFONT, col: u32, flags: u32) {
    let of = SelectObject(dc, f as HGDIOBJ);
    SetTextColor(dc, col);
    SetBkMode(dc, TRANSPARENT as i32);
    let w = wide(s);
    let mut rr = *r;
    DrawTextW(dc, w.as_ptr(), w.len() as i32 - 1, &mut rr, flags | DT_NOPREFIX);
    SelectObject(dc, of);
}

unsafe fn make_font(px: i32, weight: i32, face: &str) -> HFONT {
    CreateFontW(
        -px, 0, 0, 0, weight, 0, 0, 0,
        DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32,
        6, DEFAULT_PITCH as u32, wide(face).as_ptr(),
    )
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
    let old_b = SelectObject(mem, bmp as HGDIOBJ);

    let f_title = make_font(15, 700, "Segoe UI Variable Display");
    let f_body = make_font(13, 600, "Segoe UI Variable Text");
    let f_sub = make_font(11, 400, "Segoe UI Variable Text");

    STATE.with(|s| {
        let s = s.borrow();
        let pal = s.pal;
        let bg_br = CreateSolidBrush(pal.bg);
        FillRect(mem, &rc, bg_br);
        DeleteObject(bg_br as HGDIOBJ);

        draw_txt(
            mem,
            "Ferrum Store",
            &RECT { left: 18, top: 20, right: 150, bottom: 52 },
            f_title,
            pal.text,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT,
        );

        let (search_r, feat_r, upg_r) = header_btns(w);
        round_fill(mem, &search_r, 6, if s.hover == HIT_SEARCH { pal.hov } else { pal.accent }, None);
        draw_txt(mem, "Search", &search_r, f_body, rgb(255, 255, 255), DT_SINGLELINE | DT_VCENTER | DT_CENTER);

        round_fill(mem, &feat_r, 6, if s.hover == HIT_FEATURED { pal.hov } else { pal.card }, Some(pal.border));
        draw_txt(mem, "Popular", &feat_r, f_body, pal.text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

        round_fill(mem, &upg_r, 6, if s.hover == HIT_UPGRADE_ALL { pal.hov } else { pal.card }, Some(pal.border));
        draw_txt(mem, "Upgrade All", &upg_r, f_body, pal.text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

        let list_top = HDR_H + 6;
        let list_bot = h - FOOTER_H;
        for (idx, item) in s.items.iter().enumerate().skip(s.scroll.max(0) as usize) {
            let y = list_top + (idx as i32 - s.scroll) * ROW_H;
            if y + ROW_H > list_bot { break; }
            let row = RECT { left: 16, top: y + 2, right: w - 16, bottom: y + ROW_H - 4 };
            let is_hov = s.hover == idx as i32;
            round_fill(mem, &row, 8, if is_hov { pal.hov } else { pal.card }, Some(if is_hov { pal.accent } else { pal.border }));

            draw_txt(mem, &item.name, &RECT { left: row.left + 14, top: row.top + 6, right: row.right - 110, bottom: row.top + 24 }, f_body, pal.text, DT_SINGLELINE | DT_LEFT | DT_END_ELLIPSIS);
            draw_txt(mem, &format!("{}  ·  {}", item.id, item.version), &RECT { left: row.left + 14, top: row.top + 24, right: row.right - 110, bottom: row.bottom - 4 }, f_sub, pal.dim, DT_SINGLELINE | DT_LEFT | DT_END_ELLIPSIS);

            let btn = row_install_btn(&row);
            round_fill(mem, &btn, 6, if is_hov { pal.accent } else { pal.bg }, Some(pal.accent));
            draw_txt(mem, "Install", &btn, f_body, if is_hov { rgb(255, 255, 255) } else { pal.text }, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
        }

        if s.items.is_empty() {
            draw_txt(mem, "No packages found.", &RECT { left: 16, top: list_top, right: w - 16, bottom: list_bot }, f_body, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
        }

        let foot = RECT { left: 0, top: h - FOOTER_H, right: w, bottom: h };
        let fbr = CreateSolidBrush(pal.card);
        FillRect(mem, &foot, fbr);
        DeleteObject(fbr as HGDIOBJ);
        let st_col = if s.busy { pal.accent } else { pal.dim };
        draw_txt(mem, &s.status, &RECT { left: 18, top: foot.top, right: w - 18, bottom: foot.bottom }, f_sub, st_col, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
    });

    DeleteObject(f_title as HGDIOBJ);
    DeleteObject(f_body as HGDIOBJ);
    DeleteObject(f_sub as HGDIOBJ);

    BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old_b);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem);
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            apply_theme(hwnd);
            let hinst = GetModuleHandleW(null_mut());
            let edit = CreateWindowExW(
                WS_EX_CLIENTEDGE,
                wide("EDIT").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL as u32,
                156,
                22,
                320,
                28,
                hwnd,
                ID_SEARCH_EDIT as HMENU,
                hinst,
                null_mut(),
            );
            let f = make_font(13, 400, "Segoe UI Variable Text");
            SendMessageW(edit, WM_SETFONT, f as WPARAM, 1);
            STATE.with(|s| s.borrow_mut().edit_hwnd = edit);
            0
        }
        WM_SIZE => {
            let w = (lparam & 0xFFFF) as i32;
            let edit = STATE.with(|s| s.borrow().edit_hwnd);
            if !edit.is_null() {
                let ew = (w - 156 - 308).max(120);
                MoveWindow(edit, 156, 22, ew, 28, TRUE);
            }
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
            let changed = STATE.with(|s| {
                let mut s = s.borrow_mut();
                if s.hover != h { s.hover = h; true } else { false }
            });
            if changed { InvalidateRect(hwnd, null_mut(), FALSE); }
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut tme);
            0
        }
        WM_MOUSELEAVE => {
            STATE.with(|s| s.borrow_mut().hover = HIT_NONE);
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) as i16) as i32;
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                let max_sc = (s.items.len() as i32 - 6).max(0);
                s.scroll = (s.scroll - if delta > 0 { 2 } else { -2 }).clamp(0, max_sc);
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            match hit_test(rc.right, rc.bottom, x, y) {
                HIT_SEARCH => run_search(hwnd),
                HIT_FEATURED => {
                    STATE.with(|s| {
                        let mut s = s.borrow_mut();
                        s.items = featured_apps();
                        s.scroll = 0;
                        s.status = "Showing popular apps  ·  Type above to search winget".to_string();
                    });
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                HIT_UPGRADE_ALL => run_upgrade_all(hwnd),
                idx if idx >= 0 => {
                    let pick = STATE.with(|s| {
                        s.borrow().items.get(idx as usize).map(|it| (it.id.clone(), it.name.clone()))
                    });
                    if let Some((id, name)) = pick {
                        run_install(hwnd, id, name);
                    }
                }
                _ => {}
            }
            0
        }
        WM_STORE_RESULTS => {
            let ptr = lparam as *mut (String, Vec<AppItem>);
            if !ptr.is_null() {
                let (q, items) = *Box::from_raw(ptr);
                let n = items.len();
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.busy = false;
                    s.scroll = 0;
                    s.items = items;
                    s.status = format!("Found {} package{} for \"{}\"", n, if n == 1 { "" } else { "s" }, q);
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            0
        }
        WM_STORE_DONE => {
            let ptr = lparam as *mut (bool, String);
            if !ptr.is_null() {
                let (_ok, msg) = *Box::from_raw(ptr);
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.busy = false;
                    s.status = msg;
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            0
        }
        WM_KEYDOWN => {
            if wparam as u16 == VK_RETURN {
                run_search(hwnd);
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
        let cls = wide("FerrumStoreWnd");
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
            wide("Ferrum Store").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            820,
            600,
            null_mut(),
            null_mut(),
            hinst,
            null_mut(),
        );
        if !hwnd.is_null() {
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                if msg.message == WM_KEYDOWN && msg.wParam as u16 == VK_RETURN {
                    run_search(hwnd);
                    continue;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}
