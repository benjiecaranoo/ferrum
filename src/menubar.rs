//! AetherOS Tri-Island Floating Top Bar (`H: 36px` floating inside `BAR_H: 46px`):
//!   Left Island:   Hexagon Emblem + bold Active App Name + File  Edit  View  Go  Window  Help
//!   Center Pill:   "Live Pulse" Dynamic Island (animated waveform + active status + live RAM %)
//!   Right Island:  Blueprint pill + Mission Control + Material cycle + Wi-Fi + Control Center + Spotlight + Clock

use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::canvas::Canvas;
use crate::macwidgets;
use crate::state::{try_with_state, AppState};
use crate::util::*;

pub const BAR_H: i32 = 48;
const PILL_TOP: i32 = 8;
const PILL_H: i32 = 36;
const PILL_PAD_X: i32 = 12;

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
const HOV_PULSE: i32 = 9;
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

#[allow(dead_code)]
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
            active_app: "Vault".to_string(),
            x: 0,
            y: 0,
            w: 1920,
            h: BAR_H,
            backdrop: None,
            backdrop_age: 0,
        }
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

fn pick_font(candidates: &[&str]) -> &'static str {
    use std::sync::OnceLock;
    static FOUND: OnceLock<std::sync::Mutex<std::collections::HashMap<String, &'static str>>> = OnceLock::new();
    let key = candidates.join("|");
    let map = FOUND.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    if let Some(&hit) = map.lock().unwrap().get(&key) {
        return hit;
    }
    let chosen: &'static str = unsafe {
        let dc = GetDC(null_mut());
        let mut out = "Segoe UI Variable Text";
        for &name in candidates {
            let f = CreateFontW(
                -13, 0, 0, 0, 400, 0, 0, 0,
                DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, 6,
                DEFAULT_PITCH as u32, wide(name).as_ptr(),
            );
            if !f.is_null() {
                let old = SelectObject(dc, f as HGDIOBJ);
                let mut buf = [0u16; 64];
                let n = GetTextFaceW(dc, buf.len() as i32, buf.as_mut_ptr());
                SelectObject(dc, old);
                DeleteObject(f as HGDIOBJ);
                if n > 0 {
                    let actual = String::from_utf16_lossy(&buf[..n as usize]).trim_end_matches('\0').to_string();
                    if actual.eq_ignore_ascii_case(name) {
                        out = Box::leak(name.to_string().into_boxed_str());
                        break;
                    }
                }
            }
        }
        ReleaseDC(null_mut(), dc);
        out
    };
    map.lock().unwrap().insert(key, chosen);
    chosen
}

fn ui_font() -> &'static str {
    pick_font(&["SF Pro Text", "Inter", "Segoe UI Variable Text", "Segoe UI"])
}

fn display_font() -> &'static str {
    pick_font(&["SF Pro Display", "Inter", "Segoe UI Variable Display", "Segoe UI"])
}

fn mono_font() -> &'static str {
    pick_font(&["SF Mono", "JetBrains Mono", "Cascadia Mono", "Consolas"])
}

fn measure_text_px(text: &str, bold: bool) -> i32 {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<HashMap<(String, bool), i32>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (text.to_string(), bold);
    if let Some(&w) = cache.lock().unwrap().get(&key) {
        return w;
    }
    let w = unsafe {
        let dc = GetDC(null_mut());
        let font = make_font(13, if bold { 700 } else { 400 }, ui_font());
        let old = SelectObject(dc, font as HGDIOBJ);
        let ws = wide(text);
        let mut sz = SIZE { cx: 0, cy: 0 };
        GetTextExtentPoint32W(dc, ws.as_ptr(), (ws.len() - 1) as i32, &mut sz);
        SelectObject(dc, old);
        DeleteObject(font as HGDIOBJ);
        ReleaseDC(null_mut(), dc);
        sz.cx
    };
    cache.lock().unwrap().insert(key, w);
    w
}

