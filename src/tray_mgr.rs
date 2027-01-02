//! Ferrum Window & Tray Manager flyout (anchored above the taskbar `^` chevron).
//!
//! Solid obsidian `#181E2C` panel with `8px` DWM-aligned corners, live
//! Watchdog / CPU / RAM telemetry header, Running Windows list (click to focus,
//! `×` to close), Quick Tools & Utilities, and shell control actions.

use std::cell::RefCell;
use std::ptr::null_mut;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::canvas::Canvas;
use crate::icons::AppIcon;
use crate::state::with_state;
use crate::util::{rgb, wide, CLOSE_RED};

const MGR_W: i32 = 376;
const PAD: i32 = 14;
const HDR_H: i32 = 54;
const ROW_H: i32 = 32;
const ROW_GAP: i32 = 4;
const MAX_WINS: usize = 6;
const WM_MOUSELEAVE: u32 = 0x02A3;

static VISIBLE: AtomicBool = AtomicBool::new(false);

struct WinRow {
    hwnd: HWND,
    title: String,
    icon: Option<Rc<AppIcon>>,
    active: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hit {
    None,
    ClosePanel,
    WinFocus(usize),
    WinClose(usize),
    Tool(usize),
    StartExplorer,
    RestartShell,
    ExitShell,
}

struct MgrState {
    hwnd: HWND,
    windows: Vec<WinRow>,
    cpu_pct: i32,
    ram_label: String,
    height: i32,
    hover: Hit,
}

thread_local! {
    static MGR: RefCell<MgrState> = RefCell::new(MgrState {
        hwnd: null_mut(),
        windows: Vec::new(),
        cpu_pct: 0,
        ram_label: String::new(),
        height: 460,
        hover: Hit::None,
    });
}

const TOOLS: [(&str, &str, &str); 5] = [
    ("\u{E78B}", "Ferrum Snip", "Win+Shift+S"),
    ("\u{E8B7}", "Ferrum Files", ""),
    ("\u{E9D9}", "Ferrum Tasks", ""),
    ("\u{E74D}", "Ferrum Cleaner", ""),
    ("\u{E713}", "Glass Studio Settings", ""),
];

fn pt_in(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

struct MgrLayout {
    close_btn: RECT,
    win_hdr_y: i32,
    win_rows: Vec<(RECT, RECT)>, // (row_rect, close_x_rect)
    tools_hdr_y: i32,
    tool_rows: Vec<RECT>,
    explorer_btn: RECT,
    restart_btn: RECT,
    exit_btn: RECT,
    total_h: i32,
}

fn compute_layout(win_count: usize) -> MgrLayout {
    let close_btn = RECT {
        left: MGR_W - 38,
        top: 14,
        right: MGR_W - 14,
        bottom: 38,
    };
    let win_hdr_y = HDR_H + 8;
    let mut y = win_hdr_y + 24;
    let mut win_rows = Vec::with_capacity(win_count);
    if win_count == 0 {
        y += 28;
    } else {
        for _ in 0..win_count {
            let rr = RECT {
                left: PAD,
                top: y,
                right: MGR_W - PAD,
                bottom: y + ROW_H,
            };
            let xr = RECT {
                left: rr.right - 26,
                top: rr.top + 4,
                right: rr.right - 4,
                bottom: rr.bottom - 4,
            };
            win_rows.push((rr, xr));
            y += ROW_H + ROW_GAP;
        }
    }

    let tools_hdr_y = y + 8;
    y = tools_hdr_y + 24;
    let mut tool_rows = Vec::with_capacity(TOOLS.len());
    for _ in 0..TOOLS.len() {
        tool_rows.push(RECT {
            left: PAD,
            top: y,
            right: MGR_W - PAD,
            bottom: y + ROW_H,
        });
        y += ROW_H + ROW_GAP;
    }

    y += 10;
    let explorer_btn = RECT {
        left: PAD,
        top: y,
        right: MGR_W - PAD,
        bottom: y + 34,
    };
    y += 42;
    let half_w = (MGR_W - PAD * 2 - 8) / 2;
    let restart_btn = RECT {
        left: PAD,
        top: y,
        right: PAD + half_w,
        bottom: y + 32,
    };
    let exit_btn = RECT {
        left: PAD + half_w + 8,
        top: y,
        right: MGR_W - PAD,
        bottom: y + 32,
    };
    let total_h = y + 32 + PAD;

    MgrLayout {
        close_btn,
        win_hdr_y,
        win_rows,
        tools_hdr_y,
        tool_rows,
        explorer_btn,
        restart_btn,
        exit_btn,
        total_h,
    }
}

unsafe fn make_font(px: i32, weight: i32, face: &str) -> HFONT {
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
        wide(face).as_ptr(),
    )
}

unsafe fn draw_txt(dc: HDC, txt: &str, r: &RECT, font: HFONT, col: u32, flags: u32) {
    let mut rc = *r;
    let w = wide(txt);
    let of = SelectObject(dc, font as HGDIOBJ);
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, col);
    DrawTextW(dc, w.as_ptr(), w.len() as i32 - 1, &mut rc, flags | DT_NOPREFIX);
    SelectObject(dc, of);
}

