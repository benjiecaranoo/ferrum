use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetTickCount64};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::canvas::Canvas;
use crate::flyout;
use crate::glyphs;
use crate::preview;
use crate::state::{AppState, Drag, DragKind, Hover};
use crate::util::*;

pub const BAR_HEIGHT: i32 = 87;
const START_BUTTON: i32 = 44;
const SEARCH_BUTTON: i32 = 44;
const SEARCH_BOX_WIDTH: i32 = 220;
const TASK_VIEW: i32 = 44;
const WIDGET_BUTTON: i32 = 44;
const ENTRY_WIDTH: i32 = 44;
static ACTIVE_WS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static FOCUS_RUNNING: AtomicBool = AtomicBool::new(false);
static FOCUS_END_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
const CHEVRON: i32 = 32;
const INLINE_ICON: i32 = 32;
const QUICK_SETTINGS: i32 = 56;
const QUICK_GAP: i32 = 14;
const CLOCK_WIDTH: i32 = 78;
const SHOW_DESKTOP: i32 = 6;
const ISLAND_RIGHT_W: i32 = 532;
const ISLAND_FOCUS_W: i32 = 118;
const ISLAND_CHEVRON: i32 = 56;
const ISLAND_QUICK_W: i32 = 96;
const ISLAND_BELL_W: i32 = 46;
const ISLAND_CLOCK_W: i32 = 110;

const HIDE_DELAY_MS: u64 = 350;
const SLIDE_STEP: f32 = 0.14;
const REVEAL_STEP: f32 = 0.30;
const MENU_AUTOHIDE: u32 = 1;
const MENU_REPLACE: u32 = 2;
const MENU_STARTUP: u32 = 3;
const MENU_ALIGN_CENTER: u32 = 4;
const MENU_ALIGN_LEFT: u32 = 5;
const MENU_ALIGN_RIGHT: u32 = 13;
const MENU_SEARCH_BOX: u32 = 6;
const MENU_SEARCH_ICON: u32 = 7;
const MENU_SEARCH_HIDE: u32 = 8;
const MENU_SHOW_TASKVIEW: u32 = 9;
const MENU_SHOW_WIDGETS: u32 = 10;
const MENU_TASKMGR: u32 = 11;
const MENU_TASKBAR_SETTINGS: u32 = 12;
const MENU_DOCK_MODE: u32 = 14;
const MENU_ISLAND_MODE: u32 = 15;
const MENU_CLASSIC_MODE: u32 = 16;
const MENU_RIM_RUST: u32 = 17;
const MENU_RIM_ICE: u32 = 18;
const MENU_RIM_GOLD: u32 = 19;
const MENU_RIM_EMERALD: u32 = 20;
const MENU_MAC_MODE: u32 = 21;
const MENU_TRAYMGR: u32 = 22;

// Start button (Win+X) Power User menu IDs.
const WX_TERMINAL: u32 = 101;
const WX_TASKMGR: u32 = 102;
const WX_SETTINGS: u32 = 103;
const WX_EXPLORER: u32 = 104;
const WX_SEARCH: u32 = 105;
const WX_RUN: u32 = 106;
const WX_DESKTOP: u32 = 107;
const WX_LOCK: u32 = 108;
const WX_RESTART: u32 = 109;
const WX_SHUTDOWN: u32 = 110;
const WX_RUST_EXPLORER: u32 = 111;
const WX_RUST_CLEANER: u32 = 112;

// Clock & Quick Settings right-click menu IDs.
const CLK_DATE_SETTINGS: u32 = 201;
const CLK_NOTIF_SETTINGS: u32 = 202;
const QK_NET_SETTINGS: u32 = 203;
const QK_SOUND_SETTINGS: u32 = 204;
const QK_VOL_MIXER: u32 = 205;
const QK_TOGGLE_MUTE: u32 = 206;

/// True while the bar's right-click menu is open, so auto-hide waits.
static MENU_OPEN: AtomicBool = AtomicBool::new(false);

// Lightweight Windows 11 Fluent 2 hover tooltip for taskbar buttons.
static TIP_HWND: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static TIP_SINCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static TIP_SHOWN: AtomicBool = AtomicBool::new(false);
static TIP_LAST_BAR: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static TIP_LAST_KIND: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static TIP_TEXT: std::sync::OnceLock<std::sync::Mutex<String>> = std::sync::OnceLock::new();

fn tip_store() -> &'static std::sync::Mutex<String> {
    TIP_TEXT.get_or_init(|| std::sync::Mutex::new(String::new()))
}

fn hover_code(h: Hover) -> u32 {
    match h {
        Hover::None => 0,
        Hover::Start => 1,
        Hover::Search => 2,
        Hover::TaskView => 3,
        Hover::Widgets => 4,
        Hover::Chevron => 5,
        Hover::Quick => 6,
        Hover::Clock => 7,
        Hover::Bell => 8,
        Hover::Desktop => 9,
        Hover::Focus => 10,
        Hover::InlineTray(i) => 100 + i as u32,
        Hover::Entry(_) => 0, // Apps already show live DWM hover previews.
    }
}

fn hover_tip_text(st: &AppState, h: Hover) -> String {
    match h {
        Hover::Start => "Start".to_string(),
        Hover::Search => "Search".to_string(),
        Hover::TaskView => "Task View".to_string(),
        Hover::Widgets => {
            if st.dock_mode && st.menubar_mode {
                "Downloads".to_string()
            } else {
                "Widgets".to_string()
            }
        }
        Hover::Chevron => "Show hidden icons".to_string(),
        Hover::Quick => {
            let net = if st.wifi { "Wi-Fi" } else { "Ethernet" };
            let vol = if !st.quick.audio_ok {
                "Speakers".to_string()
            } else if st.quick.muted || st.quick.volume <= 0.001 {
                "Speakers: Muted".to_string()
            } else {
                format!("Speakers: {}%", (st.quick.volume * 100.0).round() as i32)
            };
            format!("{} · {}", net, vol)
        }
        Hover::Clock => unsafe {
            let mut now: SYSTEMTIME = std::mem::zeroed();
            let mut utc: SYSTEMTIME = std::mem::zeroed();
            GetLocalTime(&mut now);
            windows_sys::Win32::System::SystemInformation::GetSystemTime(&mut utc);
            let day = match now.wDayOfWeek {
                0 => "Sunday",
                1 => "Monday",
                2 => "Tuesday",
                3 => "Wednesday",
                4 => "Thursday",
                5 => "Friday",
                _ => "Saturday",
            };
            // Date, local time, and UTC world clock reference.
            format!(
                "{}, {} {}, {}  {}  ·  UTC {:02}:{:02}",
                day,
                month_name(now.wMonth as u32),
                now.wDay,
                now.wYear,
                format_local_time(&now),
                utc.wHour,
                utc.wMinute,
            )
        },
        Hover::Bell => {
            let n: usize = st.flyout.groups.iter().map(|g| g.items.len()).sum();
            if n == 0 {
                "Notifications".to_string()
            } else {
                format!("{} notification{}", n, if n == 1 { "" } else { "s" })
            }
        }
        Hover::Focus => {
            if FOCUS_RUNNING.load(Ordering::Relaxed) {
                "Click to stop Focus timer".to_string()
            } else {
                "Click to start 25:00 Focus timer".to_string()
            }
        }
        Hover::Desktop => {
            if st.island_mode {
                "Toggle Drop Shelf (Ctrl+Shift+D)".to_string()
            } else if st.dock_mode && st.menubar_mode {
                "Trash".to_string()
            } else {
                "Show desktop".to_string()
            }
        }
        Hover::InlineTray(i) => st.inline_tray.get(i).map(|t| t.name.clone()).unwrap_or_default(),
        Hover::Entry(_) | Hover::None => String::new(),
    }
}

fn hover_rect(bar: &crate::state::Bar, h: Hover) -> Option<RECT> {
    match h {
        Hover::Start => Some(bar.start_rect),
        Hover::Search => Some(bar.search_rect),
        Hover::TaskView => Some(bar.taskview_rect),
        Hover::Widgets => Some(bar.widgets_rect),
        Hover::Chevron => Some(bar.chevron_rect),
        Hover::Quick => Some(bar.quick_rect),
        Hover::Clock => Some(bar.clock_rect),
        Hover::Bell => Some(bar.bell_rect),
        Hover::Focus => Some(bar.focus_rect),
        Hover::Desktop => Some(bar.desktop_rect),
        Hover::InlineTray(i) => bar.inline_rects.get(i).copied(),
        _ => None,
    }
}

unsafe extern "system" fn tip_wnd_proc(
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
                let bg = if th.light { rgb(249, 249, 249) } else { rgb(44, 44, 44) };
                canvas.blend_round_rect(&rc, 5, bg, 1.0);
                canvas.stroke_round_rect_aa(&rc, 5, crate::theme::rim_colors().rim, 0.38);
                let text = tip_store().lock().map(|g| g.clone()).unwrap_or_default();
                let font = CreateFontW(
                    -12,
                    0,
                    0,
                    0,
                    400,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET as u32,
                    OUT_DEFAULT_PRECIS as u32,
                    CLIP_DEFAULT_PRECIS as u32,
                    6, // CLEARTYPE_NATURAL_QUALITY
                    DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
                    wide("Segoe UI").as_ptr(),
                );
                let mut tr = rc;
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
            EndPaint(hwnd, &ps);
        }
        return 0;
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn ensure_tip_hwnd() -> HWND {
    let existing = TIP_HWND.load(Ordering::Relaxed);
    if existing != 0 {
        return existing as HWND;
    }
    let hinst = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null());
    let cls = wide("TaskbarRustTooltip");
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(tip_wnd_proc),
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
    TIP_HWND.store(hwnd as usize, Ordering::Relaxed);
    hwnd
}

pub unsafe fn tick_tooltip(st: &AppState) {
    let hide_tip = || {
        if TIP_SHOWN.swap(false, Ordering::Relaxed) {
            let hw = TIP_HWND.load(Ordering::Relaxed) as HWND;
            if !hw.is_null() {
                ShowWindow(hw, SW_HIDE);
            }
        }
    };
    let any_open = st.start.visible
        || st.search.visible
        || st.flyout.visible
        || st.quick.visible
        || st.widgets.visible
        || st.tray.visible
        || crate::tray_mgr::is_visible()
        || crate::tray::is_native_open()
        || crate::quick::is_native_open()
        || st.jump.visible
        || st.taskview.visible
        || MENU_OPEN.load(Ordering::Relaxed);
    if any_open {
        TIP_LAST_KIND.store(0, Ordering::Relaxed);
        hide_tip();
        return;
    }

    let found = st
        .bars
        .iter()
        .enumerate()
        .find(|(_, b)| hover_code(b.hover) != 0);
    let Some((bi, bar)) = found else {
        TIP_LAST_KIND.store(0, Ordering::Relaxed);
        hide_tip();
        return;
    };
    let code = hover_code(bar.hover);
    let now = GetTickCount64();
    if code != TIP_LAST_KIND.load(Ordering::Relaxed)
        || bi != TIP_LAST_BAR.load(Ordering::Relaxed)
    {
        TIP_LAST_KIND.store(code, Ordering::Relaxed);
        TIP_LAST_BAR.store(bi, Ordering::Relaxed);
        TIP_SINCE.store(now, Ordering::Relaxed);
        hide_tip();
        return;
    }
    if TIP_SHOWN.load(Ordering::Relaxed) || now.saturating_sub(TIP_SINCE.load(Ordering::Relaxed)) < 450 {
        return;
    }
    let text = hover_tip_text(st, bar.hover);
    if text.is_empty() {
        return;
    }
    let Some(rect) = hover_rect(bar, bar.hover) else {
        return;
    };
    let hwnd = ensure_tip_hwnd();
    if hwnd.is_null() {
        return;
    }
    if let Ok(mut g) = tip_store().lock() {
        *g = text.clone();
    }
    let scale = bar.scale;
    let dc = GetDC(hwnd);
    let font = CreateFontW(
        -12,
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        6, // CLEARTYPE_NATURAL_QUALITY
        DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
        wide("Segoe UI").as_ptr(),
    );
    let old = SelectObject(dc, font as HGDIOBJ);
    let buf = wide(&text);
    let mut sz: SIZE = std::mem::zeroed();
    GetTextExtentPoint32W(dc, buf.as_ptr(), buf.len() as i32 - 1, &mut sz);
    SelectObject(dc, old);
    DeleteObject(font as HGDIOBJ);
    ReleaseDC(hwnd, dc);

    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let w = (sz.cx + px(20)).max(px(48));
    let h = px(28);
    let cx = bar.rc_shown.left + (rect.left + rect.right) / 2;
    let x = (cx - w / 2).clamp(bar.rc_shown.left + px(6), (bar.rc_shown.right - w - px(6)).max(bar.rc_shown.left + px(6)));
    let y = bar.rc_shown.top - h - px(6);

    crate::util::round_window_smooth(hwnd, true);
    SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    InvalidateRect(hwnd, null_mut(), FALSE);
    TIP_SHOWN.store(true, Ordering::Relaxed);
}

