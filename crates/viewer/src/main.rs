#![windows_subsystem = "windows"]
#![allow(non_snake_case)]

//! winrust-viewer: Ferrum Photos — fast native Win32 + GDI+ image viewer.
//! Features:
//! - Drag & drop or CLI file open + Ctrl+O file dialog
//! - Folder sibling browsing (Left/Right arrow keys or Prev/Next buttons)
//! - Mouse-wheel zoom (10%..800%), click-drag pan, Fit (0), Rotate 90° (R)
//! - Eye-comfort modern flat Fluent 2 toolbar & bottom metadata bar

#[path = "../../rim.rs"]
mod rim;

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::Dialogs::{GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_PATHMUSTEXIST, OPENFILENAMEW};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE, VK_LEFT,
    VK_RIGHT,
};
use windows_sys::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, ExtractIconExW, HDROP};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[repr(C)]
struct GdiplusStartupInput {
    version: u32,
    debug_event_callback: usize,
    suppress_background_thread: i32,
    suppress_external_codecs: i32,
}

#[link(name = "gdiplus")]
extern "system" {
    fn GdiplusStartup(token: *mut usize, input: *const GdiplusStartupInput, output: *mut c_void) -> i32;
    fn GdiplusShutdown(token: usize);
    fn GdipCreateBitmapFromFile(filename: *const u16, bitmap: *mut *mut c_void) -> i32;
    fn GdipDisposeImage(image: *mut c_void) -> i32;
    fn GdipGetImageWidth(image: *mut c_void, width: *mut u32) -> i32;
    fn GdipGetImageHeight(image: *mut c_void, height: *mut u32) -> i32;
    fn GdipImageRotateFlip(image: *mut c_void, rf_type: i32) -> i32;
    fn GdipCreateFromHDC(hdc: HDC, graphics: *mut *mut c_void) -> i32;
    fn GdipDeleteGraphics(graphics: *mut c_void) -> i32;
    fn GdipSetInterpolationMode(graphics: *mut c_void, mode: i32) -> i32;
    fn GdipDrawImageRectI(graphics: *mut c_void, image: *mut c_void, x: i32, y: i32, w: i32, h: i32) -> i32;
    fn GdipCreateHBITMAPFromBitmap(bitmap: *mut c_void, hbm_return: *mut HBITMAP, background: u32) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn OpenClipboard(hwnd_new_owner: HWND) -> i32;
    fn EmptyClipboard() -> i32;
    fn SetClipboardData(u_format: u32, h_mem: *mut c_void) -> *mut c_void;
    fn CloseClipboard() -> i32;
}

unsafe fn copy_current_image_to_clipboard(hwnd: HWND) {
    let img = STATE.with(|s| s.borrow().image);
    if img.is_null() {
        return;
    }
    let mut hbm: HBITMAP = null_mut();
    if GdipCreateHBITMAPFromBitmap(img, &mut hbm, 0xFF00_0000) == 0 && !hbm.is_null() {
        if OpenClipboard(hwnd) != 0 {
            EmptyClipboard();
            if SetClipboardData(2 /* CF_BITMAP */, hbm as *mut c_void).is_null() {
                DeleteObject(hbm as HGDIOBJ);
            }
            CloseClipboard();
        } else {
            DeleteObject(hbm as HGDIOBJ);
        }
    }
}

const TOOLBAR_H: i32 = 44;
const STATUS_H: i32 = 30;
const WM_MOUSELEAVE: u32 = 0x02A3;

const HIT_NONE: i32 = 0;
const HIT_OPEN: i32 = 1;
const HIT_PREV: i32 = 2;
const HIT_NEXT: i32 = 3;
const HIT_ZOUT: i32 = 4;
const HIT_ZIN: i32 = 5;
const HIT_FIT: i32 = 6;
const HIT_ROT: i32 = 7;
const HIT_WALLPAPER: i32 = 8;
const HIT_DELETE: i32 = 9;
const HIT_COPY: i32 = 10;

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn is_image_path(p: &Path) -> bool {
    let Some(ext) = p.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "bmp" | "gif" | "ico" | "tif" | "tiff"
    )
}

