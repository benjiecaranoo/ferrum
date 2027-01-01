//! Lumina 11 Drop Shelf (`Ctrl + Shift + D`).
//!
//! A sleek floating right-edge staging shelf where users can drag-and-drop
//! files from Explorer/Desktop or click `+` to pin clipboard text snippets
//! and links. Clicking a file opens it; clicking a snippet copies it back.

use std::cell::RefCell;
use std::path::PathBuf;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::canvas::Canvas;
use crate::util::{launch, rgb, wide};

const SHELF_W: i32 = 248;
const SHELF_H: i32 = 430;
const HEADER_H: i32 = 42;
const DROP_ZONE_H: i32 = 64;
const CARD_H: i32 = 54;
const CARD_GAP: i32 = 8;
const CORNER_R: i32 = 8;
const WM_DROPFILES: u32 = 0x0233;
const WM_MOUSELEAVE: u32 = 0x02A3;

#[derive(Clone)]
enum ShelfKind {
    File(PathBuf),
    Text(String),
}

#[derive(Clone)]
struct ShelfItem {
    title: String,
    sub: String,
    kind: ShelfKind,
}

struct ShelfState {
    hwnd: HWND,
    items: Vec<ShelfItem>,
    hover: i32, // -1 none, -2 close, -3 clear, -4 paste_zone, >=0 card idx, 1000+ card remove btn
    note: String,
}

thread_local! {
    static SHELF: RefCell<ShelfState> = RefCell::new(ShelfState {
        hwnd: null_mut(),
        items: Vec::new(),
        hover: -1,
        note: String::new(),
    });
}

static VISIBLE: AtomicBool = AtomicBool::new(false);
static REGISTERED: AtomicUsize = AtomicUsize::new(0);

