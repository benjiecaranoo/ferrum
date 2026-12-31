//! macOS-style Top Menu Bar (`28px` translucent frosted glass strip across the
//! top of the primary monitor):
//!   Left:  Ferrum menu (`About`, `Settings`, `Store`, `Sleep`, `Restart`, `Shut Down`, `Lock`),
//!          live bold Active App Name, subtle `File  Edit  View  Window  Help`
//!   Right: Control Center toggle (Quick Settings), Spotlight toggle (Search),
//!          live macOS-format date & clock (`Thu Dec 31  11:26 AM`).

use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::canvas::Canvas;
use crate::state::{try_with_state, AppState};
use crate::util::*;

pub const BAR_H: i32 = 28;
const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_TICK: usize = 0x99;

const HOV_NONE: i32 = 0;
const HOV_LOGO: i32 = 1;
const HOV_CONTROL: i32 = 2;
const HOV_SPOTLIGHT: i32 = 3;
const HOV_CLOCK: i32 = 4;
const HOV_MISSION: i32 = 5;
const HOV_WIFI: i32 = 6;
const HOV_BLUEPRINT: i32 = 7;
const HOV_THEME: i32 = 8;
const HOV_FILE: i32 = 10;
const HOV_EDIT: i32 = 11;
const HOV_VIEW: i32 = 12;
const HOV_GO: i32 = 15;
const HOV_WINDOW: i32 = 13;
const HOV_HELP: i32 = 14;

const MENU_ITEMS: [(i32, &str); 6] = [
    (HOV_FILE, "File"),
    (HOV_EDIT, "Edit"),
    (HOV_VIEW, "View"),
    (HOV_GO, "Go"),
    (HOV_WINDOW, "Window"),
    (HOV_HELP, "Help"),
];

fn measure_text_px(text: &str, bold: bool) -> i32 {
    unsafe {
        let dc = GetDC(null_mut());
        let font = make_font(13, if bold { 700 } else { 400 }, "Segoe UI Variable Text");
        let old = SelectObject(dc, font as HGDIOBJ);
        let ws = wide(text);
        let mut sz = SIZE { cx: 0, cy: 0 };
        GetTextExtentPoint32W(dc, ws.as_ptr(), (ws.len() - 1) as i32, &mut sz);
        SelectObject(dc, old);
        DeleteObject(font as HGDIOBJ);
        ReleaseDC(null_mut(), dc);
        sz.cx
    }
}

fn menu_rects(active_app: &str) -> [(i32, &'static str, RECT); 6] {
    let app_w = measure_text_px(active_app, true).clamp(32, 160);
    let mut mx = 46 + app_w + 16;
    let mut out = [(0, "", RECT { left: 0, top: 0, right: 0, bottom: 0 }); 6];
    for (idx, (id, lbl)) in MENU_ITEMS.iter().enumerate() {
        let mw = measure_text_px(lbl, false) + 18;
        out[idx] = (*id, *lbl, RECT { left: mx, top: 3, right: mx + mw, bottom: BAR_H - 3 });
        mx += mw + 2;
    }
    out
}

pub struct MenuBarState {
    pub hwnd: HWND,
    pub visible: bool,
    pub hover: i32,
    pub active_app: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub backdrop: Option<Vec<u8>>,
    pub backdrop_age: u32,
}

impl Default for MenuBarState {
    fn default() -> Self {
        Self {
            hwnd: null_mut(),
            visible: false,
            hover: HOV_NONE,
            active_app: "Finder".to_string(),
            x: 0,
            y: 0,
            w: 1920,
            h: BAR_H,
            backdrop: None,
            backdrop_age: 0,
        }
    }
}

pub unsafe fn create(hinstance: HINSTANCE) -> HWND {
    let cls = wide("FerrumMacMenuBar");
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

    let sx = GetSystemMetrics(SM_CXSCREEN).max(640);
    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_NOACTIVATE,
        cls.as_ptr(),
        wide("Ferrum Menu Bar").as_ptr(),
        WS_POPUP,
        0,
        0,
        sx,
        BAR_H,
        null_mut(),
        null_mut(),
        hinstance,
        null_mut(),
    );
    if !hwnd.is_null() {
        SetTimer(hwnd, TIMER_TICK, 1000, None);
    }
    hwnd
}