/// Compute the geometry of one bar and cache the hit-test rectangles.
/// `inline_n` is the number of promoted tray icons shown left of Quick Settings.
pub fn layout(
    bar: &mut crate::state::Bar,
    width: i32,
    height: i32,
    inline_n: usize,
    align: u8,
    search_mode: u8,
    show_taskview: bool,
    show_widgets: bool,
    dock_mode: bool,
    island_mode: bool,
    menubar_mode: bool,
) -> RECT {
    let scale = bar.scale;
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let empty = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };

    let clock_w = px(CLOCK_WIDTH);
    let quick_w = if crate::quick::has_battery() {
        px(QUICK_SETTINGS + 24)
    } else {
        px(QUICK_SETTINGS)
    };
    let inline_w = px(INLINE_ICON);
    let chev_w = px(CHEVRON);
    let search_w = match search_mode {
        0 => px(SEARCH_BUTTON),
        2 => 0,
        _ => px(SEARCH_BOX_WIDTH),
    };
    let tv_w = if show_taskview { px(TASK_VIEW) } else { 0 };
    let group_width = px(START_BUTTON)
        + search_w
        + tv_w
        + bar.entries.len() as i32 * px(ENTRY_WIDTH);

    let _tray_w = chev_w + inline_n as i32 * inline_w + quick_w + clock_w;
    bar.focus_rect = empty;
    if island_mode {
        // Obsidian Frosted Glass Tri-Wing Floating Taskbar (matches the desktop mockup):
        // Left Wing:   Compact 3-browser quick-launch pill (Chrome, Brave, Edge)
        // Center Dock: [Start Gem | Search icon | Divider | Apps...]
        // Right Wing:  [25:00] | [Chevron | Network & Volume | Bell] [11:35 AM / 1/1/2027]
        let pad_x = px(10);
        let gap = px(12);
        let div_gap = px(10);
        let edge = px(9);
        let left_w = if show_widgets { px(138) } else { 0 };
        let focus_w = px(ISLAND_FOCUS_W);
        let compact_search_w = if search_w > 0 { px(38) } else { 0 };
        let compact_clock_w = px(ISLAND_CLOCK_W);
        let compact_group_w = px(START_BUTTON)
            + compact_search_w
            + bar.entries.len() as i32 * px(ENTRY_WIDTH);
        let center_w = pad_x * 2 + compact_group_w + div_gap;
        let rw_chev_w = px(ISLAND_CHEVRON);
        let rw_notif_w = px(ISLAND_BELL_W);
        let rw_quick_w = px(ISLAND_QUICK_W)
            + if crate::quick::has_battery() { px(28) } else { 0 };
        let rw_focus_pad = px(22);
        let rw_focus_gap = px(20);
        let rw_clock_pad = px(24);
        let rw_bell_gap = px(6);
        let rw_right_margin = px(7);
        let right_w = px(ISLAND_RIGHT_W);

        // Left wing: compact browser pill
        if show_widgets {
            bar.widgets_rect = RECT {
                left: edge,
                top: px(2),
                right: edge + left_w,
                bottom: height - px(4),
            };
        } else {
            bar.widgets_rect = empty;
        }

        // Center dock: [Start Gem | Search icon | Divider | Pinned & Running Apps]
        let min_cx = if show_widgets { bar.widgets_rect.right + gap } else { edge };
        let max_cx = (width - edge - right_w - gap - center_w).max(min_cx);
        let cx0 = ((width - center_w) / 2).clamp(min_cx, max_cx);
        let mut cx = cx0 + pad_x;
        bar.start_rect = RECT { left: cx, top: 0, right: cx + px(START_BUTTON), bottom: height };
        cx += px(START_BUTTON);
        if compact_search_w > 0 {
            bar.search_rect = RECT { left: cx, top: 0, right: cx + compact_search_w, bottom: height };
            cx += compact_search_w;
        } else {
            bar.search_rect = empty;
        }
        bar.taskview_rect = empty;
        cx += div_gap;
        bar.entry_rects.clear();
        for _ in &bar.entries {
            bar.entry_rects.push(RECT { left: cx, top: 0, right: cx + px(ENTRY_WIDTH), bottom: height });
            cx += px(ENTRY_WIDTH);
        }

        // Right wing: [25:00 Focus] | [Chevron]   [Network & Volume | Bell | Clock]
        // The tray icons and clock hug the right edge of the wing while the
        // chevron sits left of the flexible gap, centred under FERRUM TRAY.
        let rx0 = width - rw_right_margin - right_w;
        let mut rx = rx0 + rw_focus_pad;
        bar.focus_rect = RECT { left: rx, top: 0, right: rx + focus_w, bottom: height };
        rx += focus_w + rw_focus_gap;
        bar.desktop_rect = empty;
        bar.chevron_rect = RECT { left: rx, top: 0, right: rx + rw_chev_w, bottom: height };

        let clock_right = rx0 + right_w - rw_clock_pad;
        bar.clock_rect = RECT {
            left: clock_right - compact_clock_w,
            top: 0,
            right: clock_right,
            bottom: height,
        };
        let bell_right = bar.clock_rect.left - rw_bell_gap;
        bar.bell_rect = RECT {
            left: bell_right - rw_notif_w,
            top: 0,
            right: bell_right,
            bottom: height,
        };
        bar.quick_rect = RECT {
            left: bar.bell_rect.left - rw_quick_w,
            top: 0,
            right: bar.bell_rect.left,
            bottom: height,
        };
        bar.inline_rects.clear();
        let inline_start =
            (bar.quick_rect.left - inline_n as i32 * inline_w).max(bar.chevron_rect.right);
        for i in 0..inline_n {
            let left = inline_start + i as i32 * inline_w;
            bar.inline_rects.push(RECT {
                left,
                top: 0,
                right: (left + inline_w).min(bar.quick_rect.left),
                bottom: height,
            });
        }

        return RECT { left: cx0, top: px(2), right: cx0 + center_w, bottom: height - px(4) };
    }

    if dock_mode && menubar_mode {
        // AetherOS 3-Capsule Segmented Dock:
        // [WS1 WS2 WS3]  [Start | App Icons]  [Downloads | Trash]
        let pad_x = px(10);
        let ws_w = px(108);
        let cap_gap = px(10);
        let apps_w = bar.entries.len() as i32 * px(ENTRY_WIDTH);
        let center_w = pad_x * 2 + px(START_BUTTON) + apps_w;
        let right_w = px(12) + px(ENTRY_WIDTH) * 2;
        let total_w = (ws_w + cap_gap + center_w + cap_gap + right_w).min(width - px(16));
        let start_x = ((width - total_w) / 2).max(px(8));

        bar.search_rect = empty;
        bar.chevron_rect = empty;
        bar.inline_rects.clear();
        bar.quick_rect = empty;
        bar.clock_rect = empty;
        bar.bell_rect = empty;

        // Left capsule: WS1 / WS2 / WS3 workspace pills
        bar.taskview_rect = RECT { left: start_x, top: px(1), right: start_x + ws_w, bottom: height - px(3) };

        // Center capsule: Start + Running/Pinned Apps
        let center_left = bar.taskview_rect.right + cap_gap;
        let dock_pill = RECT {
            left: center_left,
            top: px(1),
            right: center_left + center_w,
            bottom: height - px(3),
        };
        let mut x = dock_pill.left + pad_x;
        bar.start_rect = RECT { left: x, top: 0, right: x + px(START_BUTTON), bottom: height };
        x += px(START_BUTTON);
        bar.entry_rects.clear();
        for _ in &bar.entries {
            bar.entry_rects.push(RECT { left: x, top: 0, right: x + px(ENTRY_WIDTH), bottom: height });
            x += px(ENTRY_WIDTH);
        }

        // Right capsule: Downloads (Drop Shelf) + Trash
        let rx = dock_pill.right + cap_gap + px(6);
        bar.widgets_rect = RECT { left: rx, top: 0, right: rx + px(ENTRY_WIDTH), bottom: height };
        bar.desktop_rect = RECT { left: rx + px(ENTRY_WIDTH), top: 0, right: rx + px(ENTRY_WIDTH) * 2, bottom: height };
        return dock_pill;
    }

    if dock_mode {
        // macOS Floating Dock capsule: pack [Start | Search | Apps] + [1px divider] + [Tray | Quick | Clock]
        // snugly into a centered floating rounded glass pill.
        let pad_x = px(12);
        let sep_gap = px(14);
        let tray_w = chev_w + inline_n as i32 * inline_w + quick_w + clock_w;
        let dock_w = (pad_x * 2 + group_width + sep_gap + tray_w).min(width - px(16));
        let dock_left = ((width - dock_w) / 2).max(px(8));
        let dock_pill = RECT {
            left: dock_left,
            top: px(1),
            right: dock_left + dock_w,
            bottom: height - px(3),
        };
        bar.desktop_rect = empty;
        bar.bell_rect = empty;
        bar.widgets_rect = empty;

        let mut x = dock_pill.left + pad_x;
        bar.start_rect = RECT { left: x, top: 0, right: x + px(START_BUTTON), bottom: height };
        x += px(START_BUTTON);

        if search_w > 0 {
            bar.search_rect = RECT { left: x, top: 0, right: x + search_w, bottom: height };
            x += search_w;
        } else {
            bar.search_rect = empty;
        }
        if tv_w > 0 {
            bar.taskview_rect = RECT { left: x, top: 0, right: x + tv_w, bottom: height };
            x += tv_w;
        } else {
            bar.taskview_rect = empty;
        }
        bar.entry_rects.clear();
        for _ in &bar.entries {
            bar.entry_rects.push(RECT { left: x, top: 0, right: x + px(ENTRY_WIDTH), bottom: height });
            x += px(ENTRY_WIDTH);
        }

        // Right half of the dock capsule: [Chevron][Inline...][Quick Settings][Clock]
        x += sep_gap;
        bar.chevron_rect = RECT { left: x, top: 0, right: x + chev_w, bottom: height };
        x += chev_w;
        bar.inline_rects.clear();
        for _ in 0..inline_n {
            bar.inline_rects.push(RECT { left: x, top: 0, right: x + inline_w, bottom: height });
            x += inline_w;
        }
        bar.quick_rect = RECT { left: x, top: 0, right: x + quick_w, bottom: height };
        x += quick_w;
        bar.clock_rect = RECT { left: x, top: 0, right: (x + clock_w).min(dock_pill.right - px(6)), bottom: height };

        return dock_pill;
    }

    // System tray, laid out from the right edge inwards the way Windows 11
    // does: [show desktop][clock + date][network + volume][hidden icons].
    let desktop = px(SHOW_DESKTOP);
    bar.desktop_rect = RECT {
        left: width - desktop,
        top: 0,
        right: width,
        bottom: height,
    };
    bar.bell_rect = empty;
    bar.clock_rect = RECT {
        left: bar.desktop_rect.left - clock_w,
        top: 0,
        right: bar.desktop_rect.left,
        bottom: height,
    };
    bar.quick_rect = RECT {
        left: bar.clock_rect.left - quick_w,
        top: 0,
        right: bar.clock_rect.left,
        bottom: height,
    };
    let chevron_left = bar.quick_rect.left - inline_n as i32 * inline_w - chev_w;
    bar.chevron_rect = RECT {
        left: chevron_left,
        top: 0,
        right: chevron_left + chev_w,
        bottom: height,
    };
    bar.inline_rects.clear();
    for i in 0..inline_n {
        let left = bar.chevron_rect.right + i as i32 * inline_w;
        bar.inline_rects.push(RECT {
            left,
            top: 0,
            right: left + inline_w,
            bottom: height,
        });
    }
    if show_widgets {
        let wg_w = px(WIDGET_BUTTON);
        bar.widgets_rect = RECT {
            left: 0,
            top: 0,
            right: wg_w,
            bottom: height,
        };
    } else {
        bar.widgets_rect = empty;
    }

    // Main app group: [Start][Search?][Task View?][Apps...]
    let group_left = match align {
        // Left
        0 => {
            if show_widgets {
                bar.widgets_rect.right + px(8)
            } else {
                px(8)
            }
        }
        // Right
        2 => (width - group_width - px(8)).max(px(8)),
        // Center
        _ => ((width - group_width) / 2).max(px(8)),
    };

    let mut x = group_left;
    bar.start_rect = RECT {
        left: x,
        top: 0,
        right: x + px(START_BUTTON),
        bottom: height,
    };
    x += px(START_BUTTON);

    if search_w > 0 {
        bar.search_rect = RECT {
            left: x,
            top: 0,
            right: x + search_w,
            bottom: height,
        };
        x += search_w;
    } else {
        bar.search_rect = empty;
    }

    if tv_w > 0 {
        bar.taskview_rect = RECT {
            left: x,
            top: 0,
            right: x + tv_w,
            bottom: height,
        };
        x += tv_w;
    } else {
        bar.taskview_rect = empty;
    }

    bar.entry_rects.clear();
    for _ in &bar.entries {
        bar.entry_rects.push(RECT {
            left: x,
            top: 0,
            right: x + px(ENTRY_WIDTH),
            bottom: height,
        });
        x += px(ENTRY_WIDTH);
    }
    RECT { left: 0, top: 0, right: width, bottom: height }
}

/// Which interactive element sits under the cursor.
pub fn hit_test(bar: &crate::state::Bar, x: i32, y: i32) -> Hover {
    if point_in(&bar.start_rect, x, y) {
        return Hover::Start;
    }
    if point_in(&bar.search_rect, x, y) {
        return Hover::Search;
    }
    if point_in(&bar.taskview_rect, x, y) {
        return Hover::TaskView;
    }
    if point_in(&bar.widgets_rect, x, y) {
        return Hover::Widgets;
    }
    if point_in(&bar.chevron_rect, x, y) {
        return Hover::Chevron;
    }
    for (i, rect) in bar.inline_rects.iter().enumerate() {
        if point_in(rect, x, y) {
            return Hover::InlineTray(i);
        }
    }
    if point_in(&bar.quick_rect, x, y) {
        return Hover::Quick;
    }
    if point_in(&bar.clock_rect, x, y) {
        return Hover::Clock;
    }
    if point_in(&bar.focus_rect, x, y) {
        return Hover::Focus;
    }
    if point_in(&bar.bell_rect, x, y) {
        return Hover::Bell;
    }
    if point_in(&bar.desktop_rect, x, y) {
        return Hover::Desktop;
    }
    for (i, rect) in bar.entry_rects.iter().enumerate() {
        if point_in(rect, x, y) {
            return Hover::Entry(i);
        }
    }
    Hover::None
}

fn point_in(rect: &RECT, x: i32, y: i32) -> bool {
    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
}

/// Left-wing browser slot rectangle (shared by painting, hover and clicking).
fn browser_slot_rect(wr: &RECT, sc: f64, idx: usize, count: usize) -> RECT {
    let px = |v: i32| -> i32 { (v as f64 * sc).round() as i32 };
    let slot_w = px(40);
    let cy = (wr.top + wr.bottom) / 2;
    let total_w = count as i32 * slot_w;
    let x0 = wr.left + ((wr.right - wr.left) - total_w) / 2;
    let x = x0 + slot_w * idx as i32;
    RECT {
        left: x,
        top: cy - px(14),
        right: x + slot_w,
        bottom: cy + px(14),
    }
}

fn hover_alpha(bar: &crate::state::Bar, target: Hover) -> f32 {
    if bar.hover == target {
        bar.anim_cur
    } else if bar.hover_prev == target {
        bar.anim_prev
    } else {
        0.0
    }
}

/// Keep Windows' desktop work area aligned with the taskbar so maximized
/// windows end right at the top of the taskbar (or fill the full monitor when
/// auto-hide is enabled).
pub unsafe fn sync_work_area(st: &AppState) {
    let Some(bar) = st.bars.first() else {
        return;
    };
    let h = (bar.rc_shown.bottom - bar.rc_shown.top).max(0);
    let mut wa = bar.rc_monitor;
    if st.menubar_mode {
        wa.top = bar.rc_monitor.top + crate::menubar::BAR_H;
    }
    if !st.autohide {
        wa.bottom = (bar.rc_monitor.bottom - h).max(wa.top + 100);
    }
    let mut cur: RECT = std::mem::zeroed();
    if SystemParametersInfoW(
        SPI_GETWORKAREA,
        0,
        &mut cur as *mut RECT as *mut core::ffi::c_void,
        0,
    ) != 0
        && cur.left == wa.left
        && cur.top == wa.top
        && cur.right == wa.right
        && cur.bottom == wa.bottom
    {
        return;
    }
    SystemParametersInfoW(
        SPI_SETWORKAREA,
        0,
        &mut wa as *mut RECT as *mut core::ffi::c_void,
        SPIF_SENDCHANGE,
    );
}

