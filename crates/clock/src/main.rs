#![windows_subsystem = "windows"]
#![allow(non_snake_case)]

//! winrust-clock: Ferrum Clock — live Clock, Countdown Timer & Lap Stopwatch.
//! Matches Ferrum's eye-comfort modern flat Fluent 2 design language.

#[path = "../../rim.rs"]
mod rim;

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetTickCount64};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows_sys::Win32::UI::Shell::ExtractIconExW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_TICK: usize = 1;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Clock,
    Timer,
    Stopwatch,
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct ClockState {
    tab: Tab,
    hover: i32,
    analog: bool,
    // Timer
    timer_rem_ms: u64,
    timer_total_ms: u64,
    timer_running: bool,
    timer_last_tick: u64,
    timer_done: bool,
    // Stopwatch
    sw_elapsed_ms: u64,
    sw_running: bool,
    sw_last_tick: u64,
    laps: Vec<u64>,
}

thread_local! {
    static STATE: RefCell<ClockState> = RefCell::new(ClockState {
        tab: Tab::Clock,
        hover: -1,
        analog: true,
        timer_rem_ms: 5 * 60 * 1000,
        timer_total_ms: 5 * 60 * 1000,
        timer_running: false,
        timer_last_tick: 0,
        timer_done: false,
        sw_elapsed_ms: 0,
        sw_running: false,
        sw_last_tick: 0,
        laps: Vec::new(),
    });
}

fn tab_rect(idx: usize) -> RECT {
    let l = 16 + idx as i32 * 116;
    RECT { left: l, top: 14, right: l + 108, bottom: 48 }
}

fn action_btns(w: i32, h: i32, count: usize) -> Vec<RECT> {
    let bw = 104;
    let bh = 38;
    let gap = 10;
    let total = count as i32 * bw + (count as i32 - 1) * gap;
    let start_x = (w - total) / 2;
    let y = h - 72;
    (0..count)
        .map(|i| {
            let l = start_x + i as i32 * (bw + gap);
            RECT { left: l, top: y, right: l + bw, bottom: y + bh }
        })
        .collect()
}

