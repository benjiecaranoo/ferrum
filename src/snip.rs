//! Ultra-fast native Rust region screenshot tool (`Ferrum Snip`).
//! Works cleanly with `explorer.exe` off — captures the virtual screen,
//! shows a crisp dimmed overlay, lets you drag a flat selection box with a
//! live `W × H` badge, and copies the cropped bitmap directly to the clipboard
//! (`CF_BITMAP`) on release. Press `Esc` or right-click to cancel.

use std::cell::RefCell;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::wide;

struct SnipState {
    hwnd: HWND,
    orig_bmp: HBITMAP,
    dim_bmp: HBITMAP,
    scr_x: i32,
    scr_y: i32,
    scr_w: i32,
    scr_h: i32,
    dragging: bool,
    start: (i32, i32),
    cur: (i32, i32),
}

thread_local! {
    static SNIP: RefCell<SnipState> = RefCell::new(SnipState {
        hwnd: null_mut(),
        orig_bmp: null_mut(),
        dim_bmp: null_mut(),
        scr_x: 0,
        scr_y: 0,
        scr_w: 0,
        scr_h: 0,
        dragging: false,
        start: (0, 0),
        cur: (0, 0),
    });
}

fn norm_rect(a: (i32, i32), b: (i32, i32)) -> RECT {
    RECT {
        left: a.0.min(b.0),
        top: a.1.min(b.1),
        right: a.0.max(b.0),
        bottom: a.1.max(b.1),
    }
}

unsafe fn make_dimmed_copy(hdc: HDC, src: HBITMAP, w: i32, h: i32) -> HBITMAP {
    let dst = CreateCompatibleBitmap(hdc, w, h);
    let sdc = CreateCompatibleDC(hdc);
    let ddc = CreateCompatibleDC(hdc);
    let os = SelectObject(sdc, src as HGDIOBJ);
    let od = SelectObject(ddc, dst as HGDIOBJ);
    BitBlt(ddc, 0, 0, w, h, sdc, 0, 0, SRCCOPY);

    // Darken by 50% using AlphaBlend with a black 1x1 brush bitmap.
    let black = CreateCompatibleBitmap(hdc, 1, 1);
    let bdc = CreateCompatibleDC(hdc);
    let ob = SelectObject(bdc, black as HGDIOBJ);
    let br = CreateSolidBrush(0x00000000);
    FillRect(bdc, &RECT { left: 0, top: 0, right: 1, bottom: 1 }, br);
    DeleteObject(br as HGDIOBJ);
    let bf = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 120,
        AlphaFormat: 0,
    };
    let _ = GdiAlphaBlend(ddc, 0, 0, w, h, bdc, 0, 0, 1, 1, bf);
    SelectObject(bdc, ob);
    DeleteDC(bdc);
    DeleteObject(black as HGDIOBJ);

    SelectObject(sdc, os);
    SelectObject(ddc, od);
    DeleteDC(sdc);
    DeleteDC(ddc);
    dst
}

unsafe fn copy_region_to_clipboard(hwnd: HWND, src: HBITMAP, r: &RECT) {
    let rw = r.right - r.left;
    let rh = r.bottom - r.top;
    if rw < 2 || rh < 2 {
        return;
    }
    let hdc = GetDC(hwnd);
    if hdc.is_null() {
        return;
    }
    let out_bmp = CreateCompatibleBitmap(hdc, rw, rh);
    let sdc = CreateCompatibleDC(hdc);
    let ddc = CreateCompatibleDC(hdc);
    let os = SelectObject(sdc, src as HGDIOBJ);
    let od = SelectObject(ddc, out_bmp as HGDIOBJ);
    BitBlt(ddc, 0, 0, rw, rh, sdc, r.left, r.top, SRCCOPY);
    SelectObject(sdc, os);
    SelectObject(ddc, od);
    DeleteDC(sdc);
    DeleteDC(ddc);
    ReleaseDC(hwnd, hdc);

    if OpenClipboard(hwnd) != 0 {
        EmptyClipboard();
        // CF_BITMAP = 2; clipboard owns out_bmp on success.
        if SetClipboardData(2, out_bmp as _).is_null() {
            DeleteObject(out_bmp as HGDIOBJ);
        }
        CloseClipboard();
    } else {
        DeleteObject(out_bmp as HGDIOBJ);
    }
}

