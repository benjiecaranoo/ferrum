//! Custom dark/light Fluent 2 floating context menu renderer for Ferrum.
//! Reads any Win32 `HMENU` tree (including separators, checkmarks, grayed
//! items, `\t` shortcut hints, and cascading submenus) and presents it as a
//! rounded, shadow-backed modern Windows 11 popup menu.

use std::cell::RefCell;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_LBUTTON, VK_RBUTTON, VK_RETURN, VK_RIGHT,
    VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::theme::{self, Theme};
use crate::util::{rgb, wide};

const ROW_H: i32 = 24;
const SEP_H: i32 = 6;
const PAD: i32 = 3;
const MIN_W: i32 = 184;
const MAX_W: i32 = 300;
const TIMER_POLL: usize = 77;

#[derive(Clone)]
struct MenuItem {
    id: u32,
    label: String,
    shortcut: String,
    checked: bool,
    disabled: bool,
    separator: bool,
    children: Option<Vec<MenuItem>>,
}

struct PopupLevel {
    hwnd: HWND,
    items: Vec<MenuItem>,
    hover: i32,
    rect: RECT,
}

struct MenuSession {
    levels: Vec<PopupLevel>,
    result: u32,
    done: bool,
    theme: Theme,
    down_seen: bool,
    fg_at_open: HWND,
}

thread_local! {
    static SESSION: RefCell<Option<MenuSession>> = RefCell::new(None);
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
        info.fMask = MIIM_ID | MIIM_STATE | MIIM_FTYPE | MIIM_SUBMENU | MIIM_STRING;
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
                shortcut: String::new(),
                checked: false,
                disabled: false,
                separator: true,
                children: None,
            });
            continue;
        }
        let len = (info.cch as usize).min(buf.len());
        let raw = String::from_utf16_lossy(&buf[..len])
            .replace('&', "");
        let (label, shortcut) = if let Some((l, s)) = raw.split_once('\t') {
            (l.trim().to_string(), s.trim().to_string())
        } else {
            (raw.trim().to_string(), String::new())
        };
        let checked = (info.fState & MFS_CHECKED) != 0;
        let disabled = (info.fState & (MFS_GRAYED | MFS_DISABLED)) != 0;
        let children = if !info.hSubMenu.is_null() {
            Some(extract_hmenu(info.hSubMenu))
        } else {
            None
        };
        out.push(MenuItem {
            id: info.wID,
            label,
            shortcut,
            checked,
            disabled,
            separator: false,
            children,
        });
    }
    out
}