/// Advance the auto-hide slide for every bar. A bar stays up while the
/// pointer is on it or resting on the bottom edge of its monitor; once the
/// pointer leaves it waits a short grace period, then slides below the screen
/// edge and comes back when the pointer returns to the edge. The layered
/// canvas moves with the window, so a step only needs `SetWindowPos`.
pub unsafe fn tick_autohide(st: &mut AppState) {
    let mut cursor: POINT = std::mem::zeroed();
    GetCursorPos(&mut cursor);
    let now = GetTickCount64();
    let autohide = st.autohide;
    let menu_open = MENU_OPEN.load(Ordering::Relaxed);
    for bar in st.bars.iter_mut() {
        let hide_offset = (bar.rc_monitor.bottom - bar.rc_shown.top).max(0);
        if hide_offset <= 0 {
            continue;
        }
        let over_x = cursor.x >= bar.rc_shown.left && cursor.x < bar.rc_shown.right;
        let on_bar = over_x && cursor.y >= bar.rc_shown.top && cursor.y < bar.rc_shown.bottom;
        // Windows 11 reveals the taskbar when the pointer reaches the bottom
        // edge of the display; a couple of pixels of hot zone makes the
        // gesture reliable instead of pixel-perfect.
        let at_edge = over_x && cursor.y >= bar.rc_monitor.bottom - 3;
        let reveal = !autohide || on_bar || at_edge || menu_open || bar.drag.is_some();

        let before = bar.slide;
        if reveal {
            bar.hide_at = 0;
            if bar.slide > 0.0 {
                // Snap back into view quickly, like the shell does.
                bar.slide = (bar.slide - REVEAL_STEP).max(0.0);
            }
        } else if bar.slide <= 0.0 {
            if bar.hide_at == 0 {
                bar.hide_at = now + HIDE_DELAY_MS;
            } else if now >= bar.hide_at {
                bar.hide_at = 0;
                bar.slide = SLIDE_STEP.min(1.0);
            }
        } else if bar.slide < 1.0 {
            // Retract slowly so the bar eases away instead of vanishing.
            bar.slide = (bar.slide + SLIDE_STEP).min(1.0);
        }

        if bar.slide != before {
            let offset = (hide_offset as f32 * bar.slide).round() as i32;
            SetWindowPos(
                bar.hwnd,
                null_mut(),
                bar.rc_shown.left,
                bar.rc_shown.top + offset,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
}

/// Helper to run a popup menu anchored at the cursor and return the chosen ID.
unsafe fn track_menu(hwnd: HWND, menu: HMENU) -> i32 {
    MENU_OPEN.store(true, Ordering::Relaxed);
    let cmd = crate::menu::track_popup_menu(hwnd, menu, true) as i32;
    MENU_OPEN.store(false, Ordering::Relaxed);
    cmd
}

/// Right-click menu for the Start button: Windows 11 Win+X Power User menu.
pub unsafe fn show_start_menu(bar_index: usize) -> bool {
    let Some(hwnd) = crate::state::with_state(|st| st.bars.get(bar_index).map(|b| b.hwnd)) else {
        return false;
    };
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return false;
    }
    let add = |id: u32, text: &str| {
        let w = wide(text);
        AppendMenuW(menu, MF_STRING, id as usize, w.as_ptr());
    };
    add(WX_TERMINAL, "Terminal");
    add(WX_TASKMGR, "Ferrum Tasks");
    add(WX_RUST_EXPLORER, "Ferrum Files");
    add(WX_RUST_CLEANER, "Ferrum Cleaner");
    add(WX_SETTINGS, "Settings");
    add(WX_EXPLORER, "File Explorer");
    add(WX_SEARCH, "Search");
    add(WX_RUN, "Run");
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    add(WX_DESKTOP, "Desktop");
    add(WX_LOCK, "Lock");
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    add(WX_RESTART, "Restart");
    add(WX_SHUTDOWN, "Shut down");

    let cmd = track_menu(hwnd, menu) as u32;
    match cmd {
        WX_TERMINAL => {
            launch("wt.exe");
            true
        }
        WX_TASKMGR => {
            let local = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("winrust-taskmgr.exe")));
            if let Some(p) = local.filter(|p| p.exists()) {
                launch(&p.to_string_lossy());
            } else {
                launch("taskmgr.exe");
            }
            true
        }
        WX_RUST_EXPLORER => {
            if let Some(p) = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("winrust-explorer.exe")))
                .filter(|p| p.exists())
            {
                launch(&p.to_string_lossy());
            }
            true
        }
        WX_RUST_CLEANER => {
            if let Some(p) = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("winrust-cleaner.exe")))
                .filter(|p| p.exists())
            {
                launch(&p.to_string_lossy());
            }
            true
        }
        WX_SETTINGS => {
            open_settings(None);
            true
        }
        WX_EXPLORER => {
            crate::launch_winrust_explorer();
            true
        }
        WX_SEARCH => {
            crate::state::with_state(|st| crate::search::toggle(st, bar_index));
            true
        }
        WX_RUN => {
            // Win+R opens the real Windows Run dialog.
            press_keys(&[VK_LWIN, b'R' as u16]);
            true
        }
        WX_DESKTOP => {
            crate::state::with_state(|st| show_desktop(st));
            true
        }
        WX_LOCK => {
            windows_sys::Win32::System::Shutdown::LockWorkStation();
            true
        }
        WX_RESTART => {
            windows_sys::Win32::UI::Shell::ShellExecuteW(
                null_mut(),
                wide("open").as_ptr(),
                wide("shutdown.exe").as_ptr(),
                wide("/r /t 0").as_ptr(),
                std::ptr::null(),
                SW_HIDE,
            );
            true
        }
        WX_SHUTDOWN => {
            windows_sys::Win32::UI::Shell::ShellExecuteW(
                null_mut(),
                wide("open").as_ptr(),
                wide("shutdown.exe").as_ptr(),
                wide("/s /t 0").as_ptr(),
                std::ptr::null(),
                SW_HIDE,
            );
            true
        }
        _ => false,
    }
}

/// Right-click menu for Clock / Notification Bell.
pub unsafe fn show_clock_menu(bar_index: usize) -> bool {
    let Some(hwnd) = crate::state::with_state(|st| st.bars.get(bar_index).map(|b| b.hwnd)) else {
        return false;
    };
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return false;
    }
    let w1 = wide("Adjust date and time");
    let w2 = wide("Notification settings");
    AppendMenuW(menu, MF_STRING, CLK_DATE_SETTINGS as usize, w1.as_ptr());
    AppendMenuW(menu, MF_STRING, CLK_NOTIF_SETTINGS as usize, w2.as_ptr());
    match track_menu(hwnd, menu) as u32 {
        CLK_DATE_SETTINGS => {
            open_settings(Some("time"));
            true
        }
        CLK_NOTIF_SETTINGS => {
            open_settings(Some("system"));
            true
        }
        _ => false,
    }
}

pub fn is_hovering_quick(st: &AppState, hwnd: HWND) -> bool {
    st.bars
        .iter()
        .any(|b| b.hwnd == hwnd && matches!(b.hover, Hover::Quick))
}

/// Right-click menu for Quick Settings (Network & Volume).
pub unsafe fn show_quick_menu(bar_index: usize) -> bool {
    let Some((hwnd, muted)) =
        crate::state::with_state(|st| st.bars.get(bar_index).map(|b| (b.hwnd, st.quick.muted)))
    else {
        return false;
    };
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return false;
    }
    let w1 = wide("Network and internet settings");
    let w2 = wide("Sound settings");
    let w3 = wide("Open volume mixer");
    let w4 = wide(if muted { "Unmute" } else { "Mute" });
    AppendMenuW(menu, MF_STRING, QK_NET_SETTINGS as usize, w1.as_ptr());
    AppendMenuW(menu, MF_STRING, QK_SOUND_SETTINGS as usize, w2.as_ptr());
    AppendMenuW(menu, MF_STRING, QK_VOL_MIXER as usize, w3.as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    let mute_flags = if muted {
        MF_STRING | MF_CHECKED
    } else {
        MF_STRING
    };
    AppendMenuW(menu, mute_flags, QK_TOGGLE_MUTE as usize, w4.as_ptr());
    match track_menu(hwnd, menu) as u32 {
        QK_NET_SETTINGS => {
            open_settings(Some("network"));
            true
        }
        QK_SOUND_SETTINGS => {
            open_settings(Some("system"));
            true
        }
        QK_VOL_MIXER => {
            open_settings(Some("system"));
            true
        }
        QK_TOGGLE_MUTE => {
            crate::state::with_state(|st| crate::quick::toggle_mute(st));
            true
        }
        _ => false,
    }
}

/// Right-click menu for the empty part of the bar: Windows 11 taskbar
/// alignment, search mode, Task View / Widgets toggles, auto-hide, Task
/// Manager, Taskbar settings, and replacement/startup options.
pub unsafe fn show_bar_menu(bar_index: usize) -> bool {
    let Some((hwnd, autohide, align_left, align_right, search_mode, show_taskview, show_widgets, dock_mode)) =
        crate::state::with_state(|st| {
            st.bars.get(bar_index).map(|b| {
                (
                    b.hwnd,
                    st.autohide,
                    st.align_left,
                    st.align_right,
                    st.search_mode,
                    st.show_taskview,
                    st.show_widgets,
                    st.dock_mode,
                )
            })
        })
    else {
        return false;
    };
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return false;
    }

    // Submenu: Taskbar alignment.
    let align_sub = CreatePopupMenu();
    let w_center = wide("Center");
    let w_left = wide("Left");
    AppendMenuW(
        align_sub,
        MF_STRING | if !align_left { MF_CHECKED } else { 0 },
        MENU_ALIGN_CENTER as usize,
        w_center.as_ptr(),
    );
    AppendMenuW(
        align_sub,
        MF_STRING | if align_left { MF_CHECKED } else { 0 },
        MENU_ALIGN_LEFT as usize,
        w_left.as_ptr(),
    );
    let w_right = wide("Right");
    AppendMenuW(
        align_sub,
        MF_STRING | if align_right { MF_CHECKED } else { 0 },
        MENU_ALIGN_RIGHT as usize,
        w_right.as_ptr(),
    );
    let w_align = wide("Taskbar alignment");
    AppendMenuW(menu, MF_POPUP, align_sub as usize, w_align.as_ptr());

    // Submenu: Search appearance.
    let search_sub = CreatePopupMenu();
    let w_sb = wide("Search box");
    let w_si = wide("Search icon only");
    let w_sh = wide("Hide");
    AppendMenuW(
        search_sub,
        MF_STRING | if search_mode == 1 { MF_CHECKED } else { 0 },
        MENU_SEARCH_BOX as usize,
        w_sb.as_ptr(),
    );
    AppendMenuW(
        search_sub,
        MF_STRING | if search_mode == 0 { MF_CHECKED } else { 0 },
        MENU_SEARCH_ICON as usize,
        w_si.as_ptr(),
    );
    AppendMenuW(
        search_sub,
        MF_STRING | if search_mode == 2 { MF_CHECKED } else { 0 },
        MENU_SEARCH_HIDE as usize,
        w_sh.as_ptr(),
    );
    let w_search = wide("Search");
    AppendMenuW(menu, MF_POPUP, search_sub as usize, w_search.as_ptr());

    let tv_label = wide("Show Task View button");
    AppendMenuW(
        menu,
        MF_STRING | if show_taskview { MF_CHECKED } else { 0 },
        MENU_SHOW_TASKVIEW as usize,
        tv_label.as_ptr(),
    );
    let wg_label = wide("Show Widgets button");
    AppendMenuW(
        menu,
        MF_STRING | if show_widgets { MF_CHECKED } else { 0 },
        MENU_SHOW_WIDGETS as usize,
        wg_label.as_ptr(),
    );
    let label = wide("Auto-hide the taskbar");
    AppendMenuW(
        menu,
        MF_STRING | if autohide { MF_CHECKED } else { 0 },
        MENU_AUTOHIDE as usize,
        label.as_ptr(),
    );

    let island_mode = crate::state::try_with_state(|st| st.island_mode).unwrap_or(false);
    let menubar_mode = crate::state::try_with_state(|st| st.menubar_mode).unwrap_or(false);
    let theme_menu = CreatePopupMenu();
    if !theme_menu.is_null() {
        let classic_flags = MF_STRING | if !island_mode && !dock_mode && !menubar_mode { MF_CHECKED } else { 0 };
        AppendMenuW(
            theme_menu,
            classic_flags,
            MENU_CLASSIC_MODE as usize,
            wide("Classic Windows 11").as_ptr(),
        );
        let dock_flags = MF_STRING | if dock_mode && !island_mode && !menubar_mode { MF_CHECKED } else { 0 };
        AppendMenuW(
            theme_menu,
            dock_flags,
            MENU_DOCK_MODE as usize,
            wide("macOS Floating Dock").as_ptr(),
        );
        let mac_flags = MF_STRING | if menubar_mode { MF_CHECKED } else { 0 };
        AppendMenuW(
            theme_menu,
            mac_flags,
            MENU_MAC_MODE as usize,
            wide("macOS Mode (Top Bar + Dock)").as_ptr(),
        );
        let island_flags = MF_STRING | if island_mode && !menubar_mode { MF_CHECKED } else { 0 };
        AppendMenuW(
            theme_menu,
            island_flags,
            MENU_ISLAND_MODE as usize,
            wide("Ferrum Triple-Island").as_ptr(),
        );
        AppendMenuW(theme_menu, MF_SEPARATOR, 0, std::ptr::null());
        let cur_rim = crate::theme::current_rim_name();
        for (id, key, label) in [
            (MENU_RIM_RUST, "rust", "Rim: Forged Rust"),
            (MENU_RIM_ICE, "ice", "Rim: Cool Ice"),
            (MENU_RIM_GOLD, "gold", "Rim: Midnight Gold"),
            (MENU_RIM_EMERALD, "emerald", "Rim: Emerald"),
        ] {
            let fl = MF_STRING | if cur_rim == key { MF_CHECKED } else { 0 };
            AppendMenuW(theme_menu, fl, id as usize, wide(label).as_ptr());
        }
        AppendMenuW(
            menu,
            MF_POPUP,
            theme_menu as usize,
            wide("Taskbar theme").as_ptr(),
        );
    }

    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    let tm_label = wide("Task Manager");
    AppendMenuW(menu, MF_STRING, MENU_TASKMGR as usize, tm_label.as_ptr());
    let tray_label = wide("Window & Tray Manager");
    AppendMenuW(menu, MF_STRING, MENU_TRAYMGR as usize, tray_label.as_ptr());
    let ts_label = wide("Taskbar settings");
    AppendMenuW(
        menu,
        MF_STRING,
        MENU_TASKBAR_SETTINGS as usize,
        ts_label.as_ptr(),
    );

    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    let replace_label = wide("Replace Windows taskbar");
    let replace_flags = MF_STRING
        | if crate::shell_replaced() {
            MF_CHECKED
        } else {
            0
        };
    AppendMenuW(menu, replace_flags, MENU_REPLACE as usize, replace_label.as_ptr());

    let startup_label = wide("Start with Windows");
    let startup_flags = MF_STRING
        | if crate::autostart_enabled() {
            MF_CHECKED
        } else {
            0
        };
    AppendMenuW(menu, startup_flags, MENU_STARTUP as usize, startup_label.as_ptr());

    let cmd = track_menu(hwnd, menu) as u32;
    match cmd {
        MENU_CLASSIC_MODE => {
            crate::state::with_state(|st| {
                st.island_mode = false;
                st.dock_mode = false;
                st.menubar_mode = false;
                crate::menubar::set_visible(st, false);
                sync_work_area(st);
                st.rebuild_entries();
                st.save_settings();
            });
            true
        }
        MENU_ISLAND_MODE => {
            crate::state::with_state(|st| {
                st.island_mode = true;
                st.dock_mode = false;
                st.menubar_mode = false;
                crate::menubar::set_visible(st, false);
                sync_work_area(st);
                st.rebuild_entries();
                st.save_settings();
            });
            true
        }
        MENU_DOCK_MODE => {
            crate::state::with_state(|st| {
                st.island_mode = false;
                st.dock_mode = true;
                st.menubar_mode = false;
                crate::menubar::set_visible(st, false);
                sync_work_area(st);
                st.rebuild_entries();
                st.save_settings();
            });
            true
        }
        MENU_MAC_MODE => {
            crate::state::with_state(|st| {
                st.island_mode = false;
                st.dock_mode = true;
                st.menubar_mode = true;
                crate::menubar::set_visible(st, true);
                sync_work_area(st);
                st.rebuild_entries();
                st.save_settings();
            });
            true
        }
        MENU_RIM_RUST | MENU_RIM_ICE | MENU_RIM_GOLD | MENU_RIM_EMERALD => {
            let preset = match cmd {
                MENU_RIM_ICE => "ice",
                MENU_RIM_GOLD => "gold",
                MENU_RIM_EMERALD => "emerald",
                _ => "rust",
            };
            crate::theme::set_rim_preset(preset);
            true
        }
        MENU_ALIGN_CENTER => {
            crate::state::with_state(|st| {
                st.align_left = false;
                st.align_right = false;
                st.save_settings();
            });
            true
        }
        MENU_ALIGN_LEFT => {
            crate::state::with_state(|st| {
                st.align_left = true;
                st.align_right = false;
                st.save_settings();
            });
            true
        }
        MENU_ALIGN_RIGHT => {
            crate::state::with_state(|st| {
                st.align_left = false;
                st.align_right = true;
                st.save_settings();
            });
            true
        }
        MENU_SEARCH_BOX => {
            crate::state::with_state(|st| {
                st.search_mode = 1;
                st.save_settings();
            });
            true
        }
        MENU_SEARCH_ICON => {
            crate::state::with_state(|st| {
                st.search_mode = 0;
                st.save_settings();
            });
            true
        }
        MENU_SEARCH_HIDE => {
            crate::state::with_state(|st| {
                st.search_mode = 2;
                st.save_settings();
            });
            true
        }
        MENU_SHOW_TASKVIEW => {
            crate::state::with_state(|st| {
                st.show_taskview = !st.show_taskview;
                st.save_settings();
            });
            true
        }
        MENU_SHOW_WIDGETS => {
            crate::state::with_state(|st| {
                st.show_widgets = !st.show_widgets;
                st.rebuild_entries();
                st.save_settings();
            });
            true
        }
        MENU_AUTOHIDE => {
            crate::state::with_state(|st| {
                st.autohide = !st.autohide;
                st.save_settings();
                sync_work_area(st);
                for b in st.bars.iter_mut() {
                    b.hide_at = 0;
                }
            });
            true
        }
        MENU_TASKMGR => {
            let local = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("winrust-taskmgr.exe")));
            if let Some(p) = local.filter(|p| p.exists()) {
                launch(&p.to_string_lossy());
            } else {
                launch("taskmgr.exe");
            }
            true
        }
        MENU_TRAYMGR => {
            let _ = crate::tray::toggle(bar_index);
            true
        }
        MENU_TASKBAR_SETTINGS => {
            open_settings(Some("ferrum"));
            true
        }
        MENU_REPLACE => {
            if crate::shell_replaced() {
                // Only hand the desktop back when Explorer's taskbar actually
                // exists; otherwise quitting would leave no taskbar at all.
                let shell_present = !FindWindowW(
                    wide("Shell_TrayWnd").as_ptr(),
                    null_mut(),
                )
                .is_null();
                if !shell_present {
                    crate::diag::log_line(
                        "bar",
                        "Replace Windows taskbar ignored: Shell_TrayWnd not running",
                    );
                    return false;
                }
                crate::diag::log_line("bar", "Replace Windows taskbar: restoring shell");
                crate::set_autostart(false);
                crate::apply_replace(false);
                PostQuitMessage(0);
                return true;
            }
            false
        }
        MENU_STARTUP => {
            let enable = !crate::autostart_enabled();
            crate::set_autostart(enable);
            true
        }
        _ => false,
    }
}