unsafe fn ensure_window() -> HWND {
    let existing = MGR.with(|m| m.borrow().hwnd);
    if !existing.is_null() {
        return existing;
    }
    let hinst = GetModuleHandleW(null_mut());
    let cls = wide("FerrumTrayManager");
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
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        cls.as_ptr(),
        wide("Ferrum Window & Tray Manager").as_ptr(),
        WS_POPUP,
        0,
        0,
        MGR_W,
        460,
        null_mut(),
        null_mut(),
        hinst,
        null_mut(),
    );
    if !hwnd.is_null() {
        let corner: i32 = 2; // DWMWCP_ROUND (8px)
        let _ = DwmSetWindowAttribute(
            hwnd,
            33,
            &corner as *const i32 as *const core::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        );
        let bcol: u32 = 0xFFFF_FFFE; // DWMWA_COLOR_NONE
        let _ = DwmSetWindowAttribute(
            hwnd,
            34,
            &bcol as *const u32 as *const core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );
        MGR.with(|m| m.borrow_mut().hwnd = hwnd);
    }
    hwnd
}

pub unsafe fn is_visible() -> bool {
    VISIBLE.load(Ordering::SeqCst)
}

pub unsafe fn hide() {
    if !VISIBLE.swap(false, Ordering::SeqCst) {
        return;
    }
    let hwnd = MGR.with(|m| m.borrow().hwnd);
    if !hwnd.is_null() {
        ShowWindow(hwnd, SW_HIDE);
    }
}