fn glyph_for(label: &str) -> &'static str {
    let l = label.to_ascii_lowercase();
    if l.starts_with("view") { "\u{E8A9}" }
    else if l.starts_with("sort") { "\u{E8CB}" }
    else if l.starts_with("refresh") { "\u{E72C}" }
    else if l.starts_with("new") { "\u{E710}" }
    else if l.starts_with("folder") { "\u{E8B7}" }
    else if l.starts_with("shortcut") || l.starts_with("create shortcut") { "\u{E71B}" }
    else if l.starts_with("text document") { "\u{E8A5}" }
    else if l.starts_with("rich text") { "\u{E8A5}" }
    else if l.starts_with("bitmap") { "\u{EB9F}" }
    else if l.starts_with("compressed") || l.starts_with("compress") { "\u{F012}" }
    else if l.starts_with("extract") { "\u{E8B7}" }
    else if l.starts_with("open in terminal") || l.starts_with("terminal") { "\u{E756}" }
    else if l.starts_with("open ferrum files") || l.starts_with("open folder") || l.starts_with("file explorer") { "\u{E8B7}" }
    else if l.starts_with("run as admin") { "\u{EA18}" }
    else if l.starts_with("run") { "\u{E768}" }
    else if l.starts_with("display") { "\u{E7F4}" }
    else if l.starts_with("personalize") { "\u{E790}" }
    else if l.starts_with("next desktop") { "\u{EB9F}" }
    else if l.starts_with("taskbar settings") || l.starts_with("settings") || l.contains("settings") { "\u{E713}" }
    else if l.starts_with("task manager") { "\u{E9D9}" }
    else if l.starts_with("cut") { "\u{E8C6}" }
    else if l.starts_with("copy as path") || l.starts_with("copy path") { "\u{E71B}" }
    else if l.starts_with("copy") { "\u{E8C8}" }
    else if l.starts_with("paste") { "\u{E77F}" }
    else if l.starts_with("rename") { "\u{E8AC}" }
    else if l.starts_with("delete") || l.starts_with("empty recycle") { "\u{E74D}" }
    else if l.starts_with("properties") || l.starts_with("system") || l.starts_with("about") { "\u{E946}" }
    else if l.starts_with("select all") { "\u{E8B3}" }
    else if l.starts_with("manage") { "\u{E90F}" }
    else if l.starts_with("search") { "\u{E721}" }
    else if l.starts_with("lock") { "\u{E72E}" }
    else if l.starts_with("sleep") { "\u{E708}" }
    else if l.starts_with("restart") { "\u{E777}" }
    else if l.starts_with("shut down") || l.starts_with("sign out") || l.starts_with("power") { "\u{E7E8}" }
    else if l.starts_with("large icons") || l.starts_with("medium icons") || l.starts_with("small icons") { "\u{E8A9}" }
    else if l.starts_with("auto arrange") || l.starts_with("reset icon") { "\u{E8CB}" }
    else if l.starts_with("show desktop") { "\u{E7F4}" }
    else if l.starts_with("open") { "\u{E8E5}" }
    else if l.starts_with("macos") || l.starts_with("floating dock") { "\u{E737}" }
    else if l.starts_with("auto-hide") || l.starts_with("autohide") { "\u{E70D}" }
    else if l.starts_with("align") || l.starts_with("center") || l.starts_with("left") { "\u{E8E4}" }
    else if l.starts_with("widgets") { "\u{F0E2}" }
    else if l.starts_with("task view") { "\u{E7C4}" }
    else { "" }
}

fn measure_menu(items: &[MenuItem]) -> (i32, i32) {
    let mut max_w = MIN_W;
    let mut h = PAD * 2;
    for it in items {
        if it.separator {
            h += SEP_H;
        } else {
            h += ROW_H;
            let sc_w = if it.shortcut.is_empty() {
                0
            } else {
                it.shortcut.len() as i32 * 6 + 20
            };
            let sub_w = if it.children.is_some() { 18 } else { 0 };
            let est = 40 + it.label.len() as i32 * 6 + sc_w + sub_w + 14;
            if est > max_w {
                max_w = est;
            }
        }
    }
    (max_w.min(MAX_W), h)
}

fn row_rect_at(items: &[MenuItem], w: i32, idx: usize) -> RECT {
    let mut y = PAD;
    for (i, it) in items.iter().enumerate() {
        let rh = if it.separator { SEP_H } else { ROW_H };
        if i == idx {
            return RECT {
                left: PAD,
                top: y + 1,
                right: w - PAD,
                bottom: y + rh - 2,
            };
        }
        y += rh;
    }
    RECT { left: 0, top: 0, right: 0, bottom: 0 }
}

