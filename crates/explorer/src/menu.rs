//! Custom dark Fluent 2 floating popup menu for Ferrum Explorer.
//! Reads any Win32 `HMENU` tree and displays it with rounded corners,
//! subtle borders, Segoe Fluent Icons, checkmarks, and smooth hover pills.

use std::cell::RefCell;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON, VK_RBUTTON};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const ROW_H: i32 = 27;
const SEP_H: i32 = 7;
const PAD: i32 = 4;
const MIN_W: i32 = 196;
const MAX_W: i32 = 320;
const TIMER_POLL: usize = 81;

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[derive(Clone)]
struct MenuItem {
    id: u32,
    label: String,
    checked: bool,
    disabled: bool,
    separator: bool,
}

struct MenuState {
    items: Vec<MenuItem>,
    hover: i32,
    result: u32,
    done: bool,
    down_seen: bool,
}

thread_local! {
    static MS: RefCell<Option<MenuState>> = RefCell::new(None);
}

unsafe fn extract_hmenu(hmenu: HMENU) -> Vec<MenuItem> {
    let mut out = Vec::new();
    let count = GetMenuItemCount(hmenu);
    if count <= 0 {
        return out;
    }
    for i in 0..count {
        let mut info: MENUITEMINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MENUITEMINFOW>() as u32;
        info.fMask = MIIM_ID | MIIM_STATE | MIIM_FTYPE | MIIM_STRING;
        let mut buf = [0u16; 256];
        info.dwTypeData = buf.as_mut_ptr();
        info.cch = buf.len() as u32;
        if GetMenuItemInfoW(hmenu, i as u32, 1, &mut info) == 0 {
            continue;
        }
        if (info.fType & MFT_SEPARATOR) != 0 {
            out.push(MenuItem {
                id: 0,
                label: String::new(),
                checked: false,
                disabled: false,
                separator: true,
            });
            continue;
        }
        let len = (info.cch as usize).min(buf.len());
        let label = String::from_utf16_lossy(&buf[..len]).replace('&', "").trim().to_string();
        out.push(MenuItem {
            id: info.wID,
            label,
            checked: (info.fState & MFS_CHECKED) != 0,
            disabled: (info.fState & (MFS_GRAYED | MFS_DISABLED)) != 0,
            separator: false,
        });
    }
    out
}

fn glyph_for(label: &str) -> &'static str {
    let l = label.to_ascii_lowercase();
    if l.starts_with("open in terminal") || l.starts_with("terminal") { "\u{E756}" }
    else if l.starts_with("open in new tab") { "\u{E710}" }
    else if l.starts_with("open") { "\u{E8E5}" }
    else if l.starts_with("folder") || l.starts_with("new folder") { "\u{E8B7}" }
    else if l.starts_with("text") || l.starts_with("markdown") || l.starts_with("json") { "\u{E8A5}" }
    else if l.starts_with("cut") { "\u{E8C6}" }
    else if l.starts_with("copy path") { "\u{E71B}" }
    else if l.starts_with("copy") { "\u{E8C8}" }
    else if l.starts_with("paste") { "\u{E77F}" }
    else if l.starts_with("rename") { "\u{E8AC}" }
    else if l.starts_with("delete") { "\u{E74D}" }
    else if l.starts_with("undo") { "\u{E7A7}" }
    else if l.starts_with("compress") { "\u{F012}" }
    else if l.starts_with("extract") { "\u{E8B7}" }
    else if l.starts_with("properties") { "\u{E946}" }
    else if l.starts_with("refresh") { "\u{E72C}" }
    else if l.starts_with("show hidden") || l.starts_with("hidden") { "\u{E7B3}" }
    else if l.starts_with("name") || l.starts_with("date") || l.starts_with("type") || l.starts_with("size") || l.starts_with("asc") || l.starts_with("desc") { "\u{E8CB}" }
    else if l.starts_with("select all") { "\u{E8B3}" }
    else if l.starts_with("pin") { "\u{E718}" }
    else if l.starts_with("end task") { "\u{E711}" }
    else if l.starts_with("restart") { "\u{E72C}" }
    else if l.starts_with("search") { "\u{E721}" }
    else { "" }
}

fn measure(items: &[MenuItem]) -> (i32, i32) {
    let mut mw = MIN_W;
    let mut h = PAD * 2;
    for it in items {
        if it.separator {
            h += SEP_H;
        } else {
            h += ROW_H;
            let est = 42 + it.label.len() as i32 * 6 + 18;
            if est > mw { mw = est; }
        }
    }
    (mw.min(MAX_W), h)
}