fn fmt_size(b: u64) -> String {
    if b >= 1024 * 1024 {
        format!("{:.1} MB", b as f64 / (1024.0 * 1024.0))
    } else if b >= 1024 {
        format!("{:.1} KB", b as f64 / 1024.0)
    } else {
        format!("{} B", b)
    }
}

struct ViewerState {
    image: *mut c_void,
    img_w: u32,
    img_h: u32,
    file_bytes: u64,
    siblings: Vec<PathBuf>,
    cur_idx: usize,
    zoom: f32,
    fit_mode: bool,
    pan_x: f32,
    pan_y: f32,
    dragging: bool,
    drag_last: POINT,
    hover: i32,
}

thread_local! {
    static STATE: RefCell<ViewerState> = RefCell::new(ViewerState {
        image: null_mut(),
        img_w: 0,
        img_h: 0,
        file_bytes: 0,
        siblings: Vec::new(),
        cur_idx: 0,
        zoom: 1.0,
        fit_mode: true,
        pan_x: 0.0,
        pan_y: 0.0,
        dragging: false,
        drag_last: POINT { x: 0, y: 0 },
        hover: HIT_NONE,
    });
}

fn toolbar_btns() -> [(RECT, &'static str, &'static str, i32); 10] {
    let mut x = 14;
    let t = 7;
    let b = TOOLBAR_H - 7;
    let defs = [
        (76, "\u{E8E5}", "Open", HIT_OPEN),
        (36, "\u{E76B}", "", HIT_PREV),
        (36, "\u{E76C}", "", HIT_NEXT),
        (36, "\u{E71F}", "", HIT_ZOUT),
        (36, "\u{E8A3}", "", HIT_ZIN),
        (60, "\u{E9A6}", "Fit", HIT_FIT),
        (82, "\u{E7AD}", "Rotate", HIT_ROT),
        (76, "\u{E8C8}", "Copy", HIT_COPY),
        (114, "\u{EB9F}", "Wallpaper", HIT_WALLPAPER),
        (36, "\u{E74D}", "", HIT_DELETE),
    ];
    let mut out = [(RECT { left: 0, top: 0, right: 0, bottom: 0 }, "", "", 0); 10];
    for (i, (w, g, lbl, id)) in defs.into_iter().enumerate() {
        out[i] = (RECT { left: x, top: t, right: x + w, bottom: b }, g, lbl, id);
        x += w + 6;
    }
    out
}

fn pt_in(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

unsafe fn load_image(hwnd: HWND, path: PathBuf, rebuild_siblings: bool) {
    let mut siblings = Vec::new();
    let mut cur_idx = 0usize;
    if rebuild_siblings {
        if let Some(dir) = path.parent() {
            if let Ok(rd) = std::fs::read_dir(dir) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    if p.is_file() && is_image_path(&p) {
                        siblings.push(p);
                    }
                }
            }
        }
        siblings.sort_by(|a, b| a.to_string_lossy().to_lowercase().cmp(&b.to_string_lossy().to_lowercase()));
        if let Some(pos) = siblings.iter().position(|p| p == &path) {
            cur_idx = pos;
        } else {
            siblings.insert(0, path.clone());
            cur_idx = 0;
        }
    }

    let mut bmp: *mut c_void = null_mut();
    let status = GdipCreateBitmapFromFile(wide(&path.to_string_lossy()).as_ptr(), &mut bmp);
    if status != 0 || bmp.is_null() {
        return;
    }
    let mut iw = 0u32;
    let mut ih = 0u32;
    GdipGetImageWidth(bmp, &mut iw);
    GdipGetImageHeight(bmp, &mut ih);
    let fbytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);

    STATE.with(|s| {
        let mut s = s.borrow_mut();
        if !s.image.is_null() {
            GdipDisposeImage(s.image);
        }
        s.image = bmp;
        s.img_w = iw;
        s.img_h = ih;
        s.file_bytes = fbytes;
        if rebuild_siblings {
            s.siblings = siblings;
            s.cur_idx = cur_idx;
        }
        s.fit_mode = true;
        s.pan_x = 0.0;
        s.pan_y = 0.0;
    });
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "Ferrum Photos".to_string());
    SetWindowTextW(hwnd, wide(&format!("{} — Ferrum Photos", name)).as_ptr());
    InvalidateRect(hwnd, null_mut(), FALSE);
}