fn hit_row(items: &[MenuItem], y_in: i32) -> i32 {
    let mut y = PAD;
    for (i, it) in items.iter().enumerate() {
        let rh = if it.separator { SEP_H } else { ROW_H };
        if y_in >= y && y_in < y + rh {
            return if it.separator { -1 } else { i as i32 };
        }
        y += rh;
    }
    -1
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

unsafe fn round_fill(dc: HDC, r: &RECT, rad: i32, fill: u32) {
    let br = CreateSolidBrush(fill);
    let ob = SelectObject(dc, br as HGDIOBJ);
    let op = SelectObject(dc, GetStockObject(NULL_PEN));
    RoundRect(dc, r.left, r.top, r.right + 1, r.bottom + 1, rad * 2, rad * 2);
    SelectObject(dc, op);
    SelectObject(dc, ob);
    DeleteObject(br as HGDIOBJ);
}

unsafe fn draw_txt(dc: HDC, s: &str, r: &RECT, f: HFONT, col: u32, flags: u32) {
    let old = SelectObject(dc, f as HGDIOBJ);
    SetTextColor(dc, col);
    SetBkMode(dc, TRANSPARENT as i32);
    let ws = wide(s);
    let mut rr = *r;
    DrawTextW(dc, ws.as_ptr(), ws.len() as i32 - 1, &mut rr, flags | DT_NOPREFIX);
    SelectObject(dc, old);
}

unsafe fn level_index(hwnd: HWND) -> Option<usize> {
    SESSION.with(|st| {
        st.borrow()
            .as_ref()
            .and_then(|s| s.levels.iter().position(|lv| lv.hwnd == hwnd))
    })
}

unsafe fn paint_level(hwnd: HWND) {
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
    let f_ui = make_font(12, 400, "Segoe UI Variable Text");
    let f_sc = make_font(11, 400, "Segoe UI Variable Text");
    let f_ic = make_font(12, 400, "Segoe Fluent Icons");
    let f_ch = make_font(9, 400, "Segoe Fluent Icons");

    SESSION.with(|st| {
        if let Some(ref s) = *st.borrow() {
            let th = s.theme;
            let bg_br = CreateSolidBrush(th.panel_bg);
            FillRect(mem, &rc, bg_br);
            DeleteObject(bg_br as HGDIOBJ);

            if let Some(lv) = s.levels.iter().find(|lv| lv.hwnd == hwnd) {
                let mut y = PAD;
                for (i, it) in lv.items.iter().enumerate() {
                    if it.separator {
                        let sep_br = CreateSolidBrush(th.divider);
                        FillRect(
                            mem,
                            &RECT {
                                left: PAD + 6,
                                top: y + SEP_H / 2,
                                right: w - PAD - 6,
                                bottom: y + SEP_H / 2 + 1,
                            },
                            sep_br,
                        );
                        DeleteObject(sep_br as HGDIOBJ);
                        y += SEP_H;
                        continue;
                    }
                    let row = RECT {
                        left: PAD,
                        top: y + 1,
                        right: w - PAD,
                        bottom: y + ROW_H - 2,
                    };
                    let mac_mode = crate::theme::is_aether_active();
                    let hov = lv.hover == i as i32 && !it.disabled;
                    if hov {
                        let tk = crate::macwidgets::tokens();
                        let hfill = if mac_mode { rgb(tk.accent_rgb.0, tk.accent_rgb.1, tk.accent_rgb.2) } else { th.panel_item_hover };
                        round_fill(mem, &row, 6, hfill);
                    }
                    let fg = if it.disabled {
                        th.text_dim
                    } else if hov && mac_mode {
                        let tk = crate::macwidgets::tokens();
                        if tk.light { rgb(255, 255, 255) } else { rgb(11, 13, 18) }
                    } else {
                        th.text
                    };
                    let ic_col = if it.disabled {
                        th.text_dim
                    } else if hov && mac_mode {
                        let tk = crate::macwidgets::tokens();
                        if tk.light { rgb(255, 255, 255) } else { rgb(11, 13, 18) }
                    } else if it.checked {
                        th.accent
                    } else {
                        th.text_secondary
                    };
                    let g = if it.checked { "\u{E73E}" } else { glyph_for(&it.label) };
                    if !g.is_empty() {
                        draw_txt(
                            mem,
                            g,
                            &RECT {
                                left: row.left + 4,
                                top: row.top,
                                right: row.left + 26,
                                bottom: row.bottom,
                            },
                            f_ic,
                            ic_col,
                            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                        );
                    }
                    let right_pad = if it.children.is_some() {
                        20
                    } else if !it.shortcut.is_empty() {
                        it.shortcut.len() as i32 * 6 + 16
                    } else {
                        10
                    };
                    draw_txt(
                        mem,
                        &it.label,
                        &RECT {
                            left: row.left + 30,
                            top: row.top,
                            right: row.right - right_pad,
                            bottom: row.bottom,
                        },
                        f_ui,
                        fg,
                        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
                    );
                    if !it.shortcut.is_empty() {
                        draw_txt(
                            mem,
                            &it.shortcut,
                            &RECT {
                                left: row.right - right_pad,
                                top: row.top,
                                right: row.right - 10,
                                bottom: row.bottom,
                            },
                            f_sc,
                            th.text_dim,
                            DT_SINGLELINE | DT_VCENTER | DT_RIGHT,
                        );
                    }
                    if it.children.is_some() {
                        draw_txt(
                            mem,
                            "\u{E76C}",
                            &RECT {
                                left: row.right - 20,
                                top: row.top,
                                right: row.right - 6,
                                bottom: row.bottom,
                            },
                            f_ch,
                            th.text_dim,
                            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                        );
                    }
                    y += ROW_H;
                }
            }
        }
    });

    DeleteObject(f_ui as HGDIOBJ);
    DeleteObject(f_sc as HGDIOBJ);
    DeleteObject(f_ic as HGDIOBJ);
    DeleteObject(f_ch as HGDIOBJ);
    BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old_bmp);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem);
    EndPaint(hwnd, &ps);
}

