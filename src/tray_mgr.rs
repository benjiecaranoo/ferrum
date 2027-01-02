//! Ferrum Tray flyout (anchored above the taskbar `^` chevron).
//!
//! Obsidian rounded panel with a "FERRUM TRAY" header, a 5x2 tile grid of
//! running tray apps and open windows, a row of Quick Tools tiles, and three
//! icon-only shell actions (Explorer, Restart, Exit).

use std::cell::RefCell;
use std::ptr::null_mut;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::canvas::Canvas;
use crate::icons::AppIcon;
use crate::state::with_state;
use crate::util::{rgb, wide, CLOSE_RED};

const MGR_W: i32 = 386;
const MGR_H: i32 = 417;
const PAD: i32 = 27;
const TILE: i32 = 56;
const TILE_GAP: i32 = 13;
const COLS: usize = 5;
const GRID_SLOTS: usize = 10;
const HDR_TILE: i32 = 51;
const DIV1_Y: i32 = 95;
const GRID_Y: i32 = 111;
const DIV2_Y: i32 = 251;
const TOOLS_Y: i32 = 265;
const DIV3_Y: i32 = 335;
const ACTIONS_Y: i32 = 350;
const BTN_H: i32 = 42;
const BTN_GAP: i32 = 13;
const WM_MOUSELEAVE: u32 = 0x02A3;

static VISIBLE: AtomicBool = AtomicBool::new(false);
static SUPPRESS_DEACTIVATE: AtomicBool = AtomicBool::new(false);
static WATCH_POPUP: AtomicIsize = AtomicIsize::new(0);
const TIMER_RIGHT_POPUP: usize = 0x4652;

#[derive(Clone)]
enum TileAction {
    TrayApp(String),
    Window(HWND),
}

