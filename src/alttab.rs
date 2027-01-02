//! Lumina 11 Alt+Tab Window Switcher with live DWM thumbnails, numbered
//! `[1]`..`[9]` instant quick-jump badges, `[Del]` close focused window,
//! hover close (`×`), and solid obsidian `#181E2C` styling with `8px` corners.

use std::cell::RefCell;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::{
    DwmQueryThumbnailSourceSize, DwmRegisterThumbnail, DwmSetWindowAttribute,
    DwmUnregisterThumbnail, DwmUpdateThumbnailProperties, DWM_THUMBNAIL_PROPERTIES,
    DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION, DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE,
};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::canvas::Canvas;
use crate::icons::AppIcon;
use crate::state::AppState;
use crate::util::{rgb, wide, CLOSE_RED};

const CARD_W: i32 = 248;
const CARD_H: i32 = 172;
const TITLE_H: i32 = 32;
const CAPTION_H: i32 = 22;
const HDR_H: i32 = 54;
const FOOT_H: i32 = 34;
const GAP: i32 = 14;
const PAD: i32 = 18;
const MAX_COLS: usize = 3;
const WM_MOUSELEAVE: u32 = 0x02A3;

static VISIBLE: AtomicBool = AtomicBool::new(false);

struct SwitchItem {
    hwnd: HWND,
    title: String,
    icon: Option<std::rc::Rc<AppIcon>>,
    thumb: isize,
}

struct AltTabState {
    hwnd: HWND,
    items: Vec<SwitchItem>,
    selected: usize,
    hover: Option<usize>,
    hover_close: bool,
    hover_esc: bool,
    width: i32,
    height: i32,
}

thread_local! {
    static ALTTAB: RefCell<AltTabState> = RefCell::new(AltTabState {
        hwnd: null_mut(),
        items: Vec::new(),
        selected: 0,
        hover: None,
        hover_close: false,
        hover_esc: false,
        width: 540,
        height: 280,
    });
}

#[allow(dead_code)]
pub fn is_visible() -> bool {
    VISIBLE.load(Ordering::SeqCst)
}

fn card_rect(idx: usize, cols: usize) -> RECT {
    let r = (idx / cols) as i32;
    let c = (idx % cols) as i32;
    let left = PAD + c * (CARD_W + GAP);
    let top = HDR_H + 8 + r * (CARD_H + GAP);
    RECT {
        left,
        top,
        right: left + CARD_W,
        bottom: top + CARD_H,
    }
}

fn close_rect(card: &RECT) -> RECT {
    RECT {
        left: card.right - 26,
        top: card.top + 5,
        right: card.right - 5,
        bottom: card.top + TITLE_H - 5,
    }
}

fn esc_rect(w: i32) -> RECT {
    RECT {
        left: w - 92,
        top: 14,
        right: w - 18,
        bottom: 40,
    }
}

fn pt_in(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

unsafe fn unregister_all_thumbs() {
    let thumbs: Vec<isize> = ALTTAB.with(|a| {
        let mut a = a.borrow_mut();
        a.items
            .iter_mut()
            .filter_map(|it| {
                let t = it.thumb;
                it.thumb = 0;
                if t != 0 { Some(t) } else { None }
            })
            .collect()
    });
    for t in thumbs {
        DwmUnregisterThumbnail(t);
    }
}

unsafe fn register_and_place_thumbs(host: HWND) {
    let (items_meta, cols) = ALTTAB.with(|a| {
        let a = a.borrow();
        let cols = a.items.len().min(MAX_COLS).max(1);
        let meta: Vec<(usize, HWND, isize)> = a
            .items
            .iter()
            .enumerate()
            .map(|(i, it)| (i, it.hwnd, it.thumb))
            .collect();
        (meta, cols)
    });

    for (idx, src, existing) in items_meta {
        let mut thumb = existing;
        if thumb == 0 && !src.is_null() && IsWindow(src) != 0 {
            if DwmRegisterThumbnail(host, src, &mut thumb) != 0 {
                thumb = 0;
            } else {
                ALTTAB.with(|a| {
                    if let Some(it) = a.borrow_mut().items.get_mut(idx) {
                        it.thumb = thumb;
                    }
                });
            }
        }
        if thumb == 0 {
            continue;
        }
        let cr = card_rect(idx, cols);
        let box_l = cr.left + 10;
        let box_t = cr.top + TITLE_H + 2;
        let box_r = cr.right - 10;
        let box_b = cr.bottom - CAPTION_H - 4;
        let bw = (box_r - box_l).max(1);
        let bh = (box_b - box_t).max(1);

        let mut sz = SIZE { cx: bw, cy: bh };
        let _ = DwmQueryThumbnailSourceSize(thumb, &mut sz);
        let sw = sz.cx.max(1) as f32;
        let sh = sz.cy.max(1) as f32;
        let scale = (bw as f32 / sw).min(bh as f32 / sh);
        let dw = (sw * scale).round().max(1.0) as i32;
        let dh = (sh * scale).round().max(1.0) as i32;
        let dx = box_l + (bw - dw) / 2;
        let dy = box_t + (bh - dh) / 2;

        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION
                | DWM_TNP_OPACITY
                | DWM_TNP_VISIBLE
                | DWM_TNP_SOURCECLIENTAREAONLY,
            rcDestination: RECT {
                left: dx,
                top: dy,
                right: dx + dw,
                bottom: dy + dh,
            },
            rcSource: RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            opacity: 255,
            fVisible: TRUE,
            fSourceClientAreaOnly: TRUE,
        };
        let _ = DwmUpdateThumbnailProperties(thumb, &props);
    }
}