pub fn set_visible(st: &mut AppState, show: bool) {
    let hwnd = st.menubar.hwnd;
    if hwnd.is_null() {
        return;
    }
    st.menubar.visible = show;
    unsafe {
        if show {
            let sx = GetSystemMetrics(SM_CXSCREEN).max(640);
            st.menubar.x = 0;
            st.menubar.y = 0;
            st.menubar.w = sx;
            st.menubar.h = BAR_H;
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                sx,
                BAR_H,
                SWP_SHOWWINDOW | SWP_NOACTIVATE,
            );
            paint(st);
        } else {
            ShowWindow(hwnd, SW_HIDE);
        }
    }
}

pub fn update_active_app(st: &mut AppState) -> bool {
    let fg = unsafe { GetForegroundWindow() };
    if fg.is_null() {
        return false;
    }
    let next = st
        .tasks
        .iter()
        .find(|t| t.hwnd == fg)
        .and_then(|t| {
            std::path::Path::new(&t.path)
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
        })
        .map(|s| match s.to_ascii_lowercase().as_str() {
            "winrust-explorer" | "explorer" => "Finder".to_string(),
            "winrust-settings" => "System Settings".to_string(),
            "winrust-store" => "App Store".to_string(),
            "winrust-taskmgr" => "Activity Monitor".to_string(),
            "winrust-notepad" => "Notes".to_string(),
            "winrust-viewer" => "Photos".to_string(),
            "winrust-calc" => "Calculator".to_string(),
            "winrust-clock" => "Clock".to_string(),
            "winrust-cleaner" => "Cleaner".to_string(),
            "msedge" => "Microsoft Edge".to_string(),
            "chrome" => "Chrome".to_string(),
            "brave" => "Brave".to_string(),
            _ => s,
        })
        .unwrap_or_else(|| "Finder".to_string());
    if st.menubar.active_app != next {
        st.menubar.active_app = next;
        true
    } else {
        false
    }
}

fn right_rects(w: i32) -> (RECT, RECT, RECT, RECT, RECT, RECT, RECT) {
    let clock = RECT { left: w - 154, top: 2, right: w - 8, bottom: BAR_H - 2 };
    let spotlight = RECT { left: w - 186, top: 2, right: w - 158, bottom: BAR_H - 2 };
    let control = RECT { left: w - 218, top: 2, right: w - 190, bottom: BAR_H - 2 };
    let wifi = RECT { left: w - 250, top: 2, right: w - 222, bottom: BAR_H - 2 };
    let theme = RECT { left: w - 282, top: 2, right: w - 254, bottom: BAR_H - 2 };
    let mission = RECT { left: w - 314, top: 2, right: w - 286, bottom: BAR_H - 2 };
    let blueprint = RECT { left: w - 394, top: 4, right: w - 320, bottom: BAR_H - 4 };
    (blueprint, mission, theme, wifi, control, spotlight, clock)
}

fn hit_test(w: i32, active_app: &str, x: i32, y: i32) -> i32 {
    if y < 0 || y >= BAR_H {
        return HOV_NONE;
    }
    if x >= 6 && x < 42 {
        return HOV_LOGO;
    }
    for (id, _, r) in menu_rects(active_app) {
        if x >= r.left && x < r.right {
            return id;
        }
    }
    let (blueprint, mission, theme, wifi, control, spotlight, clock) = right_rects(w);
    if x >= clock.left && x < clock.right {
        return HOV_CLOCK;
    }
    if x >= spotlight.left && x < spotlight.right {
        return HOV_SPOTLIGHT;
    }
    if x >= control.left && x < control.right {
        return HOV_CONTROL;
    }
    if x >= wifi.left && x < wifi.right {
        return HOV_WIFI;
    }
    if x >= theme.left && x < theme.right {
        return HOV_THEME;
    }
    if x >= mission.left && x < mission.right {
        return HOV_MISSION;
    }
    if x >= blueprint.left && x < blueprint.right {
        return HOV_BLUEPRINT;
    }
    HOV_NONE
}

