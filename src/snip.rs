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
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::wide;

#[path = "../crates/explorer/src/ole_drag.rs"]
mod ole_drag;

#[repr(C)]
struct GdiplusStartupInput {
    version: u32,
    debug_event_callback: *mut core::ffi::c_void,
    suppress_background_thread: i32,
    suppress_external_codecs: i32,
}

#[repr(C)]
struct Clsid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

// Built-in GDI+ PNG encoder CLSID: {557CF406-1A04-11D3-9A73-0000F81EF32E}
const PNG_CLSID: Clsid = Clsid {
    data1: 0x557CF406,
    data2: 0x1A04,
    data3: 0x11D3,
    data4: [0x9A, 0x73, 0x00, 0x00, 0xF8, 0x1E, 0xF3, 0x2E],
};

#[link(name = "gdiplus")]
extern "system" {
    fn GdiplusStartup(token: *mut usize, input: *const GdiplusStartupInput, output: *mut core::ffi::c_void) -> i32;
    fn GdiplusShutdown(token: usize);
    fn GdipCreateBitmapFromHBITMAP(hbm: HBITMAP, hpal: HPALETTE, bitmap: *mut *mut core::ffi::c_void) -> i32;
    fn GdipSaveImageToFile(image: *mut core::ffi::c_void, filename: *const u16, clsid_encoder: *const Clsid, encoder_params: *const core::ffi::c_void) -> i32;
    fn GdipDisposeImage(image: *mut core::ffi::c_void) -> i32;
}

unsafe fn save_bmp_as_png(hbm: HBITMAP) -> Option<std::path::PathBuf> {
    let dir = std::env::var("USERPROFILE")
        .map(|p| std::path::PathBuf::from(p).join("Pictures").join("Screenshots"))
        .unwrap_or_else(|_| std::env::temp_dir());
    let _ = std::fs::create_dir_all(&dir);
    // Windows 11 names snips "Screenshot YYYY-MM-DD HH-MM-SS.png".
    let mut now: SYSTEMTIME = std::mem::zeroed();
    unsafe {
        GetLocalTime(&mut now);
    }
    let name = format!(
        "Screenshot {}-{:02}-{:02} {:02}-{:02}-{:02}.png",
        now.wYear,
        now.wMonth,
        now.wDay,
        now.wHour,
        now.wMinute,
        now.wSecond
    );
    let path = dir.join(name);

    let input = GdiplusStartupInput {
        version: 1,
        debug_event_callback: null_mut(),
        suppress_background_thread: 0,
        suppress_external_codecs: 0,
    };
    let mut token: usize = 0;
    if GdiplusStartup(&mut token, &input, null_mut()) != 0 {
        return None;
    }
    let mut saved = false;
    let mut gp_bmp: *mut core::ffi::c_void = null_mut();
    if GdipCreateBitmapFromHBITMAP(hbm, null_mut(), &mut gp_bmp) == 0 && !gp_bmp.is_null() {
        saved = GdipSaveImageToFile(
            gp_bmp,
            wide(&path.to_string_lossy()).as_ptr(),
            &PNG_CLSID,
            null_mut(),
        ) == 0;
        let _ = GdipDisposeImage(gp_bmp);
    }
    GdiplusShutdown(token);
    if saved { Some(path) } else { None }
}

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

unsafe fn clone_bitmap(hdc: HDC, src: HBITMAP, w: i32, h: i32) -> HBITMAP {
    let copy = CreateCompatibleBitmap(hdc, w, h);
    if copy.is_null() {
        return null_mut();
    }
    let sdc = CreateCompatibleDC(hdc);
    let ddc = CreateCompatibleDC(hdc);
    let os = SelectObject(sdc, src as HGDIOBJ);
    let od = SelectObject(ddc, copy as HGDIOBJ);
    BitBlt(ddc, 0, 0, w, h, sdc, 0, 0, SRCCOPY);
    SelectObject(sdc, os);
    SelectObject(ddc, od);
    DeleteDC(sdc);
    DeleteDC(ddc);
    copy
}