unsafe fn ensure_window() -> HWND {
    let existing = ALTTAB.with(|a| a.borrow().hwnd);
    if !existing.is_null() {
        return existing;
    }
    let hinst = GetModuleHandleW(null_mut());
    let cls = wide("TaskbarRustAltTab");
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
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        cls.as_ptr(),
        wide("Window Switcher").as_ptr(),
        WS_POPUP,
        0,
        0,
        540,
        280,
        null_mut(),
        null_mut(),
        hinst,
        null_mut(),
    );
    if !hwnd.is_null() {
        let corner: i32 = 2; // DWMWCP_ROUND (8px)
        let _ = DwmSetWindowAttribute(
            hwnd,
            33,
            &corner as *const i32 as *const core::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        );
        let bcol: u32 = 0xFFFF_FFFE; // DWMWA_COLOR_NONE — canvas draws crisp 1px rim
        let _ = DwmSetWindowAttribute(
            hwnd,
            34,
            &bcol as *const u32 as *const core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );
        ALTTAB.with(|a| a.borrow_mut().hwnd = hwnd);
    }
    hwnd
}

pub unsafe fn step(st: &AppState, backward: bool) {
    if !VISIBLE.load(Ordering::SeqCst) {
        let mut items: Vec<SwitchItem> = st
            .tasks
            .iter()
            .filter(|t| !t.hwnd.is_null() && IsWindow(t.hwnd) != 0 && IsWindowVisible(t.hwnd) != 0)
            .map(|t| SwitchItem {
                hwnd: t.hwnd,
                title: t.title.clone(),
                icon: t.icon.clone(),
                thumb: 0,
            })
            .collect();
        if items.is_empty() {
            return;
        }
        let fg = GetForegroundWindow();
        if let Some(pos) = items.iter().position(|it| it.hwnd == fg) {
            let cur = items.remove(pos);
            items.insert(0, cur);
        }
        let n = items.len();
        let cols = n.min(MAX_COLS).max(2);
        let rows = (n + cols - 1) / cols;
        let width = (PAD * 2 + cols as i32 * CARD_W + (cols as i32 - 1).max(0) * GAP).max(560);
        let height = HDR_H + 8 + rows as i32 * CARD_H + (rows as i32 - 1).max(0) * GAP + PAD + FOOT_H;
        let sel = if n > 1 {
            if backward { n - 1 } else { 1 }
        } else {
            0
        };
        let hwnd = ensure_window();
        if hwnd.is_null() {
            return;
        }
        ALTTAB.with(|a| {
            let mut a = a.borrow_mut();
            a.items = items;
            a.selected = sel;
            a.hover = None;
            a.hover_close = false;
            a.hover_esc = false;
            a.width = width;
            a.height = height;
        });
        let mut wa: RECT = std::mem::zeroed();
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            &mut wa as *mut RECT as *mut core::ffi::c_void,
            0,
        );
        let x = wa.left + ((wa.right - wa.left) - width) / 2;
        let y = wa.top + ((wa.bottom - wa.top) - height) / 2;
        VISIBLE.store(true, Ordering::SeqCst);
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            width,
            height,
            SWP_SHOWWINDOW | SWP_NOACTIVATE,
        );
        register_and_place_thumbs(hwnd);
        InvalidateRect(hwnd, null_mut(), FALSE);
    } else {
        ALTTAB.with(|a| {
            let mut a = a.borrow_mut();
            let n = a.items.len();
            if n > 0 {
                a.selected = if backward {
                    (a.selected + n - 1) % n
                } else {
                    (a.selected + 1) % n
                };
            }
        });
        let hwnd = ALTTAB.with(|a| a.borrow().hwnd);
        if !hwnd.is_null() {
            InvalidateRect(hwnd, null_mut(), FALSE);
        }
    }
}