fn left_layout(active_app: &str) -> (RECT, RECT, RECT, [(i32, &'static str, RECT); 6]) {
    let lx = PILL_PAD_X;
    let logo_r = RECT { left: lx + 6, top: PILL_TOP + 4, right: lx + 34, bottom: PILL_TOP + PILL_H - 4 };
    let app_w = measure_text_px(active_app, true).clamp(36, 150);
    let app_r = RECT { left: logo_r.right + 2, top: PILL_TOP + 4, right: logo_r.right + 2 + app_w + 14, bottom: PILL_TOP + PILL_H - 4 };
    let mut mx = app_r.right + 2;
    let mut items = [(0, "", RECT { left: 0, top: 0, right: 0, bottom: 0 }); 6];
    for (idx, (id, lbl)) in MENU_ITEMS.iter().enumerate() {
        let mw = measure_text_px(lbl, false) + 16;
        items[idx] = (*id, *lbl, RECT { left: mx, top: PILL_TOP + 4, right: mx + mw, bottom: PILL_TOP + PILL_H - 4 });
        mx += mw;
    }
    let island = RECT { left: lx, top: PILL_TOP, right: mx + 8, bottom: PILL_TOP + PILL_H };
    (island, logo_r, app_r, items)
}

fn pulse_rect(w: i32) -> RECT {
    if w < 1180 {
        return RECT { left: 0, top: 0, right: 0, bottom: 0 };
    }
    let pw = 224;
    let left = (w - pw) / 2;
    RECT { left, top: PILL_TOP, right: left + pw, bottom: PILL_TOP + PILL_H }
}

fn right_layout(w: i32) -> (RECT, RECT, RECT, RECT, RECT, RECT, RECT, RECT) {
    let rx = w - PILL_PAD_X;
    let clk = format_mac_clock();
    let clock_w = (measure_text_px(&clk, false) + 20).clamp(112, 168);
    let clock = RECT { left: rx - 6 - clock_w, top: PILL_TOP + 4, right: rx - 6, bottom: PILL_TOP + PILL_H - 4 };
    let control = RECT { left: clock.left - 30, top: PILL_TOP + 4, right: clock.left - 2, bottom: PILL_TOP + PILL_H - 4 };
    let spotlight = RECT { left: control.left - 30, top: PILL_TOP + 4, right: control.left - 2, bottom: PILL_TOP + PILL_H - 4 };
    let wifi = RECT { left: spotlight.left - 30, top: PILL_TOP + 4, right: spotlight.left - 2, bottom: PILL_TOP + PILL_H - 4 };
    let theme = RECT { left: wifi.left - 30, top: PILL_TOP + 4, right: wifi.left - 2, bottom: PILL_TOP + PILL_H - 4 };
    let mission = RECT { left: theme.left - 30, top: PILL_TOP + 4, right: theme.left - 2, bottom: PILL_TOP + PILL_H - 4 };
    let bp_on = macwidgets::is_blueprint();
    let blueprint = if bp_on {
        RECT { left: mission.left - 88, top: PILL_TOP + 5, right: mission.left - 4, bottom: PILL_TOP + PILL_H - 5 }
    } else {
        RECT { left: mission.left, top: 0, right: mission.left, bottom: 0 }
    };
    let island_left = if bp_on { blueprint.left - 8 } else { mission.left - 8 };
    let island = RECT { left: island_left, top: PILL_TOP, right: rx, bottom: PILL_TOP + PILL_H };
    (island, blueprint, mission, theme, wifi, spotlight, control, clock)
}

fn hit_test(w: i32, active_app: &str, x: i32, y: i32) -> i32 {
    if y < PILL_TOP || y >= PILL_TOP + PILL_H {
        return HOV_NONE;
    }
    let (_, logo_r, _, items) = left_layout(active_app);
    if x >= logo_r.left && x < logo_r.right { return HOV_LOGO; }
    for (id, _, r) in items {
        if x >= r.left && x < r.right { return id; }
    }
    let pr = pulse_rect(w);
    if x >= pr.left && x < pr.right { return HOV_PULSE; }
    let (_, blueprint, mission, theme, wifi, spotlight, control, clock) = right_layout(w);
    if x >= clock.left && x < clock.right { return HOV_CLOCK; }
    if x >= control.left && x < control.right { return HOV_CONTROL; }
    if x >= spotlight.left && x < spotlight.right { return HOV_SPOTLIGHT; }
    if x >= wifi.left && x < wifi.right { return HOV_WIFI; }
    if x >= theme.left && x < theme.right { return HOV_THEME; }
    if x >= mission.left && x < mission.right { return HOV_MISSION; }
    if x >= blueprint.left && x < blueprint.right { return HOV_BLUEPRINT; }
    HOV_NONE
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
        wide("AetherOS Tri-Island Bar").as_ptr(),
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
    crate::theme::set_aether_active(show);
    unsafe {
        if show {
            let sx = GetSystemMetrics(SM_CXSCREEN).max(640);
            st.menubar.x = 0;
            st.menubar.y = 0;
            st.menubar.w = sx;
            st.menubar.h = BAR_H;
            SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, sx, BAR_H, SWP_SHOWWINDOW | SWP_NOACTIVATE);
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
        .and_then(|t| std::path::Path::new(&t.path).file_stem().map(|s| s.to_string_lossy().to_string()))
        .map(|s| match s.to_ascii_lowercase().as_str() {
            "winrust-explorer" | "explorer" => "Vault".to_string(),
            "winrust-settings" => "Studio".to_string(),
            "winrust-store" => "App Store".to_string(),
            "winrust-taskmgr" => "Monitor".to_string(),
            "winrust-notepad" => "Notes".to_string(),
            "winrust-viewer" => "Photos".to_string(),
            "winrust-calc" => "Calculator".to_string(),
            "winrust-clock" => "Clock".to_string(),
            "winrust-cleaner" => "Cleaner".to_string(),
            "msedge" => "Edge".to_string(),
            "chrome" => "Chrome".to_string(),
            "brave" => "Brave".to_string(),
            _ => s,
        })
        .unwrap_or_else(|| "Vault".to_string());
    if st.menubar.active_app != next {
        st.menubar.active_app = next;
        true
    } else {
        false
    }
}

fn format_mac_clock() -> String {
    unsafe {
        let mut now: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut now);
        let wd = match now.wDayOfWeek { 0 => "Sun", 1 => "Mon", 2 => "Tue", 3 => "Wed", 4 => "Thu", 5 => "Fri", _ => "Sat" };
        let mo = match now.wMonth { 1 => "Jan", 2 => "Feb", 3 => "Mar", 4 => "Apr", 5 => "May", 6 => "Jun", 7 => "Jul", 8 => "Aug", 9 => "Sep", 10 => "Oct", 11 => "Nov", _ => "Dec" };
        format!("{}, {} {} · {:02}:{:02}", wd, mo, now.wDay, now.wHour, now.wMinute)
    }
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
    let tk = macwidgets::tokens();
    let island_col = rgb(tk.island_rgb.0, tk.island_rgb.1, tk.island_rgb.2);
    let border_col = rgb(tk.border_rgb.0, tk.border_rgb.1, tk.border_rgb.2);
    let accent_col = rgb(tk.accent_rgb.0, tk.accent_rgb.1, tk.accent_rgb.2);
    let hov_fill = if tk.light { rgb(15, 23, 42) } else { rgb(255, 255, 255) };
    let hov_a = if tk.light { 0.08 } else { 0.12 };

    let (left_isl, logo_r, app_r, menu_items) = left_layout(&st.menubar.active_app);
    let pulse_isl = pulse_rect(w);
    let (right_isl, blueprint, mission, theme, wifi, spotlight, control, clock) = right_layout(w);

    // Draw the floating frosted glass islands with subtle inner specular highlight
    let bp_on = macwidgets::is_blueprint();
    let isl_border = if bp_on { rgb(245, 158, 11) } else { border_col };
    let isl_border_a = if bp_on { 0.90 } else { tk.border_alpha };
    for isl in [left_isl, pulse_isl, right_isl] {
        if isl.right <= isl.left {
            continue;
        }
        canvas.blend_round_rect(&isl, PILL_H / 2, island_col, tk.island_alpha.max(0.84));
        canvas.blend_hline(
            isl.left + PILL_H / 2,
            isl.right - PILL_H / 2,
            isl.top + 1,
            rgb(255, 255, 255),
            if tk.light { 0.65 } else { 0.16 },
        );
        canvas.stroke_round_rect_aa(&isl, PILL_H / 2, isl_border, isl_border_a);
    }

    let f_bold = make_font(13, 600, display_font());
    let f_ui = make_font(13, 400, ui_font());
    let f_mono = make_font(11, 600, mono_font());
    let f_clk = make_font(12, 500, ui_font());
    let f_ic = make_font(13, 400, "Segoe Fluent Icons");

    // ─── Left Island: Anti-Aliased SDF Hexagon Emblem + App Name + Menus ────
    if st.menubar.hover == HOV_LOGO {
        canvas.blend_round_rect(&logo_r, 14, hov_fill, hov_a);
    }
    {
        let lx = (logo_r.left + logo_r.right) / 2;
        let ly = (logo_r.top + logo_r.bottom) / 2;
        let d = 22i32;
        let tmp_dc = CreateCompatibleDC(canvas.dc);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: d,
                biHeight: -d,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            },
            bmiColors: [std::mem::zeroed(); 1],
        };
        let mut bits: *mut core::ffi::c_void = null_mut();
        let dib = CreateDIBSection(canvas.dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if !dib.is_null() && !bits.is_null() {
            let old = SelectObject(tmp_dc, dib as HGDIOBJ);
            let px = std::slice::from_raw_parts_mut(bits as *mut u32, (d * d) as usize);
            let (ar, ag, ab) = (tk.accent_rgb.0 as f32, tk.accent_rgb.1 as f32, tk.accent_rgb.2 as f32);
            let half = d as f32 * 0.5;
            let r_hex = 7.4f32;
            for y in 0..d {
                let py = y as f32 + 0.5 - half;
                for x in 0..d {
                    let qx = (x as f32 + 0.5 - half).abs();
                    let qy = py.abs();
                    // Pointy-top regular hexagon SDF
                    let d_hex = (qx * 0.8660254 + qy * 0.5).max(qx) - r_hex;
                    let stroke_cov = (1.15 - d_hex.abs()).clamp(0.0, 1.0);
                    let dist_c = (qx * qx + qy * qy).sqrt();
                    let dot_cov = (2.8 - dist_c).clamp(0.0, 1.0);
                    let a = stroke_cov.max(dot_cov);
                    if a > 0.0 {
                        px[(y * d + x) as usize] = ((a * 255.0) as u32) << 24
                            | ((ar * a) as u32) << 16
                            | ((ag * a) as u32) << 8
                            | (ab * a) as u32;
                    } else {
                        px[(y * d + x) as usize] = 0;
                    }
                }
            }
            let bf = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            AlphaBlend(canvas.dc, lx - d / 2, ly - d / 2, d, d, tmp_dc, 0, 0, d, d, bf);
            SelectObject(tmp_dc, old);
            DeleteObject(dib as HGDIOBJ);
        }
        DeleteDC(tmp_dc);
    }
    draw_txt(canvas.dc, &st.menubar.active_app, &app_r, f_bold, tk.text_1, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_END_ELLIPSIS);
    for (id, lbl, mr) in menu_items {
        if st.menubar.hover == id {
            canvas.blend_round_rect(&mr, 12, hov_fill, hov_a);
        }
        draw_txt(canvas.dc, lbl, &mr, f_ui, if st.menubar.hover == id { tk.text_1 } else { tk.text_2 }, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
    }

    // ─── Center "Live Pulse" Dynamic Island Pill (shown when room allows) ───
    if pulse_isl.right > pulse_isl.left {
        if st.menubar.hover == HOV_PULSE {
            canvas.blend_round_rect(&pulse_isl, PILL_H / 2, hov_fill, 0.06);
        }
        let mut now: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut now);
        let phase = now.wSecond as i32;
        let wx = pulse_isl.left + 14;
        let wy = (pulse_isl.top + pulse_isl.bottom) / 2;
        for bi in 0..4 {
            let bh = match (phase + bi) % 4 { 0 => 4, 1 => 9, 2 => 12, _ => 7 };
            canvas.blend_round_rect(
                &RECT { left: wx + bi * 5, top: wy - bh / 2, right: wx + bi * 5 + 3, bottom: wy + bh / 2 },
                2,
                accent_col,
                0.95,
            );
        }
        let ram = macwidgets::live_ram_percent();
        let label = format!("Aether · RAM {}%", ram);
        draw_txt(
            canvas.dc,
            &label,
            &RECT { left: wx + 26, top: pulse_isl.top, right: pulse_isl.right - 10, bottom: pulse_isl.bottom },
            f_mono,
            tk.text_1,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
    }

    // ─── Right Island: (optional active Blueprint pill) + Mission Control + Material + Wi-Fi + Spotlight + CC + Clock
    if bp_on && blueprint.right > blueprint.left {
        canvas.blend_round_rect(&blueprint, 13, accent_col, 0.94);
        canvas.stroke_round_rect_aa(&blueprint, 13, accent_col, 1.0);
        let dot_cy = (blueprint.top + blueprint.bottom) / 2;
        canvas.blend_round_rect(
            &RECT { left: blueprint.left + 9, top: dot_cy - 3, right: blueprint.left + 15, bottom: dot_cy + 3 },
            3,
            rgb(12, 14, 18),
            1.0,
        );
        draw_txt(
            canvas.dc,
            "Blueprint",
            &RECT { left: blueprint.left + 16, top: blueprint.top, right: blueprint.right - 4, bottom: blueprint.bottom },
            f_mono,
            rgb(12, 14, 18),
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
    }

    if st.menubar.hover == HOV_MISSION { canvas.blend_round_rect(&mission, 12, hov_fill, hov_a); }
    {
        let mx = (mission.left + mission.right) / 2;
        let my = (mission.top + mission.bottom) / 2;
        canvas.stroke_round_rect_aa(&RECT { left: mx - 7, top: my - 5, right: mx - 1, bottom: my - 1 }, 1, tk.text_1, 0.92);
        canvas.stroke_round_rect_aa(&RECT { left: mx + 1, top: my - 5, right: mx + 7, bottom: my - 1 }, 1, tk.text_1, 0.92);
        canvas.stroke_round_rect_aa(&RECT { left: mx - 5, top: my + 1, right: mx + 5, bottom: my + 5 }, 1, tk.text_1, 0.92);
    }

    if st.menubar.hover == HOV_THEME { canvas.blend_round_rect(&theme, 12, hov_fill, hov_a); }
    draw_txt(canvas.dc, if tk.light { "\u{E706}" } else { "\u{E708}" }, &theme, f_ic, accent_col, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

    if st.menubar.hover == HOV_WIFI { canvas.blend_round_rect(&wifi, 12, hov_fill, hov_a); }
    draw_txt(canvas.dc, "\u{E701}", &wifi, f_ic, tk.text_1, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

    if st.menubar.hover == HOV_SPOTLIGHT { canvas.blend_round_rect(&spotlight, 12, hov_fill, hov_a); }
    draw_txt(canvas.dc, "\u{E721}", &spotlight, f_ic, tk.text_1, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

    if st.menubar.hover == HOV_CONTROL { canvas.blend_round_rect(&control, 12, hov_fill, hov_a); }
    {
        let cx = (control.left + control.right) / 2;
        let cy = (control.top + control.bottom) / 2;
        canvas.stroke_round_rect_aa(&RECT { left: cx - 7, top: cy - 5, right: cx + 7, bottom: cy - 1 }, 2, tk.text_1, 0.92);
        canvas.blend_round_rect(&RECT { left: cx + 2, top: cy - 4, right: cx + 5, bottom: cy - 2 }, 2, accent_col, 1.0);
        canvas.stroke_round_rect_aa(&RECT { left: cx - 7, top: cy + 1, right: cx + 7, bottom: cy + 5 }, 2, tk.text_1, 0.92);
        canvas.blend_round_rect(&RECT { left: cx - 5, top: cy + 2, right: cx - 2, bottom: cy + 4 }, 2, accent_col, 1.0);
    }

    if st.menubar.hover == HOV_CLOCK { canvas.blend_round_rect(&clock, 12, hov_fill, hov_a); }
    let clk = format_mac_clock();
    draw_txt(canvas.dc, &clk, &clock, f_clk, tk.text_1, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

    DeleteObject(f_bold as HGDIOBJ);
    DeleteObject(f_ui as HGDIOBJ);
    DeleteObject(f_mono as HGDIOBJ);
    DeleteObject(f_clk as HGDIOBJ);
    DeleteObject(f_ic as HGDIOBJ);

    // Mask the window cleanly to just the 3 floating rounded glass islands!
    canvas.apply_multi_pill_mask(&[left_isl, pulse_isl, right_isl], PILL_H / 2, 245);
    canvas.present(hwnd, 0, 0, 255);
}

unsafe fn refresh_shell_visuals(st: &mut AppState) {
    let desk = FindWindowW(wide("FerrumDesktop").as_ptr(), null_mut());
    if !desk.is_null() {
        InvalidateRect(desk, null_mut(), FALSE);
    }
    for b in &st.bars {
        if !b.hwnd.is_null() {
            InvalidateRect(b.hwnd, null_mut(), FALSE);
        }
    }
    paint(st);
}

unsafe fn send_hotkey(mods: &[u16], vk: u16) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    };
    let mut inputs: Vec<INPUT> = Vec::with_capacity((mods.len() + 1) * 2);
    for &m in mods {
        inputs.push(INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: m, wScan: 0, dwFlags: 0, time: 0, dwExtraInfo: 0 } } });
    }
    inputs.push(INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: 0, dwFlags: 0, time: 0, dwExtraInfo: 0 } } });
    inputs.push(INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: 0, dwFlags: KEYEVENTF_KEYUP, time: 0, dwExtraInfo: 0 } } });
    for &m in mods.iter().rev() {
        inputs.push(INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: m, wScan: 0, dwFlags: KEYEVENTF_KEYUP, time: 0, dwExtraInfo: 0 } } });
    }
    SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32);
}