pub unsafe fn show_at(chevron_cx: i32, anchor_top: i32, work: RECT) {
    let fg = GetForegroundWindow();
    let (wins, cpu_pct, ram_label) = with_state(|st| {
        let mut list = Vec::new();
        for t in &st.tasks {
            if t.hwnd.is_null() || IsWindow(t.hwnd) == 0 {
                continue;
            }
            let title = if t.title.trim().is_empty() {
                std::path::Path::new(&t.path)
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "App".to_string())
            } else {
                t.title.clone()
            };
            list.push(WinRow {
                hwnd: t.hwnd,
                title,
                icon: t.icon.clone(),
                active: t.hwnd == fg,
            });
            if list.len() >= MAX_WINS {
                break;
            }
        }
        let cpu = st.widgets.cpu as i32;
        let used_gb = st.widgets.mem_used as f64 / (1024.0 * 1024.0 * 1024.0);
        let ram = if used_gb > 0.1 {
            format!("{:.1} GB", used_gb)
        } else {
            "Active".to_string()
        };
        (list, cpu, ram)
    });

    let lay = compute_layout(wins.len());
    let hwnd = ensure_window();
    if hwnd.is_null() {
        return;
    }
    MGR.with(|m| {
        let mut m = m.borrow_mut();
        m.windows = wins;
        m.cpu_pct = cpu_pct;
        m.ram_label = ram_label;
        m.height = lay.total_h;
        m.hover = Hit::None;
    });

    let x = (chevron_cx - MGR_W / 2).clamp(work.left + 8, (work.right - MGR_W - 8).max(work.left + 8));
    let y = (anchor_top - lay.total_h - 10).max(work.top + 8);
    VISIBLE.store(true, Ordering::SeqCst);
    SetWindowPos(hwnd, HWND_TOPMOST, x, y, MGR_W, lay.total_h, SWP_SHOWWINDOW);
    SetForegroundWindow(hwnd);
    InvalidateRect(hwnd, null_mut(), FALSE);
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() {
        return;
    }
    let h = MGR.with(|m| m.borrow().height);
    let Some(mut canvas) = Canvas::new(MGR_W, h) else {
        EndPaint(hwnd, &ps);
        return;
    };
    let dc = canvas.dc;
    let full = RECT { left: 0, top: 0, right: MGR_W, bottom: h };

    // Solid obsidian #181E2C surface
    let bg = rgb(24, 30, 44);
    let row_bg = rgb(31, 39, 56);
    let row_hov = rgb(40, 50, 72);
    let badge_bg = rgb(20, 26, 40);
    let text_pri = rgb(248, 250, 252);
    let text_sec = rgb(164, 178, 202);
    let text_dim = rgb(120, 134, 158);
    let accent = rgb(96, 165, 250);
    let emerald = rgb(52, 211, 153);
    let border_col = rgb(148, 172, 208);

    canvas.blend_round_rect(&full, 8, bg, 1.0);

    let f_title = make_font(12, 700, "Segoe UI Variable Display");
    let f_ui = make_font(12, 400, "Segoe UI Variable Text");
    let f_semi = make_font(12, 600, "Segoe UI Variable Text");
    let f_sm = make_font(11, 400, "Segoe UI Variable Small");
    let f_ic = make_font(13, 400, "Segoe Fluent Icons");
    let f_x = make_font(10, 400, "Segoe Fluent Icons");

    MGR.with(|m| {
        let m = m.borrow();
        let lay = compute_layout(m.windows.len());

        // Header
        let ic_bg = RECT { left: PAD, top: 13, right: PAD + 28, bottom: 41 };
        canvas.blend_round_rect(&ic_bg, 7, accent, 0.18);
        draw_txt(dc, "\u{E7F4}", &ic_bg, f_ic, accent, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

        draw_txt(
            dc,
            "FERRUM  ·  WINDOW & TRAY MANAGER",
            &RECT { left: PAD + 36, top: 11, right: MGR_W - 44, bottom: 28 },
            f_title,
            text_pri,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT,
        );
        let sub = format!("Watchdog: Active  |  CPU: {}%  |  RAM: {}", m.cpu_pct, m.ram_label);
        draw_txt(
            dc,
            &sub,
            &RECT { left: PAD + 36, top: 28, right: MGR_W - 44, bottom: 44 },
            f_sm,
            emerald,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT,
        );

        // Close button
        let close_panel_hov = m.hover == Hit::ClosePanel;
        if close_panel_hov {
            canvas.blend_round_rect(&lay.close_btn, 5, CLOSE_RED, 1.0);
        }
        draw_txt(
            dc,
            "\u{E711}",
            &lay.close_btn,
            f_x,
            if close_panel_hov { rgb(255, 255, 255) } else { text_sec },
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
        canvas.blend_hline(PAD, MGR_W - PAD, HDR_H, border_col, 0.16);

        // Running Windows section
        draw_txt(
            dc,
            "Running Windows",
            &RECT { left: PAD, top: lay.win_hdr_y, right: 240, bottom: lay.win_hdr_y + 20 },
            f_sm,
            text_sec,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT,
        );
        let wcnt = format!("{} window{}", m.windows.len(), if m.windows.len() == 1 { "" } else { "s" });
        draw_txt(
            dc,
            &wcnt,
            &RECT { left: 240, top: lay.win_hdr_y, right: MGR_W - PAD, bottom: lay.win_hdr_y + 20 },
            f_sm,
            text_dim,
            DT_SINGLELINE | DT_VCENTER | DT_RIGHT,
        );

        if m.windows.is_empty() {
            draw_txt(
                dc,
                "No open application windows",
                &RECT { left: PAD, top: lay.win_hdr_y + 24, right: MGR_W - PAD, bottom: lay.win_hdr_y + 48 },
                f_sm,
                text_dim,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
        } else {
            for (i, (rr, xr)) in lay.win_rows.iter().enumerate() {
                let wrow = &m.windows[i];
                let hov = m.hover == Hit::WinFocus(i) || m.hover == Hit::WinClose(i);
                canvas.blend_round_rect(rr, 6, if hov { row_hov } else { row_bg }, 1.0);
                canvas.stroke_round_rect_aa(rr, 6, border_col, if hov { 0.30 } else { 0.16 });

                let ic_sz = 16;
                let ic_x = rr.left + 8;
                let ic_y = rr.top + (ROW_H - ic_sz) / 2;
                if let Some(icon) = &wrow.icon {
                    let pixels = icon.bitmap(ic_sz);
                    canvas.blend_icon(&pixels, ic_sz, ic_x, ic_y);
                } else {
                    draw_txt(
                        dc,
                        "\u{E737}",
                        &RECT { left: ic_x, top: rr.top, right: ic_x + ic_sz, bottom: rr.bottom },
                        f_ic,
                        text_sec,
                        DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                    );
                }

                let title_right = if wrow.active { xr.left - 78 } else { xr.left - 6 };
                draw_txt(
                    dc,
                    &wrow.title,
                    &RECT { left: ic_x + ic_sz + 8, top: rr.top, right: title_right, bottom: rr.bottom },
                    if wrow.active { f_semi } else { f_ui },
                    text_pri,
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
                );

                if wrow.active {
                    let pill = RECT {
                        left: xr.left - 74,
                        top: rr.top + 6,
                        right: xr.left - 6,
                        bottom: rr.bottom - 6,
                    };
                    canvas.blend_round_rect(&pill, 5, badge_bg, 1.0);
                    canvas.stroke_round_rect_aa(&pill, 5, border_col, 0.24);
                    draw_txt(dc, "Active", &pill, f_sm, accent, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                }

                if m.hover == Hit::WinClose(i) {
                    canvas.blend_round_rect(xr, 5, CLOSE_RED, 1.0);
                }
                draw_txt(
                    dc,
                    "\u{E711}",
                    xr,
                    f_x,
                    if m.hover == Hit::WinClose(i) { rgb(255, 255, 255) } else { text_dim },
                    DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                );
            }
        }

        // Quick Tools & Utilities
        draw_txt(
            dc,
            "Quick Tools & Utilities",
            &RECT { left: PAD, top: lay.tools_hdr_y, right: MGR_W - PAD, bottom: lay.tools_hdr_y + 20 },
            f_sm,
            text_sec,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT,
        );
        for (i, rr) in lay.tool_rows.iter().enumerate() {
            let (glyph, label, shortcut) = TOOLS[i];
            let hov = m.hover == Hit::Tool(i);
            canvas.blend_round_rect(rr, 6, if hov { row_hov } else { row_bg }, 1.0);
            canvas.stroke_round_rect_aa(rr, 6, border_col, if hov { 0.30 } else { 0.16 });
            draw_txt(
                dc,
                glyph,
                &RECT { left: rr.left + 8, top: rr.top, right: rr.left + 28, bottom: rr.bottom },
                f_ic,
                accent,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
            draw_txt(
                dc,
                label,
                &RECT { left: rr.left + 34, top: rr.top, right: rr.right - 96, bottom: rr.bottom },
                f_ui,
                text_pri,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT,
            );
            if !shortcut.is_empty() {
                let kr = RECT {
                    left: rr.right - 88,
                    top: rr.top + 6,
                    right: rr.right - 8,
                    bottom: rr.bottom - 6,
                };
                canvas.blend_round_rect(&kr, 5, badge_bg, 1.0);
                canvas.stroke_round_rect_aa(&kr, 5, border_col, 0.22);
                draw_txt(dc, shortcut, &kr, f_sm, text_dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            }
        }

        // Start Windows Explorer (native tray) blue-rimmed action button
        let exp_hov = m.hover == Hit::StartExplorer;
        canvas.blend_round_rect(
            &lay.explorer_btn,
            7,
            if exp_hov { rgb(34, 62, 102) } else { rgb(26, 48, 82) },
            1.0,
        );
        canvas.stroke_round_rect_aa(&lay.explorer_btn, 7, accent, if exp_hov { 0.90 } else { 0.65 });
        draw_txt(
            dc,
            "Start Windows Explorer (native tray)",
            &lay.explorer_btn,
            f_semi,
            text_pri,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );

        // Restart Shell & Exit Shell
        let rs_hov = m.hover == Hit::RestartShell;
        canvas.blend_round_rect(&lay.restart_btn, 7, if rs_hov { row_hov } else { row_bg }, 1.0);
        canvas.stroke_round_rect_aa(&lay.restart_btn, 7, border_col, 0.24);
        draw_txt(dc, "Restart Shell", &lay.restart_btn, f_ui, text_sec, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

        let ex_hov = m.hover == Hit::ExitShell;
        canvas.blend_round_rect(
            &lay.exit_btn,
            7,
            if ex_hov { rgb(120, 36, 44) } else { row_bg },
            1.0,
        );
        canvas.stroke_round_rect_aa(&lay.exit_btn, 7, if ex_hov { CLOSE_RED } else { border_col }, if ex_hov { 0.80 } else { 0.30 });
        draw_txt(dc, "Exit Shell", &lay.exit_btn, f_ui, if ex_hov { text_pri } else { text_sec }, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
    });

    // Crisp single 1px outer rim aligned to DWM 8px corners
    canvas.stroke_round_rect_aa(&full, 8, border_col, 0.34);

    BitBlt(hdc, 0, 0, MGR_W, h, dc, 0, 0, SRCCOPY);
    for f in [f_title, f_ui, f_semi, f_sm, f_ic, f_x] {
        DeleteObject(f as HGDIOBJ);
    }
    EndPaint(hwnd, &ps);
}

fn hit_test(m: &MgrState, x: i32, y: i32) -> Hit {
    let lay = compute_layout(m.windows.len());
    if pt_in(&lay.close_btn, x, y) {
        return Hit::ClosePanel;
    }
    for (i, (rr, xr)) in lay.win_rows.iter().enumerate() {
        if pt_in(xr, x, y) {
            return Hit::WinClose(i);
        }
        if pt_in(rr, x, y) {
            return Hit::WinFocus(i);
        }
    }
    for (i, rr) in lay.tool_rows.iter().enumerate() {
        if pt_in(rr, x, y) {
            return Hit::Tool(i);
        }
    }
    if pt_in(&lay.explorer_btn, x, y) {
        return Hit::StartExplorer;
    }
    if pt_in(&lay.restart_btn, x, y) {
        return Hit::RestartShell;
    }
    if pt_in(&lay.exit_btn, x, y) {
        return Hit::ExitShell;
    }
    Hit::None
}

unsafe fn launch_sibling(name: &str) {
    if let Some(p) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(name)))
        .filter(|p| p.exists())
    {
        let _ = std::process::Command::new(p).spawn();
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        wnd_proc_inner(hwnd, msg, wparam, lparam)
    })) {
        Ok(result) => result,
        Err(_) => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn wnd_proc_inner(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ACTIVATE => {
            if (wparam & 0xFFFF) == WA_INACTIVE as usize {
                hide();
            }
            0
        }
        WM_KEYDOWN => {
            if wparam as u16 == VK_ESCAPE {
                hide();
            }
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let changed = MGR.with(|m| {
                let mut m = m.borrow_mut();
                let nh = hit_test(&m, x, y);
                if m.hover != nh {
                    m.hover = nh;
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
            MGR.with(|m| m.borrow_mut().hover = Hit::None);
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let hit = MGR.with(|m| hit_test(&m.borrow(), x, y));
            match hit {
                Hit::ClosePanel => hide(),
                Hit::WinFocus(i) => {
                    let target = MGR.with(|m| m.borrow().windows.get(i).map(|w| w.hwnd));
                    hide();
                    if let Some(t) = target {
                        if IsWindow(t) != 0 {
                            if IsIconic(t) != 0 {
                                ShowWindow(t, SW_RESTORE);
                            }
                            SetForegroundWindow(t);
                        }
                    }
                }
                Hit::WinClose(i) => {
                    let target = MGR.with(|m| {
                        let mut m = m.borrow_mut();
                        if i < m.windows.len() {
                            Some(m.windows.remove(i).hwnd)
                        } else {
                            None
                        }
                    });
                    if let Some(t) = target {
                        PostMessageW(t, WM_CLOSE, 0, 0);
                    }
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                Hit::Tool(idx) => {
                    hide();
                    match idx {
                        0 => {
                            let ctrl = FindWindowW(wide("TaskbarRustController").as_ptr(), null_mut());
                            if !ctrl.is_null() {
                                PostMessageW(ctrl, crate::winkey::WM_WINKEY_SNIP, 0, 0);
                            }
                        }
                        1 => crate::launch_winrust_explorer(),
                        2 => launch_sibling("winrust-taskmgr.exe"),
                        3 => launch_sibling("winrust-cleaner.exe"),
                        4 => crate::util::open_uri("ms-settings:personalization"),
                        _ => {}
                    }
                }
                Hit::StartExplorer => {
                    hide();
                    let _ = std::process::Command::new("explorer.exe").spawn();
                }
                Hit::RestartShell => {
                    crate::diag::log_line("tray_mgr", "Restart Shell clicked");
                    hide();
                    if let Ok(exe) = std::env::current_exe() {
                        let _ = std::process::Command::new(exe).spawn();
                    }
                    PostQuitMessage(0);
                }
                Hit::ExitShell => {
                    crate::diag::log_line("tray_mgr", "Exit Shell clicked");
                    hide();
                    PostQuitMessage(0);
                }
                Hit::None => {}
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
