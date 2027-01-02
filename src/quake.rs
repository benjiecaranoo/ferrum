//! Lumina 11 Quake Drop-Down Terminal (`Ctrl + ~`).
//!
//! A sleek top-centered solid obsidian terminal drawer that toggles instantly
//! on `Ctrl + ~` (or from Command Search). Commands execute asynchronously on
//! a background thread via PowerShell with `CREATE_NO_WINDOW`, keeping the UI
//! thread 100% responsive.

use std::cell::RefCell;
use std::os::windows::process::CommandExt;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::canvas::Canvas;
use crate::util::{rgb, wide, CLOSE_RED};

const PANEL_W: i32 = 650;
const PANEL_H: i32 = 256;
const HEADER_H: i32 = 36;
const INPUT_H: i32 = 34;
const CORNER_R: i32 = 8;
const WM_QUAKE_OUT: u32 = WM_APP + 0x91;
const WM_MOUSELEAVE: u32 = 0x02A3;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Copy)]
enum LineKind {
    Cmd,
    Ok,
    Err,
    Dim,
}

struct TermLine {
    text: String,
    kind: LineKind,
}

struct QuakeState {
    hwnd: HWND,
    lines: Vec<TermLine>,
    input: String,
    history: Vec<String>,
    hist_idx: Option<usize>,
    scroll: i32,
    running: bool,
    hover_close: bool,
    hover_min: bool,
}

thread_local! {
    static QUAKE: RefCell<QuakeState> = RefCell::new(QuakeState {
        hwnd: null_mut(),
        lines: vec![
            TermLine { text: "lumina-shell  ·  PowerShell ready".into(), kind: LineKind::Dim },
            TermLine { text: "watchdog::heartbeat: active  ·  Press Ctrl+~ to toggle, Esc to hide".into(), kind: LineKind::Ok },
        ],
        input: String::new(),
        history: Vec::new(),
        hist_idx: None,
        scroll: 0,
        running: false,
        hover_close: false,
        hover_min: false,
    });
}

static VISIBLE: AtomicBool = AtomicBool::new(false);
static REGISTERED: AtomicUsize = AtomicUsize::new(0);

fn btn_rects(w: i32) -> (RECT, RECT) {
    let close = RECT { left: w - 34, top: 6, right: w - 10, bottom: 30 };
    let min = RECT { left: w - 62, top: 6, right: w - 38, bottom: 30 };
    (min, close)
}

fn pt_in(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

unsafe fn ensure_window() -> HWND {
    let existing = QUAKE.with(|q| q.borrow().hwnd);
    if !existing.is_null() && IsWindow(existing) != 0 {
        return existing;
    }
    let hinst = GetModuleHandleW(null_mut());
    let cls = wide("LuminaQuakeTerminal");
    if REGISTERED.swap(1, Ordering::Relaxed) == 0 {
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
    }
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        cls.as_ptr(),
        wide("Lumina Shell").as_ptr(),
        WS_POPUP,
        0,
        0,
        PANEL_W,
        PANEL_H,
        null_mut(),
        null_mut(),
        hinst,
        null_mut(),
    );
    QUAKE.with(|q| q.borrow_mut().hwnd = hwnd);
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
    let hwnd = QUAKE.with(|q| q.borrow().hwnd);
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
    let x = (sw - PANEL_W) / 2;
    let y = 14;
    crate::util::round_window_smooth(hwnd, false);
    VISIBLE.store(true, Ordering::Relaxed);
    crate::util::press_keys(&[VK_MENU]);
    SetWindowPos(hwnd, HWND_TOPMOST, x, y, PANEL_W, PANEL_H, SWP_SHOWWINDOW);
    ShowWindow(hwnd, SW_SHOW);
    SetForegroundWindow(hwnd);
    SetFocus(hwnd);
    InvalidateRect(hwnd, null_mut(), FALSE);
}