fn format_mac_clock() -> String {
    unsafe {
        let mut now: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut now);
        let wd = match now.wDayOfWeek {
            0 => "Sun",
            1 => "Mon",
            2 => "Tue",
            3 => "Wed",
            4 => "Thu",
            5 => "Fri",
            _ => "Sat",
        };
        let mo = match now.wMonth {
            1 => "Jan",
            2 => "Feb",
            3 => "Mar",
            4 => "Apr",
            5 => "May",
            6 => "Jun",
            7 => "Jul",
            8 => "Aug",
            9 => "Sep",
            10 => "Oct",
            11 => "Nov",
            _ => "Dec",
        };
        let h24 = now.wHour;
        let ampm = if h24 >= 12 { "PM" } else { "AM" };
        let h12 = match h24 % 12 {
            0 => 12,
            h => h,
        };
        format!("{} {} {}  {}:{:02} {}", wd, mo, now.wDay, h12, now.wMinute, ampm)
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
        6, // CLEARTYPE_NATURAL_QUALITY
        DEFAULT_PITCH as u32,
        wide(face).as_ptr(),
    )
}

unsafe fn draw_txt(dc: HDC, text: &str, r: &RECT, font: HFONT, col: u32, flags: u32) {
    let of = SelectObject(dc, font as HGDIOBJ);
    SetTextColor(dc, col);
    SetBkMode(dc, TRANSPARENT as i32);
    let w = wide(text);
    let mut rr = *r;
    DrawTextW(dc, w.as_ptr(), w.len() as i32 - 1, &mut rr, flags | DT_NOPREFIX);
    SelectObject(dc, of);
}