unsafe fn show_app_menu(owner: HWND, which: i32) {
    let menu = CreatePopupMenu();
    if menu.is_null() { return; }
    match which {
        HOV_FILE => {
            AppendMenuW(menu, MF_STRING, 101, wide("New Vault Window").as_ptr());
            AppendMenuW(menu, MF_STRING, 102, wide("New Terminal").as_ptr());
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
            let cur = macwidgets::material();
            AppendMenuW(menu, MF_STRING | if cur == macwidgets::Material::Obsidian { MF_CHECKED } else { 0 }, 310, wide("Material: Obsidian Glass").as_ptr());
            AppendMenuW(menu, MF_STRING | if cur == macwidgets::Material::Frost { MF_CHECKED } else { 0 }, 311, wide("Material: Nordic Frost").as_ptr());
            AppendMenuW(menu, MF_STRING | if cur == macwidgets::Material::Cyber { MF_CHECKED } else { 0 }, 312, wide("Material: Cyber Slate").as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
            let bp_flag = if macwidgets::is_blueprint() { MF_CHECKED } else { 0 };
            AppendMenuW(menu, MF_STRING | bp_flag, 305, wide("Toggle Blueprint Overlay").as_ptr());
            AppendMenuW(menu, MF_STRING, 302, wide("Spotlight Search\tWin+S").as_ptr());
        }
        HOV_GO => {
            AppendMenuW(menu, MF_STRING, 601, wide("Workspace / Home").as_ptr());
            AppendMenuW(menu, MF_STRING, 602, wide("Desktop").as_ptr());
            AppendMenuW(menu, MF_STRING, 603, wide("Documents").as_ptr());
            AppendMenuW(menu, MF_STRING, 604, wide("Downloads").as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
            AppendMenuW(menu, MF_STRING, 605, wide("Ferrum Store").as_ptr());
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
            AppendMenuW(menu, MF_STRING, 501, wide("Studio Settings").as_ptr());
            AppendMenuW(menu, MF_STRING, 502, wide("Activity Monitor").as_ptr());
            AppendMenuW(menu, MF_STRING, 503, wide("Ferrum Cleaner").as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
            AppendMenuW(menu, MF_STRING, 504, wide("About AetherOS").as_ptr());
        }
        _ => { DestroyMenu(menu); return; }
    }

    let cmd = crate::menu::track_popup_menu(owner, menu, false);
    match cmd {
        101 | 601 => crate::launch_winrust_explorer(),
        102 => { let _ = std::process::Command::new("wt.exe").spawn().or_else(|_| std::process::Command::new("powershell.exe").spawn()); }
        103 => { crate::snip::start(); }
        104 => send_hotkey(&[0x12], 0x73),
        201 => send_hotkey(&[0x11], b'X' as u16),
        202 => send_hotkey(&[0x11], b'C' as u16),
        203 => send_hotkey(&[0x11], b'V' as u16),
        204 => send_hotkey(&[0x11], b'A' as u16),
        205 => send_hotkey(&[0x5B], 0xBE),
        302 => { let _ = try_with_state(|st| crate::search::toggle(st, 0)); }
        305 => { macwidgets::toggle_blueprint(); let _ = try_with_state(|st| refresh_shell_visuals(st)); }
        310 => { macwidgets::set_material(macwidgets::Material::Obsidian); crate::theme::set_rim_preset("rust"); let _ = try_with_state(|st| refresh_shell_visuals(st)); }
        311 => { macwidgets::set_material(macwidgets::Material::Frost); crate::theme::set_rim_preset("ice"); let _ = try_with_state(|st| refresh_shell_visuals(st)); }
        312 => { macwidgets::set_material(macwidgets::Material::Cyber); crate::theme::set_rim_preset("emerald"); let _ = try_with_state(|st| refresh_shell_visuals(st)); }
        401 => { let _ = try_with_state(|st| crate::taskview::toggle(st, 0)); }
        402 => send_hotkey(&[0x5B], b'D' as u16),
        403 => send_hotkey(&[0x5B], 0x25),
        404 => send_hotkey(&[0x5B], 0x27),
        405 => send_hotkey(&[0x5B], 0x26),
        501 => open_settings(Some("ferrum")),
        502 => {
            if let Some(p) = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("winrust-taskmgr.exe"))).filter(|p| p.exists()) {
                let _ = std::process::Command::new(p).spawn();
            }
        }
        503 => {
            if let Some(p) = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("winrust-cleaner.exe"))).filter(|p| p.exists()) {
                let _ = std::process::Command::new(p).spawn();
            }
        }
        504 => open_settings(Some("about")),
        602..=604 => {
            let sub = match cmd { 602 => "Desktop", 603 => "Documents", _ => "Downloads" };
            if let Ok(profile) = std::env::var("USERPROFILE") {
                let target = format!("{}\\{}", profile, sub);
                if let Some(p) = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("winrust-explorer.exe"))).filter(|p| p.exists()) {
                    let _ = std::process::Command::new(p).arg(target).spawn();
                } else {
                    let _ = std::process::Command::new("explorer.exe").arg(target).spawn();
                }
            }
        }
        605 => {
            if let Some(p) = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("winrust-store.exe"))).filter(|p| p.exists()) {
                let _ = std::process::Command::new(p).spawn();
            }
        }
        _ => {}
    }
}