fn pt_in(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

extern "system" {
    fn MessageBeep(u_type: u32) -> i32;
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

fn fmt_hms(ms: u64) -> String {
    let secs = (ms + 999) / 1000;
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    format!("{:02}:{:02}:{:02}", h, m, s)
}

fn fmt_sw(ms: u64) -> String {
    let m = (ms / 60000) % 60;
    let s = (ms / 1000) % 60;
    let cs = (ms % 1000) / 10;
    format!("{:02}:{:02}.{:02}", m, s, cs)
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
    let card = rgb(33, 35, 41);
    let hov = rgb(43, 46, 54);
    let text = rgb(238, 240, 245);
    let dim = rgb(148, 154, 166);
    let accent = rgb(86, 168, 250);
    let ok = rgb(86, 208, 148);

    let f_huge = make_font(56, 600, "Segoe UI Variable Display");
    let f_sub = make_font(15, 400, "Segoe UI Variable Text");
    let f_semi = make_font(13, 600, "Segoe UI Variable Text");
    let f_ui = make_font(13, 400, "Segoe UI Variable Text");
    let f_mono = make_font(13, 400, "Cascadia Mono");
    let f_ic = make_font(14, 400, "Segoe Fluent Icons");

    let br = CreateSolidBrush(bg);
    FillRect(mem, &rc, br);
    DeleteObject(br as HGDIOBJ);

    STATE.with(|s| {
        let s = s.borrow();
        // Top 3 tabs
        for (i, (t, ic, lbl)) in [
            (Tab::Clock, "\u{E823}", "Clock"),
            (Tab::Timer, "\u{E916}", "Timer"),
            (Tab::Stopwatch, "\u{E917}", "Stopwatch"),
        ]
        .into_iter()
        .enumerate()
        {
            let r = tab_rect(i);
            let act = s.tab == t;
            if act {
                round_fill(mem, &r, 8, hov);
            } else if s.hover == i as i32 {
                round_fill(mem, &r, 8, card);
            }
            draw_text(mem, ic, &RECT { left: r.left + 10, top: r.top, right: r.left + 28, bottom: r.bottom }, f_ic, if act { accent } else { dim }, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            draw_text(mem, lbl, &RECT { left: r.left + 32, top: r.top, right: r.right - 8, bottom: r.bottom }, if act { f_semi } else { f_ui }, if act { text } else { dim }, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
        }

        // Main content card
        let body = RECT { left: 16, top: 64, right: w - 16, bottom: h - 16 };
        round_fill(mem, &body, 12, card);

        match s.tab {
            Tab::Clock => {
                let mut now: SYSTEMTIME = std::mem::zeroed();
                GetLocalTime(&mut now);
                let dow = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"]
                    .get(now.wDayOfWeek as usize)
                    .copied()
                    .unwrap_or("");
                let mon = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]
                    .get((now.wMonth as usize).saturating_sub(1))
                    .copied()
                    .unwrap_or("");
                let t_str = format!("{:02}:{:02}:{:02}", now.wHour, now.wMinute, now.wSecond);
                let d_str = format!("{}, {} {}, {}", dow, mon, now.wDay, now.wYear);
                if s.analog {
                    let cx = (body.left + body.right) / 2;
                    let cy = body.top + 108;
                    let r = 74;
                    let pen_ring = CreatePen(PS_SOLID, 2, rgb(58, 62, 72));
                    let br_face = CreateSolidBrush(bg);
                    let op = SelectObject(mem, pen_ring as HGDIOBJ);
                    let ob = SelectObject(mem, br_face as HGDIOBJ);
                    Ellipse(mem, cx - r, cy - r, cx + r, cy + r);
                    SelectObject(mem, ob);
                    SelectObject(mem, op);
                    DeleteObject(br_face as HGDIOBJ);
                    DeleteObject(pen_ring as HGDIOBJ);
                    for i in 0..12 {
                        let ang = (i as f32 * 30.0 - 90.0).to_radians();
                        let len = if i % 3 == 0 { 10.0 } else { 5.0 };
                        let p1 = (cx as f32 + (r as f32 - 4.0) * ang.cos()) as i32;
                        let q1 = (cy as f32 + (r as f32 - 4.0) * ang.sin()) as i32;
                        let p2 = (cx as f32 + (r as f32 - 4.0 - len) * ang.cos()) as i32;
                        let q2 = (cy as f32 + (r as f32 - 4.0 - len) * ang.sin()) as i32;
                        let tpen = CreatePen(PS_SOLID, if i % 3 == 0 { 2 } else { 1 }, dim);
                        let otp = SelectObject(mem, tpen as HGDIOBJ);
                        MoveToEx(mem, p1, q1, null_mut());
                        LineTo(mem, p2, q2);
                        SelectObject(mem, otp);
                        DeleteObject(tpen as HGDIOBJ);
                    }
                    let sec_f = now.wSecond as f32;
                    let min_f = now.wMinute as f32 + sec_f / 60.0;
                    let hr_f = (now.wHour % 12) as f32 + min_f / 60.0;
                    let draw_hand = |ang_deg: f32, len: f32, width: i32, col: u32| {
                        let a = (ang_deg - 90.0).to_radians();
                        let hp = CreatePen(PS_SOLID, width, col);
                        let oh = SelectObject(mem, hp as HGDIOBJ);
                        MoveToEx(mem, cx, cy, null_mut());
                        LineTo(mem, (cx as f32 + len * a.cos()) as i32, (cy as f32 + len * a.sin()) as i32);
                        SelectObject(mem, oh);
                        DeleteObject(hp as HGDIOBJ);
                    };
                    draw_hand(hr_f * 30.0, 38.0, 4, text);
                    draw_hand(min_f * 6.0, 54.0, 3, text);
                    draw_hand(sec_f * 6.0, 60.0, 1, accent);
                    round_fill(mem, &RECT { left: cx - 4, top: cy - 4, right: cx + 4, bottom: cy + 4 }, 4, accent);
                    draw_text(mem, &t_str, &RECT { left: body.left, top: cy + r + 14, right: body.right, bottom: cy + r + 48 }, f_semi, text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                    draw_text(mem, &d_str, &RECT { left: body.left, top: cy + r + 46, right: body.right, bottom: cy + r + 72 }, f_ui, dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                } else {
                    draw_text(mem, &t_str, &RECT { left: body.left, top: body.top + 80, right: body.right, bottom: body.top + 160 }, f_huge, text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                    draw_text(mem, &d_str, &RECT { left: body.left, top: body.top + 164, right: body.right, bottom: body.top + 196 }, f_sub, dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                }
            }
            Tab::Timer => {
                let disp = fmt_hms(s.timer_rem_ms);
                draw_text(mem, &disp, &RECT { left: body.left, top: body.top + 56, right: body.right, bottom: body.top + 136 }, f_huge, if s.timer_done { ok } else { text }, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                let total = s.timer_total_ms.max(s.timer_rem_ms).max(1);
                let frac = (s.timer_rem_ms as f32 / total as f32).clamp(0.0, 1.0);
                let bar = RECT { left: body.left + 64, top: body.top + 148, right: body.right - 64, bottom: body.top + 156 };
                round_fill(mem, &bar, 4, bg);
                let fw = ((bar.right - bar.left) as f32 * frac).round() as i32;
                if fw > 0 {
                    round_fill(mem, &RECT { right: (bar.left + fw).min(bar.right), ..bar }, 4, if s.timer_done { ok } else { accent });
                }
                if s.timer_done {
                    draw_text(mem, "Time's up!", &RECT { left: body.left, top: body.top + 162, right: body.right, bottom: body.top + 188 }, f_sub, ok, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                }
                let btns = action_btns(w, h, 4);
                let labels = [
                    if s.timer_running { "Pause" } else { "Start" },
                    "+1 min",
                    "+5 min",
                    "Reset",
                ];
                for (i, (r, lbl)) in btns.iter().zip(labels.iter()).enumerate() {
                    let id = 10 + i as i32;
                    let fill = if i == 0 { accent } else if s.hover == id { hov } else { bg };
                    let fg = if i == 0 { rgb(18, 20, 24) } else { text };
                    round_fill(mem, r, 8, fill);
                    draw_text(mem, lbl, r, f_semi, fg, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                }
            }
            Tab::Stopwatch => {
                let disp = fmt_sw(s.sw_elapsed_ms);
                draw_text(mem, &disp, &RECT { left: body.left, top: body.top + 28, right: body.right, bottom: body.top + 104 }, f_huge, text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                for (i, &lap) in s.laps.iter().rev().take(4).enumerate() {
                    let ly = body.top + 114 + i as i32 * 26;
                    let lap_num = s.laps.len() - i;
                    draw_text(mem, &format!("Lap {}", lap_num), &RECT { left: body.left + 80, top: ly, right: w / 2, bottom: ly + 22 }, f_ui, dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                    draw_text(mem, &fmt_sw(lap), &RECT { left: w / 2, top: ly, right: body.right - 80, bottom: ly + 22 }, f_mono, text, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                }
                let btns = action_btns(w, h, 3);
                let labels = [if s.sw_running { "Pause" } else { "Start" }, "Lap", "Reset"];
                for (i, (r, lbl)) in btns.iter().zip(labels.iter()).enumerate() {
                    let id = 20 + i as i32;
                    let fill = if i == 0 { accent } else if s.hover == id { hov } else { bg };
                    let fg = if i == 0 { rgb(18, 20, 24) } else { text };
                    round_fill(mem, r, 8, fill);
                    draw_text(mem, lbl, r, f_semi, fg, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                }
            }
        }
    });

    BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
    for f in [f_huge, f_sub, f_semi, f_ui, f_mono, f_ic] {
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
            SetTimer(hwnd, TIMER_TICK, 50, None);
            0
        }
        WM_TIMER => {
            let now = GetTickCount64();
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                if s.timer_running {
                    let dt = now.saturating_sub(s.timer_last_tick);
                    s.timer_last_tick = now;
                    if dt >= s.timer_rem_ms {
                        s.timer_rem_ms = 0;
                        s.timer_running = false;
                        s.timer_done = true;
                        MessageBeep(0x40);
                    } else {
                        s.timer_rem_ms -= dt;
                    }
                }
                if s.sw_running {
                    let dt = now.saturating_sub(s.sw_last_tick);
                    s.sw_last_tick = now;
                    s.sw_elapsed_ms = s.sw_elapsed_ms.saturating_add(dt);
                }
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let tab = STATE.with(|s| s.borrow().tab);
            let mut h = -1;
            for i in 0..3 {
                if pt_in(&tab_rect(i), x, y) {
                    h = i as i32;
                }
            }
            if tab == Tab::Timer {
                for (i, r) in action_btns(rc.right, rc.bottom, 4).iter().enumerate() {
                    if pt_in(r, x, y) { h = 10 + i as i32; }
                }
            } else if tab == Tab::Stopwatch {
                for (i, r) in action_btns(rc.right, rc.bottom, 3).iter().enumerate() {
                    if pt_in(r, x, y) { h = 20 + i as i32; }
                }
            }
            let changed = STATE.with(|s| {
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
            STATE.with(|s| s.borrow_mut().hover = -1);
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            for (i, t) in [Tab::Clock, Tab::Timer, Tab::Stopwatch].into_iter().enumerate() {
                if pt_in(&tab_rect(i), x, y) {
                    STATE.with(|s| s.borrow_mut().tab = t);
                    InvalidateRect(hwnd, null_mut(), FALSE);
                    return 0;
                }
            }
            let now = GetTickCount64();
            let tab = STATE.with(|s| s.borrow().tab);
            if tab == Tab::Clock && y >= 64 {
                STATE.with(|s| { let mut s = s.borrow_mut(); s.analog = !s.analog; });
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            if tab == Tab::Timer {
                for (i, r) in action_btns(rc.right, rc.bottom, 4).iter().enumerate() {
                    if pt_in(r, x, y) {
                        STATE.with(|s| {
                            let mut s = s.borrow_mut();
                            match i {
                                0 => {
                                    if s.timer_rem_ms > 0 {
                                        s.timer_running = !s.timer_running;
                                        s.timer_last_tick = now;
                                        s.timer_done = false;
                                    }
                                }
                                1 => { s.timer_rem_ms += 60_000; s.timer_total_ms = s.timer_total_ms.max(s.timer_rem_ms); s.timer_done = false; }
                                2 => { s.timer_rem_ms += 300_000; s.timer_total_ms = s.timer_total_ms.max(s.timer_rem_ms); s.timer_done = false; }
                                _ => { s.timer_running = false; s.timer_rem_ms = 5 * 60 * 1000; s.timer_total_ms = 5 * 60 * 1000; s.timer_done = false; }
                            }
                        });
                        InvalidateRect(hwnd, null_mut(), FALSE);
                        return 0;
                    }
                }
            } else if tab == Tab::Stopwatch {
                for (i, r) in action_btns(rc.right, rc.bottom, 3).iter().enumerate() {
                    if pt_in(r, x, y) {
                        STATE.with(|s| {
                            let mut s = s.borrow_mut();
                            match i {
                                0 => {
                                    s.sw_running = !s.sw_running;
                                    s.sw_last_tick = now;
                                }
                                1 => {
                                    if s.sw_elapsed_ms > 0 {
                                        let v = s.sw_elapsed_ms;
                                        s.laps.push(v);
                                    }
                                }
                                _ => {
                                    s.sw_running = false;
                                    s.sw_elapsed_ms = 0;
                                    s.laps.clear();
                                }
                            }
                        });
                        InvalidateRect(hwnd, null_mut(), FALSE);
                        return 0;
                    }
                }
            }
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, TIMER_TICK);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn main() {
    unsafe {
        let hinst = GetModuleHandleW(null_mut());
        let cls = wide("FerrumClock");
        let mut h_lg: HICON = null_mut();
        let mut h_sm: HICON = null_mut();
        let _ = ExtractIconExW(
            wide("C:\\Windows\\System32\\timedate.cpl").as_ptr(),
            0,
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
            wide("Ferrum Clock").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            520,
            400,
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
    }
}