pub unsafe fn paint(st: &mut AppState) {
    let hwnd = st.menubar.hwnd;
    if hwnd.is_null() || !st.menubar.visible {
        return;
    }
    let w = st.menubar.w.max(640);
    let h = st.menubar.h.max(BAR_H);
    let Some(mut canvas) = Canvas::new(w, h) else {
        return;
    };
    let th = crate::theme::current();
    let _rc_pal = crate::theme::rim_colors();

    // Authentic macOS Sonoma translucent frosted glass menu bar
    let bg_tint = if th.light {
        (246u8, 247u8, 250u8)
    } else {
        (22u8, 24u8, 30u8)
    };
    let alpha = if th.light { 0.78 } else { 0.64 };
    st.menubar.backdrop_age = st.menubar.backdrop_age.saturating_add(1);
    if st.menubar.backdrop.is_none() || st.menubar.backdrop_age > 30 {
        st.menubar.backdrop = crate::canvas::capture_blurred(0, 0, w, h, 14);
        st.menubar.backdrop_age = 0;
    }
    if let Some(blurred) = &st.menubar.backdrop {
        canvas.blit_tinted(blurred, bg_tint, alpha);
    } else {
        fill_panel(
            canvas.dc,
            &RECT { left: 0, top: 0, right: w, bottom: h },
            rgb(bg_tint.0, bg_tint.1, bg_tint.2),
        );
    }
    canvas.blend_hline(0, w, 0, rgb(255, 255, 255), if th.light { 0.40 } else { 0.12 });
    canvas.blend_hline(0, w, h - 1, if th.light { rgb(0, 0, 0) } else { rgb(255, 255, 255) }, if th.light { 0.10 } else { 0.16 });

    let f_logo = make_font(14, 700, "Segoe UI Variable Display");
    let f_bold = make_font(13, 700, "Segoe UI Variable Text");
    let f_ui = make_font(13, 400, "Segoe UI Variable Text");
    let f_ic = make_font(13, 400, "Segoe Fluent Icons");

    let hov_fill = if th.light { rgb(0, 0, 0) } else { rgb(255, 255, 255) };
    let hov_a = if th.light { 0.08 } else { 0.14 };

    // Left: sleek crisp white macOS-style emblem
    let logo_r = RECT { left: 8, top: 3, right: 40, bottom: h - 3 };
    if st.menubar.hover == HOV_LOGO {
        canvas.blend_round_rect(&logo_r, 5, hov_fill, hov_a);
    }
    draw_txt(canvas.dc, "\u{E700}", &logo_r, f_ic, th.text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

    // Active app name (bold) + subtle macOS menu hints
    let app_r = RECT { left: 48, top: 0, right: 200, bottom: h };
    draw_txt(
        canvas.dc,
        &st.menubar.active_app,
        &app_r,
        f_bold,
        th.text,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
    );
    for (id, lbl, mr) in menu_rects(&st.menubar.active_app) {
        if st.menubar.hover == id {
            canvas.blend_round_rect(&mr, 6, hov_fill, hov_a);
        }
        draw_txt(canvas.dc, lbl, &mr, f_ui, th.text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
    }

    // Right: Blueprint pill, Mission Control, Light/Dark, Wi-Fi, Control Center, Spotlight, Clock
    let (blueprint, mission, theme, wifi, control, spotlight, clock) = right_rects(w);
    let bp_on = crate::macwidgets::is_blueprint();
    let bp_bg = if bp_on {
        rgb(239, 68, 68)
    } else if st.menubar.hover == HOV_BLUEPRINT {
        rgb(37, 99, 235)
    } else {
        rgb(37, 99, 235)
    };
    let bp_a = if bp_on { 0.90 } else if st.menubar.hover == HOV_BLUEPRINT { 0.35 } else { 0.20 };
    canvas.blend_round_rect(&blueprint, 5, bp_bg, bp_a);
    canvas.stroke_round_rect_aa(&blueprint, 5, if bp_on { rgb(252, 165, 165) } else { rgb(96, 165, 250) }, 0.55);
    let f_bp = make_font(10, 700, "Consolas");
    draw_txt(canvas.dc, "Blueprint", &blueprint, f_bp, if bp_on || !th.light { rgb(255, 255, 255) } else { rgb(29, 78, 216) }, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
    DeleteObject(f_bp as HGDIOBJ);
    if bp_on {
        canvas.blend_hline(0, w, h - 1, rgb(239, 68, 68), 0.90);
    }

    if st.menubar.hover == HOV_MISSION {
        canvas.blend_round_rect(&mission, 6, hov_fill, hov_a);
    }
    // Draw authentic 3-window macOS Mission Control icon (never missing glyph)
    {
        let mx = (mission.left + mission.right) / 2;
        let my = (mission.top + mission.bottom) / 2;
        canvas.stroke_round_rect_aa(&RECT { left: mx - 7, top: my - 5, right: mx - 1, bottom: my - 1 }, 1, th.text, 0.92);
        canvas.stroke_round_rect_aa(&RECT { left: mx + 1, top: my - 5, right: mx + 7, bottom: my - 1 }, 1, th.text, 0.92);
        canvas.stroke_round_rect_aa(&RECT { left: mx - 5, top: my + 1, right: mx + 5, bottom: my + 5 }, 1, th.text, 0.92);
    }

    if st.menubar.hover == HOV_THEME {
        canvas.blend_round_rect(&theme, 6, hov_fill, hov_a);
    }
    draw_txt(canvas.dc, if th.light { "\u{E708}" } else { "\u{E706}" }, &theme, f_ic, th.text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

    if st.menubar.hover == HOV_WIFI {
        canvas.blend_round_rect(&wifi, 6, hov_fill, hov_a);
    }
    draw_txt(canvas.dc, "\u{E701}", &wifi, f_ic, th.text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

    if st.menubar.hover == HOV_CONTROL {
        canvas.blend_round_rect(&control, 6, hov_fill, hov_a);
    }
    // Draw authentic macOS dual-pill Control Center icon
    {
        let cx = (control.left + control.right) / 2;
        let cy = (control.top + control.bottom) / 2;
        canvas.stroke_round_rect_aa(&RECT { left: cx - 7, top: cy - 5, right: cx + 7, bottom: cy - 1 }, 2, th.text, 0.92);
        canvas.blend_round_rect(&RECT { left: cx + 2, top: cy - 4, right: cx + 5, bottom: cy - 2 }, 2, th.text, 0.95);
        canvas.stroke_round_rect_aa(&RECT { left: cx - 7, top: cy + 1, right: cx + 7, bottom: cy + 5 }, 2, th.text, 0.92);
        canvas.blend_round_rect(&RECT { left: cx - 5, top: cy + 2, right: cx - 2, bottom: cy + 4 }, 2, th.text, 0.95);
    }

    if st.menubar.hover == HOV_SPOTLIGHT {
        canvas.blend_round_rect(&spotlight, 5, hov_fill, hov_a);
    }
    draw_txt(canvas.dc, "\u{E721}", &spotlight, f_ic, th.text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

    if st.menubar.hover == HOV_CLOCK {
        canvas.blend_round_rect(&clock, 5, hov_fill, hov_a);
    }
    let clk = format_mac_clock();
    draw_txt(canvas.dc, &clk, &clock, f_ui, th.text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

    DeleteObject(f_logo as HGDIOBJ);
    DeleteObject(f_bold as HGDIOBJ);
    DeleteObject(f_ui as HGDIOBJ);
    DeleteObject(f_ic as HGDIOBJ);

    canvas.apply_shape(0, 240);
    canvas.present(hwnd, 0, 0, 255);
}

unsafe fn send_hotkey(mods: &[u16], vk: u16) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    };
    let mut inputs: Vec<INPUT> = Vec::with_capacity((mods.len() + 1) * 2);
    for &m in mods {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: m, wScan: 0, dwFlags: 0, time: 0, dwExtraInfo: 0 } },
        });
    }
    inputs.push(INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: 0, dwFlags: 0, time: 0, dwExtraInfo: 0 } },
    });
    inputs.push(INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: 0, dwFlags: KEYEVENTF_KEYUP, time: 0, dwExtraInfo: 0 } },
    });
    for &m in mods.iter().rev() {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: m, wScan: 0, dwFlags: KEYEVENTF_KEYUP, time: 0, dwExtraInfo: 0 } },
        });
    }
    SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32);
}