unsafe fn show_ferrum_menu(owner: HWND) {
    let menu = CreatePopupMenu();
    if menu.is_null() { return; }
    AppendMenuW(menu, MF_STRING, 1, wide("About AetherOS").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(menu, MF_STRING, 2, wide("Studio Settings…").as_ptr());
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
            if let Some(p) = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("winrust-store.exe"))).filter(|p| p.exists()) {
                let _ = std::process::Command::new(p).spawn();
            }
        }
        4 => {
            if let Some(p) = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("winrust-taskmgr.exe"))).filter(|p| p.exists()) {
                let _ = std::process::Command::new(p).spawn();
            }
        }
        5 => { let _ = std::process::Command::new("rundll32.exe").args(["powrprof.dll,SetSuspendState", "0,1,0"]).spawn(); }
        6 => { let _ = std::process::Command::new("shutdown.exe").args(["/r", "/t", "0"]).spawn(); }
        7 => { let _ = std::process::Command::new("shutdown.exe").args(["/s", "/t", "0"]).spawn(); }
        8 => { let _ = windows_sys::Win32::System::Shutdown::LockWorkStation(); }
        _ => {}
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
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
            let hit = try_with_state(|st| hit_test(st.menubar.w, &st.menubar.active_app, x, y)).unwrap_or(HOV_NONE);
            match hit {
                HOV_LOGO => show_ferrum_menu(hwnd),
                HOV_FILE | HOV_EDIT | HOV_VIEW | HOV_GO | HOV_WINDOW | HOV_HELP => show_app_menu(hwnd, hit),
                HOV_PULSE => {
                    if let Some(p) = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("winrust-taskmgr.exe"))).filter(|p| p.exists()) {
                        let _ = std::process::Command::new(p).spawn();
                    }
                }
                HOV_BLUEPRINT => {
                    macwidgets::toggle_blueprint();
                    let _ = try_with_state(|st| refresh_shell_visuals(st));
                }
                HOV_THEME => {
                    let next = macwidgets::cycle_material();
                    match next {
                        macwidgets::Material::Obsidian => crate::theme::set_rim_preset("rust"),
                        macwidgets::Material::Frost => crate::theme::set_rim_preset("ice"),
                        macwidgets::Material::Cyber => crate::theme::set_rim_preset("emerald"),
                    }
                    let _ = try_with_state(|st| refresh_shell_visuals(st));
                }
                HOV_MISSION => { let _ = try_with_state(|st| crate::taskview::toggle(st, 0)); }
                HOV_WIFI | HOV_CONTROL => { let _ = try_with_state(|st| crate::quick::toggle(st, 0)); }
                HOV_SPOTLIGHT => { let _ = try_with_state(|st| crate::search::toggle(st, 0)); }
                HOV_CLOCK => { let _ = try_with_state(|st| crate::flyout::toggle_flyout(st, 0)); }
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
