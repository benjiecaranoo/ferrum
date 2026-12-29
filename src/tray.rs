#![allow(dead_code)]
//! Hidden-icons flyout backed by the shell's real tray.
//!
//! Windows 11 keeps third-party notification icons inside the shell's XAML
//! overflow window ("TopLevelWindowForOverflowXamlIsland"). We surface those
//! live icons in our own dark flyout: the shell's overflow is opened offscreen
//! so nothing flashes on screen, its buttons are enumerated through UI
//! Automation, the rendered flyout is captured with PrintWindow and the tiles
//! are cropped into real icons. Clicking a tile invokes the matching shell
//! button through UI Automation, so the owning app receives its real click.
//!
//! Promoted inline icons (Settings > Personalization > Taskbar > Other system
//! tray icons) are read from the shell's own tray buttons in `Shell_TrayWnd`,
//! which stay live while the shell is hidden: the bar draws them beside the
//! chevron and forwards clicks through the same UI Automation invoke.

use std::ptr::null_mut;
use std::rc::Rc;

use windows_sys::core::{GUID, HRESULT};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::Storage::Xps::PrintWindow;
use windows_sys::Win32::System::Threading::Sleep;
use windows_sys::Win32::UI::Accessibility::CUIAutomation;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::canvas::Canvas;
use crate::icons::AppIcon;
use crate::state::{try_with_state, with_state, AppState, TrayItem};
use crate::util::*;

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_TRAY_DISMISS: u32 = WM_APP + 0x52;
const TIMER_TIP: usize = 0x71;
const TIP_DELAY_MS: u32 = 350;

const PANEL_PAD: i32 = 12;
const TILE: i32 = 46;
const ICON_SIZE: i32 = 22;
const EMPTY_H: i32 = 42;
const FOOTER_H: i32 = 34;
#[allow(dead_code)]
const MAX_COLS: usize = 5;

const HOVER_NONE: i32 = -1;
const HOVER_SETTINGS: i32 = -2;

const OFFSCREEN: i32 = -4000;

static TRAY_TIP_HWND: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static TRAY_TIP_TEXT: std::sync::OnceLock<std::sync::Mutex<String>> = std::sync::OnceLock::new();
static TRAY_TIP_VISIBLE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn tray_tip_store() -> &'static std::sync::Mutex<String> {
    TRAY_TIP_TEXT.get_or_init(|| std::sync::Mutex::new(String::new()))
}

type ComObj = *mut core::ffi::c_void;

const IID_IUI_AUTOMATION: GUID = GUID {
    data1: 0x30cbe57d,
    data2: 0xd9d0,
    data3: 0x452a,
    data4: [0xab, 0x13, 0x7a, 0xc5, 0xac, 0x48, 0x25, 0xee],
};
const IID_UIA_INVOKE: GUID = GUID {
    data1: 0xfb377fbe,
    data2: 0x8ea6,
    data3: 0x46d5,
    data4: [0x9c, 0x73, 0x64, 0x99, 0x64, 0x2d, 0x30, 0x59],
};
const UIA_INVOKE_PATTERN: i32 = 10000;

struct Layout {
    tiles: Vec<RECT>,
    empty: RECT,
    footer: RECT,
    settings_btn: RECT,
    #[allow(dead_code)]
    height: i32,
}

struct Capture {
    width: i32,
    height: i32,
    pixels: Vec<u8>,
}