fn hit_row(items: &[MenuItem], yin: i32) -> i32 {
    let mut y = PAD;
    for (i, it) in items.iter().enumerate() {
        let rh = if it.separator { SEP_H } else { ROW_H };
        if yin >= y && yin < y + rh {
            return if it.separator { -1 } else { i as i32 };
        }
        y += rh;
    }
    -1
}

unsafe fn make_font(px: i32, weight: i32, face: &str) -> HFONT {
    CreateFontW(
        -px, 0, 0, 0, weight, 0, 0, 0,
        DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32, 6,
        DEFAULT_PITCH as u32, wide(face).as_ptr(),
    )
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() { return; }
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
    let mem = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, w, h);
    let old = SelectObject(mem, bmp as HGDIOBJ);
    let bg = rgb(33, 35, 41);
    let hov = rgb(46, 50, 60);
    let div = rgb(52, 56, 66);
    let txt = rgb(238, 240, 245);
    let dim = rgb(148, 154, 166);
    let acc = rgb(86, 168, 250);
    let bbr = CreateSolidBrush(bg);
    FillRect(mem, &rc, bbr);
    DeleteObject(bbr as HGDIOBJ);
    let f_ui = make_font(12, 400, "Segoe UI Variable Text");
    let f_ic = make_font(12, 400, "Segoe Fluent Icons");

    MS.with(|st| {
        if let Some(ref s) = *st.borrow() {
            let mut y = PAD;
            for (i, it) in s.items.iter().enumerate() {
                if it.separator {
                    let sbr = CreateSolidBrush(div);
                    FillRect(mem, &RECT { left: PAD + 6, top: y + SEP_H / 2, right: w - PAD - 6, bottom: y + SEP_H / 2 + 1 }, sbr);
                    DeleteObject(sbr as HGDIOBJ);
                    y += SEP_H;
                    continue;
                }
                let row = RECT { left: PAD, top: y, right: w - PAD, bottom: y + ROW_H - 2 };
                if s.hover == i as i32 && !it.disabled {
                    let rbr = CreateSolidBrush(hov);
                    let ob = SelectObject(mem, rbr as HGDIOBJ);
                    let op = SelectObject(mem, GetStockObject(NULL_PEN));
                    RoundRect(mem, row.left, row.top, row.right + 1, row.bottom + 1, 12, 12);
                    SelectObject(mem, op); SelectObject(mem, ob); DeleteObject(rbr as HGDIOBJ);
                }
                let g = if it.checked { "\u{E73E}" } else { glyph_for(&it.label) };
                SetBkMode(mem, TRANSPARENT as i32);
                if !g.is_empty() {
                    let of = SelectObject(mem, f_ic as HGDIOBJ);
                    SetTextColor(mem, if it.disabled { dim } else if it.checked { acc } else { dim });
                    let ws = wide(g);
                    let mut gr = RECT { left: row.left + 4, top: row.top, right: row.left + 28, bottom: row.bottom };
                    DrawTextW(mem, ws.as_ptr(), ws.len() as i32 - 1, &mut gr, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX);
                    SelectObject(mem, of);
                }
                let of = SelectObject(mem, f_ui as HGDIOBJ);
                SetTextColor(mem, if it.disabled { dim } else { txt });
                let ws = wide(&it.label);
                let mut tr = RECT { left: row.left + 32, top: row.top, right: row.right - 10, bottom: row.bottom };
                DrawTextW(mem, ws.as_ptr(), ws.len() as i32 - 1, &mut tr, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX);
                SelectObject(mem, of);
                y += ROW_H;
            }
        }
    });

    DeleteObject(f_ui as HGDIOBJ);
    DeleteObject(f_ic as HGDIOBJ);
    BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old); DeleteObject(bmp as HGDIOBJ); DeleteDC(mem);
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn proc_fn(hwnd: HWND, msg: u32, _wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => { paint(hwnd); 0 }
        WM_MOUSEMOVE => {
            let y = ((lp >> 16) & 0xFFFF) as i16 as i32;
            let ch = MS.with(|st| {
                if let Some(ref mut s) = *st.borrow_mut() {
                    let nh = hit_row(&s.items, y);
                    if nh != s.hover { s.hover = nh; return true; }
                }
                false
            });
            if ch { InvalidateRect(hwnd, null_mut(), FALSE); }
            0
        }
        WM_LBUTTONDOWN => {
            let y = ((lp >> 16) & 0xFFFF) as i16 as i32;
            MS.with(|st| {
                if let Some(ref mut s) = *st.borrow_mut() {
                    let idx = hit_row(&s.items, y);
                    if idx >= 0 {
                        if let Some(it) = s.items.get(idx as usize) {
                            if !it.disabled { s.result = it.id; }
                        }
                    }
                    s.done = true;
                }
            });
            0
        }
        _ => DefWindowProcW(hwnd, msg, _wp, lp),
    }
}