unsafe fn open_file_dialog(hwnd: HWND) {
    let mut file_buf = [0u16; 512];
    let filter = wide("Images\0*.png;*.jpg;*.jpeg;*.bmp;*.gif;*.ico;*.tif;*.tiff\0All Files\0*.*\0\0");
    let mut ofn: OPENFILENAMEW = std::mem::zeroed();
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = hwnd;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = file_buf.as_mut_ptr();
    ofn.nMaxFile = file_buf.len() as u32;
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST;
    if GetOpenFileNameW(&mut ofn) != 0 {
        let len = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
        let p = PathBuf::from(String::from_utf16_lossy(&file_buf[..len]));
        load_image(hwnd, p, true);
    }
}

unsafe fn step_sibling(hwnd: HWND, delta: isize) {
    let next = STATE.with(|s| {
        let mut s = s.borrow_mut();
        if s.siblings.len() <= 1 {
            return None;
        }
        let n = s.siblings.len() as isize;
        let idx = ((s.cur_idx as isize + delta).rem_euclid(n)) as usize;
        s.cur_idx = idx;
        Some(s.siblings[idx].clone())
    });
    if let Some(p) = next {
        load_image(hwnd, p, false);
    }
}

unsafe fn round_fill(dc: HDC, r: &RECT, rad: i32, fill: u32) {
    let br = CreateSolidBrush(fill);
    let ob = SelectObject(dc, br as HGDIOBJ);
    let op = SelectObject(dc, GetStockObject(NULL_PEN));
    RoundRect(dc, r.left, r.top, r.right, r.bottom, rad * 2, rad * 2);
    SelectObject(dc, op);
    SelectObject(dc, ob);
    DeleteObject(br as HGDIOBJ);
}