pub unsafe fn create(hinstance: HINSTANCE) -> HWND {
    let class_name = wide("TaskbarRustTrayOverflow");
    let wnd_class = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: null_mut(),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        hbrBackground: null_mut(),
        lpszMenuName: null_mut(),
        lpszClassName: class_name.as_ptr(),
        hIconSm: null_mut(),
    };
    RegisterClassExW(&wnd_class);

    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        class_name.as_ptr(),
        wide("Hidden icons").as_ptr(),
        WS_POPUP,
        0,
        0,
        208,
        120,
        null_mut(),
        null_mut(),
        hinstance,
        null_mut(),
    );
    if !hwnd.is_null() {
        let corner: i32 = 2; // DWMWCP_ROUND
        let _ = windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            hwnd,
            33,
            &corner as *const i32 as *const core::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        );
    }
    hwnd
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            try_with_state(|st| paint(hwnd, st));
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEMOVE => {
            let (x, y) = point(lparam);
            try_with_state(|st| on_mouse_move(st, x, y));
            let mut tme: TRACKMOUSEEVENT = std::mem::zeroed();
            tme.cbSize = std::mem::size_of::<TRACKMOUSEEVENT>() as u32;
            tme.dwFlags = TME_LEAVE;
            tme.hwndTrack = hwnd;
            TrackMouseEvent(&mut tme);
            0
        }
        WM_MOUSELEAVE => {
            try_with_state(|st| {
                hide_tip(hwnd);
                if st.tray.hover != HOVER_NONE {
                    st.tray.hover = HOVER_NONE;
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
            });
            0
        }
        WM_TIMER => {
            if wparam == TIMER_TIP {
                KillTimer(hwnd, TIMER_TIP);
                try_with_state(|st| show_tip_for_hover(st));
            }
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = point(lparam);
            let mut pt = POINT { x, y };
            ClientToScreen(hwnd, &mut pt);
            let action = try_with_state(|st| on_left_down(st, x, y)).flatten();
            if let Some((name, index)) = action {
                interact_tray_icon(&name, index, pt.x, pt.y, ClickKind::Left);
            }
            0
        }
        WM_LBUTTONDBLCLK => {
            let (x, y) = point(lparam);
            let mut pt = POINT { x, y };
            ClientToScreen(hwnd, &mut pt);
            let action = try_with_state(|st| on_left_down(st, x, y)).flatten();
            if let Some((name, index)) = action {
                interact_tray_icon(&name, index, pt.x, pt.y, ClickKind::DoubleLeft);
            }
            0
        }
        WM_RBUTTONDOWN => 0,
        WM_RBUTTONUP => {
            let (x, y) = point(lparam);
            let mut pt = POINT { x, y };
            ClientToScreen(hwnd, &mut pt);
            let hit = try_with_state(|st| hit_tile(st, x, y)).flatten();
            if let Some((name, index)) = hit {
                try_with_state(|st| hide(st));
                interact_tray_icon(&name, index, pt.x, pt.y, ClickKind::Right);
            } else {
                try_with_state(|st| hide(st));
                show_tray_bg_menu(hwnd);
            }
            0
        }
        WM_SETCURSOR => {
            let hand = try_with_state(|st| st.tray.hover >= 0 || st.tray.hover == HOVER_SETTINGS)
                .unwrap_or(false);
            if hand {
                SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                1
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_KEYDOWN => {
            let action = try_with_state(|st| on_key_down(st, wparam as u16)).flatten();
            if let Some((name, index)) = action {
                let mut pt = POINT { x: 0, y: 0 };
                GetCursorPos(&mut pt);
                interact_tray_icon(&name, index, pt.x, pt.y, ClickKind::Left);
            }
            0
        }
        WM_ACTIVATE => {
            let active = (wparam as u32 & 0xFFFF) != 0;
            if !active {
                PostMessageW(hwnd, WM_TRAY_DISMISS, 0, 0);
            }
            0
        }
        WM_TRAY_DISMISS => {
            try_with_state(|st| {
                let fg = GetForegroundWindow();
                if fg != st.tray.hwnd {
                    dismiss(st);
                }
            });
            0
        }
        WM_CLOSE => {
            try_with_state(|st| hide(st));
            0
        }
        WM_DESTROY => {
            hide_tip(hwnd);
            try_with_state(|st| {
                st.tray.visible = false;
                st.tray.hwnd = null_mut();
            });
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn point(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam as u32 & 0xFFFF) as i32 as i16 as i32;
    let y = ((lparam as u32 >> 16) & 0xFFFF) as i32 as i16 as i32;
    (x, y)
}

fn point_in(rect: &RECT, x: i32, y: i32) -> bool {
    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
}

fn scale_of(st: &AppState) -> f64 {
    st.bars
        .get(st.tray.bar)
        .map(|b| b.scale)
        .unwrap_or(1.0)
        .max(0.5)
}

#[allow(dead_code)]
fn grid_for(n: usize) -> (usize, usize) {
    if n == 0 {
        return (0, 0);
    }
    let cols = n.min(MAX_COLS);
    let rows = (n + cols - 1) / cols;
    (cols, rows)
}

fn compute_layout(width: i32, scale: f64, n: usize, cols: usize, rows: usize) -> Layout {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let pad = px(PANEL_PAD);
    let tile = px(TILE);
    let foot_h = px(FOOTER_H);

    // Center the grid horizontally if the panel was widened to fit the footer.
    let grid_w = cols as i32 * tile;
    let start_x = ((width - grid_w) / 2).max(pad);

    let mut tiles = Vec::with_capacity(n);
    for i in 0..n {
        let row = if cols > 0 { i / cols } else { 0 };
        let col = if cols > 0 { i % cols } else { 0 };
        let left = start_x + col as i32 * tile;
        let top = pad + row as i32 * tile;
        tiles.push(RECT {
            left,
            top,
            right: left + tile,
            bottom: top + tile,
        });
    }

    let body_h = if n == 0 {
        px(EMPTY_H)
    } else {
        rows as i32 * tile
    };
    let footer_top = pad * 2 + body_h;
    let footer = RECT {
        left: 0,
        top: footer_top,
        right: width,
        bottom: footer_top + foot_h,
    };
    let btn_sz = px(24);
    let settings_btn = RECT {
        left: width - pad - btn_sz,
        top: footer_top + (foot_h - btn_sz) / 2,
        right: width - pad,
        bottom: footer_top + (foot_h + btn_sz) / 2,
    };

    let empty = if n == 0 {
        RECT {
            left: pad,
            top: pad,
            right: width - pad,
            bottom: pad + body_h,
        }
    } else {
        RECT { left: 0, top: 0, right: 0, bottom: 0 }
    };

    Layout {
        tiles,
        empty,
        footer,
        settings_btn,
        height: footer_top + foot_h,
    }
}

unsafe fn hide_tip(owner: HWND) {
    if !owner.is_null() {
        KillTimer(owner, TIMER_TIP);
    }
    if TRAY_TIP_VISIBLE.swap(false, std::sync::atomic::Ordering::Relaxed) {
        let tip = TRAY_TIP_HWND.load(std::sync::atomic::Ordering::Relaxed) as HWND;
        if !tip.is_null() {
            ShowWindow(tip, SW_HIDE);
        }
    }
}

unsafe extern "system" fn tray_tip_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_PAINT {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let hdc = BeginPaint(hwnd, &mut ps);
        if !hdc.is_null() {
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let w = rc.right - rc.left;
            let h = rc.bottom - rc.top;
            if let Some(mut canvas) = Canvas::new(w, h) {
                let th = crate::theme::current();
                let ice = rgb(242, 246, 255);
                let bg = if th.light {
                    rgb(248, 250, 254)
                } else {
                    rgb(30, 33, 40)
                };
                canvas.blend_round_rect(&rc, 7, bg, 1.0);
                canvas.blend_round_rect(&rc, 7, ice, if th.light { 0.10 } else { 0.04 });
                canvas.stroke_round_rect_aa(&rc, 7, ice, if th.light { 0.36 } else { 0.22 });
                let text = tray_tip_store()
                    .lock()
                    .map(|g| g.clone())
                    .unwrap_or_default();
                let font = make_font(9, 96, 400, "Segoe UI Variable Text");
                let mut tr = rc;
                draw_text_flags(
                    canvas.dc,
                    &text,
                    &mut tr,
                    font,
                    th.text,
                    DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                );
                DeleteObject(font as HGDIOBJ);
                BitBlt(hdc, 0, 0, w, h, canvas.dc, 0, 0, SRCCOPY);
            }
            EndPaint(hwnd, &ps);
        }
        return 0;
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn ensure_tray_tip_hwnd() -> HWND {
    let existing = TRAY_TIP_HWND.load(std::sync::atomic::Ordering::Relaxed);
    if existing != 0 {
        return existing as HWND;
    }
    let hinst = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null());
    let cls = wide("TaskbarRustTrayTip");
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
        lpfnWndProc: Some(tray_tip_wnd_proc),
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
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
        cls.as_ptr(),
        wide("").as_ptr(),
        WS_POPUP,
        0,
        0,
        120,
        28,
        null_mut(),
        null_mut(),
        hinst,
        null_mut(),
    );
    TRAY_TIP_HWND.store(hwnd as usize, std::sync::atomic::Ordering::Relaxed);
    hwnd
}

unsafe fn show_tip_for_hover(st: &AppState) {
    if !st.tray.visible || st.tray.hover < 0 {
        return;
    }
    let Some(item) = st.tray.items.get(st.tray.hover as usize) else {
        return;
    };
    let text = item.name.trim();
    if text.is_empty() {
        return;
    }
    let mut win_rc: RECT = std::mem::zeroed();
    if GetWindowRect(st.tray.hwnd, &mut win_rc) == 0 {
        return;
    }
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(st.tray.hwnd, &mut client);
    let scale = scale_of(st);
    let lay = compute_layout(
        client.right - client.left,
        scale,
        st.tray.items.len(),
        st.tray.cols,
        st.tray.rows,
    );
    let Some(tile) = lay.tiles.get(st.tray.hover as usize) else {
        return;
    };

    let tip = ensure_tray_tip_hwnd();
    if tip.is_null() {
        return;
    }
    if let Ok(mut g) = tray_tip_store().lock() {
        *g = text.to_string();
    }
    let dpi = (96.0 * scale).round().max(48.0) as i32;
    let dc = GetDC(tip);
    let font = make_font(9, dpi, 400, "Segoe UI");
    let old_f = SelectObject(dc, font as HGDIOBJ);
    let mut measure = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let buf = wide(text);
    DrawTextW(
        dc,
        buf.as_ptr(),
        buf.len() as i32 - 1,
        &mut measure,
        DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
    );
    SelectObject(dc, old_f);
    DeleteObject(font as HGDIOBJ);
    ReleaseDC(tip, dc);

    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let tw = (measure.right - measure.left + px(18)).clamp(px(40), px(360));
    let th = px(28);
    let cx = win_rc.left + (tile.left + tile.right) / 2;
    let mut tx = cx - tw / 2;
    let ty = win_rc.top + tile.top - th - px(4);
    if let Some(bar) = st.bars.get(st.tray.bar) {
        let min_x = bar.rc_work.left + px(6);
        let max_x = bar.rc_work.right - tw - px(6);
        if max_x >= min_x {
            tx = tx.clamp(min_x, max_x);
        }
    }
    let rgn = CreateRoundRectRgn(0, 0, tw + 1, th + 1, px(10), px(10));
    if !rgn.is_null() {
        SetWindowRgn(tip, rgn, TRUE);
    }
    SetWindowPos(
        tip,
        HWND_TOPMOST,
        tx,
        ty,
        tw,
        th,
        SWP_SHOWWINDOW | SWP_NOACTIVATE,
    );
    InvalidateRect(tip, null_mut(), FALSE);
    TRAY_TIP_VISIBLE.store(true, std::sync::atomic::Ordering::Relaxed);
}

fn hide(st: &mut AppState) {
    unsafe {
        hide_tip(st.tray.hwnd);
    }
    if st.tray.visible {
        unsafe {
            ShowWindow(st.tray.hwnd, SW_HIDE);
        }
        st.tray.visible = false;
    }
    st.tray.hover = HOVER_NONE;
}

/// Close the flyout when another surface (the bar, a jump list) takes over.
pub fn dismiss(st: &mut AppState) {
    if st.tray.visible {
        hide(st);
    }
    unsafe {
        let ov = overflow_window();
        if !ov.is_null() && IsWindowVisible(ov) != 0 {
            ShowWindow(ov, SW_HIDE);
        }
    }
}

/// Open Windows 11's real native hidden-icons overflow flyout, positioned
/// directly above our taskbar's chevron so every icon, tooltip, left-click,
/// right-click, double-click, and native context menu works identically to
/// default Windows 11.
static OV_TOGGLE_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static OV_LAST_SHOW_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub unsafe fn toggle(bar_index: usize) {
    if OV_TOGGLE_BUSY.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let existing = overflow_window();
    let was_visible = !existing.is_null() && IsWindowVisible(existing) != 0;
    if !existing.is_null() {
        restore_overflow_window(existing);
    }
    let now = windows_sys::Win32::System::SystemInformation::GetTickCount64();
    let last_show = OV_LAST_SHOW_MS.load(std::sync::atomic::Ordering::Relaxed);
    if was_visible {
        ShowWindow(existing, SW_HIDE);
        with_state(|st| {
            st.tray.visible = false;
        });
        OV_LAST_SHOW_MS.store(0, std::sync::atomic::Ordering::Relaxed);
        OV_TOGGLE_BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
        return;
    }
    // Debounce rapid clicks so Windows auto-hiding the overflow window on
    // taskbar focus loss doesn't immediately re-open it.
    if last_show != 0 && now.saturating_sub(last_show) < 400 {
        OV_TOGGLE_BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
        return;
    }

    let (chevron_cx, anchor_top, scale, work) = with_state(|st| {
        crate::preview::hide(st);
        crate::jump::dismiss(st);
        crate::widgets::hide(st);
        crate::search::hide(st);
        crate::start::hide(st);
        crate::flyout::hide(st);
        crate::quick::hide(st);
        let bar = &st.bars[bar_index];
        let cx = bar.rc_shown.left + (bar.chevron_rect.left + bar.chevron_rect.right) / 2;
        (cx, bar.rc_shown.top, bar.scale.max(0.5), bar.rc_work)
    });

    let Some(uia) = uia_new() else {
        OV_TOGGLE_BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
        return;
    };
    let btn = find_shell_chevron(uia);
    let ok = match btn {
        Some(b) => {
            let r = invoke_element(b);
            release(b);
            r
        }
        None => false,
    };
    release(uia);
    if !ok {
        show_standalone_tray_menu(chevron_cx, anchor_top);
        OV_LAST_SHOW_MS.store(
            windows_sys::Win32::System::SystemInformation::GetTickCount64(),
            std::sync::atomic::Ordering::Relaxed,
        );
        OV_TOGGLE_BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
        return;
    }

    let mut ov = null_mut();
    for _ in 0..25 {
        ov = overflow_window();
        if !ov.is_null() && IsWindowVisible(ov) != 0 {
            break;
        }
        Sleep(15);
    }
    if ov.is_null() {
        OV_TOGGLE_BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
        return;
    }

    let mut r: RECT = std::mem::zeroed();
    if GetWindowRect(ov, &mut r) != 0 {
        let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
        let w = r.right - r.left;
        let h = r.bottom - r.top;
        let mut x = chevron_cx - w / 2;
        let min_x = work.left + px(8);
        let max_x = work.right - w - px(8);
        if max_x >= min_x {
            x = x.clamp(min_x, max_x);
        }
        let mut y = anchor_top - h - px(8);
        if y < work.top + px(8) {
            y = work.top + px(8);
        }
        SetWindowPos(
            ov,
            HWND_TOPMOST,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_SHOWWINDOW,
        );
    }
    SetForegroundWindow(ov);
    OV_LAST_SHOW_MS.store(
        windows_sys::Win32::System::SystemInformation::GetTickCount64(),
        std::sync::atomic::Ordering::Relaxed,
    );
    OV_TOGGLE_BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
}

/// Fallback menu shown when clicking `^` while `explorer.exe` is not running
/// (standalone Ferrum shell mode has no `TopLevelWindowForOverflowXamlIsland`).
/// Lists active running apps (click to focus) plus quick Ferrum tools.
unsafe fn show_standalone_tray_menu(x: i32, y: i32) {
    const CMD_SNIP: usize = 1;
    const CMD_TASKS: usize = 2;
    const CMD_FILES: usize = 3;
    const CMD_CLEANER: usize = 4;
    const CMD_START_EXPLORER: usize = 5;
    const CMD_TASK_BASE: usize = 100;

    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let (owner, running): (HWND, Vec<(HWND, String)>) = with_state(|st| {
        let own = st.bars.first().map(|b| b.hwnd).unwrap_or(null_mut());
        let mut seen = Vec::new();
        for t in &st.tasks {
            let lbl = if t.title.trim().is_empty() {
                std::path::Path::new(&t.path)
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "App".to_string())
            } else {
                let mut s = t.title.clone();
                if s.chars().count() > 36 {
                    s = s.chars().take(35).collect::<String>() + "…";
                }
                s
            };
            seen.push((t.hwnd, lbl));
            if seen.len() >= 10 {
                break;
            }
        }
        (own, seen)
    });

    if !running.is_empty() {
        AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, wide("Running windows").as_ptr());
        for (i, (_, lbl)) in running.iter().enumerate() {
            AppendMenuW(menu, MF_STRING, CMD_TASK_BASE + i, wide(lbl).as_ptr());
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    } else {
        AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, wide("Background tray (low-RAM mode)").as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    }
    AppendMenuW(menu, MF_STRING, CMD_SNIP, wide("Ferrum Snip  (Win+Shift+S)").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_FILES, wide("Ferrum Files").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_TASKS, wide("Ferrum Tasks").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_CLEANER, wide("Ferrum Cleaner").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(
        menu,
        MF_STRING,
        CMD_START_EXPLORER,
        wide("Start Windows Explorer (native tray)").as_ptr(),
    );

    let _ = (x, y);
    let cmd = crate::menu::track_popup_menu(owner, menu, true) as usize;

    let launch_sibling = |name: &str| {
        if let Some(p) = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join(name)))
            .filter(|p| p.exists())
        {
            let _ = std::process::Command::new(p).spawn();
        }
    };

    match cmd {
        CMD_SNIP => {
            let ctrl = FindWindowW(wide("TaskbarRustController").as_ptr(), null_mut());
            if !ctrl.is_null() {
                PostMessageW(ctrl, crate::winkey::WM_WINKEY_SNIP, 0, 0);
            }
        }
        CMD_TASKS => launch_sibling("winrust-taskmgr.exe"),
        CMD_FILES => crate::launch_winrust_explorer(),
        CMD_CLEANER => launch_sibling("winrust-cleaner.exe"),
        CMD_START_EXPLORER => {
            let _ = std::process::Command::new("explorer.exe").spawn();
        }
        idx if idx >= CMD_TASK_BASE && idx < CMD_TASK_BASE + running.len() => {
            let hwnd = running[idx - CMD_TASK_BASE].0;
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            SetForegroundWindow(hwnd);
        }
        _ => {}
    }
}

