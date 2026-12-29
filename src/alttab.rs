//! Custom Windows 11 style flat dark Mica `Alt+Tab` window switcher with live
//! DWM window thumbnails, app icon title strips, and hover close (`×`) button.
//!
//! Invoked via `WM_ALTTAB_STEP` (forward/backward) and committed on `Alt` keyup
//! (`WM_ALTTAB_COMMIT`), or cancelled on `Esc`.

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
use crate::util::{rgb, wide};

const CARD_W: i32 = 224;
const CARD_H: i32 = 160;
const TITLE_H: i32 = 30;
const GAP: i32 = 14;
const PAD: i32 = 20;
const MAX_COLS: usize = 5;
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
        width: 320,
        height: 180,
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
    let top = PAD + r * (CARD_H + GAP);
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
        top: card.top + 4,
        right: card.right - 4,
        bottom: card.top + TITLE_H - 4,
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
        let box_l = cr.left + 8;
        let box_t = cr.top + TITLE_H + 2;
        let box_r = cr.right - 8;
        let box_b = cr.bottom - 8;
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
        320,
        180,
        null_mut(),
        null_mut(),
        hinst,
        null_mut(),
    );
    if !hwnd.is_null() {
        let corner: i32 = 2; // DWMWCP_ROUND
        let _ = DwmSetWindowAttribute(
            hwnd,
            33,
            &corner as *const i32 as *const core::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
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
        // Put the currently active window first so stepping once selects the previous window.
        let fg = GetForegroundWindow();
        if let Some(pos) = items.iter().position(|it| it.hwnd == fg) {
            let cur = items.remove(pos);
            items.insert(0, cur);
        }
        let n = items.len();
        let cols = n.min(MAX_COLS);
        let rows = (n + cols - 1) / cols;
        let width = PAD * 2 + cols as i32 * CARD_W + (cols as i32 - 1).max(0) * GAP;
        let height = PAD * 2 + rows as i32 * CARD_H + (rows as i32 - 1).max(0) * GAP;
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
    let th = crate::theme::current();
    let full = RECT { left: 0, top: 0, right: w, bottom: h };
    canvas.paint_mica_panel(&full, 12);

    let f_ui = make_font(12, 400, "Segoe UI Variable Text");
    let f_semi = make_font(12, 600, "Segoe UI Variable Text");
    let f_close = make_font(10, 400, "Segoe Fluent Icons");

    ALTTAB.with(|a| {
        let a = a.borrow();
        let n = a.items.len();
        let cols = n.min(MAX_COLS).max(1);
        for (i, item) in a.items.iter().enumerate() {
            let card = card_rect(i, cols);
            let sel = i == a.selected;
            let hov = a.hover == Some(i);
            let fill = if sel || hov { th.panel_hover } else { th.panel_tile };
            canvas.blend_round_rect(&card, 8, fill, 0.96);
            if sel {
                canvas.stroke_round_rect_aa(&card, 8, th.accent, 0.95);
            }

            // Title bar strip with 16px app icon + title + hover close button
            let ic_sz = 16;
            let ic_x = card.left + 8;
            let ic_y = card.top + (TITLE_H - ic_sz) / 2;
            if let Some(icon) = &item.icon {
                let pixels = icon.bitmap(ic_sz);
                canvas.blend_icon(&pixels, ic_sz, ic_x, ic_y);
            } else {
                canvas.blend_round_rect(
                    &RECT { left: ic_x, top: ic_y, right: ic_x + ic_sz, bottom: ic_y + ic_sz },
                    4,
                    rgb(64, 68, 78),
                    0.8,
                );
            }

            let show_close = sel || hov;
            let mut tr = RECT {
                left: ic_x + ic_sz + 8,
                top: card.top,
                right: card.right - if show_close { 30 } else { 8 },
                bottom: card.top + TITLE_H,
            };
            let wtxt = wide(&item.title);
            let of = SelectObject(canvas.dc, if sel { f_semi } else { f_ui } as HGDIOBJ);
            SetBkMode(canvas.dc, TRANSPARENT as i32);
            SetTextColor(canvas.dc, if sel || hov { th.text } else { th.text_dim });
            DrawTextW(
                canvas.dc,
                wtxt.as_ptr(),
                wtxt.len() as i32 - 1,
                &mut tr,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            SelectObject(canvas.dc, of);

            if show_close {
                let cr = close_rect(&card);
                if hov && a.hover_close {
                    canvas.blend_round_rect(&cr, 5, rgb(224, 68, 72), 0.92);
                }
                let mut xrc = cr;
                let wx = wide("\u{E711}");
                let oc = SelectObject(canvas.dc, f_close as HGDIOBJ);
                SetTextColor(canvas.dc, if hov && a.hover_close { rgb(255, 255, 255) } else { th.text_dim });
                DrawTextW(canvas.dc, wx.as_ptr(), wx.len() as i32 - 1, &mut xrc, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX);
                SelectObject(canvas.dc, oc);
            }

            // Fallback large icon only when DWM thumbnail failed to register
            if item.thumb == 0 {
                let body_cy = card.top + TITLE_H + (CARD_H - TITLE_H - 8) / 2;
                let body_cx = (card.left + card.right) / 2;
                if let Some(icon) = &item.icon {
                    let big = 40;
                    let pixels = icon.bitmap(big);
                    canvas.blend_icon(&pixels, big, body_cx - big / 2, body_cy - big / 2);
                }
            } else {
                // Dark preview well backing the DWM thumbnail
                let well = RECT {
                    left: card.left + 8,
                    top: card.top + TITLE_H + 2,
                    right: card.right - 8,
                    bottom: card.bottom - 8,
                };
                canvas.blend_round_rect(&well, 5, rgb(14, 15, 19), 0.85);
            }
        }
    });

    BitBlt(hdc, 0, 0, w, h, canvas.dc, 0, 0, SRCCOPY);
    DeleteObject(f_ui as HGDIOBJ);
    DeleteObject(f_semi as HGDIOBJ);
    DeleteObject(f_close as HGDIOBJ);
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
                if a.hover != nh || a.hover_close != nc {
                    a.hover = nh;
                    a.hover_close = nc;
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
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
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
                    let (target, thumb) = ALTTAB.with(|a| {
                        let mut a = a.borrow_mut();
                        if idx < a.items.len() {
                            let it = a.items.remove(idx);
                            if a.selected >= a.items.len() && !a.items.is_empty() {
                                a.selected = a.items.len() - 1;
                            }
                            return (Some(it.hwnd), it.thumb);
                        }
                        (None, 0)
                    });
                    if thumb != 0 {
                        DwmUnregisterThumbnail(thumb);
                    }
                    if let Some(t) = target {
                        PostMessageW(t, WM_CLOSE, 0, 0);
                    }
                    if ALTTAB.with(|a| a.borrow().items.is_empty()) {
                        cancel();
                    } else {
                        register_and_place_thumbs(hwnd);
                        InvalidateRect(hwnd, null_mut(), FALSE);
                    }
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
