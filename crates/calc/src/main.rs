#![windows_subsystem = "windows"]
#![allow(non_snake_case)]

//! winrust-calc: Ferrum Calculator — flat dark Fluent 2 calculator.
//! Full mouse + keyboard support (0-9, ., + - * /, %, Enter, Backspace, Esc).

#[path = "../../rim.rs"]
mod rim;

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK, VK_ESCAPE, VK_RETURN,
};
use windows_sys::Win32::UI::Shell::ExtractIconExW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_MOUSELEAVE: u32 = 0x02A3;
const CF_UNICODETEXT: u32 = 13;
const KEYS: [&str; 24] = [
    "%", "CE", "C", "⌫",
    "1/x", "x²", "√x", "÷",
    "7", "8", "9", "×",
    "4", "5", "6", "−",
    "1", "2", "3", "+",
    "±", "0", ".", "=",
];

const KEYS_SCI: [&str; 24] = [
    "sin", "cos", "tan", "C",
    "ln", "log", "π", "e",
    "xʸ", "x²", "√x", "÷",
    "7", "8", "9", "×",
    "4", "5", "6", "−",
    "1", "2", "3", "+",
];
const MEM_KEYS: [&str; 4] = ["MC", "MR", "M+", "M−"];

fn mode_btn_rect() -> RECT {
    RECT { left: 12, top: 8, right: 132, bottom: 36 }
}

fn mem_btn_rect(w: i32, idx: usize) -> RECT {
    let pad = 12;
    let gap = 6;
    let bw = ((w - pad * 2 - gap * 3) / 4).max(36);
    let l = pad + idx as i32 * (bw + gap);
    RECT { left: l, top: 128, right: l + bw, bottom: 152 }
}

const HIT_MODE_BTN: i32 = 102;
const HIT_MEM_BASE: i32 = 110;

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct CalcState {
    display: String,
    expr: String,
    acc: Option<f64>,
    op: Option<char>,
    fresh: bool,
    hover: i32,
    history: Vec<(String, String)>,
    hist_open: bool,
    scientific: bool,
    memory: f64,
}

thread_local! {
    static STATE: RefCell<CalcState> = RefCell::new(CalcState {
        display: "0".to_string(),
        expr: String::new(),
        acc: None,
        op: None,
        fresh: true,
        hover: -1,
        history: Vec::new(),
        hist_open: false,
        scientific: false,
        memory: 0.0,
    });
}

fn hist_btn_rect(w: i32) -> RECT {
    RECT { left: w - 44, top: 8, right: w - 12, bottom: 36 }
}

fn hist_clear_rect(w: i32, h: i32) -> RECT {
    RECT { left: w - 44, top: h - 42, right: w - 12, bottom: h - 12 }
}

fn hist_row_rect(w: i32, idx: usize) -> RECT {
    let top = 186 + idx as i32 * 52;
    RECT { left: 12, top, right: w - 12, bottom: top + 46 }
}

const HIT_HIST_BTN: i32 = 100;
const HIT_HIST_CLEAR: i32 = 101;
const HIT_HIST_ROW_BASE: i32 = 200;

fn fmt_num(v: f64) -> String {
    if !v.is_finite() {
        return "Error".to_string();
    }
    if v == 0.0 {
        return "0".to_string();
    }
    let s = format!("{:.10}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-0" { "0".to_string() } else { s.to_string() }
}

fn apply_op(a: f64, b: f64, op: char) -> f64 {
    match op {
        '+' => a + b,
        '-' => a - b,
        '*' => a * b,
        '/' => if b == 0.0 { f64::NAN } else { a / b },
        '^' => a.powf(b),
        _ => b,
    }
}

fn op_sym(op: char) -> &'static str {
    match op {
        '+' => "+",
        '-' => "−",
        '*' => "×",
        '/' => "÷",
        '^' => "^",
        _ => "",
    }
}

