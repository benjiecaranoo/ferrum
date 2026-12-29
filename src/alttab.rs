//! Custom Windows 11 style flat dark Mica `Alt+Tab` window switcher.
//!
//! Invoked via `WM_ALTTAB_STEP` (forward/backward) and committed on `Alt` keyup
//! (`WM_ALTTAB_COMMIT`), or cancelled on `Esc`.

use std::cell::RefCell;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::canvas::Canvas;
use crate::icons::AppIcon;
use crate::state::AppState;
use crate::util::{rgb, wide};

const CARD_W: i32 = 168;
const CARD_H: i32 = 112;
const GAP: i32 = 12;
const PAD: i32 = 18;
const MAX_COLS: usize = 6;

static VISIBLE: AtomicBool = AtomicBool::new(false);

struct SwitchItem {
    hwnd: HWND,
    title: String,
    icon: Option<std::rc::Rc<AppIcon>>,
}

struct AltTabState {
    hwnd: HWND,
    items: Vec<SwitchItem>,
    selected: usize,
    width: i32,
    height: i32,
}

thread_local! {
    static ALTTAB: RefCell<AltTabState> = RefCell::new(AltTabState {
        hwnd: null_mut(),
        items: Vec::new(),
        selected: 0,
        width: 320,
        height: 160,
    });
}

#[allow(dead_code)]
pub fn is_visible() -> bool {
    VISIBLE.load(Ordering::SeqCst)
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
        160,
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
        SetWindowPos(hwnd, HWND_TOPMOST, x, y, width, height, SWP_SHOWWINDOW | SWP_NOACTIVATE);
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
    if !hwnd.is_null() {
        ShowWindow(hwnd, SW_HIDE);
    }
}

unsafe fn make_font(px: i32, weight: i32) -> HFONT {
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
        wide("Segoe UI Variable Text").as_ptr(),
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

    let f_ui = make_font(12, 400);
    let f_semi = make_font(12, 600);

    ALTTAB.with(|a| {
        let a = a.borrow();
        let n = a.items.len();
        let cols = n.min(MAX_COLS).max(1);
        for (i, item) in a.items.iter().enumerate() {
            let r = (i / cols) as i32;
            let c = (i % cols) as i32;
            let left = PAD + c * (CARD_W + GAP);
            let top = PAD + r * (CARD_H + GAP);
            let card = RECT { left, top, right: left + CARD_W, bottom: top + CARD_H };
            let sel = i == a.selected;
            let fill = if sel { th.panel_hover } else { th.panel_tile };
            canvas.blend_round_rect(&card, 8, fill, 0.95);
            if sel {
                canvas.stroke_round_rect_aa(&card, 8, th.accent, 0.95);
            }
            if let Some(icon) = &item.icon {
                let sz = 36;
                let pixels = icon.bitmap(sz);
                canvas.blend_icon(&pixels, sz, left + (CARD_W - sz) / 2, top + 20);
            } else {
                canvas.blend_round_rect(
                    &RECT { left: left + CARD_W / 2 - 16, top: top + 22, right: left + CARD_W / 2 + 16, bottom: top + 54 },
                    8,
                    rgb(64, 68, 78),
                    0.8,
                );
            }
            let mut tr = RECT {
                left: left + 10,
                top: top + 66,
                right: left + CARD_W - 10,
                bottom: top + CARD_H - 10,
            };
            let wtxt = wide(&item.title);
            let of = SelectObject(canvas.dc, if sel { f_semi } else { f_ui } as HGDIOBJ);
            SetBkMode(canvas.dc, TRANSPARENT as i32);
            SetTextColor(canvas.dc, if sel { th.text } else { th.text_dim });
            DrawTextW(
                canvas.dc,
                wtxt.as_ptr(),
                wtxt.len() as i32 - 1,
                &mut tr,
                DT_CENTER | DT_WORDBREAK | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            SelectObject(canvas.dc, of);
        }
    });

    BitBlt(hdc, 0, 0, w, h, canvas.dc, 0, 0, SRCCOPY);
    DeleteObject(f_ui as HGDIOBJ);
    DeleteObject(f_semi as HGDIOBJ);
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let clicked = ALTTAB.with(|a| {
                let a = a.borrow();
                let cols = a.items.len().min(MAX_COLS).max(1);
                for i in 0..a.items.len() {
                    let r = (i / cols) as i32;
                    let c = (i % cols) as i32;
                    let left = PAD + c * (CARD_W + GAP);
                    let top = PAD + r * (CARD_H + GAP);
                    if x >= left && x < left + CARD_W && y >= top && y < top + CARD_H {
                        return Some(i);
                    }
                }
                None
            });
            if let Some(idx) = clicked {
                ALTTAB.with(|a| a.borrow_mut().selected = idx);
                commit();
            } else {
                cancel();
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