unsafe fn copy_hbm_to_clipboard(hwnd: HWND, src: HBITMAP, w: i32, h: i32) -> bool {
    let hdc = GetDC(hwnd);
    if hdc.is_null() {
        return false;
    }
    let cb_bmp = clone_bitmap(hdc, src, w, h);
    ReleaseDC(hwnd, hdc);
    if cb_bmp.is_null() {
        return false;
    }
    if OpenClipboard(hwnd) != 0 {
        EmptyClipboard();
        // CF_BITMAP = 2; clipboard owns cb_bmp on success.
        if SetClipboardData(2, cb_bmp as _).is_null() {
            DeleteObject(cb_bmp as HGDIOBJ);
            CloseClipboard();
            return false;
        }
        CloseClipboard();
        true
    } else {
        DeleteObject(cb_bmp as HGDIOBJ);
        false
    }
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
    let preview_bmp = clone_bitmap(hdc, out_bmp, rw, rh);
    ReleaseDC(hwnd, hdc);

    // Save PNG copy to Pictures\Screenshots before handing bitmap to clipboard.
    let saved_path = save_bmp_as_png(out_bmp);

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

    if !preview_bmp.is_null() {
        show_snip_preview(preview_bmp, rw, rh, saved_path);
    }
}

// ---------------------------------------------------------------------------
// Floating post-capture preview card with Copy / Open / Folder / Close
// ---------------------------------------------------------------------------

const PV_W: i32 = 524;
const PV_H: i32 = 64;
const PV_TIMER_CLOSE: usize = 91;
const PV_TIMER_COPIED: usize = 92;

const PV_HIT_NONE: i32 = 0;
const PV_HIT_CLOSE: i32 = 1;
const PV_HIT_COPY: i32 = 2;
const PV_HIT_BLUR: i32 = 3;
const PV_HIT_FOLDER: i32 = 4;
const PV_HIT_THUMB: i32 = 5;

struct SnipPreviewState {
    hwnd: HWND,
    bmp: HBITMAP,
    w: i32,
    h: i32,
    path: Option<std::path::PathBuf>,
    hover: i32,
    copied_flash: bool,
    blurred: bool,
}

thread_local! {
    static PREVIEW: RefCell<SnipPreviewState> = const {
        RefCell::new(SnipPreviewState {
            hwnd: null_mut(),
            bmp: null_mut(),
            w: 0,
            h: 0,
            path: None,
            hover: PV_HIT_NONE,
            copied_flash: false,
            blurred: false,
        })
    };
}

fn pv_rects() -> (RECT, RECT, RECT, RECT, RECT) {
    let img_r = RECT { left: 10, top: 9, right: 86, bottom: PV_H - 9 };
    let close_r = RECT { left: PV_W - 32, top: 18, right: PV_W - 10, bottom: PV_H - 18 };
    let folder_r = RECT { left: close_r.left - 74, top: 15, right: close_r.left - 6, bottom: PV_H - 15 };
    let blur_r = RECT { left: folder_r.left - 66, top: 15, right: folder_r.left - 6, bottom: PV_H - 15 };
    let copy_r = RECT { left: blur_r.left - 68, top: 15, right: blur_r.left - 6, bottom: PV_H - 15 };
    (close_r, img_r, copy_r, blur_r, folder_r)
}

