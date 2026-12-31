//! Authentic macOS Tahoe / Sequoia / Sonoma Liquid Glass Desktop Widgets
//! laid out per the Desktop Layout Blueprint:
//!   Top-Left Widgets Zone (`left: 20px, top: 48px`):
//!     Row 1: [ Clock (156x156) ]  [ Weather (156x156) ]
//!     Row 2: [ Calendar Wide (326x118) with mini 7-column month grid ]
//! Drawn directly onto the desktop double-buffered DC so they always sit cleanly
//! behind all app windows with zero extra HWND overhead or z-order flicker.

use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

use crate::util::wide;

static ENABLED: AtomicBool = AtomicBool::new(true);
static BLUEPRINT_MODE: AtomicBool = AtomicBool::new(false);
static WEATHER_STARTED: AtomicBool = AtomicBool::new(false);

pub fn is_blueprint() -> bool {
    BLUEPRINT_MODE.load(Ordering::Relaxed)
}

pub fn toggle_blueprint() -> bool {
    let next = !is_blueprint();
    BLUEPRINT_MODE.store(next, Ordering::Relaxed);
    next
}

unsafe fn draw_dashed_rect(dc: HDC, r: &RECT, col: u32) {
    let pen = CreatePen(PS_DASH, 1, col);
    let op = SelectObject(dc, pen as HGDIOBJ);
    let ob = SelectObject(dc, GetStockObject(NULL_BRUSH));
    Rectangle(dc, r.left, r.top, r.right, r.bottom);
    SelectObject(dc, ob);
    SelectObject(dc, op);
    DeleteObject(pen as HGDIOBJ);
}

unsafe fn draw_bp_tag(dc: HDC, x: i32, y: i32, text: &str, bg_col: u32) {
    let f = make_font(9, 700, "Consolas");
    let old = SelectObject(dc, f as HGDIOBJ);
    let ws = wide(text);
    let mut sz = SIZE { cx: 0, cy: 0 };
    GetTextExtentPoint32W(dc, ws.as_ptr(), (ws.len() - 1) as i32, &mut sz);
    let tr = RECT { left: x, top: y, right: x + sz.cx + 10, bottom: y + 16 };
    let br = CreateSolidBrush(bg_col);
    FillRect(dc, &tr, br);
    DeleteObject(br as HGDIOBJ);
    SetTextColor(dc, 0x00FFFFFF);
    SetBkMode(dc, TRANSPARENT as i32);
    let mut rr = tr;
    DrawTextW(dc, ws.as_ptr(), (ws.len() - 1) as i32, &mut rr, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    SelectObject(dc, old);
    DeleteObject(f as HGDIOBJ);
}

#[derive(Clone)]
struct WeatherData {
    temp_c: String,
    cond: String,
    city: String,
    hi_lo: String,
}

fn weather_store() -> &'static Mutex<WeatherData> {
    static STORE: OnceLock<Mutex<WeatherData>> = OnceLock::new();
    STORE.get_or_init(|| {
        Mutex::new(WeatherData {
            temp_c: "--°".to_string(),
            cond: "Fetching…".to_string(),
            city: "Local Weather".to_string(),
            hi_lo: "".to_string(),
        })
    })
}

pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

pub fn toggle() -> bool {
    let next = !is_enabled();
    ENABLED.store(next, Ordering::Relaxed);
    next
}

pub fn ensure_weather_fetch(hwnd_raw: isize) {
    if WEATHER_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        let out = std::process::Command::new("curl.exe")
            .args([
                "-s",
                "--max-time",
                "6",
                "https://wttr.in/?format=%l|%t|%C|%h",
            ])
            .output();
        if let Ok(o) = out {
            if o.status.success() {
                let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
                let parts: Vec<&str> = s.split('|').collect();
                if parts.len() >= 3 {
                    let mut w = weather_store().lock().unwrap();
                    let city = parts[0].trim();
                    w.city = if city.is_empty() {
                        "Local Weather".to_string()
                    } else {
                        city.split(',').next().unwrap_or(city).trim().to_string()
                    };
                    w.temp_c = parts[1].trim().trim_start_matches('+').to_string();
                    w.cond = parts[2].trim().to_string();
                    if parts.len() >= 4 {
                        w.hi_lo = format!("Humidity {}", parts[3].trim());
                    }
                    drop(w);
                    unsafe {
                        let hwnd = hwnd_raw as HWND;
                        if !hwnd.is_null() {
                            InvalidateRect(hwnd, std::ptr::null(), FALSE);
                        }
                    }
                }
            }
        }
    });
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