/// True when Windows 11's native overflow flyout is currently visible.
pub unsafe fn is_native_open() -> bool {
    let ov = overflow_window();
    !ov.is_null() && IsWindowVisible(ov) != 0
}

#[allow(dead_code)]
unsafe fn show(st: &mut AppState, bar_index: usize, items: Vec<TrayItem>) {
    if st.tray.hwnd.is_null() || bar_index >= st.bars.len() {
        return;
    }
    crate::preview::hide(st);
    crate::jump::dismiss(st);
    crate::widgets::hide(st);
    crate::search::hide(st);

    let n = items.len();
    let (cols, rows) = grid_for(n);
    st.tray.bar = bar_index;
    st.tray.items = items;
    st.tray.cols = cols;
    st.tray.rows = rows;
    st.tray.hover = HOVER_NONE;
    st.tray.visible = true;

    let scale = st.bars[bar_index].scale.max(0.5);
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let width = if cols > 0 {
        (px(PANEL_PAD) * 2 + cols as i32 * px(TILE)).max(px(236))
    } else {
        px(236)
    };
    let height = compute_layout(width, scale, n, cols, rows).height;

    let bar_rect = st.bars[bar_index].rc_shown;
    let work = st.bars[bar_index].rc_work;
    let chevron = st.bars[bar_index].chevron_rect;
    let center = bar_rect.left + (chevron.left + chevron.right) / 2;
    let mut x = center - width / 2;
    let min_x = work.left + px(8);
    let max_x = work.right - width - px(8);
    if max_x >= min_x {
        x = x.clamp(min_x, max_x);
    }
    let mut y = bar_rect.top - height - px(8);
    if y < work.top + px(8) {
        y = work.top + px(8);
    }

    let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, px(12) * 2, px(12) * 2);
    if !region.is_null() {
        SetWindowRgn(st.tray.hwnd, region, TRUE);
    }
    SetWindowPos(
        st.tray.hwnd,
        HWND_TOPMOST,
        x,
        y,
        width,
        height,
        SWP_SHOWWINDOW,
    );
    ShowWindow(st.tray.hwnd, SW_SHOW);
    SetForegroundWindow(st.tray.hwnd);
    SetFocus(st.tray.hwnd);
    InvalidateRect(st.tray.hwnd, null_mut(), FALSE);
}

unsafe fn on_mouse_move(st: &mut AppState, x: i32, y: i32) {
    let hwnd = st.tray.hwnd;
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut client);
    let width = client.right - client.left;
    if width <= 0 {
        return;
    }
    let lay = compute_layout(
        width,
        scale_of(st),
        st.tray.items.len(),
        st.tray.cols,
        st.tray.rows,
    );
    let mut hover = HOVER_NONE;
    if point_in(&lay.settings_btn, x, y) {
        hover = HOVER_SETTINGS;
    } else {
        for (i, r) in lay.tiles.iter().enumerate() {
            if point_in(r, x, y) {
                hover = i as i32;
                break;
            }
        }
    }
    if hover != st.tray.hover {
        st.tray.hover = hover;
        hide_tip(hwnd);
        if hover >= 0 {
            SetTimer(hwnd, TIMER_TIP, TIP_DELAY_MS, None);
        }
        InvalidateRect(hwnd, null_mut(), FALSE);
    }
}

unsafe fn hit_tile(st: &AppState, x: i32, y: i32) -> Option<(String, usize)> {
    let hwnd = st.tray.hwnd;
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut client);
    let width = client.right - client.left;
    if width <= 0 {
        return None;
    }
    let lay = compute_layout(
        width,
        scale_of(st),
        st.tray.items.len(),
        st.tray.cols,
        st.tray.rows,
    );
    for (i, r) in lay.tiles.iter().enumerate() {
        if point_in(r, x, y) {
            let name = st.tray.items.get(i).map(|it| it.name.clone()).unwrap_or_default();
            return Some((name, i));
        }
    }
    None
}