pub unsafe fn track_popup_menu(parent: HWND, hmenu: HMENU, sx: i32, sy: i32) -> usize {
    let items = extract_hmenu(hmenu);
    DestroyMenu(hmenu);
    if items.is_empty() { return 0; }
    static REG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let hinst = GetModuleHandleW(null_mut());
    let cls = wide("FerrumExplorerFluentMenu");
    if !REG.swap(true, std::sync::atomic::Ordering::SeqCst) {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | CS_DROPSHADOW,
            lpfnWndProc: Some(proc_fn),
            cbClsExtra: 0, cbWndExtra: 0, hInstance: hinst,
            hIcon: null_mut(), hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(), lpszMenuName: null_mut(),
            lpszClassName: cls.as_ptr(), hIconSm: null_mut(),
        };
        RegisterClassExW(&wc);
    }
    let (w, h) = measure(&items);
    let sw = GetSystemMetrics(SM_CXSCREEN);
    let sh = GetSystemMetrics(SM_CYSCREEN);
    let px = if sx + w > sw - 6 { (sx - w).max(6) } else { sx.max(6) };
    let py = if sy + h > sh - 6 { (sy - h).max(6) } else { sy.max(6) };
    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        cls.as_ptr(), wide("").as_ptr(), WS_POPUP | WS_VISIBLE,
        px, py, w, h, parent, null_mut(), hinst, null_mut(),
    );
    if hwnd.is_null() { return 0; }
    let rp: u32 = 2;
    let _ = DwmSetWindowAttribute(hwnd, 33, &rp as *const u32 as *const _, 4);
    let bc = rgb(52, 56, 66);
    let _ = DwmSetWindowAttribute(hwnd, 34, &bc as *const u32 as *const _, 4);
    MS.with(|st| { *st.borrow_mut() = Some(MenuState { items, hover: -1, result: 0, done: false, down_seen: false }); });
    SetTimer(hwnd, TIMER_POLL, 30, None);
    let mut msg: MSG = std::mem::zeroed();
    loop {
        if MS.with(|st| st.borrow().as_ref().map(|s| s.done).unwrap_or(true)) { break; }
        if PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
            if msg.message == WM_QUIT { PostQuitMessage(msg.wParam as i32); break; }
            if msg.message == WM_TIMER && msg.hwnd == hwnd && msg.wParam == TIMER_POLL {
                let mut cur: POINT = std::mem::zeroed(); GetCursorPos(&mut cur);
                let l_dn = (GetAsyncKeyState(VK_LBUTTON as i32) as u16 & 0x8000) != 0;
                let r_dn = (GetAsyncKeyState(VK_RBUTTON as i32) as u16 & 0x8000) != 0;
                if (GetAsyncKeyState(VK_ESCAPE as i32) as u16 & 0x8000) != 0 {
                    MS.with(|st| { if let Some(ref mut s) = *st.borrow_mut() { s.done = true; } });
                } else if l_dn || r_dn {
                    let inside = cur.x >= px && cur.x < px + w && cur.y >= py && cur.y < py + h;
                    if !inside { MS.with(|st| { if let Some(ref mut s) = *st.borrow_mut() { if s.down_seen { s.done = true; } } }); }
                } else {
                    MS.with(|st| { if let Some(ref mut s) = *st.borrow_mut() { s.down_seen = true; } });
                }
                continue;
            }
            TranslateMessage(&msg); DispatchMessageW(&msg);
        } else {
            MsgWaitForMultipleObjects(0, null_mut(), 0, 15, QS_ALLINPUT);
        }
    }
    KillTimer(hwnd, TIMER_POLL);
    DestroyWindow(hwnd);
    MS.with(|st| st.borrow_mut().take().map(|s| s.result as usize)).unwrap_or(0)
}