unsafe fn draw_glass_card(dc: HDC, r: &RECT, rad: i32, r_rgb: u8, g_rgb: u8, b_rgb: u8, alpha: u8, border_col: u32) {
    let w = (r.right - r.left).max(1);
    let h = (r.bottom - r.top).max(1);

    let tmp_dc = CreateCompatibleDC(dc);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        },
        bmiColors: [std::mem::zeroed(); 1],
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let dib = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
    if !dib.is_null() && !bits.is_null() {
        let old = SelectObject(tmp_dc, dib as HGDIOBJ);
        let px_slice = std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize);
        let rad_f = rad as f32;
        let br = (border_col & 0xFF) as f32;
        let bg = ((border_col >> 8) & 0xFF) as f32;
        let bb = ((border_col >> 16) & 0xFF) as f32;
        for y in 0..h {
            let cy = if y < rad {
                rad_f - 0.5 - y as f32
            } else if y >= h - rad {
                y as f32 - (h - rad) as f32 + 0.5
            } else {
                0.0
            };
            let sheen = (1.0 - y as f32 / h as f32) * 0.09;
            for x in 0..w {
                let cx = if x < rad {
                    rad_f - 0.5 - x as f32
                } else if x >= w - rad {
                    x as f32 - (w - rad) as f32 + 0.5
                } else {
                    0.0
                };
                let dist = (cx * cx + cy * cy).sqrt();
                let cov = (rad_f + 0.5 - dist).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    px_slice[(y * w + x) as usize] = 0;
                    continue;
                }
                let is_border = dist > (rad_f - 1.15)
                    || x == 0
                    || x == w - 1
                    || y == 0
                    || y == h - 1;
                let a_f = (alpha as f32 / 255.0 + if is_border { 0.14 } else { sheen }).clamp(0.0, 1.0) * cov;
                let cr = if is_border { br } else { r_rgb as f32 + sheen * 255.0 }.clamp(0.0, 255.0);
                let cg = if is_border { bg } else { g_rgb as f32 + sheen * 255.0 }.clamp(0.0, 255.0);
                let cb = if is_border { bb } else { b_rgb as f32 + sheen * 255.0 }.clamp(0.0, 255.0);
                let pa = (a_f * 255.0) as u32;
                let pr = (cr * a_f) as u32;
                let pg = (cg * a_f) as u32;
                let pb = (cb * a_f) as u32;
                px_slice[(y * w + x) as usize] = (pa << 24) | (pr << 16) | (pg << 8) | pb;
            }
        }
        let bf = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        AlphaBlend(dc, r.left, r.top, w, h, tmp_dc, 0, 0, w, h, bf);
        SelectObject(tmp_dc, old);
        DeleteObject(dib as HGDIOBJ);
    }
    DeleteDC(tmp_dc);
}

unsafe fn draw_circle(dc: HDC, cx: i32, cy: i32, r: i32, col: u32) {
    // True anti-aliased SDF circle via AlphaBlend (zero jagged GDI Ellipse edges)
    let pad = 2;
    let d = (r + pad) * 2;
    let tmp_dc = CreateCompatibleDC(dc);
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
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let dib = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
    if !dib.is_null() && !bits.is_null() {
        let old = SelectObject(tmp_dc, dib as HGDIOBJ);
        let px = std::slice::from_raw_parts_mut(bits as *mut u32, (d * d) as usize);
        let cr = (col & 0xFF) as f32;
        let cg = ((col >> 8) & 0xFF) as f32;
        let cb = ((col >> 16) & 0xFF) as f32;
        let center = d as f32 * 0.5;
        let rf = r as f32;
        for y in 0..d {
            let dy = y as f32 + 0.5 - center;
            for x in 0..d {
                let dx = x as f32 + 0.5 - center;
                let dist = (dx * dx + dy * dy).sqrt();
                let a = (rf + 0.6 - dist).clamp(0.0, 1.0);
                if a <= 0.0 {
                    px[(y * d + x) as usize] = 0;
                } else {
                    let pa = (a * 255.0) as u32;
                    let pr = (cr * a) as u32;
                    let pg = (cg * a) as u32;
                    let pb = (cb * a) as u32;
                    px[(y * d + x) as usize] = (pa << 24) | (pr << 16) | (pg << 8) | pb;
                }
            }
        }
        let bf = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        AlphaBlend(dc, cx - r - pad, cy - r - pad, d, d, tmp_dc, 0, 0, d, d, bf);
        SelectObject(tmp_dc, old);
        DeleteObject(dib as HGDIOBJ);
    }
    DeleteDC(tmp_dc);
}