unsafe fn close_from_level(keep_len: usize) {
    let to_destroy: Vec<HWND> = SESSION.with(|st| {
        if let Some(ref mut s) = *st.borrow_mut() {
            if s.levels.len() > keep_len {
                return s.levels.drain(keep_len..).map(|lv| lv.hwnd).collect();
            }
        }
        Vec::new()
    });
    for h in to_destroy {
        DestroyWindow(h);
    }
}

unsafe fn create_popup_window(
    parent: HWND,
    items: Vec<MenuItem>,
    x: i32,
    y: i32,
    bottom_align: bool,
    _th: Theme,
) -> Option<PopupLevel> {
    static REGISTERED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let hinst = GetModuleHandleW(null_mut());
    let cls = wide("FerrumFluentMenu");
    if !REGISTERED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | CS_DROPSHADOW,
            lpfnWndProc: Some(menu_wnd_proc),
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
    let (w, h) = measure_menu(&items);
    let scr_w = GetSystemMetrics(SM_CXSCREEN);
    let scr_h = GetSystemMetrics(SM_CYSCREEN);
    let mut px = if x + w > scr_w - 6 { (x - w).max(6) } else { x.max(6) };
    if bottom_align && !parent.is_null() {
        let mut prc: RECT = std::mem::zeroed();
        if GetWindowRect(parent, &mut prc) != 0 && (prc.bottom - prc.top) > 80 {
            if px + w > prc.right - 12 {
                px = (prc.right - w - 12).max(6);
            }
        }
    }
    let py = if bottom_align {
        let mut anchor_y = y;
        if !parent.is_null() {
            let mut prc: RECT = std::mem::zeroed();
            if GetWindowRect(parent, &mut prc) != 0 && prc.top > 0 && y >= prc.top {
                if (prc.bottom - prc.top) <= 80 {
                    anchor_y = prc.top;
                } else if y > prc.bottom - 64 {
                    // Start Menu footer: sit cleanly above the footer so the
                    // Power / Profile button remains visible underneath.
                    anchor_y = prc.bottom - 64;
                }
            }
        }
        (anchor_y - h - 8).clamp(6, (scr_h - h - 6).max(6))
    } else if y + h > scr_h - 6 {
        (scr_h - h - 6).max(6)
    } else {
        y.max(6)
    };
    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        cls.as_ptr(),
        wide("").as_ptr(),
        WS_POPUP | WS_VISIBLE,
        px,
        py,
        w,
        h,
        parent,
        null_mut(),
        hinst,
        null_mut(),
    );
    if hwnd.is_null() {
        return None;
    }
    let round_pref: u32 = 2; // DWMWCP_ROUND
    let _ = DwmSetWindowAttribute(
        hwnd,
        33,
        &round_pref as *const u32 as *const _,
        std::mem::size_of::<u32>() as u32,
    );
    let bcol: u32 = crate::theme::rim_colors().dwm_border;
    let _ = DwmSetWindowAttribute(
        hwnd,
        34,
        &bcol as *const u32 as *const _,
        std::mem::size_of::<u32>() as u32,
    );
    Some(PopupLevel {
        hwnd,
        items,
        hover: -1,
        rect: RECT {
            left: px,
            top: py,
            right: px + w,
            bottom: py + h,
        },
    })
}

