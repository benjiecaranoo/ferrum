//! Windows 11 style floating Volume OSD (on-screen display).
//!
//! Appears centered near the bottom of the primary monitor (above the taskbar)
//! whenever master volume or mute changes externally (media keys, Volume Mixer)
//! or via taskbar mouse-wheel scrolling, and auto-hides after 1.6 seconds.

use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::canvas::Canvas;
use crate::glyphs;
use crate::util::*;

const OSD_W: i32 = 212;
const OSD_H: i32 = 52;
const TIMER_HIDE: usize = 0x91;
const HIDE_DELAY_MS: u32 = 1600;

static OSD_HWND: AtomicUsize = AtomicUsize::new(0);
static OSD_VISIBLE: AtomicBool = AtomicBool::new(false);
static OSD_LEVEL: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(100);
static OSD_MUTED: AtomicBool = AtomicBool::new(false);

pub unsafe fn create(hinstance: HINSTANCE) -> HWND {
    let cls = wide("TaskbarRustVolumeOSD");
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: null_mut(),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        hbrBackground: null_mut(),
        lpszMenuName: null_mut(),
        lpszClassName: cls.as_ptr(),
        hIconSm: null_mut(),
    };
    RegisterClassExW(&wc);
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_LAYERED,
        cls.as_ptr(),
        wide("").as_ptr(),
        WS_POPUP,
        0,
        0,
        OSD_W,
        OSD_H,
        null_mut(),
        null_mut(),
        hinstance,
        null_mut(),
    );
    if !hwnd.is_null() {
        SetLayeredWindowAttributes(hwnd, 0, 244, LWA_ALPHA);
        OSD_HWND.store(hwnd as usize, Ordering::Relaxed);
    }
    hwnd
}

pub unsafe fn show(volume: f32, muted: bool, bar_rect: &RECT, scale: f64) {
    let hwnd = OSD_HWND.load(Ordering::Relaxed) as HWND;
    if hwnd.is_null() {
        return;
    }
    let pct = (volume.clamp(0.0, 1.0) * 100.0).round() as u32;
    OSD_LEVEL.store(pct, Ordering::Relaxed);
    OSD_MUTED.store(muted, Ordering::Relaxed);

    let px = |v: i32| -> i32 { (v as f64 * scale.max(0.5)).round() as i32 };
    let w = px(OSD_W);
    let h = px(OSD_H);
    let mon = MonitorFromRect(bar_rect, MONITOR_DEFAULTTONEAREST);
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    let (mx, mw) = if !mon.is_null() && GetMonitorInfoW(mon, &mut mi) != 0 {
        (mi.rcWork.left, mi.rcWork.right - mi.rcWork.left)
    } else {
        (0, GetSystemMetrics(SM_CXSCREEN))
    };
    let x = mx + (mw - w) / 2;
    let y = bar_rect.top - h - px(36);

    let rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, px(16), px(16));
    if !rgn.is_null() {
        SetWindowRgn(hwnd, rgn, TRUE);
    }
    SetWindowPos(
        hwnd,
        HWND_TOPMOST,
        x,
        y,
        w,
        h,
        SWP_SHOWWINDOW | SWP_NOACTIVATE,
    );
    OSD_VISIBLE.store(true, Ordering::Relaxed);
    InvalidateRect(hwnd, null_mut(), FALSE);
    KillTimer(hwnd, TIMER_HIDE);
    SetTimer(hwnd, TIMER_HIDE, HIDE_DELAY_MS, None);
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TIMER => {
            if wparam == TIMER_HIDE {
                KillTimer(hwnd, TIMER_HIDE);
                ShowWindow(hwnd, SW_HIDE);
                OSD_VISIBLE.store(false, Ordering::Relaxed);
            }
            0
        }
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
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
    if w > 0 && h > 0 {
        if let Some(mut canvas) = Canvas::new(w, h) {
            let th = crate::theme::current();
            let scale = (h as f64 / OSD_H as f64).max(0.5);
            let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };

            let bg = if th.light {
                rgb(245, 245, 245)
            } else {
                rgb(36, 36, 36)
            };
            canvas.blend_round_rect(&rc, px(8), bg, 0.96);
            canvas.stroke_round_rect_aa(
                &rc,
                px(8),
                rgb(255, 255, 255),
                if th.light { 0.45 } else { 0.12 },
            );

            let pct = OSD_LEVEL.load(Ordering::Relaxed);
            let muted = OSD_MUTED.load(Ordering::Relaxed);
            let shown_pct = if muted { 0 } else { pct };
            let glyph = if muted || pct == 0 {
                glyphs::VOLUME_MUTE
            } else {
                glyphs::VOLUME
            };
            glyphs::paint(&mut canvas, glyph, px(24), h / 2, px(18), th.text);

            // Track + fill
            let track_l = px(44);
            let track_r = w - px(46);
            let track_cy = h / 2;
            let track = RECT {
                left: track_l,
                top: track_cy - px(2),
                right: track_r,
                bottom: track_cy + px(2),
            };
            canvas.blend_round_rect(
                &track,
                px(2),
                if th.light {
                    rgb(120, 120, 120)
                } else {
                    rgb(255, 255, 255)
                },
                if th.light { 0.35 } else { 0.24 },
            );
            if shown_pct > 0 {
                let fill_r = track_l
                    + ((track_r - track_l) as f32 * (shown_pct as f32 / 100.0)).round() as i32;
                let fill = RECT {
                    left: track_l,
                    top: track.top,
                    right: fill_r.max(track_l + px(4)).min(track_r),
                    bottom: track.bottom,
                };
                canvas.blend_round_rect(&fill, px(2), th.accent, 1.0);
            }

            // Percentage readout
            let text = if muted {
                "0".to_string()
            } else {
                format!("{}", pct)
            };
            let dpi = (96.0 * scale).round().max(48.0) as i32;
            let font = CreateFontW(
                -(10 * dpi / 72),
                0,
                0,
                0,
                500,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                CLEARTYPE_QUALITY as u32,
                DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
                wide("Segoe UI").as_ptr(),
            );
            let mut tr = RECT {
                left: track_r + px(6),
                top: 0,
                right: w - px(12),
                bottom: h,
            };
            let buf = wide(&text);
            let old_f = SelectObject(canvas.dc, font as HGDIOBJ);
            let old_c = SetTextColor(canvas.dc, th.text);
            SetBkMode(canvas.dc, TRANSPARENT as i32);
            DrawTextW(
                canvas.dc,
                buf.as_ptr(),
                buf.len() as i32 - 1,
                &mut tr,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
            );
            SelectObject(canvas.dc, old_f);
            SetTextColor(canvas.dc, old_c);
            DeleteObject(font as HGDIOBJ);

            BitBlt(hdc, 0, 0, w, h, canvas.dc, 0, 0, SRCCOPY);
        }
    }
    EndPaint(hwnd, &ps);
}