fn pt_in(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn pv_hit(x: i32, y: i32) -> i32 {
    let (close_r, img_r, copy_r, blur_r, folder_r) = pv_rects();
    if pt_in(&close_r, x, y) { PV_HIT_CLOSE }
    else if pt_in(&copy_r, x, y) { PV_HIT_COPY }
    else if pt_in(&blur_r, x, y) { PV_HIT_BLUR }
    else if pt_in(&folder_r, x, y) { PV_HIT_FOLDER }
    else if pt_in(&img_r, x, y) { PV_HIT_THUMB }
    else { PV_HIT_NONE }
}

unsafe fn blur_bitmap_inplace(bmp: HBITMAP, w: i32, h: i32) {
    if bmp.is_null() || w < 4 || h < 4 {
        return;
    }
    let hdc = GetDC(null_mut());
    let mut bi: BITMAPINFO = std::mem::zeroed();
    bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bi.bmiHeader.biWidth = w;
    bi.bmiHeader.biHeight = -h;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    bi.bmiHeader.biCompression = BI_RGB;
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    if GetDIBits(hdc, bmp, 0, h as u32, pixels.as_mut_ptr() as *mut _, &mut bi, DIB_RGB_COLORS) != 0 {
        let mut tmp = pixels.clone();
        let rad = 5i32;
        let uw = w as usize;
        let uh = h as usize;
        for _ in 0..2 {
            for y in 0..uh {
                for x in 0..uw {
                    let (mut rb, mut rg, mut rr, mut cnt) = (0u32, 0u32, 0u32, 0u32);
                    let x0 = (x as i32 - rad).max(0) as usize;
                    let x1 = (x as i32 + rad).min(w - 1) as usize;
                    for nx in x0..=x1 {
                        let i = (y * uw + nx) * 4;
                        rb += pixels[i] as u32;
                        rg += pixels[i + 1] as u32;
                        rr += pixels[i + 2] as u32;
                        cnt += 1;
                    }
                    let o = (y * uw + x) * 4;
                    tmp[o] = (rb / cnt) as u8;
                    tmp[o + 1] = (rg / cnt) as u8;
                    tmp[o + 2] = (rr / cnt) as u8;
                }
            }
            for y in 0..uh {
                for x in 0..uw {
                    let (mut rb, mut rg, mut rr, mut cnt) = (0u32, 0u32, 0u32, 0u32);
                    let y0 = (y as i32 - rad).max(0) as usize;
                    let y1 = (y as i32 + rad).min(h - 1) as usize;
                    for ny in y0..=y1 {
                        let i = (ny * uw + x) * 4;
                        rb += tmp[i] as u32;
                        rg += tmp[i + 1] as u32;
                        rr += tmp[i + 2] as u32;
                        cnt += 1;
                    }
                    let o = (y * uw + x) * 4;
                    pixels[o] = (rb / cnt) as u8;
                    pixels[o + 1] = (rg / cnt) as u8;
                    pixels[o + 2] = (rr / cnt) as u8;
                }
            }
        }
        SetDIBits(hdc, bmp, 0, h as u32, pixels.as_ptr() as *const _, &bi, DIB_RGB_COLORS);
    }
    ReleaseDC(null_mut(), hdc);
}

unsafe fn pv_draw_txt(dc: HDC, s: &str, r: &RECT, f: HFONT, col: u32, flags: u32) {
    let of = SelectObject(dc, f as HGDIOBJ);
    SetTextColor(dc, col);
    SetBkMode(dc, TRANSPARENT as i32);
    let w = wide(s);
    let mut rr = *r;
    DrawTextW(dc, w.as_ptr(), w.len() as i32 - 1, &mut rr, flags | DT_NOPREFIX);
    SelectObject(dc, of);
}

unsafe fn close_snip_preview() {
    let hw = PREVIEW.with(|p| {
        let mut p = p.borrow_mut();
        if !p.bmp.is_null() {
            DeleteObject(p.bmp as HGDIOBJ);
            p.bmp = null_mut();
        }
        p.path = None;
        p.hover = PV_HIT_NONE;
        p.copied_flash = false;
        p.blurred = false;
        let h = p.hwnd;
        p.hwnd = null_mut();
        h
    });
    if !hw.is_null() {
        KillTimer(hw, PV_TIMER_CLOSE);
        KillTimer(hw, PV_TIMER_COPIED);
        DestroyWindow(hw);
    }
}

unsafe fn pv_paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() { return; }
    let Some(mut canvas) = crate::canvas::Canvas::new(PV_W, PV_H) else {
        EndPaint(hwnd, &ps);
        return;
    };
    let dc = canvas.dc;
    let full = RECT { left: 0, top: 0, right: PV_W, bottom: PV_H };

    let bg = crate::util::rgb(24, 30, 44);
    let btn_bg = crate::util::rgb(33, 42, 60);
    let btn_hov = crate::util::rgb(44, 56, 80);
    let accent = crate::util::rgb(96, 165, 250);
    let text_pri = crate::util::rgb(248, 250, 252);
    let text_sec = crate::util::rgb(164, 178, 202);
    let border_col = crate::util::rgb(148, 172, 208);

    canvas.blend_round_rect(&full, 8, bg, 1.0);

    let f_title = CreateFontW(
        -12, 0, 0, 0, 600, 0, 0, 0,
        DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32,
        6, DEFAULT_PITCH as u32, wide("Segoe UI Variable Text").as_ptr(),
    );
    let f_sub = CreateFontW(
        -11, 0, 0, 0, 400, 0, 0, 0,
        DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32,
        6, DEFAULT_PITCH as u32, wide("Segoe UI Variable Small").as_ptr(),
    );
    let f_ic = CreateFontW(
        -12, 0, 0, 0, 400, 0, 0, 0,
        DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32,
        6, DEFAULT_PITCH as u32, wide("Segoe Fluent Icons").as_ptr(),
    );

    let (close_r, img_r, copy_r, blur_r, folder_r) = pv_rects();

    PREVIEW.with(|p| {
        let p = p.borrow();

        // Thumbnail preview well
        canvas.blend_round_rect(&img_r, 6, crate::util::rgb(14, 18, 28), 1.0);
        if !p.bmp.is_null() && p.w > 0 && p.h > 0 {
            let max_w = (img_r.right - img_r.left - 4).max(1);
            let max_h = (img_r.bottom - img_r.top - 4).max(1);
            let scale = (max_w as f32 / p.w as f32).min(max_h as f32 / p.h as f32);
            let dw = (p.w as f32 * scale).round().max(1.0) as i32;
            let dh = (p.h as f32 * scale).round().max(1.0) as i32;
            let dx = img_r.left + (img_r.right - img_r.left - dw) / 2;
            let dy = img_r.top + (img_r.bottom - img_r.top - dh) / 2;
            let sdc = CreateCompatibleDC(dc);
            let os = SelectObject(sdc, p.bmp as HGDIOBJ);
            SetStretchBltMode(dc, HALFTONE as i32);
            StretchBlt(dc, dx, dy, dw, dh, sdc, 0, 0, p.w, p.h, SRCCOPY);
            SelectObject(sdc, os);
            DeleteDC(sdc);
        }
        canvas.stroke_round_rect_aa(&img_r, 6, accent, 0.45);

        // Camera icon + Screenshot Captured · Drag to stash
        pv_draw_txt(
            dc,
            "\u{E722}",
            &RECT { left: img_r.right + 10, top: 12, right: img_r.right + 28, bottom: 32 },
            f_ic,
            accent,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
        let title_str = if p.copied_flash {
            "Copied to Clipboard!"
        } else if p.blurred {
            "Blurred & Copied"
        } else {
            "Screenshot Captured"
        };
        pv_draw_txt(
            dc,
            title_str,
            &RECT { left: img_r.right + 32, top: 12, right: copy_r.left - 8, bottom: 32 },
            f_title,
            text_pri,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
        );
        pv_draw_txt(
            dc,
            &format!("Drag to stash  ·  {}×{}", p.w, p.h),
            &RECT { left: img_r.right + 10, top: 32, right: copy_r.left - 8, bottom: 52 },
            f_sub,
            text_sec,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
        );

        // Copy pill
        let copy_bg = if p.copied_flash {
            crate::util::rgb(42, 132, 78)
        } else if p.hover == PV_HIT_COPY {
            btn_hov
        } else {
            btn_bg
        };
        canvas.blend_round_rect(&copy_r, 7, copy_bg, 1.0);
        canvas.stroke_round_rect_aa(&copy_r, 7, border_col, 0.28);
        pv_draw_txt(dc, if p.copied_flash { "Copied" } else { "Copy" }, &copy_r, f_title, text_pri, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

        // Blur pill
        let blur_bg = if p.blurred {
            crate::util::rgb(36, 68, 114)
        } else if p.hover == PV_HIT_BLUR {
            btn_hov
        } else {
            btn_bg
        };
        canvas.blend_round_rect(&blur_r, 7, blur_bg, 1.0);
        canvas.stroke_round_rect_aa(&blur_r, 7, if p.blurred { accent } else { border_col }, 0.34);
        pv_draw_txt(dc, "Blur", &blur_r, f_title, text_pri, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

        // Folder / Stash pill
        canvas.blend_round_rect(&folder_r, 7, if p.hover == PV_HIT_FOLDER { btn_hov } else { btn_bg }, 1.0);
        canvas.stroke_round_rect_aa(&folder_r, 7, border_col, 0.28);
        pv_draw_txt(dc, "Folder", &folder_r, f_title, text_pri, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

        // Close button
        if p.hover == PV_HIT_CLOSE {
            canvas.blend_round_rect(&close_r, 5, crate::util::rgb(224, 68, 72), 0.90);
        }
        pv_draw_txt(dc, "\u{E711}", &close_r, f_ic, if p.hover == PV_HIT_CLOSE { text_pri } else { text_sec }, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
    });

    // Crisp glowing sky-blue outer rim aligned to DWM 8px corners
    canvas.stroke_round_rect_aa(&full, 8, accent, 0.65);

    DeleteObject(f_title as HGDIOBJ);
    DeleteObject(f_sub as HGDIOBJ);
    DeleteObject(f_ic as HGDIOBJ);

    BitBlt(hdc, 0, 0, PV_W, PV_H, dc, 0, 0, SRCCOPY);
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn pv_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => { pv_paint(hwnd); 0 }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let h = pv_hit(x, y);
            let changed = PREVIEW.with(|p| {
                let mut p = p.borrow_mut();
                if p.hover != h { p.hover = h; true } else { false }
            });
            // Keep preview open while the user hovers over it.
            KillTimer(hwnd, PV_TIMER_CLOSE);
            if changed { InvalidateRect(hwnd, null_mut(), FALSE); }
            let mut tme = windows_sys::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<windows_sys::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT>() as u32,
                dwFlags: windows_sys::Win32::UI::Input::KeyboardAndMouse::TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            windows_sys::Win32::UI::Input::KeyboardAndMouse::TrackMouseEvent(&mut tme);
            0
        }
        0x02A3 /* WM_MOUSELEAVE */ => {
            PREVIEW.with(|p| p.borrow_mut().hover = PV_HIT_NONE);
            SetTimer(hwnd, PV_TIMER_CLOSE, 6000, None);
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            match pv_hit(x, y) {
                PV_HIT_CLOSE => close_snip_preview(),
                PV_HIT_COPY => {
                    let info = PREVIEW.with(|p| {
                        let p = p.borrow();
                        if !p.bmp.is_null() { Some((p.bmp, p.w, p.h)) } else { None }
                    });
                    if let Some((b, w, h)) = info {
                        if copy_hbm_to_clipboard(hwnd, b, w, h) {
                            PREVIEW.with(|p| p.borrow_mut().copied_flash = true);
                            SetTimer(hwnd, PV_TIMER_COPIED, 1400, None);
                            InvalidateRect(hwnd, null_mut(), FALSE);
                        }
                    }
                }
                PV_HIT_BLUR => {
                    let info = PREVIEW.with(|p| {
                        let p = p.borrow();
                        if !p.bmp.is_null() { Some((p.bmp, p.w, p.h)) } else { None }
                    });
                    if let Some((b, w, h)) = info {
                        blur_bitmap_inplace(b, w, h);
                        let _ = copy_hbm_to_clipboard(hwnd, b, w, h);
                        PREVIEW.with(|p| {
                            let mut p = p.borrow_mut();
                            p.blurred = true;
                            p.copied_flash = false;
                        });
                        InvalidateRect(hwnd, null_mut(), FALSE);
                    }
                }
                PV_HIT_FOLDER => {
                    let dir = std::env::var("USERPROFILE")
                        .map(|p| std::path::PathBuf::from(p).join("Pictures").join("Screenshots"))
                        .unwrap_or_else(|_| std::env::temp_dir());
                    let exp = std::env::current_exe()
                        .ok()
                        .and_then(|e| e.parent().map(|d| d.join("winrust-explorer.exe")));
                    if let Some(exe) = exp.filter(|e| e.exists()) {
                        let _ = std::process::Command::new(exe).arg(&dir).spawn();
                    } else {
                        let _ = std::process::Command::new("explorer.exe").arg(&dir).spawn();
                    }
                    close_snip_preview();
                }
                PV_HIT_THUMB => {
                    // Drag the captured screenshot PNG straight into any Windows app!
                    let path = PREVIEW.with(|p| p.borrow().path.clone());
                    if let Some(fp) = path {
                        KillTimer(hwnd, PV_TIMER_CLOSE);
                        let (dropped, _) = ole_drag::start_drag(&[fp]);
                        if dropped {
                            close_snip_preview();
                        } else {
                            SetTimer(hwnd, PV_TIMER_CLOSE, 6000, None);
                        }
                    }
                }
                _ => {}
            }
            0
        }
        WM_TIMER => {
            if wparam == PV_TIMER_CLOSE {
                close_snip_preview();
            } else if wparam == PV_TIMER_COPIED {
                KillTimer(hwnd, PV_TIMER_COPIED);
                PREVIEW.with(|p| p.borrow_mut().copied_flash = false);
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            0
        }
        WM_KEYDOWN => {
            if wparam as u16 == VK_ESCAPE {
                close_snip_preview();
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn show_snip_preview(bmp: HBITMAP, w: i32, h: i32, path: Option<std::path::PathBuf>) {
    close_snip_preview();
    let hinst = GetModuleHandleW(null_mut());
    let cls = wide("FerrumSnipPreview");
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(pv_wnd_proc),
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

    let mut work: RECT = std::mem::zeroed();
    SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut RECT as *mut core::ffi::c_void, 0);
    // Centered floating toast pill right above the center taskbar dock
    let px = work.left + ((work.right - work.left) - PV_W) / 2;
    let py = work.bottom - PV_H - 14;

    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        cls.as_ptr(),
        wide("Screenshot Preview").as_ptr(),
        WS_POPUP | WS_VISIBLE,
        px,
        py,
        PV_W,
        PV_H,
        null_mut(),
        null_mut(),
        hinst,
        null_mut(),
    );
    if hwnd.is_null() {
        DeleteObject(bmp as HGDIOBJ);
        return;
    }
    crate::util::round_window_smooth(hwnd, false);
    PREVIEW.with(|p| {
        let mut p = p.borrow_mut();
        p.hwnd = hwnd;
        p.bmp = bmp;
        p.w = w;
        p.h = h;
        p.path = path;
        p.hover = PV_HIT_NONE;
        p.copied_flash = false;
    });
    SetTimer(hwnd, PV_TIMER_CLOSE, 10000, None);
    InvalidateRect(hwnd, null_mut(), FALSE);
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
                    6, DEFAULT_PITCH as u32, wide("Segoe UI").as_ptr(),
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
                6, DEFAULT_PITCH as u32, wide("Segoe UI").as_ptr(),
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