unsafe fn open_submenu_for(level_idx: usize, row_idx: usize) {
    let info = SESSION.with(|st| {
        let s = st.borrow();
        let s = s.as_ref()?;
        let lv = s.levels.get(level_idx)?;
        let it = lv.items.get(row_idx)?;
        let children = it.children.clone()?;
        let w = lv.rect.right - lv.rect.left;
        let rr = row_rect_at(&lv.items, w, row_idx);
        let x = lv.rect.right - 2;
        let y = lv.rect.top + rr.top - PAD;
        Some((lv.hwnd, children, x, y, lv.rect.left, s.theme))
    });
    close_from_level(level_idx + 1);
    if let Some((parent, children, mut x, mut y, parent_left, th)) = info {
        let (cw, ch) = measure_menu(&children);
        let scr_w = GetSystemMetrics(SM_CXSCREEN);
        let scr_h = GetSystemMetrics(SM_CYSCREEN);
        if x + cw > scr_w - 6 {
            x = (parent_left - cw + 2).max(6);
        }
        if y + ch > scr_h - 6 {
            y = (scr_h - ch - 6).max(6);
        }
        if let Some(sub) = create_popup_window(parent, children, x, y, false, th) {
            SESSION.with(|st| {
                if let Some(ref mut s) = *st.borrow_mut() {
                    s.levels.push(sub);
                }
            });
        }
    }
}