#[allow(dead_code)]
static MEDIA_MODE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[allow(dead_code)]
static MEDIA_PLAYING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

#[allow(dead_code)]
unsafe fn send_media_vk(vk: u8) {
    windows_sys::Win32::UI::Input::KeyboardAndMouse::keybd_event(vk, 0, 0, 0);
    windows_sys::Win32::UI::Input::KeyboardAndMouse::keybd_event(
        vk,
        0,
        windows_sys::Win32::UI::Input::KeyboardAndMouse::KEYEVENTF_KEYUP,
        0,
    );
}

struct QuickBrowser {
    path: String,
    icon: Option<std::rc::Rc<crate::icons::AppIcon>>,
}

thread_local! {
    static QUICK_BROWSERS: std::cell::RefCell<Option<Vec<QuickBrowser>>> = const { std::cell::RefCell::new(None) };
}

fn ensure_quick_browsers() -> Vec<(String, Option<std::rc::Rc<crate::icons::AppIcon>>)> {
    QUICK_BROWSERS.with(|cell| {
        let mut opt = cell.borrow_mut();
        if opt.is_none() {
            let candidates: &[&[&str]] = &[
                &[
                    r"C:\Program Files\Google\Chrome\Application\chrome.exe",
                    r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
                ],
                &[
                    r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe",
                    r"C:\Program Files (x86)\BraveSoftware\Brave-Browser\Application\brave.exe",
                ],
                &[
                    r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
                    r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
                ],
            ];
            let mut list = Vec::new();
            for group in candidates {
                if let Some(&found) = group.iter().find(|p| std::path::Path::new(p).exists()) {
                    let ic = crate::icons::AppIcon::for_exe(found);
                    list.push(QuickBrowser {
                        path: found.to_string(),
                        icon: ic,
                    });
                }
            }
            *opt = Some(list);
        }
        opt.as_ref()
            .unwrap()
            .iter()
            .map(|b| (b.path.clone(), b.icon.clone()))
            .collect()
    })
}