pub unsafe fn jump(idx: usize) {
    if !VISIBLE.load(Ordering::SeqCst) {
        return;
    }
    let valid = ALTTAB.with(|a| {
        let mut a = a.borrow_mut();
        if idx < a.items.len() {
            a.selected = idx;
            true
        } else {
            false
        }
    });
    if valid {
        commit();
    }
}

pub unsafe fn close_selected() {
    if !VISIBLE.load(Ordering::SeqCst) {
        return;
    }
    let (hwnd, target, thumb) = ALTTAB.with(|a| {
        let mut a = a.borrow_mut();
        let idx = a.selected;
        if idx < a.items.len() {
            let it = a.items.remove(idx);
            if a.selected >= a.items.len() && !a.items.is_empty() {
                a.selected = a.items.len() - 1;
            }
            return (a.hwnd, Some(it.hwnd), it.thumb);
        }
        (a.hwnd, None, 0)
    });
    if thumb != 0 {
        DwmUnregisterThumbnail(thumb);
    }
    if let Some(t) = target {
        PostMessageW(t, WM_CLOSE, 0, 0);
    }
    if ALTTAB.with(|a| a.borrow().items.is_empty()) {
        cancel();
    } else if !hwnd.is_null() {
        register_and_place_thumbs(hwnd);
        InvalidateRect(hwnd, null_mut(), FALSE);
    }
}

pub unsafe fn commit() {
    if !VISIBLE.swap(false, Ordering::SeqCst) {
        return;
    }
    let (hwnd, target) = ALTTAB.with(|a| {
        let a = a.borrow();
        (a.hwnd, a.items.get(a.selected).map(|it| it.hwnd))
    });
    unregister_all_thumbs();
    if !hwnd.is_null() {
        ShowWindow(hwnd, SW_HIDE);
    }
    if let Some(t) = target {
        if !t.is_null() && IsWindow(t) != 0 {
            if IsIconic(t) != 0 {
                ShowWindow(t, SW_RESTORE);
            }
            SetForegroundWindow(t);
        }
    }
}

pub unsafe fn cancel() {
    if !VISIBLE.swap(false, Ordering::SeqCst) {
        return;
    }
    let hwnd = ALTTAB.with(|a| a.borrow().hwnd);
    unregister_all_thumbs();
    if !hwnd.is_null() {
        ShowWindow(hwnd, SW_HIDE);
    }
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
        CLEARTYPE_QUALITY as u32,
        DEFAULT_PITCH as u32,
        wide(face).as_ptr(),
    )
}