unsafe fn show_app_menu(owner: HWND, which: i32, _left_x: i32) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    match which {
        HOV_FILE => {
            AppendMenuW(menu, MF_STRING, 101, wide("New Finder Window").as_ptr());
            AppendMenuW(menu, MF_STRING, 102, wide("New Terminal Window").as_ptr());
            AppendMenuW(menu, MF_STRING, 103, wide("Take Screenshot…").as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
            AppendMenuW(menu, MF_STRING, 104, wide("Close Active Window\tAlt+F4").as_ptr());
        }
        HOV_EDIT => {
            AppendMenuW(menu, MF_STRING, 201, wide("Cut\tCtrl+X").as_ptr());
            AppendMenuW(menu, MF_STRING, 202, wide("Copy\tCtrl+C").as_ptr());
            AppendMenuW(menu, MF_STRING, 203, wide("Paste\tCtrl+V").as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
            AppendMenuW(menu, MF_STRING, 204, wide("Select All\tCtrl+A").as_ptr());
            AppendMenuW(menu, MF_STRING, 205, wide("Emoji & Symbols\tWin+.").as_ptr());
        }
        HOV_VIEW => {
            AppendMenuW(menu, MF_STRING, 301, wide("Cycle Edge Rim Preset").as_ptr());
            AppendMenuW(menu, MF_STRING, 302, wide("Spotlight Search\tWin+S").as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
            AppendMenuW(menu, MF_STRING, 303, wide("Open Control Center").as_ptr());
            AppendMenuW(menu, MF_STRING, 304, wide("Open Notification Center").as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
            let bp_flag = if crate::macwidgets::is_blueprint() { MF_CHECKED } else { 0 };
            AppendMenuW(menu, MF_STRING | bp_flag, 305, wide("Toggle Blueprint Overlay").as_ptr());
        }
        HOV_GO => {
            AppendMenuW(menu, MF_STRING, 601, wide("Recents / Home").as_ptr());
            AppendMenuW(menu, MF_STRING, 602, wide("Desktop").as_ptr());
            AppendMenuW(menu, MF_STRING, 603, wide("Documents").as_ptr());
            AppendMenuW(menu, MF_STRING, 604, wide("Downloads").as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
            AppendMenuW(menu, MF_STRING, 605, wide("Applications / Store").as_ptr());
        }
        HOV_WINDOW => {
            AppendMenuW(menu, MF_STRING, 401, wide("Mission Control\tWin+Tab").as_ptr());
            AppendMenuW(menu, MF_STRING, 402, wide("Show Desktop\tWin+D").as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
            AppendMenuW(menu, MF_STRING, 403, wide("Tile Window Left\tWin+Left").as_ptr());
            AppendMenuW(menu, MF_STRING, 404, wide("Tile Window Right\tWin+Right").as_ptr());
            AppendMenuW(menu, MF_STRING, 405, wide("Maximize Window\tWin+Up").as_ptr());
        }
        HOV_HELP => {
            AppendMenuW(menu, MF_STRING, 501, wide("Ferrum Settings").as_ptr());
            AppendMenuW(menu, MF_STRING, 502, wide("Activity Monitor").as_ptr());
            AppendMenuW(menu, MF_STRING, 503, wide("Ferrum Cleaner").as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
            AppendMenuW(menu, MF_STRING, 504, wide("About This PC").as_ptr());
        }
        _ => {
            DestroyMenu(menu);
            return;
        }
    }

    let cmd = crate::menu::track_popup_menu(owner, menu, false);
    match cmd {
        101 => crate::launch_winrust_explorer(),
        102 => {
            let _ = std::process::Command::new("wt.exe").spawn()
                .or_else(|_| std::process::Command::new("powershell.exe").spawn());
        }
        103 => { crate::snip::start(); }
        104 => send_hotkey(&[0x12], 0x73), // Alt+F4
        201 => send_hotkey(&[0x11], b'X' as u16),
        202 => send_hotkey(&[0x11], b'C' as u16),
        203 => send_hotkey(&[0x11], b'V' as u16),
        204 => send_hotkey(&[0x11], b'A' as u16),
        205 => send_hotkey(&[0x5B], 0xBE), // Win+.
        301 => {
            let cur = crate::theme::current_rim_name();
            let next = match cur.as_str() {
                "rust" => "ice",
                "ice" => "gold",
                "gold" => "emerald",
                _ => "rust",
            };
            crate::theme::set_rim_preset(next);
            let _ = try_with_state(|st| {
                for b in &st.bars {
                    if !b.hwnd.is_null() {
                        InvalidateRect(b.hwnd, null_mut(), FALSE);
                    }
                }
                paint(st);
            });
        }
        302 => { let _ = try_with_state(|st| crate::search::toggle(st, 0)); }
        303 => { let _ = try_with_state(|st| crate::quick::toggle(st, 0)); }
        304 => { let _ = try_with_state(|st| crate::flyout::toggle_flyout(st, 0)); }
        305 => {
            crate::macwidgets::toggle_blueprint();
            let desk = FindWindowW(wide("FerrumDesktop").as_ptr(), null_mut());
            if !desk.is_null() {
                InvalidateRect(desk, null_mut(), FALSE);
            }
            let _ = try_with_state(|st| paint(st));
        }
        401 => { let _ = try_with_state(|st| crate::taskview::toggle(st, 0)); }
        402 => send_hotkey(&[0x5B], b'D' as u16), // Win+D
        403 => send_hotkey(&[0x5B], 0x25), // Win+Left
        404 => send_hotkey(&[0x5B], 0x27), // Win+Right
        405 => send_hotkey(&[0x5B], 0x26), // Win+Up
        501 => open_settings(Some("ferrum")),
        502 => {
            if let Some(p) = std::env::current_exe()
                .ok()
                .and_then(|e| e.parent().map(|d| d.join("winrust-taskmgr.exe")))
                .filter(|p| p.exists())
            {
                let _ = std::process::Command::new(p).spawn();
            }
        }
        503 => {
            if let Some(p) = std::env::current_exe()
                .ok()
                .and_then(|e| e.parent().map(|d| d.join("winrust-cleaner.exe")))
                .filter(|p| p.exists())
            {
                let _ = std::process::Command::new(p).spawn();
            }
        }
        504 => open_settings(Some("about")),
        601 => crate::launch_winrust_explorer(),
        602..=604 => {
            let sub = match cmd {
                602 => "Desktop",
                603 => "Documents",
                _ => "Downloads",
            };
            if let Ok(profile) = std::env::var("USERPROFILE") {
                let target = format!("{}\\{}", profile, sub);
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
        }
        605 => {
            if let Some(p) = std::env::current_exe()
                .ok()
                .and_then(|e| e.parent().map(|d| d.join("winrust-store.exe")))
                .filter(|p| p.exists())
            {
                let _ = std::process::Command::new(p).spawn();
            }
        }
        _ => {}
    }
}

unsafe fn show_ferrum_menu(owner: HWND) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    AppendMenuW(menu, MF_STRING, 1, wide("About This PC").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(menu, MF_STRING, 2, wide("System Settings…").as_ptr());
    AppendMenuW(menu, MF_STRING, 3, wide("Ferrum Store").as_ptr());
    AppendMenuW(menu, MF_STRING, 4, wide("Activity Monitor").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(menu, MF_STRING, 5, wide("Sleep").as_ptr());
    AppendMenuW(menu, MF_STRING, 6, wide("Restart…").as_ptr());
    AppendMenuW(menu, MF_STRING, 7, wide("Shut Down…").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(menu, MF_STRING, 8, wide("Lock Screen").as_ptr());

    let cmd = crate::menu::track_popup_menu(owner, menu, false);
    match cmd {
        1 => open_settings(Some("about")),
        2 => open_settings(Some("ferrum")),
        3 => {
            if let Some(p) = std::env::current_exe()
                .ok()
                .and_then(|e| e.parent().map(|d| d.join("winrust-store.exe")))
                .filter(|p| p.exists())
            {
                let _ = std::process::Command::new(p).spawn();
            }
        }
        4 => {
            if let Some(p) = std::env::current_exe()
                .ok()
                .and_then(|e| e.parent().map(|d| d.join("winrust-taskmgr.exe")))
                .filter(|p| p.exists())
            {
                let _ = std::process::Command::new(p).spawn();
            }
        }
        5 => {
            let _ = std::process::Command::new("rundll32.exe")
                .args(["powrprof.dll,SetSuspendState", "0,1,0"])
                .spawn();
        }
        6 => {
            let _ = std::process::Command::new("shutdown.exe").args(["/r", "/t", "0"]).spawn();
        }
        7 => {
            let _ = std::process::Command::new("shutdown.exe").args(["/s", "/t", "0"]).spawn();
        }
        8 => {
            let _ = windows_sys::Win32::System::Shutdown::LockWorkStation();
        }
        _ => {}
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_TIMER => {
            if wparam == TIMER_TICK {
                let _ = try_with_state(|st| {
                    if st.menubar.visible {
                        let _ = update_active_app(st);
                        paint(st);
                    }
                });
            }
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let _ = try_with_state(|st| {
                let h = hit_test(st.menubar.w, &st.menubar.active_app, x, y);
                if st.menubar.hover != h {
                    st.menubar.hover = h;
                    paint(st);
                }
            });
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut tme);
            0
        }
        WM_MOUSELEAVE => {
            let _ = try_with_state(|st| {
                if st.menubar.hover != HOV_NONE {
                    st.menubar.hover = HOV_NONE;
                    paint(st);
                }
            });
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let (hit, menu_x) = try_with_state(|st| {
                let h = hit_test(st.menubar.w, &st.menubar.active_app, x, y);
                let mx = menu_rects(&st.menubar.active_app)
                    .iter()
                    .find(|(id, _, _)| *id == h)
                    .map(|(_, _, r)| r.left)
                    .unwrap_or(x);
                (h, mx)
            }).unwrap_or((HOV_NONE, x));
            match hit {
                HOV_LOGO => show_ferrum_menu(hwnd),
                HOV_FILE | HOV_EDIT | HOV_VIEW | HOV_GO | HOV_WINDOW | HOV_HELP => {
                    show_app_menu(hwnd, hit, menu_x);
                }
                HOV_MISSION => {
                    let _ = try_with_state(|st| crate::taskview::toggle(st, 0));
                }
                HOV_BLUEPRINT => {
                    crate::macwidgets::toggle_blueprint();
                    let desk = FindWindowW(wide("FerrumDesktop").as_ptr(), null_mut());
                    if !desk.is_null() {
                        InvalidateRect(desk, null_mut(), FALSE);
                    }
                    let _ = try_with_state(|st| paint(st));
                }
                HOV_THEME => {
                    let th = crate::theme::current();
                    let next: u32 = if th.light { 0 } else { 1 };
                    let _ = std::process::Command::new("reg.exe")
                        .args([
                            "add",
                            "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize",
                            "/v", "AppsUseLightTheme", "/t", "REG_DWORD", "/d", &next.to_string(), "/f",
                        ])
                        .status();
                    let _ = std::process::Command::new("reg.exe")
                        .args([
                            "add",
                            "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize",
                            "/v", "SystemUsesLightTheme", "/t", "REG_DWORD", "/d", &next.to_string(), "/f",
                        ])
                        .status();
                    crate::theme::refresh();
                    let _ = try_with_state(|st| {
                        for b in &st.bars {
                            if !b.hwnd.is_null() {
                                InvalidateRect(b.hwnd, null_mut(), FALSE);
                            }
                        }
                        paint(st);
                    });
                }
                HOV_WIFI | HOV_CONTROL => {
                    let _ = try_with_state(|st| crate::quick::toggle(st, 0));
                }
                HOV_SPOTLIGHT => {
                    let _ = try_with_state(|st| crate::search::toggle(st, 0));
                }
                HOV_CLOCK => {
                    let _ = try_with_state(|st| crate::flyout::toggle_flyout(st, 0));
                }
                _ => {}
            }
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, TIMER_TICK);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