/// Draw the whole bar into a layered canvas and push it to the screen.
pub unsafe fn render(hwnd: HWND, st: &mut AppState) {
    let Some(index) = st.bar_index_of(hwnd) else {
        return;
    };

    let mut window_rect: RECT = std::mem::zeroed();
    GetWindowRect(hwnd, &mut window_rect);
    let width = window_rect.right - window_rect.left;
    let height = window_rect.bottom - window_rect.top;
    if width <= 0 || height <= 0 {
        return;
    }

    let inline_n = st.inline_tray.len();
    let align = if st.align_left {
        0
    } else if st.align_right {
        2
    } else {
        1
    };
    let search_mode = st.search_mode;
    let show_taskview = st.show_taskview;
    let show_widgets = st.show_widgets;
    let dock_mode = st.dock_mode;
    let island_mode = st.island_mode;
    let menubar_mode = st.menubar_mode;
    let dock_pill = layout(
        &mut st.bars[index],
        width,
        height,
        inline_n,
        align,
        search_mode,
        show_taskview,
        show_widgets,
        dock_mode,
        island_mode,
        menubar_mode,
    );
    let scale = st.bars[index].scale;
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };

    let Some(mut canvas) = Canvas::new(width, height) else {
        return;
    };
    let dc = canvas.dc;
    let th = crate::theme::current();

    // In AetherOS floating dock mode, the 3 capsules draw their own frosted
    // material fill directly — skipping the full-width 1920x48 screen capture
    // eliminates synchronous stalls during hover/click animations.
    if dock_mode && menubar_mode {
        // Leave canvas transparent outside the 3 masked capsules.
    } else {
        st.bars[index].backdrop_age += 1;
        if st.bars[index].backdrop.is_none() || st.bars[index].backdrop_age > 120 {
            st.bars[index].backdrop = crate::canvas::capture_smeared(
                window_rect.left,
                window_rect.top,
                width,
                height,
                if island_mode || dock_mode { 22 } else { 10 },
            );
            st.bars[index].backdrop_tinted = None;
            st.bars[index].backdrop_age = 0;
        }
        let glass_alpha = if island_mode || dock_mode {
            if th.light { 0.18 } else { 0.22 }
        } else {
            th.bar_alpha
        };
        // Cache the tinted/grain backdrop so hover redraws just copy pixels.
        let expected_len = (canvas.width * canvas.height * 4) as usize;
        let sig = ((th.bar_tint.0 as u32) << 24)
            | ((th.bar_tint.1 as u32) << 16)
            | ((th.bar_tint.2 as u32) << 8)
            | (((glass_alpha.clamp(0.0, 1.0) * 255.0) as u32) & 0xFF);
        let needs_rebuild = match &st.bars[index].backdrop_tinted {
            Some((old_sig, buf)) => *old_sig != sig || buf.len() != expected_len,
            None => true,
        };
        if needs_rebuild {
            if let Some(pixels) = st.bars[index].backdrop.as_ref() {
                let tinted = crate::canvas::tint_grain(
                    pixels,
                    canvas.width,
                    canvas.height,
                    th.bar_tint,
                    glass_alpha,
                );
                st.bars[index].backdrop_tinted = Some((sig, tinted));
            } else {
                st.bars[index].backdrop_tinted = None;
            }
        }
        if let Some((_, base)) = st.bars[index].backdrop_tinted.as_ref() {
            if base.len() == expected_len {
                std::ptr::copy_nonoverlapping(base.as_ptr(), canvas.bits, expected_len);
            }
        } else {
            let brush = CreateSolidBrush(th.bar_fallback);
            let old = SelectObject(dc, brush as HGDIOBJ);
            FillRect(dc, &RECT { left: 0, top: 0, right: width, bottom: height }, brush);
            SelectObject(dc, old);
            DeleteObject(brush as HGDIOBJ);
        }
    }

    let dpi = st.bars[index].dpi;
    let font_semi = CreateFontW(
        -(9 * dpi as i32 / 72),
        0,
        0,
        0,
        600,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        6, // CLEARTYPE_NATURAL_QUALITY
        DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
        wide("Segoe UI Variable Text").as_ptr(),
    );
    let font_sm = CreateFontW(
        -(8 * dpi as i32 / 72),
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        6, // CLEARTYPE_NATURAL_QUALITY
        DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
        wide("Segoe UI Variable Small").as_ptr(),
    );
    let font = CreateFontW(
        -(9 * dpi as i32 / 72),
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        6, // CLEARTYPE_NATURAL_QUALITY
        DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
        wide("Segoe UI Variable Text").as_ptr(),
    );

    let left_island = if island_mode {
        st.bars[index].widgets_rect
    } else {
        RECT { left: 0, top: 0, right: 0, bottom: 0 }
    };
    let right_island = if island_mode {
        let b = &st.bars[index];
        let left_edge = if b.focus_rect.right > b.focus_rect.left {
            b.focus_rect.left - px(22)
        } else {
            b.chevron_rect.left - px(22)
        };
        RECT {
            left: left_edge,
            top: px(2),
            right: (b.clock_rect.right + px(24)).min(width - px(4)),
            bottom: height - px(4),
        }
    } else {
        RECT { left: 0, top: 0, right: 0, bottom: 0 }
    };
    if island_mode {
        // Obsidian frosted-glass capsules per the Ferrum desktop mockup: neutral
        // charcoal glass, soft 8px corners, and a subtle white specular rim that
        // brightens on hover. No navy sheen, tinted rim, or coloured halo.
        let bg_col = rgb(24, 27, 34);
        let rad = px(12);
        let cur_hov = st.bars[index].hover;
        let left_hov = matches!(cur_hov, Hover::Widgets);
        let center_hov = matches!(cur_hov, Hover::Start | Hover::Search | Hover::TaskView | Hover::Entry(_));
        let right_hov = matches!(cur_hov, Hover::Chevron | Hover::InlineTray(_) | Hover::Quick | Hover::Clock | Hover::Bell | Hover::Focus | Hover::Desktop);
        for (isl, is_h) in [(&left_island, left_hov), (&dock_pill, center_hov), (&right_island, right_hov)] {
            if isl.right <= isl.left {
                continue;
            }
            canvas.blend_round_rect(isl, rad, bg_col, 0.95);
            canvas.stroke_round_rect_aa(
                isl,
                rad,
                rgb(255, 255, 255),
                if is_h { 0.42 } else { 0.20 },
            );
        }
        // Subtle 1px vertical divider between Task View and App Icons
        if let Some(first_app) = st.bars[index].entry_rects.first() {
            let div_x = first_app.left - px(5);
            if div_x > dock_pill.left + px(24) && div_x < dock_pill.right - px(24) {
                canvas.blend_vline(
                    div_x,
                    dock_pill.top + px(9),
                    dock_pill.bottom - px(9),
                    rgb(255, 255, 255),
                    0.16,
                );
            }
        }
    } else if dock_mode && menubar_mode {
        // AetherOS Floating Dock: synced to active material theme
        // (Obsidian Glass / Nordic Frost / Cyber Slate) with dual-layer optical rim.
        let tk = crate::macwidgets::tokens();
        let tint = rgb(tk.island_rgb.0, tk.island_rgb.1, tk.island_rgb.2);
        let bcol = if crate::macwidgets::is_blueprint() {
            rgb(245, 158, 11)
        } else {
            rgb(tk.border_rgb.0, tk.border_rgb.1, tk.border_rgb.2)
        };
        let b_alpha = if crate::macwidgets::is_blueprint() { 0.90 } else { tk.border_alpha };
        canvas.blend_round_rect(&dock_pill, px(20), tint, tk.island_alpha);
        canvas.blend_hline(
            dock_pill.left + px(20),
            dock_pill.right - px(20),
            dock_pill.top + px(1),
            rgb(255, 255, 255),
            if tk.light { 0.72 } else { 0.22 },
        );
        canvas.stroke_round_rect_aa(&dock_pill, px(20), bcol, b_alpha);
        // Subtle vertical divider after Launchpad / Start button.
        let div_x = st.bars[index].start_rect.right + px(2);
        if div_x > dock_pill.left + px(12) && div_x < dock_pill.right - px(12) {
            canvas.blend_vline(
                div_x,
                dock_pill.top + px(10),
                dock_pill.bottom - px(10),
                if tk.light { rgb(15, 23, 42) } else { rgb(255, 255, 255) },
                if tk.light { 0.14 } else { 0.18 },
            );
        }
    } else if dock_mode {
        // macOS Floating Dock dynamic frosted glass sheen + rim + subtle divider
        let rc_pal = crate::theme::rim_colors();
        let sheen_a = if th.light { 0.14 } else { 0.08 };
        canvas.blend_round_rect(&dock_pill, px(16), rgb(242, 246, 255), sheen_a);
        let rim_a = if th.light { 0.46 } else { 0.38 };
        canvas.stroke_round_rect_aa(&dock_pill, px(16), rc_pal.rim, rim_a);
        let div_x = st.bars[index].chevron_rect.left - px(7);
        if div_x > dock_pill.left + px(20) && div_x < dock_pill.right - px(20) {
            canvas.blend_vline(
                div_x,
                dock_pill.top + px(10),
                dock_pill.bottom - px(10),
                th.bar_top_border,
                if th.light { 0.18 } else { 0.14 },
            );
        }
    } else {
        // Signature Windows 11 1 px translucent hairline border along the top edge.
        let top_border_alpha = if th.light { 0.08 } else { 0.07 };
        canvas.blend_hline(0, width, 0, th.bar_top_border, top_border_alpha);
    }

    let bar = &st.bars[index];
    let entries = bar.entries.len();

    // Hover and focus highlights: sleek flat rounded pills (6 px radius)
    // with balanced 5 px top/bottom breathing room.
    let box_h = if island_mode {
        px(56)
    } else {
        (height - px(10)).max(px(8))
    };
    let tile_rad = if island_mode { px(8) } else { px(6) };
    let tile = |rect: &RECT, want_w: i32| -> RECT {
        let max_w = (rect.right - rect.left).max(px(8));
        let box_w = want_w.min(max_w).max(px(8));
        let cx = (rect.left + rect.right) / 2;
        let cy = (rect.top + rect.bottom) / 2;
        RECT {
            left: cx - box_w / 2,
            top: cy - box_h / 2,
            right: cx - box_w / 2 + box_w,
            bottom: cy - box_h / 2 + box_h,
        }
    };
    let tile_fill_alpha = if th.light { 0.06 } else { 0.08 };
    let paint_tile = |canvas: &mut Canvas, rect: &RECT, want_w: i32, strength: f32| {
        if strength <= 0.001 {
            return;
        }
        let r = tile(rect, want_w);
        let rc_pal = crate::theme::rim_colors();
        if island_mode {
            let fill_a = (strength * 1.45).clamp(0.0, 0.20);
            canvas.blend_round_rect(&r, tile_rad, rgb(255, 255, 255), fill_a);
            canvas.stroke_round_rect_aa(
                &r,
                tile_rad,
                rgb(255, 255, 255),
                (strength * 2.6).clamp(0.0, 0.45),
            );
        } else {
            let fill_a = (strength * (tile_fill_alpha / 0.11)).clamp(0.0, 0.16);
            canvas.blend_round_rect(&r, tile_rad, th.bar_hover, fill_a);
            canvas.stroke_round_rect_aa(
                &r,
                tile_rad,
                if strength > 0.55 { rc_pal.rim_hover } else { rc_pal.rim },
                (strength * 0.42).clamp(0.0, 0.52),
            );
        }
    };

    // Right-wing controls (chevron, quick settings, bell, clock) use the
    // taller 56 px rounded-square hit tile from the mockup.
    let rw_box_h = px(56);
    let paint_rw_tile = |canvas: &mut Canvas, rect: &RECT, want_w: i32, strength: f32| {
        if strength <= 0.001 {
            return;
        }
        let max_w = (rect.right - rect.left).max(px(8));
        let box_w = want_w.min(max_w).max(px(8));
        let cx = (rect.left + rect.right) / 2;
        let cy = (rect.top + rect.bottom) / 2;
        let r = RECT {
            left: cx - box_w / 2,
            top: cy - rw_box_h / 2,
            right: cx - box_w / 2 + box_w,
            bottom: cy - rw_box_h / 2 + rw_box_h,
        };
        let fill_a = (strength * 1.45).clamp(0.0, 0.20);
        canvas.blend_round_rect(&r, px(12), rgb(255, 255, 255), fill_a);
        canvas.stroke_round_rect_aa(
            &r,
            px(12),
            rgb(255, 255, 255),
            (strength * 2.6).clamp(0.0, 0.45),
        );
    };

    // Buttons whose panel is open keep a lifted glass tile plus a crisp
    // anti-aliased accent pill at the bottom.
    let start_open = st.start.visible;
    let search_open = st.search.visible;
    let taskview_open = st.taskview.visible;
    let widgets_open = st.widgets.visible;
    let tray_open = st.tray.visible || crate::tray_mgr::is_visible();
    let quick_open = st.quick.visible;
    let flyout_open = st.flyout.visible;
    let bell_flyout_open = flyout_open && st.flyout.opened_from_bell;
    let clock_flyout_open = flyout_open && !st.flyout.opened_from_bell;
    let hover_mix = |alpha: f32, open: bool| -> f32 {
        if open {
            (0.085 + alpha * 0.05).min(0.15)
        } else {
            alpha * 0.11
        }
    };
    let paint_pill = |canvas: &mut Canvas, cx: i32, w: i32, color: u32| {
        let pill_h = px(3).max(2);
        // Inside the island capsules the running indicator sits above the pill's bottom rim.
        let bottom = height - if island_mode { px(10) } else { px(3) };
        let left = cx - w / 2;
        if w >= px(12) {
            // Soft luminous halo behind the focused app's accent pill
            let glow = RECT {
                left: left - px(4),
                top: bottom - pill_h - px(2),
                right: left + w + px(4),
                bottom: (bottom + px(1)).min(height),
            };
            canvas.blend_round_rect(&glow, pill_h + px(2), color, 0.22);
        }
        let r = RECT {
            left,
            top: bottom - pill_h,
            right: left + w,
            bottom,
        };
        canvas.blend_round_rect(&r, pill_h, color, 1.0);
    };
    let open_marker = |canvas: &mut Canvas, rect: &RECT, open: bool| {
        if !open {
            return;
        }
        paint_pill(canvas, (rect.left + rect.right) / 2, px(12), th.accent_highlight);
    };

    // Start button: Lumina 11 glowing prismatic diamond gem in island_mode,
    // or standard four-pane logo otherwise.
    {
        let alpha = hover_alpha(&bar, Hover::Start);
        let a = hover_mix(alpha, start_open);
        paint_tile(&mut canvas, &bar.start_rect, box_h, a);
        let cx = (bar.start_rect.left + bar.start_rect.right) / 2;
        let cy = height / 2;
        if island_mode {
            // Smooth SDF anti-aliased 4-facet prismatic diamond Start Gem
            let d = px(10) as f32;
            let glow_r = px(14);
            let glow = RECT {
                left: cx - glow_r,
                top: cy - glow_r,
                right: cx + glow_r,
                bottom: cy + glow_r,
            };
            canvas.blend_round_rect(&glow, px(10), rgb(96, 165, 250), 0.14 + alpha * 0.14);
            let pad = d.ceil() as i32 + 1;
            for dy in -pad..=pad {
                let row_y = cy + dy;
                if row_y < 0 || row_y >= height { continue; }
                for dx in -pad..=pad {
                    let px_x = cx + dx;
                    if px_x < 0 || px_x >= width { continue; }
                    let dist = ((dx as f32).abs() + (dy as f32).abs() - d) * 0.7071;
                    let cov = (0.5 - dist).clamp(0.0, 1.0);
                    if cov <= 0.001 { continue; }
                    let col = if dy < 0 && dx <= 0 {
                        rgb(96, 165, 250)  // top-left: #60A5FA sky blue
                    } else if dy < 0 && dx > 0 {
                        rgb(196, 181, 253) // top-right: luminous lavender
                    } else if dx <= 0 {
                        rgb(56, 189, 248)  // bottom-left: #38BDF8 cyan
                    } else {
                        rgb(167, 139, 250) // bottom-right: #A78BFA violet
                    };
                    let r_one = RECT { left: px_x, top: row_y, right: px_x + 1, bottom: row_y + 1 };
                    canvas.blend_round_rect(&r_one, 0, col, cov * 0.96);
                }
            }
            // Crisp white inner sparkle core
            let core = RECT { left: cx - px(2), top: cy - px(2), right: cx + px(2), bottom: cy + px(2) };
            canvas.blend_round_rect(&core, px(2), rgb(248, 250, 252), 0.90);
        } else {
            glyphs::paint(&mut canvas, glyphs::START, cx, cy, px(23), th.text);
        }
        open_marker(&mut canvas, &bar.start_rect, start_open);
    }

    // App buttons: icons only, like Windows 11.
    for i in 0..entries {
        let Some(rect) = bar.entry_rects.get(i).copied() else {
            continue;
        };
        let Some(entry) = bar.entries.get(i) else {
            continue;
        };
        let alpha = hover_alpha(&bar, Hover::Entry(i));
        let pressed = matches!(bar.drag, Some(d) if d.kind == DragKind::Entry && d.to == i);
        // macOS Dock style magnification: each icon eases toward its own
        // weight in animate(), so crossing slots glides without snapping.
        let mag = if island_mode && !menubar_mode {
            let w = bar.entry_mag.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0);
            w * w * (3.0 - 2.0 * w)
        } else {
            0.0
        };

        // Windows 11 marks the focused app with a neutral filled rounded square
        // behind the icon — no outline, no accent wash. The accent shows up
        // only in the running pill underneath.
        if entry.focused && !menubar_mode {
            let focus_a = if th.light { 0.085 } else { 0.12 };
            let r = if island_mode {
                RECT {
                    left: rect.left + px(2),
                    top: height / 2 - px(24),
                    right: rect.right - px(2),
                    bottom: height / 2 + px(24),
                }
            } else if dock_mode {
                RECT {
                    left: rect.left + px(3),
                    top: dock_pill.top + px(4),
                    right: rect.right - px(3),
                    bottom: dock_pill.bottom - px(4),
                }
            } else {
                RECT {
                    left: rect.left + px(1),
                    top: px(3),
                    right: rect.right - px(1),
                    bottom: height - px(3),
                }
            };
            canvas.blend_round_rect(&r, px(8), th.bar_hover, focus_a);
            if island_mode {
                canvas.stroke_round_rect_aa(&r, px(8), rgb(255, 255, 255), 0.14);
            }
        }

        // App icons have no hover glass tile on the taskbar; the running/focused
        // pill and icon scale carry the state instead.

        // Only magnify & lift the exact hovered icon (snappy, zero neighbor jitter).
        let wave = if menubar_mode {
            match bar.hover {
                Hover::Entry(hi) if i == hi => alpha,
                _ => 0.0,
            }
        } else {
            0.0
        };
        let s = if menubar_mode {
            if pressed { px(26) } else { (px(30) as f32 + wave * px(8) as f32).round() as i32 }
        } else if pressed {
            px(22)
        } else if mag > 0.001 {
            (px(24) as f32 + mag * px(11) as f32).round() as i32
        } else {
            px(24)
        };
        let ix = (rect.left + rect.right) / 2 - s / 2;
        let lift_y = if menubar_mode {
            (wave * px(7) as f32).round() as i32
        } else if dock_mode {
            (alpha * px(3) as f32).round() as i32
        } else {
            0
        };
        let iy = if mag > 0.001 {
            // Keep the baseline anchored and let the icon rise like a Dock tile.
            let base_bottom = height / 2 - px(1) + px(12);
            (base_bottom - s - (mag * px(2) as f32).round() as i32).max(px(1))
        } else {
            (height / 2 - s / 2 - lift_y - if island_mode || dock_mode { px(1) } else { 0 }).max(px(1))
        };
        let is_store = entry
            .pin
            .and_then(|pi| st.pins.get(pi))
            .map(|p| p.label.eq_ignore_ascii_case("Microsoft Store"))
            .unwrap_or(false);
        if is_store {
            // Windows 11 Microsoft Store shopping bag with 4-colour panes.
            let cx = (rect.left + rect.right) / 2;
            let cy = height / 2;
            let bw = px(20);
            let bh = px(18);
            let bag_top = cy - bh / 2 + px(2);
            let bag = RECT {
                left: cx - bw / 2,
                top: bag_top,
                right: cx + bw / 2,
                bottom: bag_top + bh,
            };
            // Bag handle arc above the bag.
            let hw = px(8);
            let hh = px(6);
            let handle = RECT {
                left: cx - hw / 2,
                top: bag_top - hh + px(2),
                right: cx + hw / 2,
                bottom: bag_top + hh,
            };
            canvas.stroke_round_rect_aa(&handle, px(4), rgb(225, 228, 232), 0.95);
            // Bag body.
            canvas.blend_round_rect(&bag, px(3), rgb(245, 246, 248), 1.0);
            canvas.stroke_round_rect_aa(&bag, px(3), rgb(180, 184, 192), 0.35);
            // 4-colour Windows emblem centered inside the bag.
            let p = px(4);
            let g = px(1).max(1);
            let lx = cx - p - g / 2;
            let ty = bag_top + (bh - p * 2 - g) / 2 + px(1);
            canvas.blend_round_rect(&RECT { left: lx, top: ty, right: lx + p, bottom: ty + p }, 0, rgb(242, 80, 34), 1.0);
            canvas.blend_round_rect(&RECT { left: lx + p + g, top: ty, right: lx + p * 2 + g, bottom: ty + p }, 0, rgb(127, 186, 0), 1.0);
            canvas.blend_round_rect(&RECT { left: lx, top: ty + p + g, right: lx + p, bottom: ty + p * 2 + g }, 0, rgb(0, 164, 239), 1.0);
            canvas.blend_round_rect(&RECT { left: lx + p + g, top: ty + p + g, right: lx + p * 2 + g, bottom: ty + p * 2 + g }, 0, rgb(255, 185, 0), 1.0);
        } else if let Some(icon) = &entry.icon {
            let pixels = icon.bitmap(s);
            canvas.blend_icon(&pixels, s, ix, iy);
        } else {
            glyphs::paint(
                &mut canvas,
                glyphs::PLACEHOLDER,
                ix + s / 2,
                iy + s / 2,
                s - px(2),
                th.text_dim,
            );
        }

        // Running indicator: macOS glowing dot in dock mode, Win11 pill otherwise.
        if !entry.tasks.is_empty() {
            let cx = (rect.left + rect.right) / 2;
            if island_mode {
                let dot_y = dock_pill.bottom - px(5);
                let (dot_w, dot_col) = if st.menubar_mode {
                    // Authentic macOS glowing circular dot beneath running apps.
                    (px(4).max(4), if entry.focused { th.accent_highlight } else { th.indicator_dim })
                } else if entry.focused {
                    (px(16), rgb(96, 165, 250)) // #60A5FA spec active pill
                } else {
                    (px(6), th.indicator_dim)
                };
                let dot_h = if st.menubar_mode { dot_w } else { px(3).max(2) };
                if entry.focused && !menubar_mode {
                    // Soft ambient glow halo behind the active pill
                    canvas.blend_round_rect(
                        &RECT {
                            left: cx - dot_w / 2 - px(4),
                            top: dot_y - dot_h / 2 - px(2),
                            right: cx + dot_w / 2 + px(4),
                            bottom: dot_y + dot_h / 2 + px(2),
                        },
                        dot_h + px(2),
                        th.accent,
                        0.28,
                    );
                }
                canvas.blend_round_rect(
                    &RECT {
                        left: cx - dot_w / 2,
                        top: dot_y - dot_h / 2,
                        right: cx + dot_w / 2,
                        bottom: dot_y + dot_h / 2,
                    },
                    dot_h,
                    dot_col,
                    1.0,
                );
            } else if dock_mode {
                if menubar_mode {
                    // AetherOS active accent bar (16x3px) vs subtle dim pill
                    let tk = crate::macwidgets::tokens();
                    let bar_w = if entry.focused { px(16) } else { px(6) };
                    let bar_h = px(3).max(3);
                    let bar_y = dock_pill.bottom - px(5);
                    let accent_c = rgb(tk.accent_rgb.0, tk.accent_rgb.1, tk.accent_rgb.2);
                    let bar_col = if entry.focused { accent_c } else { if tk.light { rgb(71, 85, 105) } else { rgb(180, 186, 200) } };
                    let bar_a = if entry.focused { 1.0 } else { 0.55 };
                    canvas.blend_round_rect(
                        &RECT {
                            left: cx - bar_w / 2,
                            top: bar_y - bar_h / 2,
                            right: cx + bar_w / 2,
                            bottom: bar_y + bar_h / 2,
                        },
                        bar_h,
                        bar_col,
                        bar_a,
                    );
                } else {
                    let dot_d = if entry.focused { px(6) } else { px(4) };
                    let dot_y = dock_pill.bottom - px(5);
                    let dot_col = if entry.focused { th.accent_highlight } else { th.indicator_dim };
                    canvas.blend_round_rect(
                        &RECT {
                            left: cx - dot_d / 2,
                            top: dot_y - dot_d / 2,
                            right: cx + dot_d / 2,
                            bottom: dot_y + dot_d / 2,
                        },
                        dot_d,
                        dot_col,
                        1.0,
                    );
                }
            } else {
                let (w, color) = if entry.focused {
                    (px(16), th.accent_highlight)
                } else {
                    (px(6), th.indicator_dim)
                };
                paint_pill(&mut canvas, cx, w, color);
            }
        }
    }

    // Search: rounded Windows 11 Search box pill, icon only, or hidden.
    if !island_mode && search_mode == 1 && bar.search_rect.right > bar.search_rect.left {
        let alpha = hover_alpha(&bar, Hover::Search);
        let pad_x = px(6);
        let pill_h = px(30);
        let cy = height / 2;
        let pill = RECT {
            left: bar.search_rect.left + pad_x,
            top: cy - pill_h / 2,
            right: bar.search_rect.right - pad_x,
            bottom: cy - pill_h / 2 + pill_h,
        };
        let pill_rad = if island_mode { px(6) } else { pill_h / 2 };
        let base_a = if th.light { 0.72 } else if island_mode { 0.07 } else { 0.12 };
        let fill_a = base_a + alpha * 0.055 + if search_open { 0.05 } else { 0.0 };
        let pill_color = if th.light {
            rgb(255, 255, 255)
        } else {
            th.bar_hover
        };
        let rim_a = if island_mode { 0.16 + alpha * 0.12 } else if th.light { 0.34 + alpha * 0.14 } else { 0.32 + alpha * 0.14 };
        canvas.blend_round_rect(&pill, pill_rad, pill_color, fill_a.clamp(0.0, 0.90));
        canvas.stroke_round_rect_aa(
            &pill,
            pill_rad,
            if island_mode { rgb(255, 255, 255) } else { crate::theme::rim_colors().rim },
            rim_a,
        );

        // Clean Fluent outline magnifier inside the Search box pill.
        let icon_cx = pill.left + px(18);
        glyphs::paint(
            &mut canvas,
            glyphs::MAGNIFY,
            icon_cx,
            cy,
            px(14),
            if island_mode { rgb(148, 163, 184) } else { th.text },
        );
        let mut tr = RECT {
            left: pill.left + px(32),
            top: pill.top,
            right: pill.right - px(46),
            bottom: pill.bottom,
        };
        draw_text(
            dc,
            if island_mode { "Search..." } else { "Search" },
            &mut tr,
            font,
            if island_mode { rgb(148, 163, 184) } else { th.text_secondary },
            false,
        );
        let mut kr = RECT {
            left: pill.right - px(48),
            top: pill.top,
            right: pill.right - px(10),
            bottom: pill.bottom,
        };
        draw_text(dc, "Ctrl+K", &mut kr, font_sm, th.text_dim, true);
    } else if (island_mode || search_mode == 0) && bar.search_rect.right > bar.search_rect.left {
        let alpha = hover_alpha(&bar, Hover::Search);
        let a = hover_mix(alpha, search_open);
        paint_tile(&mut canvas, &bar.search_rect, box_h, a);
        open_marker(&mut canvas, &bar.search_rect, search_open);
        let cx = (bar.search_rect.left + bar.search_rect.right) / 2;
        glyphs::paint(
            &mut canvas,
            glyphs::MAGNIFY,
            cx,
            height / 2,
            px(19),
            th.text,
        );
    }

    // Task view: a light card at the top right behind a translucent grey one.
    if show_taskview && bar.taskview_rect.right > bar.taskview_rect.left {
        let alpha = hover_alpha(&bar, Hover::TaskView);
        let a = hover_mix(alpha, taskview_open);
        paint_tile(&mut canvas, &bar.taskview_rect, box_h, a);
        let cx = (bar.taskview_rect.left + bar.taskview_rect.right) / 2;
        glyphs::paint(&mut canvas, glyphs::TASK_BACK, cx, height / 2, px(24), th.text);
        glyphs::paint(&mut canvas, glyphs::TASK_FRONT, cx, height / 2, px(24), th.text);
        open_marker(&mut canvas, &bar.taskview_rect, taskview_open);
    }

    // Left Wing: Compact 3-Browser Quick-Launch Pill (Chrome, Brave, Edge) in island_mode
    if show_widgets && bar.widgets_rect.right > bar.widgets_rect.left {
        if island_mode {
            let wr = bar.widgets_rect;
            let cy = (wr.top + wr.bottom) / 2;
            let browsers = ensure_quick_browsers();
            let slot_w = px(40);
            let count = browsers.len().min(3);
            let mut x = wr.left + ((wr.right - wr.left) - count as i32 * slot_w) / 2;
            let icon_sz = px(24);
            let fg_hwnd = GetForegroundWindow();
            for (bi, (bpath, ic_opt)) in browsers.iter().take(3).enumerate() {
                let bname = std::path::Path::new(bpath)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                let mut is_running = false;
                let mut is_focused = false;
                for t in &st.tasks {
                    let tname = std::path::Path::new(&t.path)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .map(|s| s.to_ascii_lowercase())
                        .unwrap_or_default();
                    if !bname.is_empty() && tname == bname {
                        is_running = true;
                        if t.hwnd == fg_hwnd {
                            is_focused = true;
                        }
                    }
                }
                let sr = RECT {
                    left: x,
                    top: cy - px(14),
                    right: x + slot_w,
                    bottom: cy + px(14),
                };
                if is_focused {
                    canvas.blend_round_rect(&sr, px(8), rgb(43, 46, 54), 1.0);
                    canvas.stroke_round_rect_aa(&sr, px(8), rgb(104, 232, 250), 0.55);
                } else if is_running {
                    canvas.blend_round_rect(&sr, px(8), rgb(43, 46, 54), 0.55);
                }
                if let Some(ic) = ic_opt {
                    let w = bar.browser_mag.get(bi).copied().unwrap_or(0.0).clamp(0.0, 1.0);
                    let mag = w * w * (3.0 - 2.0 * w);
                    let (draw_sz, draw_y) = if mag > 0.001 {
                        let s = (icon_sz as f32 + mag * px(11) as f32).round() as i32;
                        let base_bottom = cy + icon_sz / 2;
                        let y = (base_bottom - s - (mag * px(2) as f32).round() as i32).max(px(1));
                        (s, y)
                    } else {
                        (icon_sz, cy - icon_sz / 2)
                    };
                    let pixels = ic.bitmap(draw_sz);
                    canvas.blend_icon(&pixels, draw_sz, (sr.left + sr.right - draw_sz) / 2, draw_y);
                }
                if is_running {
                    let pill_w = if is_focused { px(16) } else { px(6) };
                    let pill_col = if is_focused { rgb(104, 232, 250) } else { rgb(106, 168, 255) };
                    paint_pill(&mut canvas, (sr.left + sr.right) / 2, pill_w, pill_col);
                }
                x += slot_w;
            }
        } else {
            let alpha = hover_alpha(&bar, Hover::Widgets);
            let a = hover_mix(alpha, widgets_open);
            paint_tile(&mut canvas, &bar.widgets_rect, box_h, a);
            let cx = (bar.widgets_rect.left + bar.widgets_rect.right) / 2;
            glyphs::paint(&mut canvas, glyphs::WIDGETS, cx, height / 2, px(22), th.text);
            open_marker(&mut canvas, &bar.widgets_rect, widgets_open);
        }
    }

    // Promoted inline tray icons, between the chevron and Quick Settings.
    for i in 0..bar.inline_rects.len() {
        let Some(rect) = bar.inline_rects.get(i).copied() else {
            continue;
        };
        let alpha = hover_alpha(&bar, Hover::InlineTray(i));
        paint_tile(&mut canvas, &rect, px(28), alpha * 0.11);
        let Some(item) = st.inline_tray.get(i) else {
            continue;
        };
        if let Some(icon) = &item.icon {
            let s = px(16);
            let pixels = icon.bitmap(s);
            canvas.blend_icon(
                &pixels,
                s,
                (rect.left + rect.right) / 2 - s / 2,
                height / 2 - s / 2,
            );
        } else {
            let mut tr = RECT {
                left: rect.left,
                top: 0,
                right: rect.right,
                bottom: height,
            };
            let label: String = item
                .name
                .chars()
                .next()
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_else(|| "?".to_string());
            let buf = wide(&label);
            let old_font = SelectObject(dc, font as HGDIOBJ);
            let old_color = SetTextColor(dc, th.text);
            SetBkMode(dc, TRANSPARENT as i32);
            DrawTextW(
                dc,
                buf.as_ptr(),
                buf.len() as i32 - 1,
                &mut tr,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
            );
            SelectObject(dc, old_font);
            SetTextColor(dc, old_color);
        }
    }

    // Lumina 11 Right Wing: Focus Timer pill (bar.focus_rect) + Drop Shelf toggle (bar.desktop_rect)
    if island_mode && bar.focus_rect.right > bar.focus_rect.left {
        let running = FOCUS_RUNNING.load(Ordering::Relaxed);
        let now_ms = GetTickCount64();
        let end_ms = FOCUS_END_MS.load(Ordering::Relaxed);
        let rem_secs = if running && end_ms > now_ms {
            ((end_ms - now_ms) / 1000) as u64
        } else {
            if running && end_ms <= now_ms {
                FOCUS_RUNNING.store(false, Ordering::Relaxed);
            }
            25 * 60
        };
        let label = format!("{:02}:{:02}", rem_secs / 60, rem_secs % 60);
        let pill = RECT {
            left: bar.focus_rect.left,
            top: height / 2 - px(23),
            right: bar.focus_rect.right,
            bottom: height / 2 + px(23),
        };
        let hov = hover_alpha(&bar, Hover::Focus);
        canvas.blend_round_rect(
            &pill,
            px(11),
            if running { rgb(43, 62, 92) } else { rgb(44, 56, 72) },
            if running { 1.0 } else { 0.90 + hov * 0.10 },
        );
        canvas.stroke_round_rect_aa(
            &pill,
            px(11),
            if running { rgb(104, 232, 250) } else { rgb(255, 255, 255) },
            if running { 0.72 } else { 0.20 + hov * 0.26 },
        );
        let f_tm = CreateFontW(
            -(17 * dpi as i32 / 72),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            4,
            DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
            wide("Segoe Fluent Icons").as_ptr(),
        );
        let f_tm_text = CreateFontW(
            -(17 * dpi as i32 / 72),
            0,
            0,
            0,
            600,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            6,
            DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
            wide("Segoe UI Variable Text").as_ptr(),
        );
        let mut ir = RECT { left: pill.left + px(11), top: pill.top, right: pill.left + px(35), bottom: pill.bottom };
        let ibuf = wide("\u{E916}");
        let old_if = SelectObject(dc, f_tm as HGDIOBJ);
        SetTextColor(dc, if running { rgb(104, 232, 250) } else { rgb(164, 174, 192) });
        SetBkMode(dc, TRANSPARENT as i32);
        DrawTextW(dc, ibuf.as_ptr(), ibuf.len() as i32 - 1, &mut ir, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX);
        SelectObject(dc, old_if);
        DeleteObject(f_tm as HGDIOBJ);
        let mut fr = RECT { left: pill.left + px(46), top: pill.top, right: pill.right - px(8), bottom: pill.bottom };
        let old_f = SelectObject(dc, f_tm_text as HGDIOBJ);
        SetTextColor(dc, if running { rgb(104, 232, 250) } else { rgb(226, 232, 240) });
        SetBkMode(dc, TRANSPARENT as i32);
        let wf = wide(&label);
        DrawTextW(dc, wf.as_ptr(), wf.len() as i32 - 1, &mut fr, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX);
        SelectObject(dc, old_f);
        DeleteObject(f_tm_text as HGDIOBJ);



        // Drop Shelf toggle button (bar.desktop_rect)
        let dr = bar.desktop_rect;
        if dr.right > dr.left {
            let dhov = hover_alpha(&bar, Hover::Desktop);
            paint_tile(&mut canvas, &dr, px(28), dhov * 0.11);
            glyphs::paint(
                &mut canvas,
                glyphs::WIDGETS,
                (dr.left + dr.right) / 2,
                height / 2,
                px(16),
                if dhov > 0.1 { rgb(125, 211, 252) } else { rgb(226, 232, 240) },
            );
        }
    }

    // Tray, left to right: hidden icons, network + volume, clock + date.
    if bar.chevron_rect.right > bar.chevron_rect.left {
        let alpha = hover_alpha(&bar, Hover::Chevron);
        let a = hover_mix(alpha, tray_open);
        let cx = (bar.chevron_rect.left + bar.chevron_rect.right) / 2;
        if tray_open {
            let btn = RECT {
                left: bar.chevron_rect.left,
                top: height / 2 - px(27),
                right: bar.chevron_rect.right,
                bottom: height / 2 + px(28),
            };
            let glow = RECT {
                left: btn.left - px(4),
                top: btn.top - px(4),
                right: btn.right + px(4),
                bottom: btn.bottom + px(4),
            };
            canvas.blend_round_rect(&glow, px(16), rgb(98, 206, 224), 0.18);
            canvas.blend_round_rect(&btn, px(12), rgb(35, 76, 92), 0.95);
            canvas.stroke_round_rect_aa(&btn, px(12), rgb(100, 206, 224), 1.0);
            canvas.stroke_round_rect_aa(&btn, px(12), rgb(100, 206, 224), 1.0);
        } else {
            paint_rw_tile(
                &mut canvas,
                &bar.chevron_rect,
                bar.chevron_rect.right - bar.chevron_rect.left,
                a,
            );
        }
        glyphs::paint(
            &mut canvas,
            glyphs::CHEVRON,
            cx,
            height / 2,
            px(26),
            th.text,
        );

        // Thin vertical separator between the chevron and the tray cluster.
        let sep_x = bar.chevron_rect.right + px(18);
        canvas.blend_vline(sep_x, height / 2 - px(20), height / 2 + px(22), rgb(255, 255, 255), 0.08);
        canvas.blend_vline(sep_x + px(1), height / 2 - px(20), height / 2 + px(22), rgb(255, 255, 255), 0.15);
    }

    // Quick settings: network and volume in one hoverable group, as on Windows 11.
    {
        let has_bat = st.quick.battery_percent >= 0;
        let alpha = hover_alpha(&bar, Hover::Quick);
        let a = hover_mix(alpha, quick_open);
        if island_mode {
            let tile_w = bar.quick_rect.right - bar.quick_rect.left;
            paint_rw_tile(&mut canvas, &bar.quick_rect, tile_w, a);
        } else {
            let tile_w = (bar.quick_rect.right - bar.quick_rect.left) - px(4);
            paint_tile(&mut canvas, &bar.quick_rect, tile_w, a);
        }
        let cx = (bar.quick_rect.left + bar.quick_rect.right) / 2;
        let gap = px(QUICK_GAP);
        let (net_x, vol_x, bat_bx) = if island_mode {
            (
                bar.quick_rect.left + px(24),
                bar.quick_rect.left + px(71),
                bar.quick_rect.left + px(92),
            )
        } else {
            (
                if has_bat { cx - gap - px(10) } else { cx - gap },
                if has_bat { cx - px(2) } else { cx + gap },
                cx + px(12),
            )
        };
        if st.wifi {
            glyphs::paint(
                &mut canvas,
                glyphs::WIFI,
                net_x,
                height / 2,
                px(if island_mode { 26 } else { 17 }),
                th.text,
            );
        } else {
            glyphs::paint(
                &mut canvas,
                glyphs::ETHERNET,
                net_x,
                height / 2,
                px(if island_mode { 26 } else { 16 }),
                th.text,
            );
        }
        let vol_glyph = if st.quick.muted || (st.quick.audio_ok && st.quick.volume <= 0.001) {
            glyphs::VOLUME_MUTE
        } else {
            glyphs::VOLUME
        };
        glyphs::paint(
            &mut canvas,
            vol_glyph,
            vol_x,
            height / 2,
            px(if island_mode { 26 } else { 16 }),
            th.text,
        );
        if has_bat {
            // Compact Windows 11 battery outline + live charge level.
            let bx = bat_bx;
            let by = height / 2;
            let body = RECT {
                left: bx,
                top: by - px(5),
                right: bx + px(18),
                bottom: by + px(5),
            };
            canvas.stroke_round_rect_aa(&body, px(2), th.text, 0.85);
            let nub = RECT {
                left: body.right,
                top: by - px(2),
                right: body.right + px(2),
                bottom: by + px(2),
            };
            canvas.blend_round_rect(&nub, px(1), th.text, 0.85);
            let pct = st.quick.battery_percent.clamp(0, 100) as f32 / 100.0;
            let fill_w = ((px(14) as f32) * pct).round().max(1.0) as i32;
            let fill = RECT {
                left: body.left + px(2),
                top: body.top + px(2),
                right: body.left + px(2) + fill_w,
                bottom: body.bottom - px(2),
            };
            let fill_col = if st.quick.battery_charging {
                rgb(0x4C, 0xAF, 0x50)
            } else if st.quick.battery_percent <= 15 {
                rgb(0xE8, 0x45, 0x45)
            } else {
                th.text
            };
            canvas.blend_round_rect(&fill, px(1), fill_col, 0.92);
        }
    }

    // Notification bell between quick settings and the clock.
    let unread: usize = st.flyout.groups.iter().map(|g| g.items.len()).sum();
    if bar.bell_rect.right > bar.bell_rect.left {
        let alpha = hover_alpha(&bar, Hover::Bell);
        let a = hover_mix(alpha, bell_flyout_open);
        if island_mode {
            paint_rw_tile(
                &mut canvas,
                &bar.bell_rect,
                bar.bell_rect.right - bar.bell_rect.left,
                a,
            );
        } else {
            paint_tile(&mut canvas, &bar.bell_rect, px(28), a);
        }
        let cx = (bar.bell_rect.left + bar.bell_rect.right) / 2;
        glyphs::paint(
            &mut canvas,
            glyphs::BELL,
            cx,
            height / 2,
            px(if island_mode { 24 } else { 16 }),
            th.text,
        );
        // Bright cyan status dot only when there are unread notifications.
        if unread > 0 {
            glyphs::paint(
                &mut canvas,
                glyphs::DOT,
                cx + px(if island_mode { 9 } else { 6 }),
                height / 2 - px(if island_mode { 11 } else { 7 }),
                px(if island_mode { 8 } else { 6 }),
                rgb(56, 189, 248),
            );
        }
    }

    // Clock and date, formatted with the user's locale settings.
    {
        let alpha = hover_alpha(&bar, Hover::Clock);
        let a = hover_mix(alpha, clock_flyout_open);
        if island_mode {
            let tile_w = (bar.clock_rect.right - bar.clock_rect.left) - px(4);
            let tile_h = px(58);
            let max_w = (bar.clock_rect.right - bar.clock_rect.left).max(px(8));
            let box_w = tile_w.min(max_w).max(px(8));
            let cx = (bar.clock_rect.left + bar.clock_rect.right) / 2;
            let cy = (bar.clock_rect.top + bar.clock_rect.bottom) / 2;
            let r = RECT {
                left: cx - box_w / 2,
                top: cy - tile_h / 2,
                right: cx - box_w / 2 + box_w,
                bottom: cy - tile_h / 2 + tile_h,
            };
            if a > 0.001 {
                canvas.blend_round_rect(&r, px(12), rgb(255, 255, 255), (a * 1.45).clamp(0.0, 0.20));
                canvas.stroke_round_rect_aa(
                    &r,
                    px(12),
                    rgb(255, 255, 255),
                    (a * 2.6).clamp(0.0, 0.45),
                );
            }
        } else {
            paint_tile(
                &mut canvas,
                &bar.clock_rect,
                (bar.clock_rect.right - bar.clock_rect.left) - px(8),
                a,
            );
        }
        let mut now: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut now);
        let clock = format_local_time(&now);
        let date = format_local_date(&now);
        let right = bar.clock_rect.right - px(8);
        if island_mode {
            let font_clock = CreateFontW(
                -(17 * dpi as i32 / 72),
                0,
                0,
                0,
                700,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                6,
                DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
                wide("Segoe UI Variable Display").as_ptr(),
            );
            let font_date = CreateFontW(
                -(14 * dpi as i32 / 72),
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                6,
                DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
                wide("Segoe UI Variable Text").as_ptr(),
            );
            let mut r1 = RECT {
                left: bar.clock_rect.left + px(2),
                top: px(15),
                right,
                bottom: px(43),
            };
            draw_text(dc, &clock, &mut r1, font_clock, th.text, true);
            let mut r2 = RECT {
                left: bar.clock_rect.left + px(2),
                top: px(45),
                right,
                bottom: px(72),
            };
            draw_text(dc, &date, &mut r2, font_date, th.text_dim, true);
            DeleteObject(font_clock as HGDIOBJ);
            DeleteObject(font_date as HGDIOBJ);
        } else {
            let mut r1 = RECT {
                left: bar.clock_rect.left,
                top: px(6),
                right,
                bottom: px(23),
            };
            draw_text(dc, &clock, &mut r1, font_semi, th.text, true);
            let mut r2 = RECT {
                left: bar.clock_rect.left,
                top: px(22),
                right,
                bottom: px(39),
            };
            draw_text(dc, &date, &mut r2, font_sm, th.text_secondary, true);
        }
    }

    // Notification badge on the clock. Windows 11 24H2 removed the standalone
    // bell, so unread notifications are marked on the clock itself.
    {
        if unread > 0 && !island_mode {
            let cx = bar.clock_rect.right - px(5);
            glyphs::paint(&mut canvas, glyphs::DOT, cx, px(9), px(7), th.accent);
        }
    }

    // Show Desktop sliver (Classic/Island) OR AetherOS 3-Capsule Segmented Dock side capsules.
    let mut aether_left_cap = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    let mut aether_right_cap = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    if dock_mode && menubar_mode {
        let tk = crate::macwidgets::tokens();
        let cap_bg = rgb(tk.island_rgb.0, tk.island_rgb.1, tk.island_rgb.2);
        let cap_bcol = if crate::macwidgets::is_blueprint() {
            rgb(245, 158, 11)
        } else {
            rgb(tk.border_rgb.0, tk.border_rgb.1, tk.border_rgb.2)
        };
        let cap_ba = if crate::macwidgets::is_blueprint() { 0.90 } else { tk.border_alpha };
        let accent_c = rgb(tk.accent_rgb.0, tk.accent_rgb.1, tk.accent_rgb.2);

        // Left capsule: [WS1 | WS2 | WS3] workspace pills
        aether_left_cap = bar.taskview_rect;
        if aether_left_cap.right > aether_left_cap.left {
            canvas.blend_round_rect(&aether_left_cap, px(18), cap_bg, tk.island_alpha);
            canvas.blend_hline(
                aether_left_cap.left + px(18),
                aether_left_cap.right - px(18),
                aether_left_cap.top + px(1),
                rgb(255, 255, 255),
                if tk.light { 0.72 } else { 0.22 },
            );
            canvas.stroke_round_rect_aa(&aether_left_cap, px(18), cap_bcol, cap_ba);
            let f_ws = CreateFontW(
                -px(10), 0, 0, 0, 700, 0, 0, 0,
                DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, 6,
                DEFAULT_PITCH as u32, wide("Segoe UI Variable Text Semibold").as_ptr(),
            );
            let of = SelectObject(canvas.dc, f_ws as HGDIOBJ);
            SetBkMode(canvas.dc, TRANSPARENT as i32);
            let pill_w = (aether_left_cap.right - aether_left_cap.left - px(12)) / 3;
            for (wi, lbl) in ["WS1", "WS2", "WS3"].iter().enumerate() {
                let pr = RECT {
                    left: aether_left_cap.left + px(6) + wi as i32 * pill_w,
                    top: aether_left_cap.top + px(7),
                    right: aether_left_cap.left + px(6) + (wi as i32 + 1) * pill_w - px(2),
                    bottom: aether_left_cap.bottom - px(7),
                };
                if wi == ACTIVE_WS.load(std::sync::atomic::Ordering::Relaxed) {
                    canvas.blend_round_rect(&pr, px(8), accent_c, 0.95);
                    SetTextColor(canvas.dc, rgb(12, 14, 18));
                } else {
                    SetTextColor(canvas.dc, tk.text_2);
                }
                let ws = wide(lbl);
                let mut rr = pr;
                DrawTextW(canvas.dc, ws.as_ptr(), (ws.len() - 1) as i32, &mut rr, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX);
            }
            SelectObject(canvas.dc, of);
            DeleteObject(f_ws as HGDIOBJ);
        }

        // Right capsule: [Downloads | Trash]
        let dl = bar.widgets_rect;
        let tr = bar.desktop_rect;
        if dl.right > dl.left && tr.right > tr.left {
            aether_right_cap = RECT {
                left: dl.left - px(6),
                top: dock_pill.top,
                right: tr.right + px(6),
                bottom: dock_pill.bottom,
            };
            canvas.blend_round_rect(&aether_right_cap, px(18), cap_bg, tk.island_alpha);
            canvas.blend_hline(
                aether_right_cap.left + px(18),
                aether_right_cap.right - px(18),
                aether_right_cap.top + px(1),
                rgb(255, 255, 255),
                if tk.light { 0.72 } else { 0.22 },
            );
            canvas.stroke_round_rect_aa(&aether_right_cap, px(18), cap_bcol, cap_ba);

            let dl_a = hover_alpha(&bar, Hover::Widgets);
            let dl_lift = (dl_a * px(5) as f32).round() as i32;
            let dl_draw = RECT { left: dl.left, top: dl.top - dl_lift, right: dl.right, bottom: dl.bottom - dl_lift };
            let dl_badge = RECT {
                left: (dl_draw.left + dl_draw.right) / 2 - px(13),
                top: (dl_draw.top + dl_draw.bottom) / 2 - px(13),
                right: (dl_draw.left + dl_draw.right) / 2 + px(13),
                bottom: (dl_draw.top + dl_draw.bottom) / 2 + px(13),
            };
            canvas.blend_round_rect(&dl_badge, px(8), rgb(14, 165, 233), if dl_a > 0.2 { 0.96 } else { 0.82 });
            let dl_font = CreateFontW(
                -px(15), 0, 0, 0, 600, 0, 0, 0,
                DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, 6,
                DEFAULT_PITCH as u32, wide("Segoe Fluent Icons").as_ptr(),
            );
            let of = SelectObject(canvas.dc, dl_font as HGDIOBJ);
            SetBkMode(canvas.dc, TRANSPARENT as i32);
            SetTextColor(canvas.dc, rgb(255, 255, 255));
            let mut dr = dl_badge;
            let dg = wide("\u{E896}");
            DrawTextW(canvas.dc, dg.as_ptr(), 1, &mut dr, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX);
            SelectObject(canvas.dc, of);
            DeleteObject(dl_font as HGDIOBJ);

            let alpha = hover_alpha(&bar, Hover::Desktop);
            let lift = (alpha * px(5) as f32).round() as i32;
            let tr_draw = RECT { left: tr.left, top: tr.top - lift, right: tr.right, bottom: tr.bottom - lift };
            let ic_font = CreateFontW(
                -px(if alpha > 0.2 { 22 } else { 19 }), 0, 0, 0, 400, 0, 0, 0,
                DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, 6,
                DEFAULT_PITCH as u32, wide("Segoe Fluent Icons").as_ptr(),
            );
            let of = SelectObject(canvas.dc, ic_font as HGDIOBJ);
            SetBkMode(canvas.dc, TRANSPARENT as i32);
            SetTextColor(canvas.dc, if alpha > 0.2 { rgb(255, 255, 255) } else { tk.text_1 });
            let mut rr = tr_draw;
            let g = wide("\u{E74D}");
            DrawTextW(canvas.dc, g.as_ptr(), 1, &mut rr, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX);
            SelectObject(canvas.dc, of);
            DeleteObject(ic_font as HGDIOBJ);
        }
    } else if !island_mode {
        let alpha = hover_alpha(&bar, Hover::Desktop);
        if alpha > 0.01 {
            canvas.blend_vline(bar.desktop_rect.left, px(10), height - px(10), th.bar_top_border, 0.35 * alpha);
            canvas.blend_round_rect(&bar.desktop_rect, 0, th.bar_hover, 0.08 * alpha);
        }
    }

    DeleteObject(font as HGDIOBJ);
    DeleteObject(font_semi as HGDIOBJ);
    DeleteObject(font_sm as HGDIOBJ);

    if island_mode {
        let pills = if left_island.right > left_island.left {
            vec![left_island, dock_pill, right_island]
        } else {
            vec![dock_pill, right_island]
        };
        canvas.apply_multi_pill_mask(&pills, px(6), 255);
    } else if dock_mode && menubar_mode {
        canvas.apply_multi_pill_mask(&[aether_left_cap, dock_pill, aether_right_cap], px(18), 255);
    } else if dock_mode {
        canvas.apply_pill_mask(&dock_pill, px(16), 255);
    } else {
        canvas.apply_shape(0, 255);
    }
    canvas.present(hwnd, window_rect.left, window_rect.top, 255);
}

