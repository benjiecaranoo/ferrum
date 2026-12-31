//! Authentic macOS Sonoma frosted-glass Desktop Widgets (Clock, Calendar, Weather).
//! Drawn directly onto the desktop double-buffered DC so they always sit cleanly
//! behind all app windows with zero extra HWND overhead or z-order flicker.

use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

use crate::util::wide;

static ENABLED: AtomicBool = AtomicBool::new(true);
static WEATHER_STARTED: AtomicBool = AtomicBool::new(false);

#[derive(Clone)]
struct WeatherData {
    temp_c: String,
    cond: String,
    city: String,
    hi_lo: String,
    loaded: bool,
}

fn weather_store() -> &'static Mutex<WeatherData> {
    static STORE: OnceLock<Mutex<WeatherData>> = OnceLock::new();
    STORE.get_or_init(|| {
        Mutex::new(WeatherData {
            temp_c: "--°".to_string(),
            cond: "Loading…".to_string(),
            city: "Local Weather".to_string(),
            hi_lo: "".to_string(),
            loaded: false,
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
        // Fetch live weather silently via curl (built into Windows 10/11).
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
                    w.loaded = true;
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

    // Build an offscreen ARGB rounded card and alpha-blend it onto the desktop DC.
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
        let br = ((border_col >> 0) & 0xFF) as f32;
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
            // Subtle vertical sheen brighter near top edge
            let sheen = (1.0 - y as f32 / h as f32) * 0.08;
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
                let is_border = dist > (rad_f - 1.2)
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

unsafe fn draw_line_aa(dc: HDC, x1: i32, y1: i32, x2: i32, y2: i32, width: i32, col: u32) {
    let pen = CreatePen(PS_SOLID, width, col);
    let old = SelectObject(dc, pen as HGDIOBJ);
    MoveToEx(dc, x1, y1, std::ptr::null_mut());
    LineTo(dc, x2, y2);
    SelectObject(dc, old);
    DeleteObject(pen as HGDIOBJ);
}

unsafe fn draw_circle(dc: HDC, cx: i32, cy: i32, r: i32, col: u32) {
    let br = CreateSolidBrush(col);
    let ob = SelectObject(dc, br as HGDIOBJ);
    let op = SelectObject(dc, GetStockObject(NULL_PEN));
    Ellipse(dc, cx - r, cy - r, cx + r + 1, cy + r + 1);
    SelectObject(dc, op);
    SelectObject(dc, ob);
    DeleteObject(br as HGDIOBJ);
}

fn weekday_short(wd: u16) -> &'static str {
    match wd {
        0 => "SUN",
        1 => "MON",
        2 => "TUE",
        3 => "WED",
        4 => "THU",
        5 => "FRI",
        _ => "SAT",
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

/// Zeller-style weekday (0=Sun..6=Sat) for the 1st of month.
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

    // Layout: top-right Sonoma widget column (with clearance below 28px Menu Bar)
    let gap = 14;
    let margin_r = 22;
    let top_y = 44;
    let sq = 158;
    let wide_w = sq * 2 + gap;
    let left_x = scr_w - margin_r - wide_w;

    let clock_r = RECT { left: left_x, top: top_y, right: left_x + sq, bottom: top_y + sq };
    let cal_r = RECT { left: left_x + sq + gap, top: top_y, right: left_x + wide_w, bottom: top_y + sq };
    let wx_r = RECT {
        left: left_x,
        top: top_y + sq + gap,
        right: left_x + wide_w,
        bottom: top_y + sq + gap + 114,
    };

    // ─── 1. Clock Widget (Analog macOS Sonoma dark glass dial) ───────────────
    draw_glass_card(dc, &clock_r, 22, 24, 26, 34, 185, 0x00FFFFFF);
    let cx = (clock_r.left + clock_r.right) / 2;
    let cy = (clock_r.top + clock_r.bottom) / 2;
    let dial_r = 56;
    draw_circle(dc, cx, cy, dial_r + 3, 0x0024242A);
    draw_circle(dc, cx, cy, dial_r, 0x0016161C);

    // Hour tick marks
    for i in 0..12 {
        let ang = (i as f64) * std::f64::consts::TAU / 12.0 - std::f64::consts::FRAC_PI_2;
        let inner = if i % 3 == 0 { dial_r - 10 } else { dial_r - 6 };
        let x1 = cx + (ang.cos() * inner as f64).round() as i32;
        let y1 = cy + (ang.sin() * inner as f64).round() as i32;
        let x2 = cx + (ang.cos() * (dial_r - 2) as f64).round() as i32;
        let y2 = cy + (ang.sin() * (dial_r - 2) as f64).round() as i32;
        draw_line_aa(dc, x1, y1, x2, y2, if i % 3 == 0 { 2 } else { 1 }, 0x00E6E8EF);
    }

    // Hour & Minute hands
    let h_ang = (((now.wHour % 12) as f64 + now.wMinute as f64 / 60.0) / 12.0)
        * std::f64::consts::TAU
        - std::f64::consts::FRAC_PI_2;
    let m_ang = (now.wMinute as f64 / 60.0) * std::f64::consts::TAU - std::f64::consts::FRAC_PI_2;
    let hx = cx + (h_ang.cos() * 30.0).round() as i32;
    let hy = cy + (h_ang.sin() * 30.0).round() as i32;
    let mx = cx + (m_ang.cos() * 44.0).round() as i32;
    let my = cy + (m_ang.sin() * 44.0).round() as i32;
    draw_line_aa(dc, cx, cy, hx, hy, 4, 0x00FFFFFF);
    draw_line_aa(dc, cx, cy, mx, my, 2, 0x00FFFFFF);
    draw_circle(dc, cx, cy, 4, 0x003A9FFF); // macOS orange/amber center pin (BGR)

    let f_cap = make_font(10, 600, "Segoe UI Variable Text");
    let ampm = if now.wHour >= 12 { "PM" } else { "AM" };
    let h12 = match now.wHour % 12 {
        0 => 12,
        h => h,
    };
    draw_txt(
        dc,
        &format!("{}:{:02} {}", h12, now.wMinute, ampm),
        &RECT { left: clock_r.left, top: clock_r.bottom - 20, right: clock_r.right, bottom: clock_r.bottom - 4 },
        f_cap,
        0x00D8DCE6,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );
    DeleteObject(f_cap as HGDIOBJ);

    // ─── 2. Calendar Widget (macOS Sonoma red header + mini month grid) ─────
    draw_glass_card(dc, &cal_r, 22, 24, 26, 34, 185, 0x00FFFFFF);
    let f_wd = make_font(10, 700, "Segoe UI Variable Text");
    let f_day_big = make_font(22, 700, "Segoe UI Variable Display");
    let f_mo = make_font(10, 600, "Segoe UI Variable Text");
    let f_grid = make_font(9, 500, "Segoe UI Variable Text");

    draw_txt(
        dc,
        weekday_short(now.wDayOfWeek),
        &RECT { left: cal_r.left + 14, top: cal_r.top + 10, right: cal_r.left + 64, bottom: cal_r.top + 24 },
        f_wd,
        0x003A45FF, // #FF453A coral red in BGR
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );
    draw_txt(
        dc,
        &now.wDay.to_string(),
        &RECT { left: cal_r.left + 14, top: cal_r.top + 20, right: cal_r.left + 64, bottom: cal_r.top + 48 },
        f_day_big,
        0x00FFFFFF,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );
    draw_txt(
        dc,
        month_full(now.wMonth),
        &RECT { left: cal_r.left + 60, top: cal_r.top + 14, right: cal_r.right - 12, bottom: cal_r.top + 32 },
        f_mo,
        0x00CBD2DF,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
    );

    // Mini 7-column calendar grid
    let gx0 = cal_r.left + 12;
    let gy0 = cal_r.top + 52;
    let cw = (sq - 24) / 7;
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
            draw_circle(dc, dx + cw / 2, dy + ch / 2, 7, 0x003A45FF);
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

    // ─── 3. Weather Widget (Wide macOS Sonoma sky-blue glass card) ───────────
    draw_glass_card(dc, &wx_r, 22, 32, 76, 134, 192, 0x00FFFFFF);
    let wdata = weather_store().lock().unwrap().clone();
    let f_city = make_font(14, 600, "Segoe UI Variable Display");
    let f_temp = make_font(38, 300, "Segoe UI Variable Display");
    let f_cond = make_font(12, 400, "Segoe UI Variable Text");
    let f_ic = make_font(28, 400, "Segoe Fluent Icons");

    draw_txt(
        dc,
        &wdata.city,
        &RECT { left: wx_r.left + 20, top: wx_r.top + 16, right: wx_r.right - 80, bottom: wx_r.top + 36 },
        f_city,
        0x00FFFFFF,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
    );
    draw_txt(
        dc,
        &wdata.temp_c,
        &RECT { left: wx_r.left + 20, top: wx_r.top + 34, right: wx_r.left + 160, bottom: wx_r.top + 88 },
        f_temp,
        0x00FFFFFF,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );
    let cond_line = if wdata.hi_lo.is_empty() {
        wdata.cond.clone()
    } else {
        format!("{}  ·  {}", wdata.cond, wdata.hi_lo)
    };
    draw_txt(
        dc,
        &cond_line,
        &RECT { left: wx_r.left + 20, top: wx_r.top + 80, right: wx_r.right - 20, bottom: wx_r.top + 102 },
        f_cond,
        0x00EBF2FF,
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
        &RECT { left: wx_r.right - 74, top: wx_r.top + 18, right: wx_r.right - 18, bottom: wx_r.top + 74 },
        f_ic,
        0x00A8E0FF,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );

    DeleteObject(f_city as HGDIOBJ);
    DeleteObject(f_temp as HGDIOBJ);
    DeleteObject(f_cond as HGDIOBJ);
    DeleteObject(f_ic as HGDIOBJ);
}