fn press_key(k: &str) {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        match k {
            "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" => {
                if s.fresh || s.display == "0" || s.display == "Error" {
                    s.display = k.to_string();
                    s.fresh = false;
                } else if s.display.len() < 16 {
                    s.display.push_str(k);
                }
            }
            "." => {
                if s.fresh || s.display == "Error" {
                    s.display = "0.".to_string();
                    s.fresh = false;
                } else if !s.display.contains('.') {
                    s.display.push('.');
                }
            }
            "C" => {
                s.display = "0".to_string();
                s.expr.clear();
                s.acc = None;
                s.op = None;
                s.fresh = true;
            }
            "CE" => {
                s.display = "0".to_string();
                s.fresh = true;
            }
            "⌫" => {
                if !s.fresh && s.display != "Error" {
                    s.display.pop();
                    if s.display.is_empty() || s.display == "-" {
                        s.display = "0".to_string();
                        s.fresh = true;
                    }
                }
            }
            "±" => {
                if let Ok(v) = s.display.parse::<f64>() {
                    s.display = fmt_num(-v);
                }
            }
            "%" => {
                if let Ok(v) = s.display.parse::<f64>() {
                    let base = s.acc.unwrap_or(1.0);
                    let res = if s.acc.is_some() { base * (v / 100.0) } else { v / 100.0 };
                    s.display = fmt_num(res);
                    s.fresh = true;
                }
            }
            "1/x" => {
                if let Ok(v) = s.display.parse::<f64>() {
                    s.expr = format!("1/({})", fmt_num(v));
                    s.display = fmt_num(if v == 0.0 { f64::NAN } else { 1.0 / v });
                    s.fresh = true;
                }
            }
            "x²" => {
                if let Ok(v) = s.display.parse::<f64>() {
                    let expr = format!("sqr({})", fmt_num(v));
                    let res = fmt_num(v * v);
                    s.expr = expr.clone();
                    s.display = res.clone();
                    s.history.insert(0, (expr, res));
                    s.history.truncate(20);
                    s.fresh = true;
                }
            }
            "√x" => {
                if let Ok(v) = s.display.parse::<f64>() {
                    let expr = format!("√({})", fmt_num(v));
                    let res = fmt_num(if v < 0.0 { f64::NAN } else { v.sqrt() });
                    s.expr = expr.clone();
                    s.display = res.clone();
                    s.history.insert(0, (expr, res));
                    s.history.truncate(20);
                    s.fresh = true;
                }
            }
            "π" => {
                s.display = fmt_num(std::f64::consts::PI);
                s.fresh = true;
            }
            "e" => {
                s.display = fmt_num(std::f64::consts::E);
                s.fresh = true;
            }
            "sin" | "cos" | "tan" | "ln" | "log" => {
                if let Ok(v) = s.display.parse::<f64>() {
                    let res = match k {
                        "sin" => v.to_radians().sin(),
                        "cos" => v.to_radians().cos(),
                        "tan" => v.to_radians().tan(),
                        "ln" => v.ln(),
                        _ => v.log10(),
                    };
                    let expr = format!("{}({})", k, fmt_num(v));
                    let r_str = fmt_num(res);
                    s.expr = expr.clone();
                    s.display = r_str.clone();
                    s.history.insert(0, (expr, r_str));
                    s.history.truncate(20);
                    s.fresh = true;
                }
            }
            "MC" => { s.memory = 0.0; s.expr = "Memory cleared".to_string(); }
            "MR" => { s.display = fmt_num(s.memory); s.fresh = true; }
            "M+" => {
                if let Ok(v) = s.display.parse::<f64>() {
                    s.memory += v;
                    s.expr = format!("M = {}", fmt_num(s.memory));
                    s.fresh = true;
                }
            }
            "M−" => {
                if let Ok(v) = s.display.parse::<f64>() {
                    s.memory -= v;
                    s.expr = format!("M = {}", fmt_num(s.memory));
                    s.fresh = true;
                }
            }
            "+" | "−" | "×" | "÷" | "xʸ" => {
                let op_c = match k { "+" => '+', "−" => '-', "×" => '*', "xʸ" => '^', _ => '/' };
                let cur = s.display.parse::<f64>().unwrap_or(0.0);
                let next_acc = match (s.acc, s.op, s.fresh) {
                    (Some(a), Some(prev_op), false) => apply_op(a, cur, prev_op),
                    (Some(a), _, true) => a,
                    _ => cur,
                };
                s.acc = Some(next_acc);
                s.op = Some(op_c);
                s.display = fmt_num(next_acc);
                s.expr = format!("{} {}", fmt_num(next_acc), op_sym(op_c));
                s.fresh = true;
            }
            "=" => {
                if let (Some(a), Some(op_c)) = (s.acc, s.op) {
                    let b = s.display.parse::<f64>().unwrap_or(0.0);
                    let res = apply_op(a, b, op_c);
                    let expr = format!("{} {} {} =", fmt_num(a), op_sym(op_c), fmt_num(b));
                    let r_str = fmt_num(res);
                    s.expr = expr.clone();
                    s.display = r_str.clone();
                    s.history.insert(0, (expr, r_str));
                    s.history.truncate(20);
                    s.acc = None;
                    s.op = None;
                    s.fresh = true;
                }
            }
            _ => {}
        }
    });
}