/// Move a task to a new slot in this bar's order.
pub fn reorder_entries(st: &mut AppState, bar_index: usize, from: usize, to: usize) {
    if from == to {
        return;
    }
    let (pa, pb) = {
        let bar = &mut st.bars[bar_index];
        if from >= bar.entries.len() || to >= bar.entries.len() {
            return;
        }
        let pa = bar.entries[from].pin;
        let pb = bar.entries[to].pin;
        bar.entries.swap(from, to);
        (pa, pb)
    };
    if let (Some(ia), Some(ib)) = (pa, pb) {
        if ia < st.pins.len() && ib < st.pins.len() && ia != ib {
            st.pins.swap(ia, ib);
            // Keep pin indices aligned with the swapped `st.pins` slots.
            for e in &mut st.bars[bar_index].entries {
                if e.pin == Some(ia) {
                    e.pin = Some(ib);
                } else if e.pin == Some(ib) {
                    e.pin = Some(ia);
                }
            }
        }
    }
}

pub unsafe fn activate_entry(st: &mut AppState, bar_index: usize, slot: usize) -> Option<String> {
    let Some(entry) = st.bars[bar_index].entries.get(slot) else {
        return None;
    };
    if entry.tasks.is_empty() {
        // Defer launch until after `with_state` exits so `ShellExecuteW` cannot
        // re-entrantly panic on an active `RefCell` borrow.
        if let Some(pin_index) = entry.pin {
            if let Some(pin) = st.pins.get(pin_index) {
                return Some(pin.path.clone());
            }
        }
        return None;
    }

    if entry.tasks.len() == 1 {
        let hwnd = st.tasks[entry.tasks[0]].hwnd;
        let is_min = IsIconic(hwnd) != 0;
        let fg = GetForegroundWindow();
        let is_fg = fg == hwnd || entry.focused;
        if is_min {
            // Non-blocking restore & focus: avoid synchronous cross-process
            // SetWindowPos(TOPMOST/NOTOPMOST) and AttachThreadInput stalls.
            ShowWindowAsync(hwnd, SW_RESTORE);
            if SetForegroundWindow(hwnd) == 0 {
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOP,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW | SWP_ASYNCWINDOWPOS,
                );
                let _ = SetForegroundWindow(hwnd);
            }
            if let Some(e) = st.bars[bar_index].entries.get_mut(slot) {
                e.focused = true;
            }
        } else if is_fg {
            ShowWindowAsync(hwnd, SW_MINIMIZE);
            if let Some(e) = st.bars[bar_index].entries.get_mut(slot) {
                e.focused = false;
            }
        } else {
            if SetForegroundWindow(hwnd) == 0 {
                let _ = SetWindowPos(
                    hwnd,
                    HWND_TOP,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW | SWP_ASYNCWINDOWPOS,
                );
                let _ = SetForegroundWindow(hwnd);
            }
            if let Some(e) = st.bars[bar_index].entries.get_mut(slot) {
                e.focused = true;
            }
        }
        return None;
    }

    // Several windows: Windows 11 pops up the thumbnail list so you can pick
    // the window you want, rather than silently cycling through them.
    crate::preview::show_entry(st, bar_index, slot);
    None
}