unsafe fn draw_text(dc: HDC, text: &str, r: &RECT, font: HFONT, color: u32, flags: u32) {
    let mut rc = *r;
    let buf = wide(text);
    let of = SelectObject(dc, font as HGDIOBJ);
    let oc = SetTextColor(dc, color);
    SetBkMode(dc, TRANSPARENT as i32);
    DrawTextW(dc, buf.as_ptr(), buf.len() as i32 - 1, &mut rc, flags | DT_NOPREFIX);
    SelectObject(dc, of);
    SetTextColor(dc, oc);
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
    let old = SelectObject(mem, bmp as HGDIOBJ);

    let bg = rgb(24, 25, 29);
    let bar = rgb(19, 20, 24);
    let card = rgb(33, 35, 41);
    let hov = rgb(43, 46, 54);
    let text = rgb(238, 240, 245);
    let dim = rgb(148, 154, 166);
    let accent = rgb(86, 168, 250);

    let f_ui = make_font(13, 400, "Segoe UI Variable Text");
    let f_sm = make_font(12, 400, "Segoe UI Variable Text");
    let f_ic = make_font(14, 400, "Segoe Fluent Icons");

    let br_bg = CreateSolidBrush(bg);
    FillRect(mem, &rc, br_bg);
    DeleteObject(br_bg as HGDIOBJ);

    let br_bar = CreateSolidBrush(bar);
    FillRect(mem, &RECT { left: 0, top: 0, right: w, bottom: TOOLBAR_H }, br_bar);
    FillRect(mem, &RECT { left: 0, top: h - STATUS_H, right: w, bottom: h }, br_bar);
    DeleteObject(br_bar as HGDIOBJ);

    STATE.with(|s| {
        let mut s = s.borrow_mut();

        // Top toolbar
        for (r, glyph, lbl, id) in toolbar_btns() {
            if s.hover == id {
                round_fill(mem, &r, 6, hov);
            } else if id == HIT_OPEN {
                round_fill(mem, &r, 6, card);
            }
            let fg = if id == HIT_OPEN { accent } else { text };
            if lbl.is_empty() {
                draw_text(mem, glyph, &r, f_ic, fg, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            } else {
                draw_text(mem, glyph, &RECT { left: r.left + 8, top: r.top, right: r.left + 26, bottom: r.bottom }, f_ic, fg, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                draw_text(mem, lbl, &RECT { left: r.left + 26, top: r.top, right: r.right - 6, bottom: r.bottom }, f_ui, fg, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
            }
        }

        // Image viewport
        let view_t = TOOLBAR_H;
        let view_h = (h - TOOLBAR_H - STATUS_H).max(1);
        if !s.image.is_null() && s.img_w > 0 && s.img_h > 0 {
            if s.fit_mode {
                let sx = (w - 32).max(1) as f32 / s.img_w as f32;
                let sy = (view_h - 32).max(1) as f32 / s.img_h as f32;
                s.zoom = sx.min(sy).min(1.0).max(0.05);
            }
            let dw = (s.img_w as f32 * s.zoom).round().max(1.0) as i32;
            let dh = (s.img_h as f32 * s.zoom).round().max(1.0) as i32;
            let dx = (w - dw) / 2 + s.pan_x.round() as i32;
            let dy = view_t + (view_h - dh) / 2 + s.pan_y.round() as i32;

            let saved = SaveDC(mem);
            IntersectClipRect(mem, 0, view_t, w, h - STATUS_H);
            let mut gfx: *mut c_void = null_mut();
            if GdipCreateFromHDC(mem, &mut gfx) == 0 && !gfx.is_null() {
                GdipSetInterpolationMode(gfx, 7); // HighQualityBicubic
                GdipDrawImageRectI(gfx, s.image, dx, dy, dw, dh);
                GdipDeleteGraphics(gfx);
            }
            RestoreDC(mem, saved);

            let fname = s
                .siblings
                .get(s.cur_idx)
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let status = format!(
                "{}   ·   {} × {}   ·   {}   ·   {:.0}%   ·   {} / {}",
                fname,
                s.img_w,
                s.img_h,
                fmt_size(s.file_bytes),
                s.zoom * 100.0,
                s.cur_idx + 1,
                s.siblings.len().max(1)
            );
            draw_text(
                mem,
                &status,
                &RECT { left: 16, top: h - STATUS_H, right: w - 16, bottom: h },
                f_sm,
                dim,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
            );
        } else {
            draw_text(
                mem,
                "Drop an image here or click Open (Ctrl+O)",
                &RECT { left: 20, top: view_t, right: w - 20, bottom: h - STATUS_H },
                f_ui,
                dim,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
        }
    });

    BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
    for f in [f_ui, f_sm, f_ic] {
        DeleteObject(f as HGDIOBJ);
    }
    SelectObject(mem, old);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem);
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            let dark: i32 = 1;
            let _ = DwmSetWindowAttribute(hwnd, 20, &dark as *const i32 as *const c_void, 4);
            let backdrop: i32 = 4;
            let _ = DwmSetWindowAttribute(hwnd, 38, &backdrop as *const i32 as *const c_void, 4);
            let rust_border: u32 = rim::dwm_border_color(); // synced Ferrum rim
            let _ = DwmSetWindowAttribute(hwnd, 34, &rust_border as *const u32 as *const c_void, 4);
            DragAcceptFiles(hwnd, 1);
            if let Some(arg) = std::env::args().nth(1) {
                let p = PathBuf::from(arg);
                if p.exists() {
                    load_image(hwnd, p, true);
                }
            }
            0
        }
        WM_DROPFILES => {
            let hdrop = wparam as HDROP;
            let mut buf = [0u16; 512];
            let n = DragQueryFileW(hdrop, 0, buf.as_mut_ptr(), buf.len() as u32);
            DragFinish(hdrop);
            if n > 0 {
                let p = PathBuf::from(String::from_utf16_lossy(&buf[..n as usize]));
                load_image(hwnd, p, true);
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) & 0xFFFF) as u16 as i16 as i32;
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                s.fit_mode = false;
                let factor = if delta > 0 { 1.15 } else { 1.0 / 1.15 };
                s.zoom = (s.zoom * factor).clamp(0.1, 8.0);
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let dragging = STATE.with(|s| s.borrow().dragging);
            if dragging {
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.pan_x += (x - s.drag_last.x) as f32;
                    s.pan_y += (y - s.drag_last.y) as f32;
                    s.drag_last = POINT { x, y };
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            let mut h = HIT_NONE;
            if y < TOOLBAR_H {
                for (r, _, _, id) in toolbar_btns() {
                    if pt_in(&r, x, y) {
                        h = id;
                        break;
                    }
                }
            }
            let changed = STATE.with(|s| {
                let mut s = s.borrow_mut();
                if s.hover != h {
                    s.hover = h;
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
            STATE.with(|s| s.borrow_mut().hover = HIT_NONE);
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            if y < TOOLBAR_H {
                for (r, _, _, id) in toolbar_btns() {
                    if pt_in(&r, x, y) {
                        match id {
                            HIT_OPEN => open_file_dialog(hwnd),
                            HIT_PREV => step_sibling(hwnd, -1),
                            HIT_NEXT => step_sibling(hwnd, 1),
                            HIT_ZOUT => {
                                STATE.with(|s| {
                                    let mut s = s.borrow_mut();
                                    s.fit_mode = false;
                                    s.zoom = (s.zoom / 1.25).clamp(0.1, 8.0);
                                });
                                InvalidateRect(hwnd, null_mut(), FALSE);
                            }
                            HIT_ZIN => {
                                STATE.with(|s| {
                                    let mut s = s.borrow_mut();
                                    s.fit_mode = false;
                                    s.zoom = (s.zoom * 1.25).clamp(0.1, 8.0);
                                });
                                InvalidateRect(hwnd, null_mut(), FALSE);
                            }
                            HIT_FIT => {
                                STATE.with(|s| {
                                    let mut s = s.borrow_mut();
                                    s.fit_mode = true;
                                    s.pan_x = 0.0;
                                    s.pan_y = 0.0;
                                });
                                InvalidateRect(hwnd, null_mut(), FALSE);
                            }
                            HIT_ROT => {
                                STATE.with(|s| {
                                    let mut s = s.borrow_mut();
                                    if !s.image.is_null() {
                                        GdipImageRotateFlip(s.image, 1); // Rotate90FlipNone
                                        let (w, h) = (s.img_w, s.img_h); s.img_w = h; s.img_h = w;
                                    }
                                });
                                InvalidateRect(hwnd, null_mut(), FALSE);
                            }
                            HIT_COPY => copy_current_image_to_clipboard(hwnd),
                            HIT_WALLPAPER => {
                                let cur = STATE.with(|s| {
                                    let s = s.borrow();
                                    s.siblings.get(s.cur_idx).cloned()
                                });
                                if let Some(p) = cur {
                                    let wp = wide(&p.to_string_lossy());
                                    SystemParametersInfoW(
                                        SPI_SETDESKWALLPAPER,
                                        0,
                                        wp.as_ptr() as *mut _,
                                        SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
                                    );
                                }
                            }
                            HIT_DELETE => {
                                let cur = STATE.with(|s| {
                                    let s = s.borrow();
                                    (s.siblings.get(s.cur_idx).cloned(), s.cur_idx, s.siblings.len())
                                });
                                if let (Some(p), idx, total) = cur {
                                    let mut from = wide(&p.to_string_lossy());
                                    from.push(0);
                                    let mut op: windows_sys::Win32::UI::Shell::SHFILEOPSTRUCTW = std::mem::zeroed();
                                    op.hwnd = hwnd;
                                    op.wFunc = windows_sys::Win32::UI::Shell::FO_DELETE;
                                    op.pFrom = from.as_ptr();
                                    op.fFlags = (windows_sys::Win32::UI::Shell::FOF_ALLOWUNDO | windows_sys::Win32::UI::Shell::FOF_NOCONFIRMATION | windows_sys::Win32::UI::Shell::FOF_SILENT) as u16;
                                    if windows_sys::Win32::UI::Shell::SHFileOperationW(&mut op) == 0 && op.fAnyOperationsAborted == 0 {
                                        let next_path = STATE.with(|s| {
                                            let mut s = s.borrow_mut();
                                            if !s.image.is_null() {
                                                GdipDisposeImage(s.image);
                                                s.image = null_mut();
                                            }
                                            if idx < s.siblings.len() {
                                                s.siblings.remove(idx);
                                            }
                                            if total <= 1 || s.siblings.is_empty() {
                                                s.cur_idx = 0;
                                                None
                                            } else {
                                                let ni = idx.min(s.siblings.len() - 1);
                                                s.cur_idx = ni;
                                                Some(s.siblings[ni].clone())
                                            }
                                        });
                                        if let Some(np) = next_path {
                                            load_image(hwnd, np, false);
                                        } else {
                                            InvalidateRect(hwnd, null_mut(), FALSE);
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                        return 0;
                    }
                }
            } else {
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.dragging = true;
                    s.drag_last = POINT { x, y };
                });
                SetCapture(hwnd);
            }
            0
        }
        WM_LBUTTONUP => {
            if STATE.with(|s| s.borrow().dragging) {
                STATE.with(|s| s.borrow_mut().dragging = false);
                ReleaseCapture();
            }
            0
        }
        WM_KEYDOWN => {
            let vk = wparam as u16;
            let ctrl = (windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyState(0x11) as u16 & 0x8000) != 0;
            if vk == VK_ESCAPE {
                DestroyWindow(hwnd);
            } else if vk == VK_LEFT {
                step_sibling(hwnd, -1);
            } else if vk == VK_RIGHT {
                step_sibling(hwnd, 1);
            } else if vk == b'R' as u16 {
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    if !s.image.is_null() {
                        GdipImageRotateFlip(s.image, 1);
                        let (w, h) = (s.img_w, s.img_h); s.img_w = h; s.img_h = w;
                    }
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
            } else if vk == b'0' as u16 {
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.fit_mode = true;
                    s.pan_x = 0.0;
                    s.pan_y = 0.0;
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
            } else if ctrl && vk == b'O' as u16 {
                open_file_dialog(hwnd);
            }
            0
        }
        WM_DESTROY => {
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                if !s.image.is_null() {
                    GdipDisposeImage(s.image);
                    s.image = null_mut();
                }
            });
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn main() {
    unsafe {
        let mut token: usize = 0;
        let input = GdiplusStartupInput {
            version: 1,
            debug_event_callback: 0,
            suppress_background_thread: 0,
            suppress_external_codecs: 0,
        };
        let _ = GdiplusStartup(&mut token, &input, null_mut());

        let hinst = GetModuleHandleW(null_mut());
        let cls = wide("FerrumPhotos");
        let mut h_lg: HICON = null_mut();
        let mut h_sm: HICON = null_mut();
        let _ = ExtractIconExW(
            wide("C:\\Windows\\System32\\imageres.dll").as_ptr(),
            67,
            &mut h_lg,
            &mut h_sm,
            1,
        );
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: h_lg,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null_mut(),
            lpszClassName: cls.as_ptr(),
            hIconSm: h_sm,
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            0,
            cls.as_ptr(),
            wide("Ferrum Photos").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1060,
            720,
            null_mut(),
            null_mut(),
            hinst,
            null_mut(),
        );
        if !hwnd.is_null() {
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if token != 0 {
            GdiplusShutdown(token);
        }
    }
}