unsafe extern "system" fn menu_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint_level(hwnd);
            0
        }
        WM_MOUSEMOVE => {
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let Some(li) = level_index(hwnd) else { return 0; };
            let (changed, sub_row) = SESSION.with(|st| {
                if let Some(ref mut s) = *st.borrow_mut() {
                    let lv = &mut s.levels[li];
                    let nh = hit_row(&lv.items, y);
                    if nh != lv.hover {
                        lv.hover = nh;
                        let is_sub = if nh >= 0 {
                            lv.items
                                .get(nh as usize)
                                .map(|it| it.children.is_some() && !it.disabled)
                                .unwrap_or(false)
                        } else {
                            false
                        };
                        return (true, if is_sub { Some(nh as usize) } else { None });
                    }
                }
                (false, None)
            });
            if changed {
                InvalidateRect(hwnd, null_mut(), FALSE);
                if let Some(ri) = sub_row {
                    open_submenu_for(li, ri);
                } else {
                    close_from_level(li + 1);
                }
            }
            0
        }
        WM_LBUTTONDOWN | WM_LBUTTONUP => {
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            if msg == WM_LBUTTONDOWN {
                let Some(li) = level_index(hwnd) else { return 0; };
                let clicked = SESSION.with(|st| {
                    st.borrow().as_ref().and_then(|s| {
                        let lv = &s.levels[li];
                        let idx = hit_row(&lv.items, y);
                        if idx < 0 { return None; }
                        let it = lv.items.get(idx as usize)?;
                        if it.disabled { return None; }
                        if it.children.is_some() {
                            Some((true, idx as usize, 0))
                        } else {
                            Some((false, idx as usize, it.id))
                        }
                    })
                });
                if let Some((is_sub, ri, id)) = clicked {
                    if is_sub {
                        open_submenu_for(li, ri);
                    } else {
                        SESSION.with(|st| {
                            if let Some(ref mut s) = *st.borrow_mut() {
                                s.result = id;
                                s.done = true;
                            }
                        });
                    }
                }
            }
            0
        }
        WM_KEYDOWN => {
            let vk = wparam as u16;
            if vk == VK_ESCAPE {
                SESSION.with(|st| {
                    if let Some(ref mut s) = *st.borrow_mut() {
                        s.done = true;
                    }
                });
            }
            let _ = (VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT, VK_RETURN);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Presents `hmenu` at the current cursor position using a gorgeous rounded
/// Fluent 2 popup window (with cascading submenu support). Always destroys
/// `hmenu` before returning the chosen command ID (or `0` if dismissed).
pub unsafe fn track_popup_menu(hwnd: HWND, hmenu: HMENU, bottom_align: bool) -> u32 {
    let items = extract_hmenu(hmenu);
    DestroyMenu(hmenu);
    if items.is_empty() {
        return 0;
    }
    // Always tear down any existing popup before starting a new session so
    // re-entrant right-clicks (e.g. desktop -> desktop) never stack or orphan menus.
    let prev_root = SESSION.with(|st| {
        st.borrow()
            .as_ref()
            .and_then(|s| s.levels.first().map(|lv| lv.hwnd))
    });
    if let Some(old) = prev_root {
        KillTimer(old, TIMER_POLL);
        close_from_level(0);
        SESSION.with(|st| {
            *st.borrow_mut() = None;
        });
    }
    let mut pt: POINT = std::mem::zeroed();
    GetCursorPos(&mut pt);
    let th = theme::current();
    let Some(root) = create_popup_window(hwnd, items, pt.x, pt.y, bottom_align, th) else {
        return 0;
    };
    let root_hwnd = root.hwnd;
    let fg_at_open = GetForegroundWindow();
    SESSION.with(|st| {
        *st.borrow_mut() = Some(MenuSession {
            levels: vec![root],
            result: 0,
            done: false,
            theme: th,
            down_seen: false,
            fg_at_open,
        });
    });

    SetTimer(root_hwnd, TIMER_POLL, 30, None);
    let mut msg: MSG = std::mem::zeroed();
    loop {
        let (is_mine, done) = SESSION.with(|st| match st.borrow().as_ref() {
            Some(s) => (
                s.levels.first().map(|lv| lv.hwnd == root_hwnd).unwrap_or(false),
                s.done,
            ),
            None => (false, true),
        });
        if !is_mine || done {
            break;
        }
        if PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
            if msg.message == WM_QUIT {
                PostQuitMessage(msg.wParam as i32);
                break;
            }
            if msg.message == WM_KEYDOWN {
                let vk = msg.wParam as u16;
                if vk == VK_ESCAPE {
                    SESSION.with(|st| {
                        if let Some(ref mut s) = *st.borrow_mut() { s.done = true; }
                    });
                    continue;
                } else if vk == VK_UP || vk == VK_DOWN {
                    let step = if vk == VK_DOWN { 1i32 } else { -1i32 };
                    let target = SESSION.with(|st| {
                        if let Some(ref mut s) = *st.borrow_mut() {
                            if let Some(lv) = s.levels.last_mut() {
                                let n = lv.items.len() as i32;
                                if n > 0 {
                                    let mut idx = if lv.hover < 0 {
                                        if step > 0 { -1 } else { n }
                                    } else {
                                        lv.hover
                                    };
                                    for _ in 0..n {
                                        idx = (idx + step).rem_euclid(n);
                                        let it = &lv.items[idx as usize];
                                        if !it.separator && !it.disabled {
                                            lv.hover = idx;
                                            return Some(lv.hwnd);
                                        }
                                    }
                                }
                            }
                        }
                        None
                    });
                    if let Some(h) = target {
                        InvalidateRect(h, null_mut(), FALSE);
                    }
                    continue;
                } else if vk == VK_RIGHT {
                    let open_info = SESSION.with(|st| {
                        let s = st.borrow();
                        let s = s.as_ref()?;
                        let li = s.levels.len().checked_sub(1)?;
                        let lv = &s.levels[li];
                        let hi = lv.hover;
                        if hi >= 0 && lv.items.get(hi as usize).and_then(|it| it.children.as_ref()).is_some() {
                            Some((li, hi as usize))
                        } else {
                            None
                        }
                    });
                    if let Some((li, ri)) = open_info {
                        open_submenu_for(li, ri);
                    }
                    continue;
                } else if vk == VK_LEFT {
                    let depth = SESSION.with(|st| st.borrow().as_ref().map(|s| s.levels.len()).unwrap_or(0));
                    if depth > 1 {
                        close_from_level(depth - 1);
                    }
                    continue;
                } else if vk == VK_RETURN {
                    let act = SESSION.with(|st| {
                        let s = st.borrow();
                        let s = s.as_ref()?;
                        let li = s.levels.len().checked_sub(1)?;
                        let lv = &s.levels[li];
                        let hi = lv.hover;
                        if hi < 0 { return None; }
                        let it = lv.items.get(hi as usize)?;
                        if it.disabled || it.separator { return None; }
                        if it.children.is_some() {
                            Some((true, li, hi as usize, 0))
                        } else {
                            Some((false, li, hi as usize, it.id))
                        }
                    });
                    if let Some((is_sub, li, ri, id)) = act {
                        if is_sub {
                            open_submenu_for(li, ri);
                        } else {
                            SESSION.with(|st| {
                                if let Some(ref mut s) = *st.borrow_mut() {
                                    s.result = id;
                                    s.done = true;
                                }
                            });
                        }
                    }
                    continue;
                }
            }
            if msg.message == WM_TIMER && msg.hwnd == root_hwnd && msg.wParam == TIMER_POLL {
                let mut cur: POINT = std::mem::zeroed();
                GetCursorPos(&mut cur);
                let l_down = (GetAsyncKeyState(VK_LBUTTON as i32) as u16 & 0x8000) != 0;
                let r_down = (GetAsyncKeyState(VK_RBUTTON as i32) as u16 & 0x8000) != 0;
                let esc = (GetAsyncKeyState(VK_ESCAPE as i32) as u16 & 0x8000) != 0;
                if esc {
                    SESSION.with(|st| {
                        if let Some(ref mut s) = *st.borrow_mut() {
                            s.done = true;
                        }
                    });
                } else if l_down || r_down {
                    let inside = SESSION.with(|st| {
                        st.borrow().as_ref().map(|s| {
                            s.levels.iter().any(|lv| {
                                cur.x >= lv.rect.left
                                    && cur.x < lv.rect.right
                                    && cur.y >= lv.rect.top
                                    && cur.y < lv.rect.bottom
                            })
                        }).unwrap_or(false)
                    });
                    if !inside {
                        SESSION.with(|st| {
                            if let Some(ref mut s) = *st.borrow_mut() {
                                if s.down_seen {
                                    s.done = true;
                                }
                            }
                        });
                    }
                } else {
                    let fg = GetForegroundWindow();
                    let still_ours = SESSION.with(|st| {
                        st.borrow()
                            .as_ref()
                            .map(|s| s.levels.iter().any(|lv| lv.hwnd == fg))
                            .unwrap_or(false)
                    });
                    SESSION.with(|st| {
                        if let Some(ref mut s) = *st.borrow_mut() {
                            if !fg.is_null() && fg != s.fg_at_open && !still_ours && s.down_seen {
                                s.done = true;
                            } else {
                                s.down_seen = true;
                            }
                        }
                    });
                }
                continue;
            }
            if msg.message == WM_LBUTTONDOWN
                || msg.message == WM_MBUTTONDOWN
                || msg.message == WM_NCLBUTTONDOWN
                || msg.message == WM_NCMBUTTONDOWN
                || msg.message == WM_RBUTTONDOWN
                || msg.message == WM_NCRBUTTONDOWN
            {
                let in_menu = SESSION.with(|st| {
                    st.borrow()
                        .as_ref()
                        .map(|s| s.levels.iter().any(|lv| lv.hwnd == msg.hwnd))
                        .unwrap_or(false)
                });
                if !in_menu {
                    SESSION.with(|st| {
                        if let Some(ref mut s) = *st.borrow_mut() {
                            s.done = true;
                        }
                    });
                    if msg.message == WM_RBUTTONDOWN || msg.message == WM_NCRBUTTONDOWN {
                        // Let the new right-click open cleanly at the new spot
                        // (re-entering track_popup_menu closes this menu first).
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    continue;
                }
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        } else {
            MsgWaitForMultipleObjects(0, null_mut(), 0, 15, QS_ALLINPUT);
        }
    }
    KillTimer(root_hwnd, TIMER_POLL);
    let still_mine = SESSION.with(|st| {
        st.borrow()
            .as_ref()
            .and_then(|s| s.levels.first().map(|lv| lv.hwnd == root_hwnd))
            .unwrap_or(false)
    });
    if !still_mine {
        return 0;
    }
    close_from_level(0);
    SESSION
        .with(|st| st.borrow_mut().take().map(|s| s.result))
        .unwrap_or(0)
}