unsafe fn draw_card_shadow(dc: HDC, r: &RECT, rad: i32) {
    let sr = RECT {
        left: r.left - 2,
        top: r.top + 6,
        right: r.right + 2,
        bottom: r.bottom + 8,
    };
    draw_glass_card(dc, &sr, rad + 2, 0, 0, 0, 48, 0x00000000);
}

fn weekday_full(wd: u16) -> &'static str {
    match wd {
        0 => "SUNDAY",
        1 => "MONDAY",
        2 => "TUESDAY",
        3 => "WEDNESDAY",
        4 => "THURSDAY",
        5 => "FRIDAY",
        _ => "SATURDAY",
    }
}

fn month_full(m: u16) -> &'static str {
    match m {
        1 => "January",
        2 => "February",
        3 => "March",
        4 => "April",
        5 => "May",
        6 => "June",
        7 => "July",
        8 => "August",
        9 => "September",
        10 => "October",
        11 => "November",
        _ => "December",
    }
}

fn days_in_month(y: i32, m: u16) -> i32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

fn first_weekday_of_month(mut y: i32, mut m: i32) -> i32 {
    let d = 1;
    if m < 3 {
        m += 12;
        y -= 1;
    }
    let k = y % 100;
    let j = y / 100;
    let h = (d + (13 * (m + 1)) / 5 + k + k / 4 + j / 4 + 5 * j) % 7;
    (h + 6) % 7
}