unsafe fn run_command(hwnd: HWND, cmd: String) {
    let trimmed = cmd.trim().to_string();
    if trimmed.is_empty() {
        return;
    }
    if trimmed.eq_ignore_ascii_case("clear") || trimmed.eq_ignore_ascii_case("cls") {
        QUAKE.with(|q| {
            let mut q = q.borrow_mut();
            q.lines.clear();
            q.scroll = 0;
        });
        InvalidateRect(hwnd, null_mut(), FALSE);
        return;
    }
    if trimmed.eq_ignore_ascii_case("exit") {
        hide();
        return;
    }
    QUAKE.with(|q| {
        let mut q = q.borrow_mut();
        q.lines.push(TermLine {
            text: format!("lumina> {}", trimmed),
            kind: LineKind::Cmd,
        });
        if q.history.last().map(|s| s != &trimmed).unwrap_or(true) {
            q.history.push(trimmed.clone());
        }
        q.hist_idx = None;
        q.running = true;
        q.scroll = 0;
    });
    InvalidateRect(hwnd, null_mut(), FALSE);

    let hwnd_raw = hwnd as usize;
    std::thread::spawn(move || {
        let out = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &trimmed])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        let mut results: Vec<(String, u8)> = Vec::new();
        match out {
            Ok(o) => {
                let stdout = String::from_utf8_lossy(&o.stdout);
                for line in stdout.lines().take(60) {
                    let s = line.trim_end();
                    if !s.is_empty() {
                        results.push((s.to_string(), 1));
                    }
                }
                let stderr = String::from_utf8_lossy(&o.stderr);
                for line in stderr.lines().take(20) {
                    let s = line.trim_end();
                    if !s.is_empty() {
                        results.push((s.to_string(), 2));
                    }
                }
                if results.is_empty() {
                    let msg = if o.status.success() { "Done (OK)" } else { "Command exited with error" };
                    results.push((msg.to_string(), if o.status.success() { 1 } else { 2 }));
                }
            }
            Err(e) => {
                results.push((format!("Error: {}", e), 2));
            }
        }
        let boxed = Box::new(results);
        let ptr = Box::into_raw(boxed);
        let hw = hwnd_raw as HWND;
        if IsWindow(hw) != 0 {
            PostMessageW(hw, WM_QUAKE_OUT, 0, ptr as LPARAM);
        } else {
            let _ = Box::from_raw(ptr);
        }
    });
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

    // Solid obsidian terminal panel
    canvas.paint_acrylic_panel(hwnd, &rc, CORNER_R, 1.0, 1.0);
    // Subtle darker header strip
    let hdr_r = RECT { left: 1, top: 1, right: w - 1, bottom: HEADER_H };
    canvas.blend_round_rect(&hdr_r, 0, rgb(16, 20, 31), 0.75);
    canvas.blend_hline(1, w - 1, HEADER_H, rgb(255, 255, 255), 0.10);

    let f_ui = CreateFontW(
        -12, 0, 0, 0, 600, 0, 0, 0, DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, 6,
        DEFAULT_PITCH as u32, wide("Segoe UI Variable Text").as_ptr(),
    );
    let f_mono = CreateFontW(
        -13, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, 6,
        DEFAULT_PITCH as u32, wide("Cascadia Mono").as_ptr(),
    );
    let f_sm = CreateFontW(
        -11, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, 6,
        DEFAULT_PITCH as u32, wide("Segoe UI Variable Text").as_ptr(),
    );
    SetBkMode(canvas.dc, TRANSPARENT as i32);

    // Header badge + title
    let badge = RECT { left: 12, top: 9, right: 32, bottom: 27 };
    canvas.blend_round_rect(&badge, 4, rgb(32, 42, 62), 1.0);
    canvas.stroke_round_rect_aa(&badge, 4, rgb(96, 165, 250), 0.55);
    let old_f = SelectObject(canvas.dc, f_mono as HGDIOBJ);
    SetTextColor(canvas.dc, rgb(125, 211, 252));
    let mut br = badge;
    let bg_txt = wide(">_");
    DrawTextW(canvas.dc, bg_txt.as_ptr(), bg_txt.len() as i32 - 1, &mut br, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX);

    SelectObject(canvas.dc, f_ui as HGDIOBJ);
    SetTextColor(canvas.dc, rgb(248, 250, 252));
    let mut tr = RECT { left: 40, top: 0, right: w - 140, bottom: HEADER_H };
    let title = wide("lumina-shell  ·  PowerShell");
    DrawTextW(canvas.dc, title.as_ptr(), title.len() as i32 - 1, &mut tr, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX);

    // Keycap badge "Ctrl + ~"
    let keycap = RECT { left: w - 128, top: 9, right: w - 70, bottom: 27 };
    canvas.blend_round_rect(&keycap, 5, rgb(255, 255, 255), 0.07);
    canvas.stroke_round_rect_aa(&keycap, 5, rgb(255, 255, 255), 0.16);
    SelectObject(canvas.dc, f_sm as HGDIOBJ);
    SetTextColor(canvas.dc, rgb(148, 163, 184));
    let mut kr = keycap;
    let kt = wide("Ctrl + ~");
    DrawTextW(canvas.dc, kt.as_ptr(), kt.len() as i32 - 1, &mut kr, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX);

    let (r_min, r_close) = btn_rects(w);
    let (h_min, h_close) = QUAKE.with(|q| (q.borrow().hover_min, q.borrow().hover_close));
    if h_min {
        canvas.blend_round_rect(&r_min, 5, rgb(255, 255, 255), 0.10);
    }
    if h_close {
        canvas.blend_round_rect(&r_close, 5, CLOSE_RED, 1.0);
    }
    SetTextColor(canvas.dc, rgb(226, 232, 240));
    let mut rm = r_min;
    let mt = wide("─");
    DrawTextW(canvas.dc, mt.as_ptr(), 1, &mut rm, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX);
    let mut rc_btn = r_close;
    let ct = wide("×");
    DrawTextW(canvas.dc, ct.as_ptr(), 1, &mut rc_btn, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX);

    // Output lines
    SelectObject(canvas.dc, f_mono as HGDIOBJ);
    let body_top = HEADER_H + 8;
    let body_bot = h - INPUT_H - 6;
    let line_h = 19;
    let max_vis = ((body_bot - body_top) / line_h).max(1) as usize;

    QUAKE.with(|q| {
        let q = q.borrow();
        let total = q.lines.len();
        let end = total.saturating_sub(q.scroll.max(0) as usize);
        let start = end.saturating_sub(max_vis);
        let mut y = body_top;
        for ln in &q.lines[start..end] {
            let col = match ln.kind {
                LineKind::Cmd => rgb(125, 211, 252),
                LineKind::Ok => rgb(134, 239, 172),
                LineKind::Err => rgb(252, 165, 165),
                LineKind::Dim => rgb(148, 163, 184),
            };
            SetTextColor(canvas.dc, col);
            let mut lr = RECT { left: 16, top: y, right: w - 16, bottom: y + line_h };
            let wl = wide(&ln.text);
            DrawTextW(canvas.dc, wl.as_ptr(), wl.len() as i32 - 1, &mut lr, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX);
            y += line_h;
        }

        // Input line at bottom
        let in_top = h - INPUT_H;
        canvas.blend_hline(12, w - 12, in_top, rgb(255, 255, 255), 0.10);
        let prompt = if q.running { "running… " } else { "lumina> " };
        SetTextColor(canvas.dc, rgb(96, 165, 250));
        let mut pr = RECT { left: 16, top: in_top + 2, right: 92, bottom: h - 2 };
        let wp = wide(prompt);
        DrawTextW(canvas.dc, wp.as_ptr(), wp.len() as i32 - 1, &mut pr, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX);

        SetTextColor(canvas.dc, rgb(248, 250, 252));
        let shown = format!("{}|", q.input);
        let mut ir = RECT { left: 88, top: in_top + 2, right: w - 16, bottom: h - 2 };
        let wi = wide(&shown);
        DrawTextW(canvas.dc, wi.as_ptr(), wi.len() as i32 - 1, &mut ir, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX);
    });

    SelectObject(canvas.dc, old_f);
    DeleteObject(f_ui as HGDIOBJ);
    DeleteObject(f_mono as HGDIOBJ);
    DeleteObject(f_sm as HGDIOBJ);

    // Crisp outer rim drawn last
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
        WM_QUAKE_OUT => {
            let ptr = lparam as *mut Vec<(String, u8)>;
            if !ptr.is_null() {
                let items = *Box::from_raw(ptr);
                QUAKE.with(|q| {
                    let mut q = q.borrow_mut();
                    for (txt, k) in items {
                        q.lines.push(TermLine {
                            text: txt,
                            kind: if k == 2 { LineKind::Err } else { LineKind::Ok },
                        });
                    }
                    if q.lines.len() > 200 {
                        let drop_n = q.lines.len() - 200;
                        q.lines.drain(0..drop_n);
                    }
                    q.running = false;
                    q.scroll = 0;
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let (r_min, r_close) = btn_rects(rc.right);
            let hm = pt_in(&r_min, x, y);
            let hc = pt_in(&r_close, x, y);
            let changed = QUAKE.with(|q| {
                let mut q = q.borrow_mut();
                let c = q.hover_min != hm || q.hover_close != hc;
                q.hover_min = hm;
                q.hover_close = hc;
                c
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
            QUAKE.with(|q| {
                let mut q = q.borrow_mut();
                q.hover_min = false;
                q.hover_close = false;
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let (r_min, r_close) = btn_rects(rc.right);
            if pt_in(&r_min, x, y) || pt_in(&r_close, x, y) {
                hide();
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) & 0xFFFF) as u16 as i16 as i32;
            QUAKE.with(|q| {
                let mut q = q.borrow_mut();
                let max_s = q.lines.len().saturating_sub(4) as i32;
                q.scroll = (q.scroll + if delta > 0 { 2 } else { -2 }).clamp(0, max_s);
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_KEYDOWN => {
            match wparam as u16 {
                VK_ESCAPE => hide(),
                VK_RETURN => {
                    let cmd = QUAKE.with(|q| std::mem::take(&mut q.borrow_mut().input));
                    run_command(hwnd, cmd);
                }
                VK_UP => {
                    QUAKE.with(|q| {
                        let mut q = q.borrow_mut();
                        if !q.history.is_empty() {
                            let idx = match q.hist_idx {
                                None => q.history.len() - 1,
                                Some(i) => i.saturating_sub(1),
                            };
                            q.hist_idx = Some(idx);
                            q.input = q.history[idx].clone();
                        }
                    });
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                VK_DOWN => {
                    QUAKE.with(|q| {
                        let mut q = q.borrow_mut();
                        if let Some(i) = q.hist_idx {
                            if i + 1 < q.history.len() {
                                q.hist_idx = Some(i + 1);
                                q.input = q.history[i + 1].clone();
                            } else {
                                q.hist_idx = None;
                                q.input.clear();
                            }
                        }
                    });
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                _ => {}
            }
            0
        }
        WM_CHAR => {
            let ch = wparam as u32;
            if ch == 8 {
                QUAKE.with(|q| { q.borrow_mut().input.pop(); });
                InvalidateRect(hwnd, null_mut(), FALSE);
            } else if ch >= 32 && ch != 127 && ch != b'`' as u32 && ch != b'~' as u32 {
                if let Some(c) = char::from_u32(ch) {
                    QUAKE.with(|q| {
                        let mut q = q.borrow_mut();
                        if q.input.len() < 240 {
                            q.input.push(c);
                        }
                    });
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
            }
            0
        }
        WM_ACTIVATE => {
            if (wparam as u32 & 0xFFFF) == 0 {
                hide();
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