fn pt_in(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn fmt_size(b: u64) -> String {
    if b < 1024 {
        format!("{} B", b)
    } else if b < 1024 * 1024 {
        format!("{:.1} KB", b as f64 / 1024.0)
    } else if b < 1024 * 1024 * 1024 {
        format!("{:.1} MB", b as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.1} GB", b as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

fn header_rects(w: i32) -> (RECT, RECT) {
    let close = RECT { left: w - 34, top: 8, right: w - 10, bottom: 32 };
    let clear = RECT { left: w - 82, top: 10, right: w - 40, bottom: 30 };
    (clear, close)
}

fn drop_zone_rect(w: i32, h: i32) -> RECT {
    RECT {
        left: 12,
        top: h - DROP_ZONE_H - 12,
        right: w - 12,
        bottom: h - 12,
    }
}

fn card_rect(w: i32, idx: usize) -> RECT {
    let top = HEADER_H + 8 + idx as i32 * (CARD_H + CARD_GAP);
    RECT {
        left: 12,
        top,
        right: w - 12,
        bottom: top + CARD_H,
    }
}

fn card_remove_rect(cr: &RECT) -> RECT {
    RECT {
        left: cr.right - 24,
        top: cr.top + 6,
        right: cr.right - 6,
        bottom: cr.top + 24,
    }
}

unsafe fn read_clipboard_text() -> Option<String> {
    if OpenClipboard(null_mut()) == 0 {
        return None;
    }
    let h = GetClipboardData(13); // CF_UNICODETEXT
    let mut out = None;
    if !h.is_null() {
        let ptr = GlobalLock(h as _) as *const u16;
        if !ptr.is_null() {
            let mut len = 0usize;
            while *ptr.add(len) != 0 && len < 4096 {
                len += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
                .trim()
                .to_string();
            if !s.is_empty() {
                out = Some(s);
            }
            GlobalUnlock(h as _);
        }
    }
    CloseClipboard();
    out
}

unsafe fn write_clipboard_text(text: &str) {
    let w = wide(text);
    if OpenClipboard(null_mut()) == 0 {
        return;
    }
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

unsafe fn ensure_window() -> HWND {
    let existing = SHELF.with(|s| s.borrow().hwnd);
    if !existing.is_null() && IsWindow(existing) != 0 {
        return existing;
    }
    let hinst = GetModuleHandleW(null_mut());
    let cls = wide("LuminaDropShelf");
    if REGISTERED.swap(1, Ordering::Relaxed) == 0 {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_HAND),
            hbrBackground: null_mut(),
            lpszMenuName: null_mut(),
            lpszClassName: cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc);
    }
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        cls.as_ptr(),
        wide("Drop Shelf").as_ptr(),
        WS_POPUP,
        0,
        0,
        SHELF_W,
        SHELF_H,
        null_mut(),
        null_mut(),
        hinst,
        null_mut(),
    );
    if !hwnd.is_null() {
        DragAcceptFiles(hwnd, TRUE);
    }
    SHELF.with(|s| s.borrow_mut().hwnd = hwnd);
    hwnd
}

pub unsafe fn toggle() {
    if VISIBLE.load(Ordering::Relaxed) {
        hide();
        return;
    }
    show();
}

pub unsafe fn hide() {
    if !VISIBLE.swap(false, Ordering::Relaxed) {
        return;
    }
    let hwnd = SHELF.with(|s| s.borrow().hwnd);
    if !hwnd.is_null() {
        ShowWindow(hwnd, SW_HIDE);
    }
}

pub unsafe fn show() {
    let hwnd = ensure_window();
    if hwnd.is_null() {
        return;
    }
    let sw = GetSystemMetrics(SM_CXSCREEN).max(800);
    let sh = GetSystemMetrics(SM_CYSCREEN).max(600);
    let x = sw - SHELF_W - 16;
    let y = ((sh - SHELF_H) / 2).max(24);
    crate::util::round_window_smooth(hwnd, false);
    VISIBLE.store(true, Ordering::Relaxed);
    SetWindowPos(hwnd, HWND_TOPMOST, x, y, SHELF_W, SHELF_H, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    InvalidateRect(hwnd, null_mut(), FALSE);
}

fn hit_test(w: i32, h: i32, x: i32, y: i32) -> i32 {
    let (clear_r, close_r) = header_rects(w);
    if pt_in(&close_r, x, y) { return -2; }
    if pt_in(&clear_r, x, y) { return -3; }
    if pt_in(&drop_zone_rect(w, h), x, y) { return -4; }
    let n = SHELF.with(|s| s.borrow().items.len().min(5));
    for i in 0..n {
        let cr = card_rect(w, i);
        if pt_in(&card_remove_rect(&cr), x, y) {
            return 1000 + i as i32;
        }
        if pt_in(&cr, x, y) {
            return i as i32;
        }
    }
    -1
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
    let Some(mut canvas) = Canvas::new(w, h) else {
        EndPaint(hwnd, &ps);
        return;
    };

    // Solid obsidian shelf surface
    canvas.paint_acrylic_panel(hwnd, &rc, CORNER_R, 1.0, 1.0);

    let f_hdr = CreateFontW(
        -12, 0, 0, 0, 700, 0, 0, 0, DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, 6,
        DEFAULT_PITCH as u32, wide("Segoe UI Variable Text").as_ptr(),
    );
    let f_semi = CreateFontW(
        -12, 0, 0, 0, 600, 0, 0, 0, DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, 6,
        DEFAULT_PITCH as u32, wide("Segoe UI Variable Text").as_ptr(),
    );
    let f_sm = CreateFontW(
        -11, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, 6,
        DEFAULT_PITCH as u32, wide("Segoe UI Variable Small").as_ptr(),
    );
    let f_icon = CreateFontW(
        -15, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, 6,
        DEFAULT_PITCH as u32, wide("Segoe Fluent Icons").as_ptr(),
    );
    SetBkMode(canvas.dc, TRANSPARENT as i32);
    let old_f = SelectObject(canvas.dc, f_hdr as HGDIOBJ);

    // Header
    SetTextColor(canvas.dc, rgb(125, 211, 252));
    let mut hr = RECT { left: 16, top: 0, right: w - 88, bottom: HEADER_H };
    let ht = wide("DROP SHELF");
    DrawTextW(canvas.dc, ht.as_ptr(), ht.len() as i32 - 1, &mut hr, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX);

    let (clear_r, close_r) = header_rects(w);
    let hov = SHELF.with(|s| s.borrow().hover);
    if hov == -3 {
        canvas.blend_round_rect(&clear_r, 5, rgb(255, 255, 255), 0.12);
    }
    if hov == -2 {
        canvas.blend_round_rect(&close_r, 5, rgb(239, 68, 68), 0.85);
    }
    SelectObject(canvas.dc, f_sm as HGDIOBJ);
    SetTextColor(canvas.dc, rgb(148, 163, 184));
    let mut clr = clear_r;
    let clt = wide("Clear");
    DrawTextW(canvas.dc, clt.as_ptr(), clt.len() as i32 - 1, &mut clr, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX);
    SetTextColor(canvas.dc, rgb(226, 232, 240));
    let mut cls = close_r;
    let cst = wide("×");
    DrawTextW(canvas.dc, cst.as_ptr(), 1, &mut cls, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX);
    canvas.blend_hline(12, w - 12, HEADER_H, rgb(255, 255, 255), 0.10);

    // Staged item cards
    SHELF.with(|s| {
        let s = s.borrow();
        for (i, item) in s.items.iter().take(5).enumerate() {
            let cr = card_rect(w, i);
            let is_h = hov == i as i32 || hov == 1000 + i as i32;
            canvas.blend_round_rect(&cr, 8, rgb(33, 41, 60), 1.0);
            canvas.stroke_round_rect_aa(
                &cr,
                8,
                if is_h { rgb(96, 165, 250) } else { rgb(72, 86, 116) },
                if is_h { 0.85 } else { 0.55 },
            );

            // Colored icon badge on left
            let badge_col = match item.kind {
                ShelfKind::File(_) => rgb(56, 189, 248),
                ShelfKind::Text(_) => rgb(167, 139, 250),
            };
            let ib = RECT { left: cr.left + 10, top: cr.top + 13, right: cr.left + 38, bottom: cr.bottom - 13 };
            canvas.blend_round_rect(&ib, 6, badge_col, 0.22);
            canvas.stroke_round_rect_aa(&ib, 6, badge_col, 0.60);
            SelectObject(canvas.dc, f_icon as HGDIOBJ);
            SetTextColor(canvas.dc, badge_col);
            let mut ibr = ib;
            let glyph = match &item.kind {
                ShelfKind::File(p) if p.is_dir() => wide("\u{E8B7}"),
                ShelfKind::File(_) => wide("\u{E8A5}"),
                ShelfKind::Text(t) if t.starts_with("http://") || t.starts_with("https://") => wide("\u{E71B}"),
                ShelfKind::Text(_) => wide("\u{E8F2}"),
            };
            DrawTextW(canvas.dc, glyph.as_ptr(), 1, &mut ibr, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX);
            SelectObject(canvas.dc, f_semi as HGDIOBJ);

            SetTextColor(canvas.dc, rgb(248, 250, 252));
            let mut tr = RECT { left: ib.right + 10, top: cr.top + 8, right: cr.right - 26, bottom: cr.top + 28 };
            let wt = wide(&item.title);
            DrawTextW(canvas.dc, wt.as_ptr(), wt.len() as i32 - 1, &mut tr, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX);

            SelectObject(canvas.dc, f_sm as HGDIOBJ);
            SetTextColor(canvas.dc, rgb(148, 163, 184));
            let mut sr = RECT { left: ib.right + 10, top: cr.top + 28, right: cr.right - 12, bottom: cr.bottom - 6 };
            let ws = wide(&item.sub);
            DrawTextW(canvas.dc, ws.as_ptr(), ws.len() as i32 - 1, &mut sr, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX);

            // Small remove '×' on hover
            if is_h {
                let rr = card_remove_rect(&cr);
                if hov == 1000 + i as i32 {
                    canvas.blend_round_rect(&rr, 4, rgb(239, 68, 68), 0.85);
                }
                SetTextColor(canvas.dc, rgb(248, 250, 252));
                let mut rx = rr;
                let xt = wide("×");
                DrawTextW(canvas.dc, xt.as_ptr(), 1, &mut rx, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX);
            }
        }

        // Bottom Drop Zone / Paste Snippet button
        let dz = drop_zone_rect(w, h);
        canvas.blend_round_rect(&dz, 8, rgb(28, 36, 52), 1.0);
        canvas.stroke_round_rect_aa(
            &dz,
            8,
            if hov == -4 { rgb(96, 165, 250) } else { rgb(92, 110, 144) },
            if hov == -4 { 0.85 } else { 0.55 },
        );
        SelectObject(canvas.dc, f_semi as HGDIOBJ);
        SetTextColor(canvas.dc, if hov == -4 { rgb(125, 211, 252) } else { rgb(226, 232, 240) });
        let mut p1 = RECT { left: dz.left + 8, top: dz.top + 10, right: dz.right - 8, bottom: dz.top + 32 };
        let t1 = if s.note.is_empty() { "+  Drop files here" } else { s.note.as_str() };
        let w1 = wide(t1);
        DrawTextW(canvas.dc, w1.as_ptr(), w1.len() as i32 - 1, &mut p1, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_END_ELLIPSIS | DT_NOPREFIX);

        SelectObject(canvas.dc, f_sm as HGDIOBJ);
        SetTextColor(canvas.dc, rgb(148, 163, 184));
        let mut p2 = RECT { left: dz.left + 8, top: dz.top + 32, right: dz.right - 8, bottom: dz.bottom - 8 };
        let w2 = wide("or click to paste clipboard");
        DrawTextW(canvas.dc, w2.as_ptr(), w2.len() as i32 - 1, &mut p2, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX);
    });

    SelectObject(canvas.dc, old_f);
    DeleteObject(f_hdr as HGDIOBJ);
    DeleteObject(f_semi as HGDIOBJ);
    DeleteObject(f_sm as HGDIOBJ);
    DeleteObject(f_icon as HGDIOBJ);

    canvas.stroke_round_rect_aa(&rc, CORNER_R, rgb(138, 162, 198), 0.42);
    BitBlt(hdc, 0, 0, w, h, canvas.dc, 0, 0, SRCCOPY);
    drop(canvas);
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_DROPFILES => {
            let hdrop = wparam as HDROP;
            let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, null_mut(), 0);
            let mut added = 0usize;
            for i in 0..count {
                let len = DragQueryFileW(hdrop, i, null_mut(), 0) as usize;
                if len == 0 { continue; }
                let mut buf = vec![0u16; len + 1];
                DragQueryFileW(hdrop, i, buf.as_mut_ptr(), len as u32 + 1);
                let path = PathBuf::from(String::from_utf16_lossy(&buf[..len]));
                let title = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.to_string_lossy().to_string());
                let sub = match std::fs::metadata(&path) {
                    Ok(md) if md.is_dir() => "Folder".to_string(),
                    Ok(md) => fmt_size(md.len()),
                    Err(_) => "File".to_string(),
                };
                SHELF.with(|s| {
                    let mut s = s.borrow_mut();
                    s.items.insert(0, ShelfItem { title, sub, kind: ShelfKind::File(path) });
                    s.items.truncate(12);
                    s.note = "Staged on shelf".to_string();
                });
                added += 1;
            }
            DragFinish(hdrop);
            if added > 0 {
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let h = hit_test(rc.right, rc.bottom, x, y);
            let changed = SHELF.with(|s| {
                let mut s = s.borrow_mut();
                if s.hover != h { s.hover = h; true } else { false }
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
            SHELF.with(|s| s.borrow_mut().hover = -1);
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let h = hit_test(rc.right, rc.bottom, x, y);
            match h {
                -2 => hide(),
                -3 => {
                    SHELF.with(|s| {
                        let mut s = s.borrow_mut();
                        s.items.clear();
                        s.note.clear();
                    });
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                -4 => {
                    if let Some(txt) = read_clipboard_text() {
                        let first = txt.lines().next().unwrap_or(&txt).trim().to_string();
                        let sub = if txt.starts_with("http://") || txt.starts_with("https://") {
                            "Link  ·  Click to open".to_string()
                        } else {
                            format!("Snippet ({} chars)", txt.len())
                        };
                        SHELF.with(|s| {
                            let mut s = s.borrow_mut();
                            s.items.insert(0, ShelfItem { title: first, sub, kind: ShelfKind::Text(txt) });
                            s.items.truncate(12);
                            s.note = "Pinned from clipboard".to_string();
                        });
                    } else {
                        SHELF.with(|s| s.borrow_mut().note = "Clipboard is empty".to_string());
                    }
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                r if r >= 1000 => {
                    let idx = (r - 1000) as usize;
                    SHELF.with(|s| {
                        let mut s = s.borrow_mut();
                        if idx < s.items.len() {
                            s.items.remove(idx);
                        }
                    });
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                idx if idx >= 0 => {
                    let item = SHELF.with(|s| s.borrow().items.get(idx as usize).cloned());
                    if let Some(it) = item {
                        match it.kind {
                            ShelfKind::File(p) => {
                                launch(&p.to_string_lossy());
                            }
                            ShelfKind::Text(t) => {
                                if t.starts_with("http://") || t.starts_with("https://") {
                                    launch(&t);
                                } else {
                                    write_clipboard_text(&t);
                                    SHELF.with(|s| s.borrow_mut().note = "Copied to clipboard!".to_string());
                                    InvalidateRect(hwnd, null_mut(), FALSE);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