struct TileData {
    icon: Option<Rc<AppIcon>>,
    label: String,
    action: TileAction,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hit {
    None,
    ClosePanel,
    Tile(usize),
    Tool(usize),
    StartExplorer,
    RestartShell,
    ExitShell,
}

struct MgrState {
    hwnd: HWND,
    tiles: Vec<TileData>,
    hover: Hit,
}

thread_local! {
    static MGR: RefCell<MgrState> = RefCell::new(MgrState {
        hwnd: null_mut(),
        tiles: Vec::new(),
        hover: Hit::None,
    });
}

// Quick tool glyphs (Segoe Fluent Icons): Snip, Files, Tasks, Cleaner, Settings.
const TOOLS: [&str; 5] = [
    "\u{E8C6}",
    "\u{E8B7}",
    "\u{E9D9}",
    "\u{E74D}",
    "\u{E713}",
];

fn pt_in(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

struct MgrLayout {
    close_btn: RECT,
    tiles: Vec<RECT>,
    tool_rows: Vec<RECT>,
    explorer_btn: RECT,
    restart_btn: RECT,
    exit_btn: RECT,
}

fn compute_layout() -> MgrLayout {
    let close_btn = RECT {
        left: MGR_W - PAD - 42,
        top: 31,
        right: MGR_W - PAD,
        bottom: 73,
    };
    let mut tiles = Vec::with_capacity(GRID_SLOTS);
    for row in 0..(GRID_SLOTS / COLS) {
        for col in 0..COLS {
            let x = PAD + col as i32 * (TILE + TILE_GAP);
            let y = GRID_Y + row as i32 * (TILE + TILE_GAP);
            tiles.push(RECT {
                left: x,
                top: y,
                right: x + TILE,
                bottom: y + TILE,
            });
        }
    }
    let mut tool_rows = Vec::with_capacity(TOOLS.len());
    for col in 0..TOOLS.len() {
        let x = PAD + col as i32 * (TILE + TILE_GAP);
        tool_rows.push(RECT {
            left: x,
            top: TOOLS_Y,
            right: x + TILE,
            bottom: TOOLS_Y + TILE,
        });
    }
    let btn_w = (MGR_W - PAD * 2 - BTN_GAP * 2) / 3;
    let explorer_btn = RECT {
        left: PAD,
        top: ACTIONS_Y,
        right: PAD + btn_w,
        bottom: ACTIONS_Y + BTN_H,
    };
    let restart_btn = RECT {
        left: PAD + btn_w + BTN_GAP,
        top: ACTIONS_Y,
        right: PAD + btn_w * 2 + BTN_GAP,
        bottom: ACTIONS_Y + BTN_H,
    };
    let exit_btn = RECT {
        left: PAD + (btn_w + BTN_GAP) * 2,
        top: ACTIONS_Y,
        right: MGR_W - PAD,
        bottom: ACTIONS_Y + BTN_H,
    };

    MgrLayout {
        close_btn,
        tiles,
        tool_rows,
        explorer_btn,
        restart_btn,
        exit_btn,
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
        wide("Ferrum Tray").as_ptr(),
        WS_POPUP,
        0,
        0,
        MGR_W,
        MGR_H,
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
    SUPPRESS_DEACTIVATE.store(false, Ordering::SeqCst);
    WATCH_POPUP.store(0, Ordering::SeqCst);
    if !VISIBLE.swap(false, Ordering::SeqCst) {
        return;
    }
    let hwnd = MGR.with(|m| m.borrow().hwnd);
    if !hwnd.is_null() {
        KillTimer(hwnd, TIMER_RIGHT_POPUP);
        ShowWindow(hwnd, SW_HIDE);
    }
}

fn exe_basename_lower(path: &str) -> String {
    path.rsplit(['\\', '/'])
        .next()
        .unwrap_or(path)
        .trim()
        .to_ascii_lowercase()
}

pub unsafe fn show_at(chevron_cx: i32, anchor_top: i32, work: RECT) {
    let tiles = with_state(|st| {
        let mut items: Vec<TileData> = Vec::with_capacity(GRID_SLOTS);
        let tray_bases: Vec<String> = st
            .tray_apps
            .iter()
            .map(|a| exe_basename_lower(&a.exe))
            .collect();
        for app in &st.tray_apps {
            if items.len() >= GRID_SLOTS {
                break;
            }
            items.push(TileData {
                icon: app.icon.clone(),
                label: app.name.clone(),
                action: TileAction::TrayApp(app.exe.clone()),
            });
        }
        for t in &st.tasks {
            if items.len() >= GRID_SLOTS {
                break;
            }
            if t.hwnd.is_null() || IsWindow(t.hwnd) == 0 {
                continue;
            }
            let base = exe_basename_lower(&t.path);
            if !base.is_empty() && tray_bases.iter().any(|b| *b == base) {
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
            items.push(TileData {
                icon: t.icon.clone(),
                label: title,
                action: TileAction::Window(t.hwnd),
            });
        }
        items
    });

    let hwnd = ensure_window();
    if hwnd.is_null() {
        return;
    }
    MGR.with(|m| {
        let mut m = m.borrow_mut();
        m.tiles = tiles;
        m.hover = Hit::None;
    });

    let x = (chevron_cx - MGR_W / 2).clamp(work.left + 8, (work.right - MGR_W - 8).max(work.left + 8));
    let y = (anchor_top - MGR_H - 10).max(work.top + 8);
    KillTimer(hwnd, TIMER_RIGHT_POPUP);
    WATCH_POPUP.store(0, Ordering::SeqCst);
    SUPPRESS_DEACTIVATE.store(false, Ordering::SeqCst);
    VISIBLE.store(true, Ordering::SeqCst);
    SetWindowPos(hwnd, HWND_TOPMOST, x, y, MGR_W, MGR_H, SWP_SHOWWINDOW);
    SetForegroundWindow(hwnd);
    InvalidateRect(hwnd, null_mut(), FALSE);
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() {
        return;
    }
    let Some(mut canvas) = Canvas::new(MGR_W, MGR_H) else {
        EndPaint(hwnd, &ps);
        return;
    };
    let dc = canvas.dc;
    let full = RECT {
        left: 0,
        top: 0,
        right: MGR_W,
        bottom: MGR_H,
    };

    // Deep navy-obsidian palette matching the updated Ferrum Tray design.
    let bg = rgb(24, 38, 55);
    let tile_bg = rgb(35, 50, 70);
    let tile_bg_empty = rgb(29, 42, 59);
    let tile_hov = rgb(47, 65, 90);
    let text_pri = rgb(248, 250, 252);
    let text_sec = rgb(184, 198, 216);
    let accent = rgb(56, 189, 248);
    let accent_soft = rgb(125, 211, 252);
    let emerald = rgb(72, 205, 155);
    let border_col = rgb(150, 174, 196);
    let danger = rgb(248, 113, 113);

    canvas.blend_round_rect(&full, 8, bg, 1.0);

    let f_title = make_font(20, 700, "Segoe UI Variable Display");
    let f_status = make_font(15, 500, "Segoe UI Variable Text");
    let f_ic = make_font(28, 400, "Segoe Fluent Icons");
    let f_tool = make_font(27, 400, "Segoe Fluent Icons");
    let f_btn = make_font(20, 400, "Segoe Fluent Icons");
    let f_x = make_font(13, 400, "Segoe Fluent Icons");

    MGR.with(|m| {
        let m = m.borrow();
        let lay = compute_layout();

        // ---- Header: monitor tile, title, green Active status, close button
        let ic_bg = RECT {
            left: PAD,
            top: 27,
            right: PAD + HDR_TILE,
            bottom: 27 + HDR_TILE,
        };
        canvas.blend_round_rect(&ic_bg, 14, accent, 0.16);
        canvas.stroke_round_rect_aa(&ic_bg, 14, accent, 0.55);
        draw_txt(
            dc,
            "\u{E7F4}",
            &ic_bg,
            f_ic,
            accent_soft,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );

        draw_txt(
            dc,
            "FERRUM TRAY",
            &RECT {
                left: PAD + HDR_TILE + 19,
                top: 25,
                right: MGR_W - PAD - 56,
                bottom: 55,
            },
            f_title,
            text_pri,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT,
        );

        let dot = RECT {
            left: PAD + HDR_TILE + 18,
            top: 60,
            right: PAD + HDR_TILE + 30,
            bottom: 72,
        };
        canvas.blend_round_rect(&dot, 6, emerald, 1.0);
        draw_txt(
            dc,
            "Active",
            &RECT {
                left: PAD + HDR_TILE + 38,
                top: 54,
                right: PAD + HDR_TILE + 150,
                bottom: 80,
            },
            f_status,
            emerald,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT,
        );

        let close_hov = m.hover == Hit::ClosePanel;
        if close_hov {
            canvas.blend_round_rect(&lay.close_btn, 21, CLOSE_RED, 1.0);
        } else {
            canvas.blend_round_rect(&lay.close_btn, 21, tile_bg, 0.85);
            canvas.stroke_round_rect_aa(&lay.close_btn, 21, border_col, 0.34);
        }
        draw_txt(
            dc,
            "\u{E711}",
            &lay.close_btn,
            f_x,
            if close_hov {
                rgb(255, 255, 255)
            } else {
                text_sec
            },
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );

        canvas.blend_hline(PAD, MGR_W - PAD, DIV1_Y, border_col, 0.16);

        // ---- Tray apps + running windows (2 rows x 5 slots)
        for (slot, rr) in lay.tiles.iter().enumerate() {
            let Some(item) = m.tiles.get(slot) else {
                canvas.blend_round_rect(rr, 12, tile_bg_empty, 0.6);
                canvas.stroke_round_rect_aa(rr, 12, border_col, 0.12);
                continue;
            };
            let hov = m.hover == Hit::Tile(slot);
            canvas.blend_round_rect(rr, 12, if hov { tile_hov } else { tile_bg }, 1.0);
            if hov {
                canvas.stroke_round_rect_aa(rr, 12, accent, 0.66);
            } else {
                canvas.stroke_round_rect_aa(rr, 12, border_col, 0.32);
            }
            if let Some(icon) = &item.icon {
                let s = 34;
                let pixels = icon.bitmap(s);
                canvas.blend_icon(
                    &pixels,
                    s,
                    rr.left + (TILE - s) / 2,
                    rr.top + (TILE - s) / 2,
                );
            } else {
                let label: String = item
                    .label
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_else(|| "?".to_string());
                draw_txt(
                    dc,
                    &label,
                    rr,
                    f_title,
                    text_sec,
                    DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                );
            }
        }

        canvas.blend_hline(PAD, MGR_W - PAD, DIV2_Y, border_col, 0.16);

        // ---- Quick Tools tile row
        for (i, rr) in lay.tool_rows.iter().enumerate() {
            let hov = m.hover == Hit::Tool(i);
            canvas.blend_round_rect(rr, 12, if hov { tile_hov } else { tile_bg }, 1.0);
            if hov {
                canvas.stroke_round_rect_aa(rr, 12, accent, 0.66);
            } else {
                canvas.stroke_round_rect_aa(rr, 12, border_col, 0.32);
            }
            draw_txt(
                dc,
                TOOLS[i],
                rr,
                f_tool,
                if hov { rgb(186, 230, 253) } else { accent_soft },
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
        }

        canvas.blend_hline(PAD, MGR_W - PAD, DIV3_Y, border_col, 0.16);

        // ---- Bottom actions: Explorer pill, Restart, Exit
        let exp_hov = m.hover == Hit::StartExplorer;
        canvas.blend_round_rect(
            &lay.explorer_btn,
            11,
            if exp_hov {
                rgb(40, 84, 130)
            } else {
                rgb(31, 62, 100)
            },
            1.0,
        );
        canvas.blend_round_rect(&lay.explorer_btn, 11, rgb(86, 58, 142), 0.20);
        canvas.stroke_round_rect_aa(
            &lay.explorer_btn,
            11,
            accent,
            if exp_hov { 0.95 } else { 0.78 },
        );
        draw_txt(
            dc,
            "\u{E8B7}",
            &lay.explorer_btn,
            f_btn,
            if exp_hov {
                rgb(224, 242, 254)
            } else {
                rgb(186, 230, 253)
            },
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );

        let rs_hov = m.hover == Hit::RestartShell;
        canvas.blend_round_rect(&lay.restart_btn, 11, if rs_hov { tile_hov } else { tile_bg }, 1.0);
        canvas.stroke_round_rect_aa(
            &lay.restart_btn,
            11,
            if rs_hov { accent } else { border_col },
            if rs_hov { 0.66 } else { 0.32 },
        );
        draw_txt(
            dc,
            "\u{E72C}",
            &lay.restart_btn,
            f_btn,
            if rs_hov { accent_soft } else { accent },
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );

        let ex_hov = m.hover == Hit::ExitShell;
        canvas.blend_round_rect(
            &lay.exit_btn,
            11,
            if ex_hov {
                rgb(96, 36, 44)
            } else {
                rgb(52, 30, 38)
            },
            1.0,
        );
        canvas.stroke_round_rect_aa(
            &lay.exit_btn,
            11,
            if ex_hov { CLOSE_RED } else { rgb(180, 70, 70) },
            if ex_hov { 0.95 } else { 0.55 },
        );
        draw_txt(
            dc,
            "\u{E7E8}",
            &lay.exit_btn,
            f_btn,
            if ex_hov {
                rgb(255, 220, 220)
            } else {
                danger
            },
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
    });

    // Crisp single 1px outer rim aligned to DWM 8px corners
    canvas.stroke_round_rect_aa(&full, 8, border_col, 0.38);

    BitBlt(hdc, 0, 0, MGR_W, MGR_H, dc, 0, 0, SRCCOPY);
    for f in [f_title, f_status, f_ic, f_tool, f_btn, f_x] {
        DeleteObject(f as HGDIOBJ);
    }
    EndPaint(hwnd, &ps);
}

fn hit_test(m: &MgrState, x: i32, y: i32) -> Hit {
    let lay = compute_layout();
    if pt_in(&lay.close_btn, x, y) {
        return Hit::ClosePanel;
    }
    for slot in 0..m.tiles.len().min(GRID_SLOTS) {
        if pt_in(&lay.tiles[slot], x, y) {
            return Hit::Tile(slot);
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
            if (wparam & 0xFFFF) == WA_INACTIVE as usize
                && !SUPPRESS_DEACTIVATE.load(Ordering::SeqCst)
            {
                hide();
            }
            0
        }
        WM_TIMER => {
            if wparam == TIMER_RIGHT_POPUP {
                let popup = WATCH_POPUP.load(Ordering::SeqCst) as HWND;
                let alive = !popup.is_null()
                    && IsWindow(popup) != 0
                    && IsWindowVisible(popup) != 0;
                if !alive {
                    KillTimer(hwnd, TIMER_RIGHT_POPUP);
                    WATCH_POPUP.store(0, Ordering::SeqCst);
                    SUPPRESS_DEACTIVATE.store(false, Ordering::SeqCst);
                    if GetForegroundWindow() != hwnd {
                        hide();
                    } else {
                        SetWindowPos(
                            hwnd,
                            HWND_TOPMOST,
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                }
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
                Hit::Tile(i) => {
                    let action = MGR.with(|m| m.borrow().tiles.get(i).map(|t| t.action.clone()));
                    if let Some(TileAction::TrayApp(exe)) = &action {
                        crate::tray_apps::grant_foreground(exe);
                    }
                    hide();
                    match action {
                        Some(TileAction::TrayApp(exe)) => crate::tray_apps::invoke(&exe, false),
                        Some(TileAction::Window(target)) => {
                            if IsWindow(target) != 0 {
                                if IsIconic(target) != 0 {
                                    ShowWindow(target, SW_RESTORE);
                                }
                                SetForegroundWindow(target);
                            }
                        }
                        None => {}
                    }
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
        WM_RBUTTONUP => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let hit = MGR.with(|m| hit_test(&m.borrow(), x, y));
            if let Hit::Tile(i) = hit {
                let action = MGR.with(|m| m.borrow().tiles.get(i).map(|t| t.action.clone()));
                if let Some(TileAction::TrayApp(exe)) = action {
                    crate::tray_apps::grant_foreground(&exe);
                    KillTimer(hwnd, TIMER_RIGHT_POPUP);
                    WATCH_POPUP.store(0, Ordering::SeqCst);
                    SUPPRESS_DEACTIVATE.store(true, Ordering::SeqCst);
                    // Drop out of the topmost band so the app's context menu or
                    // small tray popup can render above the still-open panel.
                    SetWindowPos(
                        hwnd,
                        HWND_NOTOPMOST,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                    let res = crate::tray_apps::invoke_right(&exe);
                    if res.keep_open && !res.popup.is_null() {
                        WATCH_POPUP.store(res.popup as isize, Ordering::SeqCst);
                        SetTimer(hwnd, TIMER_RIGHT_POPUP, 120, None);
                    } else {
                        SUPPRESS_DEACTIVATE.store(false, Ordering::SeqCst);
                        hide();
                    }
                }
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