unsafe fn launch_taskmgr() {
    let sibling = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("winrust-taskmgr.exe")));
    if let Some(p) = sibling.filter(|p| p.exists()) {
        let _ = std::process::Command::new(p).spawn();
    } else {
        crate::util::launch("taskmgr.exe");
    }
}

unsafe fn show_tray_bg_menu(owner: HWND) {
    const CMD_REFRESH: usize = 1;
    const CMD_SETTINGS: usize = 2;
    const CMD_TASKMGR: usize = 3;

    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    AppendMenuW(menu, MF_STRING, CMD_REFRESH, wide("Refresh hidden icons").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(menu, MF_STRING, CMD_SETTINGS, wide("Taskbar settings").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_TASKMGR, wide("Task Manager").as_ptr());

    let cmd = crate::menu::track_popup_menu(owner, menu, true) as usize;
    match cmd {
        CMD_REFRESH => {
            let bar = with_state(|st| st.tray.bar);
            toggle(bar);
        }
        CMD_SETTINGS => crate::util::open_settings(Some("taskbar")),
        CMD_TASKMGR => launch_taskmgr(),
        _ => {}
    }
}

/// Right-click context menu for an inline (promoted) tray icon on the taskbar.
pub unsafe fn show_inline_menu(bar_index: usize, icon_index: usize) {
    const CMD_OPEN: usize = 1;
    const CMD_CORNER: usize = 2;
    const CMD_SETTINGS: usize = 3;
    const CMD_TASKMGR: usize = 4;

    let (owner, name) = with_state(|st| {
        let own = st.bars.get(bar_index).map(|b| b.hwnd).unwrap_or(null_mut());
        let nm = st
            .inline_tray
            .get(icon_index)
            .map(|t| t.name.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Tray icon".to_string());
        (own, nm)
    });
    if owner.is_null() {
        return;
    }

    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let mut header = name.clone();
    if header.chars().count() > 36 {
        header = header.chars().take(35).collect::<String>() + "…";
    }
    AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, wide(&header).as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(menu, MF_STRING, CMD_OPEN, wide("Open").as_ptr());
    AppendMenuW(
        menu,
        MF_STRING,
        CMD_CORNER,
        wide("System tray icon settings").as_ptr(),
    );
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(menu, MF_STRING, CMD_SETTINGS, wide("Taskbar settings").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_TASKMGR, wide("Task Manager").as_ptr());

    let cmd = crate::menu::track_popup_menu(owner, menu, true) as usize;
    match cmd {
        CMD_OPEN => invoke_inline(&name, icon_index),
        CMD_CORNER => crate::util::open_uri("ms-settings:taskbar"),
        CMD_SETTINGS => crate::util::open_settings(Some("taskbar")),
        CMD_TASKMGR => launch_taskmgr(),
        _ => {}
    }
}

/// Right-click context menu for the hidden-icons chevron (`^`) button.
pub unsafe fn show_chevron_menu(bar_index: usize) {
    const CMD_TOGGLE: usize = 1;
    const CMD_SETTINGS: usize = 2;
    const CMD_TASKMGR: usize = 3;

    let (owner, visible) = with_state(|st| {
        let own = st.bars.get(bar_index).map(|b| b.hwnd).unwrap_or(null_mut());
        (own, st.tray.visible)
    });
    if owner.is_null() {
        return;
    }

    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let lbl = if visible {
        "Hide hidden icons"
    } else {
        "Show hidden icons"
    };
    AppendMenuW(menu, MF_STRING, CMD_TOGGLE, wide(lbl).as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(menu, MF_STRING, CMD_SETTINGS, wide("Taskbar settings").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_TASKMGR, wide("Task Manager").as_ptr());

    let cmd = crate::menu::track_popup_menu(owner, menu, true) as usize;
    match cmd {
        CMD_TOGGLE => toggle(bar_index),
        CMD_SETTINGS => crate::util::open_settings(Some("taskbar")),
        CMD_TASKMGR => launch_taskmgr(),
        _ => {}
    }
}

unsafe fn on_left_down(st: &mut AppState, x: i32, y: i32) -> Option<(String, usize)> {
    let hwnd = st.tray.hwnd;
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut client);
    let width = client.right - client.left;
    if width <= 0 {
        return None;
    }
    let lay = compute_layout(
        width,
        scale_of(st),
        st.tray.items.len(),
        st.tray.cols,
        st.tray.rows,
    );
    if point_in(&lay.settings_btn, x, y) {
        hide(st);
        crate::util::open_settings(Some("ferrum"));
        return None;
    }
    for (i, r) in lay.tiles.iter().enumerate() {
        if point_in(r, x, y) {
            let name = st.tray.items.get(i).map(|it| it.name.clone()).unwrap_or_default();
            hide(st);
            return Some((name, i));
        }
    }
    None
}

unsafe fn on_key_down(st: &mut AppState, vk: u16) -> Option<(String, usize)> {
    let n = st.tray.items.len() as i32;
    let cols = st.tray.cols.max(1) as i32;
    match vk {
        VK_ESCAPE => {
            hide(st);
            None
        }
        VK_LEFT => {
            if n > 0 {
                st.tray.hover = if st.tray.hover <= 0 {
                    n - 1
                } else {
                    st.tray.hover - 1
                };
                hide_tip(st.tray.hwnd);
                SetTimer(st.tray.hwnd, TIMER_TIP, TIP_DELAY_MS, None);
                InvalidateRect(st.tray.hwnd, null_mut(), FALSE);
            }
            None
        }
        VK_RIGHT => {
            if n > 0 {
                st.tray.hover = if st.tray.hover < 0 || st.tray.hover + 1 >= n {
                    0
                } else {
                    st.tray.hover + 1
                };
                hide_tip(st.tray.hwnd);
                SetTimer(st.tray.hwnd, TIMER_TIP, TIP_DELAY_MS, None);
                InvalidateRect(st.tray.hwnd, null_mut(), FALSE);
            }
            None
        }
        VK_UP => {
            if n > 0 {
                st.tray.hover = if st.tray.hover < 0 {
                    n - 1
                } else if st.tray.hover >= cols {
                    st.tray.hover - cols
                } else {
                    let col = st.tray.hover % cols;
                    let last_row = (n - 1) / cols;
                    let target = last_row * cols + col;
                    if target < n { target } else { (last_row - 1).max(0) * cols + col }
                };
                hide_tip(st.tray.hwnd);
                SetTimer(st.tray.hwnd, TIMER_TIP, TIP_DELAY_MS, None);
                InvalidateRect(st.tray.hwnd, null_mut(), FALSE);
            }
            None
        }
        VK_DOWN => {
            if n > 0 {
                st.tray.hover = if st.tray.hover < 0 {
                    0
                } else if st.tray.hover + cols < n {
                    st.tray.hover + cols
                } else {
                    st.tray.hover % cols
                };
                hide_tip(st.tray.hwnd);
                SetTimer(st.tray.hwnd, TIMER_TIP, TIP_DELAY_MS, None);
                InvalidateRect(st.tray.hwnd, null_mut(), FALSE);
            }
            None
        }
        VK_RETURN => {
            let h = st.tray.hover;
            if h >= 0 && (h as usize) < st.tray.items.len() {
                let name = st.tray.items[h as usize].name.clone();
                hide(st);
                Some((name, h as usize))
            } else {
                None
            }
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Painting.
// ---------------------------------------------------------------------------

unsafe fn draw_text_flags(
    dc: HDC,
    text: &str,
    rect: &mut RECT,
    font: HFONT,
    color: u32,
    flags: u32,
) {
    let buf = wide(text);
    let old_font = SelectObject(dc, font as HGDIOBJ);
    let old_color = SetTextColor(dc, color);
    SetBkMode(dc, TRANSPARENT as i32);
    DrawTextW(
        dc,
        buf.as_ptr(),
        buf.len() as i32 - 1,
        rect,
        flags | DT_NOPREFIX,
    );
    SelectObject(dc, old_font);
    SetTextColor(dc, old_color);
}

unsafe fn make_font(pt: i32, dpi: i32, weight: i32, face: &str) -> HFONT {
    let face_w = wide(face);
    CreateFontW(
        -(pt * dpi / 72),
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
        ANTIALIASED_QUALITY as u32,
        DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
        face_w.as_ptr(),
    )
}

unsafe fn paint(hwnd: HWND, st: &mut AppState) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() {
        return;
    }
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut client);
    let width = client.right - client.left;
    let height = client.bottom - client.top;
    if width <= 0 || height <= 0 {
        EndPaint(hwnd, &ps);
        return;
    }

    let scale = scale_of(st);
    let dpi = (96.0 * scale).round().max(48.0) as i32;
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let n = st.tray.items.len();
    let lay = compute_layout(width, scale, n, st.tray.cols, st.tray.rows);

    let Some(mut canvas) = Canvas::new(width, height) else {
        EndPaint(hwnd, &ps);
        return;
    };
    let dc = canvas.dc;
    let th = crate::theme::current();

    let font = make_font(9, dpi, 400, "Segoe UI Variable Text");
    let font_badge = make_font(8, dpi, 600, "Segoe UI Variable Text");
    let f_icon = make_font(10, dpi, 400, "Segoe Fluent Icons");
    let ice = rgb(242, 246, 255);

    canvas.paint_mica_panel(&client, px(12));

    for (i, item) in st.tray.items.iter().enumerate() {
        let Some(tile) = lay.tiles.get(i).copied() else {
            continue;
        };
        let cx = (tile.left + tile.right) / 2;
        let cy = (tile.top + tile.bottom) / 2;
        if st.tray.hover == i as i32 {
            let inset = RECT {
                left: tile.left + px(3),
                top: tile.top + px(3),
                right: tile.right - px(3),
                bottom: tile.bottom - px(3),
            };
            canvas.blend_round_rect(
                &inset,
                px(9),
                if th.light { rgb(255, 255, 255) } else { ice },
                if th.light { 0.55 } else { 0.14 },
            );
            canvas.stroke_round_rect_aa(
                &inset,
                px(9),
                ice,
                if th.light { 0.50 } else { 0.28 },
            );
        }
        let size = px(ICON_SIZE);
        if let Some(icon) = &item.icon {
            let pixels = icon.bitmap(size);
            canvas.blend_icon(&pixels, size, cx - size / 2, cy - size / 2);
        } else {
            let mut tr = RECT {
                left: tile.left,
                top: tile.top,
                right: tile.right,
                bottom: tile.bottom,
            };
            let label: String = item
                .name
                .chars()
                .next()
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_else(|| "?".to_string());
            draw_text_flags(
                dc,
                &label,
                &mut tr,
                font,
                th.text,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
        }
    }

    if n == 0 {
        let mut fr = lay.empty;
        draw_text_flags(
            dc,
            "No hidden icons",
            &mut fr,
            font,
            th.text_dim,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_END_ELLIPSIS,
        );
    }

    // Optical glass divider + footer with hovered app name, count badge pill, and Settings gear
    let foot_bg = if th.light { rgb(238, 242, 249) } else { rgb(18, 20, 26) };
    canvas.blend_round_rect(&lay.footer, 0, foot_bg, if th.light { 0.45 } else { 0.36 });
    canvas.blend_hline(
        px(PANEL_PAD),
        width - px(PANEL_PAD),
        lay.footer.top,
        ice,
        if th.light { 0.38 } else { 0.14 },
    );

    let show_count = st.tray.hover == HOVER_NONE && n > 0;
    let badge_w = if show_count { px(24) } else { 0 };
    let foot_label = if st.tray.hover == HOVER_SETTINGS {
        "Taskbar settings".to_string()
    } else if st.tray.hover >= 0 {
        st.tray
            .items
            .get(st.tray.hover as usize)
            .map(|it| it.name.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Hidden icons".to_string())
    } else {
        "Hidden icons".to_string()
    };
    let mut lbl_r = RECT {
        left: px(PANEL_PAD) + px(2),
        top: lay.footer.top,
        right: lay.settings_btn.left - px(8) - badge_w,
        bottom: lay.footer.bottom,
    };
    draw_text_flags(
        dc,
        &foot_label,
        &mut lbl_r,
        font,
        if st.tray.hover != HOVER_NONE { th.text } else { th.text_dim },
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
    );
    if show_count {
        let bh = px(18);
        let badge = RECT {
            left: lay.settings_btn.left - px(6) - px(22),
            top: lay.footer.top + (lay.footer.bottom - lay.footer.top - bh) / 2,
            right: lay.settings_btn.left - px(6),
            bottom: lay.footer.top + (lay.footer.bottom - lay.footer.top + bh) / 2,
        };
        canvas.blend_round_rect(
            &badge,
            bh / 2,
            ice,
            if th.light { 0.45 } else { 0.12 },
        );
        canvas.stroke_round_rect_aa(
            &badge,
            bh / 2,
            ice,
            if th.light { 0.35 } else { 0.18 },
        );
        let mut br = badge;
        draw_text_flags(
            dc,
            &n.to_string(),
            &mut br,
            font_badge,
            th.text,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
    }
    if st.tray.hover == HOVER_SETTINGS {
        canvas.blend_round_rect(
            &lay.settings_btn,
            px(7),
            if th.light { rgb(255, 255, 255) } else { ice },
            if th.light { 0.55 } else { 0.14 },
        );
        canvas.stroke_round_rect_aa(
            &lay.settings_btn,
            px(7),
            ice,
            if th.light { 0.45 } else { 0.28 },
        );
    }
    let mut gear_r = lay.settings_btn;
    draw_text_flags(
        dc,
        "\u{E713}",
        &mut gear_r,
        f_icon,
        if st.tray.hover == HOVER_SETTINGS { th.text } else { th.text_dim },
        DT_SINGLELINE | DT_VCENTER | DT_CENTER,
    );

    BitBlt(hdc, 0, 0, width, height, dc, 0, 0, SRCCOPY);
    drop(canvas);

    DeleteObject(font as HGDIOBJ);
    DeleteObject(font_badge as HGDIOBJ);
    DeleteObject(f_icon as HGDIOBJ);
    EndPaint(hwnd, &ps);
}

// ---------------------------------------------------------------------------
// Shell integration: UI Automation over the shell's XAML tray.
// ---------------------------------------------------------------------------

pub(crate) unsafe fn vtable_entry<T: Copy>(obj: ComObj, index: usize) -> T {
    let table = *(obj as *const *const *const core::ffi::c_void);
    let slot = *table.add(index);
    std::mem::transmute_copy::<*const core::ffi::c_void, T>(&slot)
}

pub(crate) unsafe fn release(obj: ComObj) {
    if obj.is_null() {
        return;
    }
    let releaser: extern "system" fn(ComObj) -> u32 = vtable_entry(obj, 2);
    releaser(obj);
}

pub(crate) unsafe fn uia_new() -> Option<ComObj> {
    let _ = CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED as u32);
    let mut uia: ComObj = null_mut();
    let hr = CoCreateInstance(
        &CUIAutomation,
        null_mut(),
        CLSCTX_INPROC_SERVER,
        &IID_IUI_AUTOMATION,
        &mut uia,
    );
    if hr < 0 || uia.is_null() {
        None
    } else {
        Some(uia)
    }
}

pub(crate) unsafe fn element_from_handle(uia: ComObj, hwnd: HWND) -> Option<ComObj> {
    let f: extern "system" fn(ComObj, HWND, *mut ComObj) -> HRESULT = vtable_entry(uia, 6);
    let mut elem: ComObj = null_mut();
    if f(uia, hwnd, &mut elem) >= 0 && !elem.is_null() {
        Some(elem)
    } else {
        None
    }
}

unsafe fn bstr_to_string(b: *mut u16) -> String {
    if b.is_null() {
        return String::new();
    }
    let byte_len = *((b as *const u8).sub(4) as *const u32);
    let len = byte_len as usize / 2;
    let text = String::from_utf16_lossy(std::slice::from_raw_parts(b, len));
    SysFreeString(b as _);
    text
}

unsafe fn elem_str(elem: ComObj, index: usize) -> String {
    let f: extern "system" fn(ComObj, *mut *mut u16) -> HRESULT = vtable_entry(elem, index);
    let mut b: *mut u16 = null_mut();
    if f(elem, &mut b) >= 0 {
        bstr_to_string(b)
    } else {
        String::new()
    }
}

pub(crate) unsafe fn elem_automation_id(elem: ComObj) -> String {
    elem_str(elem, 29)
}

pub(crate) unsafe fn elem_name(elem: ComObj) -> String {
    elem_str(elem, 23)
}

pub(crate) unsafe fn elem_class_name(elem: ComObj) -> String {
    elem_str(elem, 30)
}

unsafe fn collect_children(walker: ComObj, parent: ComObj, depth: usize, out: &mut Vec<ComObj>) {
    if depth > 16 {
        return;
    }
    let first: extern "system" fn(ComObj, ComObj, *mut ComObj) -> HRESULT = vtable_entry(walker, 4);
    let next: extern "system" fn(ComObj, ComObj, *mut ComObj) -> HRESULT = vtable_entry(walker, 6);
    let mut child: ComObj = null_mut();
    let hr_f = first(walker, parent, &mut child);
    if hr_f < 0 || child.is_null() {
        return;
    }
    while !child.is_null() {
        out.push(child);
        collect_children(walker, child, depth + 1, out);
        let mut sibling: ComObj = null_mut();
        if next(walker, child, &mut sibling) < 0 {
            break;
        }
        child = sibling;
    }
}

pub(crate) unsafe fn descendants(uia: ComObj, root: ComObj) -> Vec<ComObj> {
    let mut out = Vec::new();
    let get_walker: extern "system" fn(ComObj, *mut ComObj) -> HRESULT = vtable_entry(uia, 16);
    let mut walker: ComObj = null_mut();
    let hr_w = get_walker(uia, &mut walker);
    if hr_w < 0 || walker.is_null() {
        return out;
    }
    collect_children(walker, root, 0, &mut out);
    release(walker);
    out
}

pub(crate) unsafe fn invoke_element(elem: ComObj) -> bool {
    let get_pattern: extern "system" fn(ComObj, i32, *const GUID, *mut ComObj) -> HRESULT =
        vtable_entry(elem, 14);
    let mut pat: ComObj = null_mut();
    let hr_p = get_pattern(elem, UIA_INVOKE_PATTERN, &IID_UIA_INVOKE, &mut pat);
    if hr_p < 0 || pat.is_null() {
        return false;
    }
    let invoke: extern "system" fn(ComObj) -> HRESULT = vtable_entry(pat, 3);
    let hr = invoke(pat);
    release(pat);
    hr >= 0
}

unsafe fn overflow_window() -> HWND {
    FindWindowW(
        wide("TopLevelWindowForOverflowXamlIsland").as_ptr(),
        null_mut(),
    )
}

const UIA_TOGGLE_PATTERN: i32 = 10015;
const IID_UIA_TOGGLE: GUID = GUID {
    data1: 0x94cf8058,
    data2: 0x9b8d,
    data3: 0x4ab9,
    data4: [0x8b, 0xfd, 0x4c, 0xd0, 0xa3, 0x3c, 0x8c, 0x70],
};

unsafe fn toggle_element(elem: ComObj) -> bool {
    let get_pattern: extern "system" fn(ComObj, i32, *const GUID, *mut ComObj) -> HRESULT =
        vtable_entry(elem, 14);
    let mut pat: ComObj = null_mut();
    if get_pattern(elem, UIA_TOGGLE_PATTERN, &IID_UIA_TOGGLE, &mut pat) < 0 || pat.is_null() {
        return false;
    }
    let toggle: extern "system" fn(ComObj) -> HRESULT = vtable_entry(pat, 3);
    let hr = toggle(pat);
    release(pat);
    hr >= 0
}

/// Invoke Windows 11's native Search button inside `Shell_TrayWnd` via UIA.
/// `SearchButton` is a `ToggleButton`, so it requires `TogglePattern`.
pub(crate) unsafe fn invoke_shell_search_button() -> bool {
    let shell = FindWindowW(wide("Shell_TrayWnd").as_ptr(), null_mut());
    if shell.is_null() {
        return false;
    }
    let Some(uia) = uia_new() else {
        return false;
    };
    let Some(root) = element_from_handle(uia, shell) else {
        release(uia);
        return false;
    };
    let elems = descendants(uia, root);
    release(root);
    let mut found = false;
    for e in elems {
        if !found && elem_automation_id(e) == "SearchButton" {
            found = toggle_element(e) || invoke_element(e);
        }
        release(e);
    }
    release(uia);
    found
}

/// Invoke a named button inside `Shell_TrayWnd` (e.g.
/// `SystemTray.OmniButtonRight` for Quick Settings or
/// `SystemTray.OmniButton` for Notification Center & Calendar) using pointer
/// activation so XAML never draws a white keyboard focus rectangle.
pub(crate) unsafe fn invoke_shell_tray_button(class_name: &str) -> bool {
    let shell = FindWindowW(wide("Shell_TrayWnd").as_ptr(), null_mut());
    if shell.is_null() {
        return false;
    }
    let Some(uia) = uia_new() else {
        return false;
    };
    let Some(root) = element_from_handle(uia, shell) else {
        release(uia);
        return false;
    };
    let elems = descendants(uia, root);
    release(root);
    let mut found = false;
    for e in elems {
        if !found
            && elem_automation_id(e) == "SystemTrayIcon"
            && elem_class_name(e) == class_name
        {
            found = invoke_element(e);
        }
        release(e);
    }
    release(uia);
    found
}

/// The shell's "Show Hidden Icons" button in the taskbar tray.
unsafe fn find_shell_chevron(uia: ComObj) -> Option<ComObj> {
    let shell = FindWindowW(wide("Shell_TrayWnd").as_ptr(), null_mut());
    if shell.is_null() {
        return None;
    }
    let root = element_from_handle(uia, shell)?;
    let elems = descendants(uia, root);
    release(root);
    let mut found: Option<ComObj> = None;
    for e in elems {
        if found.is_none()
            && elem_automation_id(e) == "SystemTrayIcon"
            && elem_class_name(e) == "SystemTray.NormalButton"
        {
            found = Some(e);
        } else {
            release(e);
        }
    }
    found
}

static OV_ORIG_EX: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
static OV_ACTIVE_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

unsafe fn restore_overflow_window(ov: HWND) {
    if ov.is_null() {
        OV_TOGGLE_BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
        return;
    }
    let orig = OV_ORIG_EX.swap(0, std::sync::atomic::Ordering::Relaxed);
    if orig != 0 {
        ShowWindow(ov, SW_HIDE);
        SetLayeredWindowAttributes(ov, 0, 255, LWA_ALPHA);
        SetWindowLongW(ov, GWL_EXSTYLE, orig);
        SetWindowPos(
            ov,
            null_mut(),
            OFFSCREEN,
            OFFSCREEN,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

/// Open the shell's tray overflow offscreen so its XAML tree exists without
/// ever appearing on the user's screen.
unsafe fn show_overflow_offscreen() -> Option<HWND> {
    let existing = overflow_window();
    if !existing.is_null() {
        restore_overflow_window(existing);
    }
    // If the shell's overflow is already on screen, just slide it out of the
    // way; the XAML tree is alive as soon as it is visible.
    if !existing.is_null() && IsWindowVisible(existing) != 0 {
        SetWindowPos(
            existing,
            null_mut(),
            OFFSCREEN,
            OFFSCREEN,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        return Some(existing);
    }
    let uia = uia_new()?;
    let btn = match find_shell_chevron(uia) {
        Some(b) => b,
        None => {
            release(uia);
            return None;
        }
    };
    let ok = invoke_element(btn);
    release(btn);
    release(uia);
    if !ok {
        return None;
    }
    // The overflow window is created lazily on its first open, so it only
    // appears after the chevron has been invoked.
    let mut ov = null_mut();
    for _ in 0..20 {
        ov = overflow_window();
        if !ov.is_null() && IsWindowVisible(ov) != 0 {
            break;
        }
        Sleep(15);
    }
    if ov.is_null() {
        return None;
    }
    SetWindowPos(
        ov,
        null_mut(),
        OFFSCREEN,
        OFFSCREEN,
        0,
        0,
        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
    );
    Some(ov)
}

unsafe fn overflow_elements(ov: HWND, uia: ComObj) -> Vec<(String, RECT, ComObj)> {
    let Some(root) = element_from_handle(uia, ov) else {
        return Vec::new();
    };
    let elems = descendants(uia, root);
    release(root);
    let mut items = Vec::new();
    for e in elems {
        if elem_automation_id(e) == "NotifyItemIcon" {
            let name = elem_name(e);
            if name.trim().is_empty() {
                release(e);
            } else {
                let rect = elem_rect(e);
                items.push((name.trim().to_string(), rect, e));
            }
        } else {
            release(e);
        }
    }
    items
}

unsafe fn capture_window(hwnd: HWND) -> Option<Capture> {
    let mut rect: RECT = std::mem::zeroed();
    if GetWindowRect(hwnd, &mut rect) == 0 {
        return None;
    }
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    if w <= 0 || h <= 0 || w > 2048 || h > 2048 {
        return None;
    }
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = w;
    bmi.bmiHeader.biHeight = -h;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;

    let screen = GetDC(null_mut());
    let mem = CreateCompatibleDC(screen);
    let mut bits: *mut core::ffi::c_void = null_mut();
    let bmp = CreateDIBSection(mem, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if bmp.is_null() || bits.is_null() {
        DeleteDC(mem);
        ReleaseDC(null_mut(), screen);
        return None;
    }
    let old = SelectObject(mem, bmp as HGDIOBJ);
    let ok = PrintWindow(hwnd, mem, PW_RENDERFULLCONTENT);
    let pixels = if ok != 0 {
        std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize).to_vec()
    } else {
        Vec::new()
    };
    SelectObject(mem, old);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem);
    ReleaseDC(null_mut(), screen);
    if pixels.is_empty() {
        return None;
    }
    // A freshly shown composition surface can still print as an all-black
    // frame; wait until it has actually painted.
    let lit = pixels
        .chunks_exact(4)
        .filter(|p| p[0] > 12 || p[1] > 12 || p[2] > 12)
        .count();
    if lit < 500 {
        return None;
    }
    Some(Capture {
        width: w,
        height: h,
        pixels,
    })
}

/// Crop the centre 20x20 of one shell tile and turn the flat dark background
/// into alpha, so the icon blends cleanly when drawn on our own panel.
fn extract_icon(cap: &Capture, x0: i32, y0: i32, w: i32, h: i32) -> Option<Vec<u8>> {
    if x0 < 0 || y0 < 0 || x0 + w > cap.width || y0 + h > cap.height {
        return None;
    }
    let mut bg = [0i32; 3];
    let mut count = 0i32;
    let corners = [
        (x0, y0),
        (x0 + w - 2, y0),
        (x0, y0 + h - 2),
        (x0 + w - 2, y0 + h - 2),
    ];
    for (cx, cy) in corners {
        for dy in 0..2 {
            for dx in 0..2 {
                let idx = (((cy + dy) * cap.width + (cx + dx)) * 4) as usize;
                bg[0] += cap.pixels[idx] as i32;
                bg[1] += cap.pixels[idx + 1] as i32;
                bg[2] += cap.pixels[idx + 2] as i32;
                count += 1;
            }
        }
    }
    if count == 0 {
        return None;
    }
    for c in &mut bg {
        *c /= count;
    }
    let mut out = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let si = (((y0 + y) * cap.width + (x0 + x)) * 4) as usize;
            let b = cap.pixels[si] as i32;
            let g = cap.pixels[si + 1] as i32;
            let r = cap.pixels[si + 2] as i32;
            let d = (r - bg[2]).abs().max((g - bg[1]).abs()).max((b - bg[0]).abs());
            let a = ((d - 3) as f32 / 22.0).clamp(0.0, 1.0);
            if a <= 0.0 {
                continue;
            }
            let inv = 1.0 - a;
            let oi = (((y * w) + x) * 4) as usize;
            out[oi] = (b as f32 - inv * bg[0] as f32).clamp(0.0, 255.0) as u8;
            out[oi + 1] = (g as f32 - inv * bg[1] as f32).clamp(0.0, 255.0) as u8;
            out[oi + 2] = (r as f32 - inv * bg[2] as f32).clamp(0.0, 255.0) as u8;
            out[oi + 3] = (a * 255.0).round() as u8;
        }
    }
    Some(out)
}

/// Verify the shell's XAML surface has finished painting every real tile
/// backdrop before trusting the captured frame.
#[allow(dead_code)]
fn capture_complete_rects(cap: &Capture, win_rect: &RECT, rects: &[RECT]) -> bool {
    if rects.is_empty() {
        return false;
    }
    for r in rects {
        let tx = r.left - win_rect.left + 2;
        let ty = r.top - win_rect.top + 2;
        if tx < 0 || ty < 0 || tx >= cap.width || ty >= cap.height {
            return false;
        }
        let idx = ((ty * cap.width + tx) * 4) as usize;
        if cap.pixels[idx] < 20 && cap.pixels[idx + 1] < 20 && cap.pixels[idx + 2] < 20 {
            return false;
        }
    }
    true
}

#[allow(dead_code)]
fn crop_icons_by_rects(
    cap: &Capture,
    win_rect: &RECT,
    rects: &[RECT],
) -> Option<Vec<Option<Rc<AppIcon>>>> {
    let rects_in_bounds = !rects.is_empty()
        && rects.iter().all(|r| {
            r.right > r.left
                && r.bottom > r.top
                && r.left >= win_rect.left
                && r.top >= win_rect.top
                && r.right <= win_rect.right
                && r.bottom <= win_rect.bottom
        });
    if rects_in_bounds {
        if !capture_complete_rects(cap, win_rect, rects) {
            return None;
        }
        let mut out = Vec::with_capacity(rects.len());
        for rect in rects {
            let w = 20;
            let h = 20;
            let rx = rect.left - win_rect.left + ((rect.right - rect.left) - w) / 2;
            let ry = rect.top - win_rect.top + ((rect.bottom - rect.top) - h) / 2;
            let icon = extract_icon(cap, rx, ry, w, h)
                .map(|pixels| AppIcon::from_premultiplied(w as usize, h as usize, pixels));
            out.push(icon);
        }
        return Some(out);
    }

    // Fallback: exact Windows 11 25H2 row-major overflow geometry
    // (17 px margin, 40 px tiles, 20x20 centered crop).
    let n = rects.len();
    let cols = ((cap.width - 34) / 40).clamp(1, 8) as usize;
    let rows = ((cap.height - 34) / 40).clamp(1, 10) as usize;
    for r in 0..rows {
        for c in 0..cols {
            let tx = 17 + c as i32 * 40 + 2;
            let ty = 17 + r as i32 * 40 + 2;
            if tx >= cap.width || ty >= cap.height {
                return None;
            }
            let idx = ((ty * cap.width + tx) * 4) as usize;
            if cap.pixels[idx] < 20 && cap.pixels[idx + 1] < 20 && cap.pixels[idx + 2] < 20 {
                return None;
            }
        }
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let row = i / cols;
        let col = i % cols;
        if row >= rows {
            out.push(None);
            continue;
        }
        let tx = 17 + col as i32 * 40;
        let ty = 17 + row as i32 * 40;
        let icon = extract_icon(cap, tx + 10, ty + 10, 20, 20)
            .map(|pixels| AppIcon::from_premultiplied(20, 20, pixels));
        out.push(icon);
    }
    Some(out)
}

/// Live hidden tray icons: tooltip names plus captured icons cropped directly
/// from each UIA element's real bounding rectangle.
#[allow(dead_code)]
unsafe fn harvest_overflow() -> Vec<(String, Option<Rc<AppIcon>>)> {
    let Some(ov) = show_overflow_offscreen() else {
        return Vec::new();
    };
    let Some(uia) = uia_new() else {
        if IsWindowVisible(ov) != 0 {
            ShowWindow(ov, SW_HIDE);
        }
        return Vec::new();
    };
    let mut found: Vec<(String, RECT, ComObj)> = Vec::new();
    for _ in 0..30 {
        Sleep(30);
        found = overflow_elements(ov, uia);
        if !found.is_empty() {
            break;
        }
    }
    let mut names: Vec<String> = Vec::with_capacity(found.len());
    let mut rects: Vec<RECT> = Vec::with_capacity(found.len());
    for (n, r, e) in found {
        names.push(n);
        rects.push(r);
        release(e);
    }
    release(uia);

    let mut icons: Vec<Option<Rc<AppIcon>>> = Vec::new();
    if !names.is_empty() {
        Sleep(180);
        for _ in 0..16 {
            let mut win_rect: RECT = std::mem::zeroed();
            if GetWindowRect(ov, &mut win_rect) != 0 {
                if let Some(cap) = capture_window(ov) {
                    if let Some(cropped) = crop_icons_by_rects(&cap, &win_rect, &rects) {
                        icons = cropped;
                        break;
                    }
                }
            }
            Sleep(45);
        }
    }
    if IsWindowVisible(ov) != 0 {
        ShowWindow(ov, SW_HIDE);
    }
    let mut out = Vec::with_capacity(names.len());
    for (i, name) in names.into_iter().enumerate() {
        let icon = icons.get(i).cloned().flatten();
        out.push((name, icon));
    }
    out
}

#[derive(Clone, Copy)]
enum ClickKind {
    Left,
    DoubleLeft,
    Right,
}

/// Forward a left-click, double-click, or right-click to the real shell tray
/// button so popups and native context menus open right at the user's cursor.
unsafe fn interact_tray_icon(
    name: &str,
    index: usize,
    screen_x: i32,
    screen_y: i32,
    kind: ClickKind,
) {
    let Some(ov) = show_overflow_offscreen() else {
        return;
    };
    let Some(uia) = uia_new() else {
        if IsWindowVisible(ov) != 0 {
            ShowWindow(ov, SW_HIDE);
        }
        return;
    };
    let mut elems: Vec<(String, RECT, ComObj)> = Vec::new();
    for _ in 0..25 {
        Sleep(25);
        elems = overflow_elements(ov, uia);
        if !elems.is_empty() {
            break;
        }
    }
    if !elems.is_empty() {
        let mut pick: Option<usize> = None;
        for (i, (n, _, _)) in elems.iter().enumerate() {
            if n == name {
                pick = Some(i);
                break;
            }
        }
        if pick.is_none() && index < elems.len() {
            pick = Some(index);
        }
        if let Some(i) = pick {
            let mut win_rc: RECT = std::mem::zeroed();
            let elem_rc = elems[i].1;
            let have_win = GetWindowRect(ov, &mut win_rc) != 0;
            let sent_real_click = if have_win {
                let w = win_rc.right - win_rc.left;
                let h = win_rc.bottom - win_rc.top;
                let raw_rx = (elem_rc.left + elem_rc.right) / 2 - win_rc.left;
                let raw_ry = (elem_rc.top + elem_rc.bottom) / 2 - win_rc.top;
                // UIA BoundingRectangle can still be stale right after moving
                // the overflow offscreen; fall back to Windows 11's exact
                // row-major 17 px margin / 40 px tile grid.
                let (rel_x, rel_y) = if elem_rc.right > elem_rc.left
                    && elem_rc.bottom > elem_rc.top
                    && raw_rx > 0
                    && raw_rx < w
                    && raw_ry > 0
                    && raw_ry < h
                {
                    (raw_rx, raw_ry)
                } else {
                    let cols = ((w - 34) / 40).clamp(1, 8);
                    let col = (i as i32) % cols;
                    let row = (i as i32) / cols;
                    (17 + col * 40 + 20, 17 + row * 40 + 20)
                };
                if rel_x > 0 && rel_x < w && rel_y > 0 && rel_y < h {
                    // Use alpha = 1 (effectively invisible) instead of 0 so
                    // DWM/XAML always routes real mouse hit-testing to the icon.
                    let orig_ex = GetWindowLongW(ov, GWL_EXSTYLE);
                    OV_ORIG_EX.store(orig_ex, std::sync::atomic::Ordering::Relaxed);
                    SetWindowLongW(ov, GWL_EXSTYLE, orig_ex | WS_EX_LAYERED as i32);
                    SetLayeredWindowAttributes(ov, 0, 1, LWA_ALPHA);
                    SetWindowPos(
                        ov,
                        HWND_TOPMOST,
                        screen_x - rel_x,
                        screen_y - rel_y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_SHOWWINDOW,
                    );
                    SetForegroundWindow(ov);
                    SetCursorPos(screen_x, screen_y);
                    Sleep(60);
                    match kind {
                        ClickKind::Left => {
                            mouse_event(MOUSEEVENTF_LEFTDOWN, 0, 0, 0, 0);
                            Sleep(15);
                            mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0, 0);
                        }
                        ClickKind::DoubleLeft => {
                            mouse_event(MOUSEEVENTF_LEFTDOWN, 0, 0, 0, 0);
                            mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0, 0);
                            Sleep(35);
                            mouse_event(MOUSEEVENTF_LEFTDOWN, 0, 0, 0, 0);
                            mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0, 0);
                        }
                        ClickKind::Right => {
                            mouse_event(MOUSEEVENTF_RIGHTDOWN, 0, 0, 0, 0);
                            Sleep(15);
                            mouse_event(MOUSEEVENTF_RIGHTUP, 0, 0, 0, 0);
                        }
                    }
                    // Make click-through immediately WITHOUT hiding `ov`,
                    // because hiding `ov` destroys the app's native context menu.
                    Sleep(120);
                    SetWindowLongW(
                        ov,
                        GWL_EXSTYLE,
                        orig_ex | WS_EX_LAYERED as i32 | WS_EX_TRANSPARENT as i32,
                    );
                    let ov_addr = ov as usize;
                    let gen = OV_ACTIVE_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                    std::thread::spawn(move || {
                        let hw = ov_addr as HWND;
                        // Give the menu time to open and stay alive while the
                        // user interacts with it; restore once focus moves away
                        // after the initial click settles or after 15 seconds.
                        for step in 0..100 {
                            Sleep(150);
                            if OV_ACTIVE_GEN.load(std::sync::atomic::Ordering::Relaxed) != gen {
                                return;
                            }
                            if step >= 20 {
                                let fg = GetForegroundWindow();
                                if fg != hw {
                                    // Only restore when no popup menu (#32768) is visible.
                                    let menu = FindWindowW(wide("#32768").as_ptr(), null_mut());
                                    if menu.is_null() || IsWindowVisible(menu) == 0 {
                                        break;
                                    }
                                }
                            }
                        }
                        if OV_ACTIVE_GEN.load(std::sync::atomic::Ordering::Relaxed) == gen {
                            restore_overflow_window(hw);
                        }
                    });
                    for (_, _, e) in elems {
                        release(e);
                    }
                    release(uia);
                    return;
                } else {
                    false
                }
            } else {
                false
            };
            if !sent_real_click {
                invoke_element(elems[i].2);
            }
        }
    }
    for (_, _, e) in elems {
        release(e);
    }
    release(uia);
    Sleep(20);
    if IsWindowVisible(ov) != 0 {
        ShowWindow(ov, SW_HIDE);
    }
}

// ---------------------------------------------------------------------------
// Inline (promoted) tray icons shown on the bar.
// ---------------------------------------------------------------------------

unsafe fn elem_rect(elem: ComObj) -> RECT {
    let f: extern "system" fn(ComObj, *mut RECT) -> HRESULT = vtable_entry(elem, 43);
    let mut r: RECT = std::mem::zeroed();
    if f(elem, &mut r) < 0 {
        std::mem::zeroed()
    } else {
        r
    }
}

/// The shell's own promoted tray buttons in `Shell_TrayWnd`, in tray order:
/// tooltip name, screen bounds and the element used to invoke them.
unsafe fn inline_elements(uia: ComObj) -> Vec<(String, RECT, ComObj)> {
    let shell = FindWindowW(wide("Shell_TrayWnd").as_ptr(), null_mut());
    if shell.is_null() {
        return Vec::new();
    }
    let Some(root) = element_from_handle(uia, shell) else {
        return Vec::new();
    };
    let elems = descendants(uia, root);
    release(root);
    let mut items = Vec::new();
    for e in elems {
        if elem_automation_id(e) == "NotifyItemIcon"
            && elem_class_name(e) == "SystemTray.NormalButton"
        {
            let name = elem_name(e).trim().to_string();
            if name.is_empty() {
                release(e);
            } else {
                let rect = elem_rect(e);
                items.push((name, rect, e));
            }
        } else {
            release(e);
        }
    }
    items
}

/// Live promoted icons with art cropped from the shell's rendered tray. The
/// shell stays paintable through PrintWindow while it is hidden at alpha 0.
unsafe fn harvest_inline() -> Vec<(String, Option<Rc<AppIcon>>)> {
    let Some(uia) = uia_new() else {
        return Vec::new();
    };
    let found = inline_elements(uia);
    release(uia);
    if found.is_empty() {
        return Vec::new();
    }
    let shell = FindWindowW(wide("Shell_TrayWnd").as_ptr(), null_mut());
    let mut win_rect: RECT = std::mem::zeroed();
    let captured = if !shell.is_null() && GetWindowRect(shell, &mut win_rect) != 0 {
        capture_window(shell)
    } else {
        None
    };
    let mut out = Vec::with_capacity(found.len());
    for (name, rect, elem) in found {
        release(elem);
        let icon = captured.as_ref().and_then(|cap| {
            let w = 20;
            let h = 20;
            let rx = rect.left - win_rect.left + ((rect.right - rect.left) - w) / 2;
            let ry = rect.top - win_rect.top + ((rect.bottom - rect.top) - h) / 2;
            extract_icon(cap, rx, ry, w, h)
                .map(|pixels| AppIcon::from_premultiplied(w as usize, h as usize, pixels))
        });
        out.push((name, icon));
    }
    out
}

/// Re-read the promoted tray icons. Keeps the cached art while the names are
/// unchanged and returns true when the bar needs to be redrawn.
pub unsafe fn refresh_inline() -> bool {
    let items: Vec<TrayItem> = harvest_inline()
        .into_iter()
        .map(|(name, icon)| TrayItem { name, icon })
        .collect();
    with_state(|st| {
        let same_names = st.inline_tray.len() == items.len()
            && st
                .inline_tray
                .iter()
                .zip(items.iter())
                .all(|(a, b)| a.name == b.name);
        let have_icons = st.inline_tray.iter().all(|it| it.icon.is_some());
        if same_names && (items.is_empty() || have_icons) {
            false
        } else {
            st.inline_tray = items;
            true
        }
    })
}

/// Forward a click on an inline tray icon to the shell's own tray button with
/// the same tooltip (or the same slot when the tooltip has changed).
pub unsafe fn invoke_inline(name: &str, index: usize) {
    let Some(uia) = uia_new() else {
        OV_TOGGLE_BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
        return;
    };
    let elems: Vec<(String, ComObj)> = inline_elements(uia)
        .into_iter()
        .map(|(n, _, e)| (n, e))
        .collect();
    let pick = elems
        .iter()
        .position(|(n, _)| n == name)
        .or_else(|| if index < elems.len() { Some(index) } else { None });
    if let Some(i) = pick {
        invoke_element(elems[i].1);
    }
    for (_, e) in elems {
        release(e);
    }
    release(uia);
}