unsafe fn draw_txt(dc: HDC, txt: &str, r: &RECT, font: HFONT, col: u32, flags: u32) {
    let mut rc = *r;
    let w = wide(txt);
    let of = SelectObject(dc, font as HGDIOBJ);
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, col);
    DrawTextW(dc, w.as_ptr(), w.len() as i32 - 1, &mut rc, flags | DT_NOPREFIX);
    SelectObject(dc, of);
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() {
        return;
    }
    let (w, h) = ALTTAB.with(|a| {
        let a = a.borrow();
        (a.width, a.height)
    });
    if w <= 0 || h <= 0 {
        EndPaint(hwnd, &ps);
        return;
    }
    let Some(mut canvas) = Canvas::new(w, h) else {
        EndPaint(hwnd, &ps);
        return;
    };
    let dc = canvas.dc;
    let full = RECT { left: 0, top: 0, right: w, bottom: h };

    // Solid obsidian #181E2C surface
    let bg = rgb(24, 30, 44);
    let card_bg = rgb(31, 39, 56);
    let card_hov = rgb(39, 49, 70);
    let well_bg = rgb(14, 18, 28);
    let badge_bg = rgb(20, 26, 40);
    let text_pri = rgb(248, 250, 252);
    let text_sec = rgb(164, 178, 202);
    let text_dim = rgb(120, 134, 158);
    let accent = rgb(96, 165, 250);
    let border_col = rgb(148, 172, 208);

    canvas.blend_round_rect(&full, 8, bg, 1.0);

    let f_title = make_font(12, 700, "Segoe UI Variable Display");
    let f_ui = make_font(12, 400, "Segoe UI Variable Text");
    let f_semi = make_font(12, 600, "Segoe UI Variable Text");
    let f_sm = make_font(11, 400, "Segoe UI Variable Small");
    let f_mono = make_font(11, 600, "Cascadia Mono");
    let f_ic = make_font(13, 400, "Segoe Fluent Icons");
    let f_close = make_font(10, 400, "Segoe Fluent Icons");

    ALTTAB.with(|a| {
        let a = a.borrow();
        let n = a.items.len();
        let cols = n.min(MAX_COLS).max(1);

        // Header bar: icon + SWITCHER · N ACTIVE WINDOWS + [Alt+Tab] + [Esc] Close
        draw_txt(
            dc,
            "\u{E7C4}",
            &RECT { left: PAD, top: 14, right: PAD + 24, bottom: 40 },
            f_ic,
            accent,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
        draw_txt(
            dc,
            "SWITCHER",
            &RECT { left: PAD + 30, top: 11, right: 260, bottom: 28 },
            f_title,
            text_pri,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT,
        );
        let sub = format!("{} ACTIVE WINDOW{}", n, if n == 1 { "" } else { "S" });
        draw_txt(
            dc,
            &sub,
            &RECT { left: PAD + 30, top: 28, right: 260, bottom: 44 },
            f_sm,
            text_dim,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT,
        );

        // [Alt+Tab] badge
        let alt_r = RECT { left: w - 172, top: 14, right: w - 100, bottom: 40 };
        canvas.blend_round_rect(&alt_r, 6, badge_bg, 1.0);
        canvas.stroke_round_rect_aa(&alt_r, 6, border_col, 0.24);
        draw_txt(dc, "Alt+Tab", &alt_r, f_sm, text_sec, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

        // [Esc] Close button
        let er = esc_rect(w);
        canvas.blend_round_rect(&er, 6, if a.hover_esc { card_hov } else { badge_bg }, 1.0);
        canvas.stroke_round_rect_aa(&er, 6, border_col, 0.24);
        draw_txt(dc, "Esc Close", &er, f_sm, text_sec, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

        canvas.blend_hline(PAD, w - PAD, HDR_H, border_col, 0.16);

        for (i, item) in a.items.iter().enumerate() {
            let card = card_rect(i, cols);
            let sel = i == a.selected;
            let hov = a.hover == Some(i);
            canvas.blend_round_rect(&card, 8, if sel || hov { card_hov } else { card_bg }, 1.0);
            canvas.stroke_round_rect_aa(
                &card,
                8,
                if sel { accent } else { border_col },
                if sel { 0.85 } else { 0.22 },
            );

            // Numbered badge [1]..[9] on left of card header
            let mut tx_left = card.left + 10;
            if i < 9 {
                let br = RECT {
                    left: card.left + 8,
                    top: card.top + 6,
                    right: card.left + 32,
                    bottom: card.top + TITLE_H - 6,
                };
                canvas.blend_round_rect(&br, 5, if sel { accent } else { badge_bg }, if sel { 0.22 } else { 1.0 });
                canvas.stroke_round_rect_aa(&br, 5, if sel { accent } else { border_col }, if sel { 0.7 } else { 0.25 });
                draw_txt(
                    dc,
                    &format!("{}", i + 1),
                    &br,
                    f_mono,
                    if sel { accent } else { text_sec },
                    DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                );
                tx_left = br.right + 6;
            }

            // 16px app icon
            let ic_sz = 16;
            let ic_y = card.top + (TITLE_H - ic_sz) / 2;
            if let Some(icon) = &item.icon {
                let pixels = icon.bitmap(ic_sz);
                canvas.blend_icon(&pixels, ic_sz, tx_left, ic_y);
                tx_left += ic_sz + 6;
            }

            let show_close = sel || hov;
            let tr = RECT {
                left: tx_left,
                top: card.top,
                right: card.right - if show_close { 30 } else { 8 },
                bottom: card.top + TITLE_H,
            };
            draw_txt(
                dc,
                &item.title,
                &tr,
                if sel { f_semi } else { f_ui },
                if sel || hov { text_pri } else { text_sec },
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
            );

            if show_close {
                let cr = close_rect(&card);
                if hov && a.hover_close {
                    canvas.blend_round_rect(&cr, 5, CLOSE_RED, 1.0);
                }
                draw_txt(
                    dc,
                    "\u{E711}",
                    &cr,
                    f_close,
                    if hov && a.hover_close { rgb(255, 255, 255) } else { text_dim },
                    DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                );
            }

            // Dark preview well backing the DWM thumbnail
            let well = RECT {
                left: card.left + 10,
                top: card.top + TITLE_H + 2,
                right: card.right - 10,
                bottom: card.bottom - CAPTION_H - 4,
            };
            canvas.blend_round_rect(&well, 6, well_bg, 1.0);
            if item.thumb == 0 {
                let body_cx = (well.left + well.right) / 2;
                let body_cy = (well.top + well.bottom) / 2;
                if let Some(icon) = &item.icon {
                    let big = 38;
                    let pixels = icon.bitmap(big);
                    canvas.blend_icon(&pixels, big, body_cx - big / 2, body_cy - big / 2);
                }
            }

            // Bottom caption
            let cap = if i < 9 {
                format!("[{}] {}", i + 1, item.title)
            } else {
                item.title.clone()
            };
            draw_txt(
                dc,
                &cap,
                &RECT { left: card.left + 10, top: card.bottom - CAPTION_H - 2, right: card.right - 10, bottom: card.bottom - 2 },
                f_sm,
                if sel { text_pri } else { text_dim },
                DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_END_ELLIPSIS,
            );
        }

        // Footer bar
        let foot_y = h - FOOT_H;
        canvas.blend_hline(PAD, w - PAD, foot_y, border_col, 0.16);
        let max_num = n.min(9);
        let foot_txt = format!(
            "Press [1-{}] to quick-jump  ·  [Tab] Navigate  ·  [Del] Close  ·  [Esc] Cancel",
            max_num.max(1)
        );
        draw_txt(
            dc,
            &foot_txt,
            &RECT { left: PAD, top: foot_y + 2, right: w - PAD, bottom: h - 2 },
            f_sm,
            text_dim,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
    });

    // Single crisp 1px outer rim aligned to DWM 8px corners
    canvas.stroke_round_rect_aa(&full, 8, border_col, 0.34);

    BitBlt(hdc, 0, 0, w, h, dc, 0, 0, SRCCOPY);
    for f in [f_title, f_ui, f_semi, f_sm, f_mono, f_ic, f_close] {
        DeleteObject(f as HGDIOBJ);
    }
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let changed = ALTTAB.with(|a| {
                let mut a = a.borrow_mut();
                let cols = a.items.len().min(MAX_COLS).max(1);
                let he = pt_in(&esc_rect(a.width), x, y);
                let mut nh = None;
                let mut nc = false;
                for i in 0..a.items.len() {
                    let cr = card_rect(i, cols);
                    if pt_in(&cr, x, y) {
                        nh = Some(i);
                        nc = pt_in(&close_rect(&cr), x, y);
                        break;
                    }
                }
                if a.hover != nh || a.hover_close != nc || a.hover_esc != he {
                    a.hover = nh;
                    a.hover_close = nc;
                    a.hover_esc = he;
                    true
                } else {
                    false
                }
            });
            if changed {
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            let mut tme: TRACKMOUSEEVENT = std::mem::zeroed();
            tme.cbSize = std::mem::size_of::<TRACKMOUSEEVENT>() as u32;
            tme.dwFlags = TME_LEAVE;
            tme.hwndTrack = hwnd;
            TrackMouseEvent(&mut tme);
            0
        }
        WM_MOUSELEAVE => {
            ALTTAB.with(|a| {
                let mut a = a.borrow_mut();
                a.hover = None;
                a.hover_close = false;
                a.hover_esc = false;
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let w = ALTTAB.with(|a| a.borrow().width);
            if pt_in(&esc_rect(w), x, y) {
                cancel();
                return 0;
            }
            let hit = ALTTAB.with(|a| {
                let a = a.borrow();
                let cols = a.items.len().min(MAX_COLS).max(1);
                for i in 0..a.items.len() {
                    let cr = card_rect(i, cols);
                    if pt_in(&cr, x, y) {
                        return Some((i, pt_in(&close_rect(&cr), x, y)));
                    }
                }
                None
            });
            match hit {
                Some((idx, true)) => {
                    ALTTAB.with(|a| a.borrow_mut().selected = idx);
                    close_selected();
                }
                Some((idx, false)) => {
                    ALTTAB.with(|a| a.borrow_mut().selected = idx);
                    commit();
                }
                None => cancel(),
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