fn btn_rect(w: i32, h: i32, idx: usize) -> RECT {
    let pad = 12;
    let gap = 6;
    let top_y = 158;
    let cols = 4;
    let rows = 6;
    let bw = ((w - pad * 2 - gap * (cols - 1)) / cols).max(40);
    let bh = ((h - top_y - pad - gap * (rows - 1)) / rows).max(36);
    let r = (idx / cols as usize) as i32;
    let c = (idx % cols as usize) as i32;
    let l = pad + c * (bw + gap);
    let t = top_y + r * (bh + gap);
    RECT { left: l, top: t, right: l + bw, bottom: t + bh }
}

fn pt_in(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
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
    let num_bg = rgb(38, 41, 48);
    let fn_bg = rgb(31, 33, 39);
    let hov_bg = rgb(50, 54, 64);
    let accent = rgb(86, 168, 250);
    let accent_hov = rgb(104, 180, 255);
    let text = rgb(238, 240, 245);
    let dim = rgb(148, 154, 166);

    let f_disp = make_font(44, 600, "Segoe UI Variable Display");
    let f_expr = make_font(14, 400, "Segoe UI Variable Text");
    let f_num = make_font(18, 600, "Segoe UI Variable Text");
    let f_fn = make_font(15, 400, "Segoe UI Variable Text");
    let f_ic = make_font(14, 400, "Segoe Fluent Icons");

    let br = CreateSolidBrush(bg);
    FillRect(mem, &rc, br);
    DeleteObject(br as HGDIOBJ);

    STATE.with(|s| {
        let s = s.borrow();
        let hb = hist_btn_rect(w);
        if s.hist_open || s.hover == HIT_HIST_BTN {
            round_fill(mem, &hb, 6, if s.hover == HIT_HIST_BTN { hov_bg } else { fn_bg });
        }
        draw_text(
            mem,
            "\u{E81C}",
            &hb,
            f_ic,
            if s.hist_open { accent } else { text },
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
        let mb = mode_btn_rect();
        if s.hover == HIT_MODE_BTN {
            round_fill(mem, &mb, 6, hov_bg);
        }
        draw_text(
            mem,
            if s.scientific { "Scientific ▾" } else { "Standard ▾" },
            &RECT { left: 16, top: 8, right: 132, bottom: 36 },
            f_fn,
            text,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT,
        );
        draw_text(
            mem,
            &s.expr,
            &RECT { left: 16, top: 34, right: w - 18, bottom: 56 },
            f_expr,
            dim,
            DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_END_ELLIPSIS,
        );
        draw_text(
            mem,
            &s.display,
            &RECT { left: 16, top: 56, right: w - 18, bottom: 124 },
            f_disp,
            text,
            DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_END_ELLIPSIS,
        );
        for (mi, &ml) in MEM_KEYS.iter().enumerate() {
            let mr = mem_btn_rect(w, mi);
            if s.hover == HIT_MEM_BASE + mi as i32 {
                round_fill(mem, &mr, 5, hov_bg);
            }
            let dim_m = (ml == "MC" || ml == "MR") && s.memory == 0.0;
            draw_text(
                mem,
                ml,
                &mr,
                f_expr,
                if dim_m { dim } else { text },
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
        }

        if s.hist_open {
            let panel = RECT { left: 0, top: 144, right: w, bottom: h };
            let pbr = CreateSolidBrush(rgb(29, 31, 37));
            FillRect(mem, &panel, pbr);
            DeleteObject(pbr as HGDIOBJ);
            draw_text(
                mem,
                "History",
                &RECT { left: 16, top: 152, right: w - 16, bottom: 178 },
                f_fn,
                text,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT,
            );
            if s.history.is_empty() {
                draw_text(
                    mem,
                    "There's no history yet",
                    &RECT { left: 16, top: 200, right: w - 16, bottom: 236 },
                    f_expr,
                    dim,
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT,
                );
            } else {
                for (i, (expr, res)) in s.history.iter().enumerate() {
                    let rr = hist_row_rect(w, i);
                    if rr.bottom > h - 46 {
                        break;
                    }
                    if s.hover == HIT_HIST_ROW_BASE + i as i32 {
                        round_fill(mem, &rr, 6, hov_bg);
                    }
                    draw_text(
                        mem,
                        expr,
                        &RECT { left: rr.left + 8, top: rr.top + 3, right: rr.right - 10, bottom: rr.top + 21 },
                        f_expr,
                        dim,
                        DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_END_ELLIPSIS,
                    );
                    draw_text(
                        mem,
                        res,
                        &RECT { left: rr.left + 8, top: rr.top + 21, right: rr.right - 10, bottom: rr.bottom - 2 },
                        f_num,
                        text,
                        DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_END_ELLIPSIS,
                    );
                }
                let cb = hist_clear_rect(w, h);
                if s.hover == HIT_HIST_CLEAR {
                    round_fill(mem, &cb, 6, hov_bg);
                }
                draw_text(mem, "\u{E74D}", &cb, f_ic, text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            }
        } else {
            let keys = if s.scientific { &KEYS_SCI } else { &KEYS };
            for (i, &lbl) in keys.iter().enumerate() {
                let r = btn_rect(w, h, i);
                let is_eq = lbl == "=";
                let is_num = matches!(lbl, "0"|"1"|"2"|"3"|"4"|"5"|"6"|"7"|"8"|"9"|"."|"±");
                let hov = s.hover == i as i32;
                let fill = if is_eq {
                    if hov { accent_hov } else { accent }
                } else if hov {
                    hov_bg
                } else if is_num {
                    num_bg
                } else {
                    fn_bg
                };
                let fg = if is_eq { rgb(18, 20, 24) } else { text };
                round_fill(mem, &r, 7, fill);
                draw_text(
                    mem,
                    lbl,
                    &r,
                    if is_num || is_eq { f_num } else { f_fn },
                    fg,
                    DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                );
            }
        }
    });

    BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
    for f in [f_disp, f_expr, f_num, f_fn, f_ic] {
        DeleteObject(f as HGDIOBJ);
    }
    SelectObject(mem, old);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem);
    EndPaint(hwnd, &ps);
}

unsafe fn copy_display_to_clipboard() {
    let txt = STATE.with(|s| s.borrow().display.clone());
    let w = wide(&txt);
    if OpenClipboard(null_mut()) != 0 {
        EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2);
        if !hmem.is_null() {
            let dst = GlobalLock(hmem) as *mut u16;
            if !dst.is_null() {
                std::ptr::copy_nonoverlapping(w.as_ptr(), dst, w.len());
                GlobalUnlock(hmem);
                SetClipboardData(CF_UNICODETEXT, hmem as _);
            }
        }
        CloseClipboard();
    }
    STATE.with(|s| s.borrow_mut().expr = format!("Copied {}", txt));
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
            let h = STATE.with(|s| {
                let s = s.borrow();
                if pt_in(&hist_btn_rect(rc.right), x, y) {
                    return HIT_HIST_BTN;
                }
                if pt_in(&mode_btn_rect(), x, y) {
                    return HIT_MODE_BTN;
                }
                if !s.hist_open {
                    for mi in 0..MEM_KEYS.len() {
                        if pt_in(&mem_btn_rect(rc.right, mi), x, y) {
                            return HIT_MEM_BASE + mi as i32;
                        }
                    }
                }
                if s.hist_open {
                    if !s.history.is_empty() && pt_in(&hist_clear_rect(rc.right, rc.bottom), x, y) {
                        return HIT_HIST_CLEAR;
                    }
                    for i in 0..s.history.len() {
                        let rr = hist_row_rect(rc.right, i);
                        if rr.bottom > rc.bottom - 46 { break; }
                        if pt_in(&rr, x, y) { return HIT_HIST_ROW_BASE + i as i32; }
                    }
                    return -1;
                }
                for i in 0..KEYS.len() {
                    if pt_in(&btn_rect(rc.right, rc.bottom, i), x, y) {
                        return i as i32;
                    }
                }
                -1
            });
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
            if pt_in(&mode_btn_rect(), x, y) {
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.scientific = !s.scientific;
                    s.hist_open = false;
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            if pt_in(&hist_btn_rect(rc.right), x, y) {
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.hist_open = !s.hist_open;
                    s.hover = -1;
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            let hist_open = STATE.with(|s| s.borrow().hist_open);
            if hist_open {
                let handled = STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    if !s.history.is_empty() && pt_in(&hist_clear_rect(rc.right, rc.bottom), x, y) {
                        s.history.clear();
                        return true;
                    }
                    for i in 0..s.history.len() {
                        let rr = hist_row_rect(rc.right, i);
                        if rr.bottom > rc.bottom - 46 { break; }
                        if pt_in(&rr, x, y) {
                            let (expr, res) = s.history[i].clone();
                            s.expr = expr;
                            s.display = res;
                            s.acc = None;
                            s.op = None;
                            s.fresh = true;
                            s.hist_open = false;
                            return true;
                        }
                    }
                    false
                });
                if handled {
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                return 0;
            }
            if y >= 38 && y <= 124 {
                copy_display_to_clipboard();
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            for mi in 0..MEM_KEYS.len() {
                if pt_in(&mem_btn_rect(rc.right, mi), x, y) {
                    press_key(MEM_KEYS[mi]);
                    InvalidateRect(hwnd, null_mut(), FALSE);
                    return 0;
                }
            }
            let keys = STATE.with(|s| if s.borrow().scientific { &KEYS_SCI } else { &KEYS });
            for (i, &lbl) in keys.iter().enumerate() {
                if pt_in(&btn_rect(rc.right, rc.bottom, i), x, y) {
                    press_key(lbl);
                    InvalidateRect(hwnd, null_mut(), FALSE);
                    break;
                }
            }
            0
        }
        WM_KEYDOWN => {
            let ctrl = (GetKeyState(0x11) as u16 & 0x8000) != 0;
            if ctrl && wparam as u16 == b'C' as u16 {
                copy_display_to_clipboard();
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            match wparam as u16 {
                VK_RETURN => press_key("="),
                VK_BACK => press_key("⌫"),
                VK_ESCAPE => press_key("C"),
                _ => return 0,
            }
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_CHAR => {
            let ch = char::from_u32(wparam as u32).unwrap_or('\0');
            match ch {
                '0'..='9' => {
                    let s = ch.to_string();
                    press_key(&s);
                }
                '.' => press_key("."),
                '+' => press_key("+"),
                '-' => press_key("−"),
                '*' => press_key("×"),
                '/' => press_key("÷"),
                '%' => press_key("%"),
                '=' => press_key("="),
                _ => return 0,
            }
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn main() {
    unsafe {
        let hinst = GetModuleHandleW(null_mut());
        let cls = wide("FerrumCalculator");
        let mut h_lg: HICON = null_mut();
        let mut h_sm: HICON = null_mut();
        let _ = ExtractIconExW(
            wide("C:\\Windows\\System32\\calc.exe").as_ptr(),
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
            wide("Ferrum Calculator").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            360,
            520,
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