pub unsafe fn paint_desktop(dc: HDC, scr_w: i32, scr_h: i32) {
    if !is_enabled() || scr_w < 700 || scr_h < 420 {
        return;
    }

    let mut now: SYSTEMTIME = std::mem::zeroed();
    GetLocalTime(&mut now);

    // Blueprint exact layout: top-left Widgets Zone (below 28px Top Menu Bar)
    let gap = 14;
    let left_x = 20;
    let top_y = 48;
    let sq = 156;
    let wide_w = sq * 2 + gap; // 326px

    let clock_r = RECT { left: left_x, top: top_y, right: left_x + sq, bottom: top_y + sq };
    let wx_r = RECT { left: left_x + sq + gap, top: top_y, right: left_x + wide_w, bottom: top_y + sq };
    let cal_r = RECT {
        left: left_x,
        top: top_y + sq + gap,
        right: left_x + wide_w,
        bottom: top_y + sq + gap + 124,
    };

    // ─── 1. Clock Widget (Blueprint 156x156 Liquid Glass card) ───────────────
    draw_card_shadow(dc, &clock_r, 22);
    draw_glass_card(dc, &clock_r, 22, 34, 34, 42, 180, 0x00FFFFFF);
    let f_loc = make_font(11, 600, "Segoe UI Variable Text");
    let f_time = make_font(38, 600, "Segoe UI Variable Display");
    let f_sub = make_font(11, 400, "Segoe UI Variable Text");

    draw_txt(
        dc,
        "LOCAL TIME",
        &RECT { left: clock_r.left + 16, top: clock_r.top + 16, right: clock_r.right - 28, bottom: clock_r.top + 32 },
        f_loc,
        0x00B8BDC8,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );
    draw_circle(dc, clock_r.right - 20, clock_r.top + 24, 4, 0x000B9EF5); // amber dot (BGR)

    let h24 = now.wHour;
    let ampm = if h24 >= 12 { "PM" } else { "AM" };
    let h12 = match h24 % 12 { 0 => 12, h => h };
    draw_txt(
        dc,
        &format!("{}:{:02}", h12, now.wMinute),
        &RECT { left: clock_r.left + 16, top: clock_r.bottom - 72, right: clock_r.right - 12, bottom: clock_r.bottom - 32 },
        f_time,
        0x00FFFFFF,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );
    draw_txt(
        dc,
        &format!("Today, {}  ·  {}", ampm, month_full(now.wMonth)),
        &RECT { left: clock_r.left + 16, top: clock_r.bottom - 30, right: clock_r.right - 12, bottom: clock_r.bottom - 14 },
        f_sub,
        0x00C0C4D0,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
    );
    DeleteObject(f_loc as HGDIOBJ);
    DeleteObject(f_time as HGDIOBJ);
    DeleteObject(f_sub as HGDIOBJ);

    // ─── 2. Weather Widget (Blueprint 156x156 Liquid Glass card) ─────────────
    draw_card_shadow(dc, &wx_r, 22);
    draw_glass_card(dc, &wx_r, 22, 32, 74, 134, 186, 0x00FFFFFF);
    let wdata = weather_store().lock().unwrap().clone();
    let f_city = make_font(12, 600, "Segoe UI Variable Text");
    let f_temp = make_font(38, 300, "Segoe UI Variable Display");
    let f_cond = make_font(12, 500, "Segoe UI Variable Text");
    let f_hilo = make_font(11, 400, "Segoe UI Variable Text");
    let f_ic = make_font(22, 400, "Segoe Fluent Icons");

    draw_txt(
        dc,
        &wdata.city,
        &RECT { left: wx_r.left + 16, top: wx_r.top + 16, right: wx_r.right - 40, bottom: wx_r.top + 34 },
        f_city,
        0x00FFFFFF,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
    );
    let glyph = if wdata.cond.to_ascii_lowercase().contains("rain") {
        "\u{E9C0}"
    } else if wdata.cond.to_ascii_lowercase().contains("cloud") {
        "\u{E753}"
    } else {
        "\u{E706}"
    };
    draw_txt(
        dc,
        glyph,
        &RECT { left: wx_r.right - 44, top: wx_r.top + 12, right: wx_r.right - 12, bottom: wx_r.top + 42 },
        f_ic,
        0x00A8E0FF,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );
    draw_txt(
        dc,
        &wdata.temp_c,
        &RECT { left: wx_r.left + 16, top: wx_r.top + 38, right: wx_r.right - 12, bottom: wx_r.top + 88 },
        f_temp,
        0x00FFFFFF,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );
    draw_txt(
        dc,
        &wdata.cond,
        &RECT { left: wx_r.left + 16, top: wx_r.bottom - 48, right: wx_r.right - 12, bottom: wx_r.bottom - 30 },
        f_cond,
        0x00FFFFFF,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
    );
    if !wdata.hi_lo.is_empty() {
        draw_txt(
            dc,
            &wdata.hi_lo,
            &RECT { left: wx_r.left + 16, top: wx_r.bottom - 30, right: wx_r.right - 12, bottom: wx_r.bottom - 14 },
            f_hilo,
            0x00DCE6FA,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
    }
    DeleteObject(f_city as HGDIOBJ);
    DeleteObject(f_temp as HGDIOBJ);
    DeleteObject(f_cond as HGDIOBJ);
    DeleteObject(f_hilo as HGDIOBJ);
    DeleteObject(f_ic as HGDIOBJ);

    // ─── 3. Calendar Widget (Blueprint Wide 326px Liquid Glass card) ─────────
    draw_card_shadow(dc, &cal_r, 22);
    draw_glass_card(dc, &cal_r, 22, 34, 34, 42, 180, 0x00FFFFFF);
    let f_wd = make_font(11, 700, "Segoe UI Variable Text");
    let f_day_big = make_font(40, 600, "Segoe UI Variable Display");
    let f_mo = make_font(11, 500, "Segoe UI Variable Text");
    let f_grid = make_font(9, 500, "Segoe UI Variable Text");

    draw_txt(
        dc,
        weekday_full(now.wDayOfWeek),
        &RECT { left: cal_r.left + 18, top: cal_r.top + 16, right: cal_r.left + 132, bottom: cal_r.top + 32 },
        f_wd,
        0x004444EF, // #EF4444 coral red (BGR)
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );
    draw_txt(
        dc,
        &now.wDay.to_string(),
        &RECT { left: cal_r.left + 18, top: cal_r.top + 30, right: cal_r.left + 120, bottom: cal_r.top + 84 },
        f_day_big,
        0x00FFFFFF,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );
    draw_txt(
        dc,
        &format!("{} {}", month_full(now.wMonth), now.wYear),
        &RECT { left: cal_r.left + 18, top: cal_r.bottom - 30, right: cal_r.left + 138, bottom: cal_r.bottom - 14 },
        f_mo,
        0x00C0C4D0,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );

    // Subtle vertical divider between Date summary and mini month grid
    let div_pen = CreatePen(PS_SOLID, 1, 0x0052525C);
    let old_p = SelectObject(dc, div_pen as HGDIOBJ);
    MoveToEx(dc, cal_r.left + 138, cal_r.top + 16, std::ptr::null_mut());
    LineTo(dc, cal_r.left + 138, cal_r.bottom - 16);
    SelectObject(dc, old_p);
    DeleteObject(div_pen as HGDIOBJ);

    // Right side: live 7-column mini calendar grid
    let gx0 = cal_r.left + 152;
    let gy0 = cal_r.top + 14;
    let cw = 23;
    let ch = 15;
    let dow_labels = ["S", "M", "T", "W", "T", "F", "S"];
    for (i, d) in dow_labels.iter().enumerate() {
        draw_txt(
            dc,
            d,
            &RECT { left: gx0 + i as i32 * cw, top: gy0, right: gx0 + (i as i32 + 1) * cw, bottom: gy0 + ch },
            f_grid,
            0x009AA0B0,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    }
    let first = first_weekday_of_month(now.wYear as i32, now.wMonth as i32);
    let dim = days_in_month(now.wYear as i32, now.wMonth);
    for day in 1..=dim {
        let cell = first + day - 1;
        let c = cell % 7;
        let rr = cell / 7;
        let dx = gx0 + c * cw;
        let dy = gy0 + ch + rr * ch;
        let is_today = day == now.wDay as i32;
        if is_today {
            draw_circle(dc, dx + cw / 2, dy + ch / 2, 7, 0x004444EF);
        }
        draw_txt(
            dc,
            &day.to_string(),
            &RECT { left: dx, top: dy, right: dx + cw, bottom: dy + ch },
            f_grid,
            if is_today { 0x00FFFFFF } else { 0x00E6E8EF },
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    }

    DeleteObject(f_wd as HGDIOBJ);
    DeleteObject(f_day_big as HGDIOBJ);
    DeleteObject(f_mo as HGDIOBJ);
    DeleteObject(f_grid as HGDIOBJ);

    // ─── Architectural Blueprint Wireframe Overlay (toggleable) ─────────────
    if is_blueprint() {
        let red = 0x004444EF;  // #EF4444 in BGR
        let blue = 0x00EB6325; // #2563EB in BGR
        let safe_r = RECT { left: 2, top: 30, right: scr_w - 2, bottom: scr_h - 68 };
        draw_dashed_rect(dc, &safe_r, blue);
        draw_bp_tag(dc, 12, scr_h - 90, "DESKTOP SAFE AREA · TOP: 28px · BOTTOM: 68px · Z: 10", blue);

        let zone_r = RECT { left: left_x - 4, top: top_y - 4, right: left_x + wide_w + 4, bottom: cal_r.bottom + 4 };
        draw_dashed_rect(dc, &zone_r, red);
        draw_bp_tag(dc, left_x, top_y - 20, "WIDGETS ZONE · LEFT: 20px · TOP: 48px · Z: 100", red);
        draw_bp_tag(dc, clock_r.left + 8, clock_r.top + 6, "CLOCK 156x156", blue);
        draw_bp_tag(dc, wx_r.left + 8, wx_r.top + 6, "WEATHER 156x156", blue);
        draw_bp_tag(dc, cal_r.left + 8, cal_r.top - 8, "CALENDAR 326x124 · R: 22px", blue);

        let icon_zone = RECT { left: scr_w - 110, top: 38, right: scr_w - 8, bottom: scr_h - 78 };
        draw_dashed_rect(dc, &icon_zone, red);
        draw_bp_tag(dc, scr_w - 170, 32, "ICON GRID · RIGHT · Z: 100", red);
    }
}