/// Windows hidden by the last "Show desktop" action, so the next press can
/// restore exactly the arrangement the user had before.
static DESKTOP_HIDDEN: std::sync::Mutex<Vec<isize>> = std::sync::Mutex::new(Vec::new());

/// Toggle the desktop: the first press minimises every window, the next one
/// puts them back where they were. Windows 11's Win+D behaves this way.
pub unsafe fn show_desktop(st: &AppState) {
    let mut hidden = DESKTOP_HIDDEN.lock().unwrap_or_else(|e| e.into_inner());
    if !hidden.is_empty() {
        for hwnd in hidden.drain(..) {
            ShowWindow(hwnd as HWND, SW_RESTORE);
        }
        return;
    }
    for task in &st.tasks {
        if IsIconic(task.hwnd) != 0 {
            continue;
        }
        hidden.push(task.hwnd as isize);
        ShowWindow(task.hwnd, SW_MINIMIZE);
    }
}

/// Handle a mouse-down on the bar.
pub unsafe fn on_left_down(hwnd: HWND, st: &mut AppState, bar_index: usize, x: i32, y: i32) {
    let target = hit_test(&st.bars[bar_index], x, y);
    if !matches!(target, Hover::Chevron) {
        crate::jump::dismiss(st);
        crate::tray::dismiss(st);
    }
    match target {
        Hover::Start => crate::start::toggle(st, bar_index),
        Hover::Search => crate::search::toggle(st, bar_index),
        Hover::TaskView => {
            if st.dock_mode && st.menubar_mode {
                let tv = st.bars[bar_index].taskview_rect;
                let mut pt: POINT = std::mem::zeroed();
                if GetCursorPos(&mut pt) != 0 && ScreenToClient(hwnd, &mut pt) != 0 && tv.right > tv.left {
                    let pill_w = ((tv.right - tv.left - 12) / 3).max(1);
                    let target = (((pt.x - tv.left - 6).max(0)) / pill_w).clamp(0, 2) as usize;
                    let cur = ACTIVE_WS.swap(target, std::sync::atomic::Ordering::Relaxed);
                    if target != cur {
                        let step = if target > cur { 1 } else { -1 };
                        for _ in 0..(target as i32 - cur as i32).abs() {
                            crate::taskview::step_desktop(st, step);
                        }
                        InvalidateRect(hwnd, null_mut(), FALSE);
                    } else {
                        crate::taskview::toggle(st, bar_index);
                    }
                } else {
                    crate::taskview::toggle(st, bar_index);
                }
            } else {
                crate::taskview::toggle(st, bar_index);
            }
        }
        Hover::Widgets => {
            if st.island_mode {
                let bar = &st.bars[bar_index];
                let wr = bar.widgets_rect;
                let sc = bar.scale;
                let px = |v: i32| -> i32 { (v as f64 * sc).round() as i32 };
                let mut pt = POINT { x: 0, y: 0 };
                GetCursorPos(&mut pt);
                ScreenToClient(bar.hwnd, &mut pt);
                let browsers = ensure_quick_browsers();
                let count = browsers.len().min(3);
                let mut hit_idx: Option<usize> = None;
                for idx in 0..count {
                    let r = browser_slot_rect(&wr, sc, idx, count);
                    if pt.x >= r.left && pt.x < r.right {
                        hit_idx = Some(idx);
                        break;
                    }
                }
                if let Some(idx) = hit_idx {
                    let bpath = &browsers[idx].0;
                    let bname = std::path::Path::new(bpath)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .map(|s| s.to_ascii_lowercase())
                        .unwrap_or_default();
                    let found_hwnd = st.tasks.iter().find_map(|t| {
                        let tname = std::path::Path::new(&t.path)
                            .file_name()
                            .and_then(|s| s.to_str())
                            .map(|s| s.to_ascii_lowercase())
                            .unwrap_or_default();
                        if !bname.is_empty() && tname == bname && IsWindow(t.hwnd) != 0 {
                            Some(t.hwnd)
                        } else {
                            None
                        }
                    });
                    if let Some(target) = found_hwnd {
                        if target == GetForegroundWindow() && IsIconic(target) == 0 {
                            ShowWindow(target, SW_MINIMIZE);
                        } else {
                            if IsIconic(target) != 0 {
                                ShowWindow(target, SW_RESTORE);
                            }
                            SetForegroundWindow(target);
                        }
                    } else {
                        launch(bpath);
                    }
                }
            } else if st.dock_mode && st.menubar_mode {
                if let Ok(profile) = std::env::var("USERPROFILE") {
                    let target = format!("{}\\Downloads", profile);
                    if let Some(p) = std::env::current_exe()
                        .ok()
                        .and_then(|e| e.parent().map(|d| d.join("winrust-explorer.exe")))
                        .filter(|p| p.exists())
                    {
                        let _ = std::process::Command::new(p).arg(target).spawn();
                    } else {
                        let _ = std::process::Command::new("explorer.exe").arg(target).spawn();
                    }
                }
            } else {
                crate::widgets::toggle(st, bar_index);
            }
        }
        Hover::Chevron => {
            crate::jump::dismiss(st);
            if st.tray.visible {
                crate::tray::dismiss(st);
            } else {
                // Harvesting live tray icons queries the shell, so it runs
                // outside the state borrow once this handler returns.
                st.tray_toggle = Some(bar_index);
            }
        }
        Hover::InlineTray(i) => {
            if let Some(item) = st.inline_tray.get(i) {
                // Forwarding the click to the shell's own button queries UI
                // Automation, so it runs outside the state borrow.
                st.inline_tray_invoke = Some((item.name.clone(), i));
            }
        }
        Hover::Quick => crate::quick::toggle(st, bar_index),
        Hover::Clock => flyout::toggle_flyout(st, bar_index, false),
        Hover::Bell => flyout::toggle_flyout(st, bar_index, true),
        Hover::Focus => {
            let was_running = FOCUS_RUNNING.load(Ordering::Relaxed);
            if was_running {
                FOCUS_RUNNING.store(false, Ordering::Relaxed);
            } else {
                FOCUS_END_MS.store(GetTickCount64() + 25 * 60 * 1000, Ordering::Relaxed);
                FOCUS_RUNNING.store(true, Ordering::Relaxed);
            }
            if let Some(b) = st.bars.get(bar_index) {
                if !b.hwnd.is_null() {
                    InvalidateRect(b.hwnd, null_mut(), FALSE);
                }
            }
        }
        Hover::Desktop => {
            if st.island_mode {
                crate::shelf::toggle();
            } else if st.dock_mode && st.menubar_mode {
                let _ = std::process::Command::new("explorer.exe")
                    .arg("shell:RecycleBinFolder")
                    .spawn();
            } else {
                show_desktop(st);
            }
        }
        Hover::Entry(slot) => {
            st.bars[bar_index].drag = Some(Drag {
                kind: DragKind::Entry,
                from: slot,
                to: slot,
            });
            let _ = SetCapture(hwnd);
        }
        Hover::None => {}
    }
}