unsafe fn cleanup(hwnd: HWND) {
    SNIP.with(|s| {
        let mut s = s.borrow_mut();
        if !s.orig_bmp.is_null() {
            DeleteObject(s.orig_bmp as HGDIOBJ);
            s.orig_bmp = null_mut();
        }
        if !s.dim_bmp.is_null() {
            DeleteObject(s.dim_bmp as HGDIOBJ);
            s.dim_bmp = null_mut();
        }
        s.hwnd = null_mut();
        s.dragging = false;
    });
    if !hwnd.is_null() {
        DestroyWindow(hwnd);
    }
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() {
        return;
    }
    SNIP.with(|s| {
        let s = s.borrow();
        if s.orig_bmp.is_null() || s.dim_bmp.is_null() {
            return;
        }
        let mem = CreateCompatibleDC(hdc);
        let back = CreateCompatibleBitmap(hdc, s.scr_w, s.scr_h);
        let old_b = SelectObject(mem, back as HGDIOBJ);

        // Draw dimmed background
        let sdc = CreateCompatibleDC(mem);
        let od = SelectObject(sdc, s.dim_bmp as HGDIOBJ);
        BitBlt(mem, 0, 0, s.scr_w, s.scr_h, sdc, 0, 0, SRCCOPY);

        if s.dragging {
            let r = norm_rect(s.start, s.cur);
            let rw = r.right - r.left;
            let rh = r.bottom - r.top;
            if rw > 0 && rh > 0 {
                // Draw bright un-dimmed region inside selection
                SelectObject(sdc, s.orig_bmp as HGDIOBJ);
                BitBlt(mem, r.left, r.top, rw, rh, sdc, r.left, r.top, SRCCOPY);

                // Crisp flat blue border
                let pen = CreatePen(PS_SOLID, 2, 0x00FF9A3C);
                let op = SelectObject(mem, pen as HGDIOBJ);
                let ob = SelectObject(mem, GetStockObject(NULL_BRUSH));
                Rectangle(mem, r.left, r.top, r.right, r.bottom);
                SelectObject(mem, ob);
                SelectObject(mem, op);
                DeleteObject(pen as HGDIOBJ);

                // Live W × H badge
                let txt = wide(&format!("{} × {}", rw, rh));
                let by = if r.top >= 26 { r.top - 24 } else { r.bottom + 4 };
                let badge = RECT { left: r.left, top: by, right: r.left + 92, bottom: by + 20 };
                let br = CreateSolidBrush(0x001E1E1E);
                FillRect(mem, &badge, br);
                DeleteObject(br as HGDIOBJ);
                let font = CreateFontW(
                    -12, 0, 0, 0, 600, 0, 0, 0,
                    DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32,
                    CLEARTYPE_QUALITY as u32, DEFAULT_PITCH as u32, wide("Segoe UI").as_ptr(),
                );
                let of = SelectObject(mem, font as HGDIOBJ);
                SetTextColor(mem, 0x00FFFFFF);
                SetBkMode(mem, TRANSPARENT as i32);
                let mut tr = badge;
                DrawTextW(mem, txt.as_ptr(), txt.len() as i32 - 1, &mut tr, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                SelectObject(mem, of);
                DeleteObject(font as HGDIOBJ);
            }
        } else {
            // Subtle hint pill at top center
            let hint = RECT { left: s.scr_w / 2 - 165, top: 20, right: s.scr_w / 2 + 165, bottom: 50 };
            let br = CreateSolidBrush(0x001E1E1E);
            FillRect(mem, &hint, br);
            DeleteObject(br as HGDIOBJ);
            let font = CreateFontW(
                -13, 0, 0, 0, 600, 0, 0, 0,
                DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32,
                CLEARTYPE_QUALITY as u32, DEFAULT_PITCH as u32, wide("Segoe UI").as_ptr(),
            );
            let of = SelectObject(mem, font as HGDIOBJ);
            SetTextColor(mem, 0x00FFFFFF);
            SetBkMode(mem, TRANSPARENT as i32);
            let msg = wide("Drag to capture  •  Esc / Right-click to cancel");
            let mut tr = hint;
            DrawTextW(mem, msg.as_ptr(), msg.len() as i32 - 1, &mut tr, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            SelectObject(mem, of);
            DeleteObject(font as HGDIOBJ);
        }

        SelectObject(sdc, od);
        DeleteDC(sdc);
        BitBlt(hdc, 0, 0, s.scr_w, s.scr_h, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old_b);
        DeleteObject(back as HGDIOBJ);
        DeleteDC(mem);
    });
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => { paint(hwnd); 0 }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            SetCapture(hwnd);
            SNIP.with(|s| {
                let mut s = s.borrow_mut();
                s.dragging = true;
                s.start = (x, y);
                s.cur = (x, y);
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let redraw = SNIP.with(|s| {
                let mut s = s.borrow_mut();
                if s.dragging { s.cur = (x, y); true } else { false }
            });
            if redraw { InvalidateRect(hwnd, null_mut(), FALSE); }
            0
        }
        WM_LBUTTONUP => {
            ReleaseCapture();
            let picked = SNIP.with(|s| {
                let s = s.borrow();
                if s.dragging && !s.orig_bmp.is_null() {
                    Some((s.orig_bmp, norm_rect(s.start, s.cur)))
                } else {
                    None
                }
            });
            if let Some((bmp, r)) = picked {
                copy_region_to_clipboard(hwnd, bmp, &r);
            }
            cleanup(hwnd);
            0
        }
        WM_RBUTTONDOWN => {
            cleanup(hwnd);
            0
        }
        WM_KEYDOWN => {
            if wparam as u16 == VK_ESCAPE {
                cleanup(hwnd);
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub unsafe fn start() {
    if SNIP.with(|s| !s.borrow().hwnd.is_null()) {
        return;
    }
    let sx = GetSystemMetrics(SM_XVIRTUALSCREEN);
    let sy = GetSystemMetrics(SM_YVIRTUALSCREEN);
    let sw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
    let sh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
    if sw <= 0 || sh <= 0 {
        return;
    }

    let screen = GetDC(null_mut());
    if screen.is_null() {
        return;
    }
    let orig = CreateCompatibleBitmap(screen, sw, sh);
    let mem = CreateCompatibleDC(screen);
    let old = SelectObject(mem, orig as HGDIOBJ);
    BitBlt(mem, 0, 0, sw, sh, screen, sx, sy, SRCCOPY);
    SelectObject(mem, old);
    DeleteDC(mem);
    let dim = make_dimmed_copy(screen, orig, sw, sh);
    ReleaseDC(null_mut(), screen);

    let hinst = GetModuleHandleW(null_mut());
    let cls = wide("FerrumSnipOverlay");
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: null_mut(),
        hCursor: LoadCursorW(null_mut(), IDC_CROSS),
        hbrBackground: null_mut(),
        lpszMenuName: null_mut(),
        lpszClassName: cls.as_ptr(),
        hIconSm: null_mut(),
    };
    RegisterClassExW(&wc);

    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        cls.as_ptr(),
        wide("Ferrum Snip").as_ptr(),
        WS_POPUP | WS_VISIBLE,
        sx, sy, sw, sh,
        null_mut(), null_mut(), hinst, null_mut(),
    );
    if hwnd.is_null() {
        DeleteObject(orig as HGDIOBJ);
        DeleteObject(dim as HGDIOBJ);
        return;
    }
    SNIP.with(|s| {
        let mut s = s.borrow_mut();
        s.hwnd = hwnd;
        s.orig_bmp = orig;
        s.dim_bmp = dim;
        s.scr_x = sx;
        s.scr_y = sy;
        s.scr_w = sw;
        s.scr_h = sh;
        s.dragging = false;
    });
    SetForegroundWindow(hwnd);
    SetFocus(hwnd);
}