/// Mouse move: hover tracking plus live drag reordering. Returns true only
/// when the hover target or the entry order actually changed, so the caller
/// can skip the expensive layered-window repaint on every pointer sample.
pub unsafe fn on_mouse_move(st: &mut AppState, bar_index: usize, x: i32, y: i32) -> bool {
    let target = hit_test(&st.bars[bar_index], x, y);
    let mut changed = false;

    if st.bars[bar_index].hover != target {
        st.bars[bar_index].hover = target;
        preview::hover_changed(st, bar_index, target);
        changed = true;
    }

    // Left-wing browser slots share one hover target, so track the individual
    // slot as well to drive per-icon Dock magnification.
    let new_bh: i32 = if st.island_mode && matches!(target, Hover::Widgets) {
        let bar = &st.bars[bar_index];
        let count = ensure_quick_browsers().len().min(3);
        let mut found = -1;
        for idx in 0..count {
            let r = browser_slot_rect(&bar.widgets_rect, bar.scale, idx, count);
            if x >= r.left && x < r.right {
                found = idx as i32;
                break;
            }
        }
        found
    } else {
        -1
    };
    if st.bars[bar_index].browser_hover != new_bh {
        st.bars[bar_index].browser_hover = new_bh;
        changed = true;
    }

    if let Some(drag) = st.bars[bar_index].drag {
        if let Hover::Entry(slot) = target {
            if slot != drag.to {
                reorder_entries(st, bar_index, drag.to, slot);
                if let Some(d) = st.bars[bar_index].drag.as_mut() {
                    d.to = slot;
                }
                changed = true;
            }
        }
    }
    changed
}

/// Open files dropped onto a taskbar app button using that app's executable.
pub unsafe fn on_drop_files(
    st: &AppState,
    bar_index: usize,
    hdrop: windows_sys::Win32::UI::Shell::HDROP,
) {
    use windows_sys::Win32::UI::Shell::{DragFinish, DragQueryFileW, DragQueryPoint, ShellExecuteW};
    let mut pt = POINT { x: 0, y: 0 };
    DragQueryPoint(hdrop, &mut pt);
    let count = DragQueryFileW(hdrop, u32::MAX, null_mut(), 0);
    let mut files = Vec::new();
    for i in 0..count {
        let len = DragQueryFileW(hdrop, i, null_mut(), 0);
        if len > 0 {
            let mut buf = vec![0u16; (len + 1) as usize];
            DragQueryFileW(hdrop, i, buf.as_mut_ptr(), len + 1);
            files.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
    }
    DragFinish(hdrop);
    if files.is_empty() {
        return;
    }
    let Some(bar) = st.bars.get(bar_index) else {
        return;
    };
    let Hover::Entry(slot) = hit_test(bar, pt.x, pt.y) else {
        return;
    };
    let Some(entry) = bar.entries.get(slot) else {
        return;
    };
    let app_path = entry
        .pin
        .and_then(|pi| st.pins.get(pi))
        .map(|p| p.path.clone())
        .or_else(|| {
            entry
                .tasks
                .first()
                .and_then(|&ti| st.tasks.get(ti))
                .map(|t| t.path.clone())
        });
    let Some(exe) = app_path.filter(|s| !s.is_empty()) else {
        return;
    };
    let args = files
        .iter()
        .map(|f| format!("\"{}\"", f))
        .collect::<Vec<_>>()
        .join(" ");
    ShellExecuteW(
        null_mut(),
        wide("open").as_ptr(),
        wide(&exe).as_ptr(),
        wide(&args).as_ptr(),
        std::ptr::null(),
        SW_SHOWNORMAL,
    );
}

pub unsafe fn on_middle_down(st: &mut AppState, bar_index: usize, x: i32, y: i32) {
    let hit = hit_test(&st.bars[bar_index], x, y);
    if matches!(hit, Hover::Quick) {
        crate::quick::toggle_mute(st);
        return;
    }
    let Hover::Entry(slot) = hit else {
        return;
    };
    let Some(entry) = st.bars[bar_index].entries.get(slot) else {
        return;
    };
    if let Some(pin_index) = entry.pin {
        if let Some(pin) = st.pins.get(pin_index) {
            launch(&pin.path);
            return;
        }
    }
    if let Some(&task_idx) = entry.tasks.first() {
        if let Some(task) = st.tasks.get(task_idx) {
            if !task.path.is_empty() {
                launch(&task.path);
            }
        }
    }
}

pub unsafe fn on_left_up(st: &mut AppState, bar_index: usize, x: i32, y: i32) -> Option<String> {
    let dragged = st.bars[bar_index].drag.take();
    ReleaseCapture();
    let mut deferred = None;
    if let Some(drag) = dragged {
        if drag.kind == DragKind::Entry {
            let same = hit_test(&st.bars[bar_index], x, y);
            if let Hover::Entry(slot) = same {
                if slot == drag.from {
                    deferred = activate_entry(st, bar_index, slot);
                }
            }
            if drag.to != drag.from {
                st.save_pins();
            }
        }
    }
    deferred
}
