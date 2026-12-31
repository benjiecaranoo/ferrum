//! AetherOS Unique Desktop Design — Material Engine & Bento Widgets.
//! 3 live material themes (Obsidian Glass / Nordic Frost / Cyber Slate) shared
//! across the Tri-Island Floating Top Bar, Bento Desktop Widgets, and Dock.
//!
//! Layout (Top-Left Bento Zone, `left: 16px, top: 60px`):
//!   Row 1: [ Hybrid Time & Weather Glass Card (310x96) ]
//!   Row 2: [ Telemetry Ring (149x144) ]  [ Quick Tasks (149x144) ]

use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GlobalMemoryStatusEx, MEMORYSTATUSEX};

use crate::util::wide;

static ENABLED: AtomicBool = AtomicBool::new(true);
static BLUEPRINT_MODE: AtomicBool = AtomicBool::new(false);
static WEATHER_STARTED: AtomicBool = AtomicBool::new(false);
/// 0 = Obsidian (smoked slate + amber), 1 = Nordic Frost (light + cobalt), 2 = Cyber Slate (midnight + emerald)
static MATERIAL: AtomicU8 = AtomicU8::new(0);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Material {
    Obsidian,
    Frost,
    Cyber,
}

#[derive(Clone, Copy)]
pub struct MaterialTokens {
    pub name: &'static str,
    pub light: bool,
    pub island_rgb: (u8, u8, u8),
    pub island_alpha: f32,
    pub border_rgb: (u8, u8, u8),
    pub border_alpha: f32,
    pub accent_rgb: (u8, u8, u8),
    pub text_1: u32, // BGR
    pub text_2: u32, // BGR
    pub text_3: u32, // BGR
    pub accent_bgr: u32,
}

pub fn material() -> Material {
    match MATERIAL.load(Ordering::Relaxed) {
        1 => Material::Frost,
        2 => Material::Cyber,
        _ => Material::Obsidian,
    }
}

pub fn set_material(m: Material) {
    let v = match m {
        Material::Obsidian => 0,
        Material::Frost => 1,
        Material::Cyber => 2,
    };
    MATERIAL.store(v, Ordering::Relaxed);
}

pub fn cycle_material() -> Material {
    let next = match material() {
        Material::Obsidian => Material::Frost,
        Material::Frost => Material::Cyber,
        Material::Cyber => Material::Obsidian,
    };
    set_material(next);
    next
}

pub fn tokens() -> MaterialTokens {
    match material() {
        Material::Obsidian => MaterialTokens {
            name: "Obsidian Glass",
            light: false,
            island_rgb: (18, 20, 27),
            island_alpha: 0.68, // exact blueprint --surface-island
            border_rgb: (255, 255, 255),
            border_alpha: 0.14,
            accent_rgb: (245, 158, 11),
            text_1: 0x00F7F5F4,
            text_2: 0x00B3A7A1,
            text_3: 0x007F7068,
            accent_bgr: 0x000B9EF5, // #F59E0B in BGR
        },
        Material::Frost => MaterialTokens {
            name: "Nordic Frost",
            light: true,
            island_rgb: (255, 255, 255),
            island_alpha: 0.64, // exact blueprint --surface-island
            border_rgb: (255, 255, 255),
            border_alpha: 0.78,
            accent_rgb: (37, 99, 235),
            text_1: 0x002A170F,
            text_2: 0x00695547,
            text_3: 0x00A79183,
            accent_bgr: 0x00EB6325, // #2563EB in BGR
        },
        Material::Cyber => MaterialTokens {
            name: "Cyber Slate",
            light: false,
            island_rgb: (9, 20, 32),
            island_alpha: 0.70, // exact blueprint --surface-island
            border_rgb: (52, 211, 153),
            border_alpha: 0.22,
            accent_rgb: (16, 185, 129),
            text_1: 0x00F5FDEC,
            text_2: 0x00B8A394,
            text_3: 0x008B7464,
            accent_bgr: 0x0081B910, // #10B981 in BGR
        },
    }
}

pub fn live_ram_percent() -> u32 {
    unsafe {
        let mut ms: MEMORYSTATUSEX = std::mem::zeroed();
        ms.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut ms) != 0 {
            ms.dwMemoryLoad
        } else {
            28
        }
    }
}

#[derive(Clone)]
struct WeatherData {
    temp_c: String,
    cond: String,
    city: String,
}

fn weather_store() -> &'static Mutex<WeatherData> {
    static STORE: OnceLock<Mutex<WeatherData>> = OnceLock::new();
    STORE.get_or_init(|| {
        Mutex::new(WeatherData {
            temp_c: "—°".to_string(),
            cond: "Clear".to_string(),
            city: "Local".to_string(),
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

pub fn is_blueprint() -> bool {
    BLUEPRINT_MODE.load(Ordering::Relaxed)
}

pub fn toggle_blueprint() -> bool {
    let next = !is_blueprint();
    BLUEPRINT_MODE.store(next, Ordering::Relaxed);
    next
}

pub fn ensure_weather_fetch(hwnd_raw: isize) {
    if WEATHER_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        let out = std::process::Command::new("curl.exe")
            .args(["-s", "--max-time", "6", "https://wttr.in/?format=%l|%t|%C"])
            .output();
        if let Ok(o) = out {
            if o.status.success() {
                let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
                let parts: Vec<&str> = s.split('|').collect();
                if parts.len() >= 3 {
                    let mut w = weather_store().lock().unwrap();
                    let city = parts[0].trim();
                    w.city = if city.is_empty() {
                        "Local".to_string()
                    } else {
                        city.split(',').next().unwrap_or(city).trim().to_string()
                    };
                    w.temp_c = parts[1].trim().trim_start_matches('+').to_string();
                    w.cond = parts[2].trim().to_string();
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

pub unsafe fn draw_glass_card(dc: HDC, r: &RECT, rad: i32, rgb_fill: (u8, u8, u8), alpha: f32, border_rgb: (u8, u8, u8), border_a: f32) {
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
        for y in 0..h {
            let cy = if y < rad {
                rad_f - 0.5 - y as f32
            } else if y >= h - rad {
                y as f32 - (h - rad) as f32 + 0.5
            } else {
                0.0
            };
            // Exact blueprint glass specular bevel: brighter along top edge
            let sheen = (1.0 - y as f32 / h as f32) * 0.085;
            let top_bevel = y == 1;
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
                let is_border = dist > (rad_f - 1.15) || x == 0 || x == w - 1 || y == 0 || y == h - 1;
                let a_f = (if is_border {
                    border_a.max(alpha)
                } else if top_bevel {
                    (alpha + 0.16).min(1.0)
                } else {
                    alpha + sheen
                }).clamp(0.0, 1.0) * cov;
                let (cr, cg, cb) = if is_border {
                    (border_rgb.0 as f32, border_rgb.1 as f32, border_rgb.2 as f32)
                } else if top_bevel {
                    (255.0, 255.0, 255.0)
                } else {
                    (
                        (rgb_fill.0 as f32 + sheen * 255.0).min(255.0),
                        (rgb_fill.1 as f32 + sheen * 255.0).min(255.0),
                        (rgb_fill.2 as f32 + sheen * 255.0).min(255.0),
                    )
                };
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

unsafe fn draw_card_shadow(dc: HDC, r: &RECT, rad: i32) {
    let sr = RECT { left: r.left - 2, top: r.top + 6, right: r.right + 2, bottom: r.bottom + 8 };
    draw_glass_card(dc, &sr, rad + 2, (0, 0, 0), 0.22, (0, 0, 0), 0.0);
}

unsafe fn draw_ring_aa(dc: HDC, cx: i32, cy: i32, radius: f32, thickness: f32, pct: f32, track_rgb: (u8, u8, u8), fill_rgb: (u8, u8, u8)) {
    let d = ((radius + thickness + 3.0) * 2.0).ceil() as i32;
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
        let half = d as f32 * 0.5;
        let inner = radius - thickness * 0.5;
        let outer = radius + thickness * 0.5;
        let max_ang = pct.clamp(0.0, 1.0) * std::f32::consts::TAU;
        for y in 0..d {
            let dy = y as f32 + 0.5 - half;
            for x in 0..d {
                let dx = x as f32 + 0.5 - half;
                let dist = (dx * dx + dy * dy).sqrt();
                let cov_in = (dist - inner + 0.6).clamp(0.0, 1.0);
                let cov_out = (outer - dist + 0.6).clamp(0.0, 1.0);
                let cov = cov_in.min(cov_out);
                if cov <= 0.0 {
                    px[(y * d + x) as usize] = 0;
                    continue;
                }
                // Angle clockwise from 12 o'clock
                let mut ang = dy.atan2(dx) + std::f32::consts::FRAC_PI_2;
                if ang < 0.0 {
                    ang += std::f32::consts::TAU;
                }
                let is_fill = ang <= max_ang;
                let (cr, cg, cb, base_a) = if is_fill {
                    (fill_rgb.0 as f32, fill_rgb.1 as f32, fill_rgb.2 as f32, 0.96)
                } else {
                    (track_rgb.0 as f32, track_rgb.1 as f32, track_rgb.2 as f32, 0.22)
                };
                let a = cov * base_a;
                px[(y * d + x) as usize] = ((a * 255.0) as u32) << 24
                    | ((cr * a) as u32) << 16
                    | ((cg * a) as u32) << 8
                    | (cb * a) as u32;
            }
        }
        let bf = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        AlphaBlend(dc, cx - d / 2, cy - d / 2, d, d, tmp_dc, 0, 0, d, d, bf);
        SelectObject(tmp_dc, old);
        DeleteObject(dib as HGDIOBJ);
    }
    DeleteDC(tmp_dc);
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

unsafe fn draw_bp_tag(dc: HDC, x: i32, y: i32, text: &str, bg_col: u32, fg_col: u32) {
    let f = make_font(9, 700, "Cascadia Mono");
    let old = SelectObject(dc, f as HGDIOBJ);
    let ws = wide(text);
    let mut sz = SIZE { cx: 0, cy: 0 };
    GetTextExtentPoint32W(dc, ws.as_ptr(), (ws.len() - 1) as i32, &mut sz);
    let tr = RECT { left: x, top: y, right: x + sz.cx + 10, bottom: y + 16 };
    let br = CreateSolidBrush(bg_col);
    FillRect(dc, &tr, br);
    DeleteObject(br as HGDIOBJ);
    SetTextColor(dc, fg_col);
    SetBkMode(dc, TRANSPARENT as i32);
    let mut rr = tr;
    DrawTextW(dc, ws.as_ptr(), (ws.len() - 1) as i32, &mut rr, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    SelectObject(dc, old);
    DeleteObject(f as HGDIOBJ);
}

fn wd_short(wd: u16) -> &'static str {
    match wd { 0 => "Sun", 1 => "Mon", 2 => "Tue", 3 => "Wed", 4 => "Thu", 5 => "Fri", _ => "Sat" }
}
fn mo_short(m: u16) -> &'static str {
    match m { 1 => "Jan", 2 => "Feb", 3 => "Mar", 4 => "Apr", 5 => "May", 6 => "Jun", 7 => "Jul", 8 => "Aug", 9 => "Sep", 10 => "Oct", 11 => "Nov", _ => "Dec" }
}

pub unsafe fn paint_desktop(dc: HDC, scr_w: i32, scr_h: i32) {
    if !is_enabled() || scr_w < 700 || scr_h < 420 {
        return;
    }
    let tk = tokens();
    let mut now: SYSTEMTIME = std::mem::zeroed();
    GetLocalTime(&mut now);

    // AetherOS Bento Widgets Zone (top-left, below 46px floating Tri-Island bar)
    let left_x = 18;
    let top_y = 62;
    let wide_w = 310;
    let gap = 12;
    let half_w = (wide_w - gap) / 2;

    let hero_r = RECT { left: left_x, top: top_y, right: left_x + wide_w, bottom: top_y + 98 };
    let ring_r = RECT { left: left_x, top: hero_r.bottom + gap, right: left_x + half_w, bottom: hero_r.bottom + gap + 146 };
    let task_r = RECT { left: left_x + half_w + gap, top: hero_r.bottom + gap, right: left_x + wide_w, bottom: hero_r.bottom + gap + 146 };

    // ─── 1. Hybrid Time & Weather Glass Card ────────────────────────────────
    draw_card_shadow(dc, &hero_r, 18);
    draw_glass_card(dc, &hero_r, 18, tk.island_rgb, tk.island_alpha, tk.border_rgb, tk.border_alpha);

    let wdata = weather_store().lock().unwrap().clone();
    let f_meta = make_font(10, 600, "Segoe UI Variable Small Semibold");
    let f_time = make_font(36, 700, "Segoe UI Variable Display");
    let f_sub = make_font(11, 500, "Segoe UI Variable Text");
    let f_ic = make_font(22, 400, "Segoe Fluent Icons");

    draw_txt(
        dc,
        &format!("{} · {}", wdata.city.to_uppercase(), wdata.cond.to_uppercase()),
        &RECT { left: hero_r.left + 16, top: hero_r.top + 14, right: hero_r.right - 72, bottom: hero_r.top + 28 },
        f_meta,
        tk.text_3,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
    );
    draw_txt(
        dc,
        &format!("{:02}:{:02}", now.wHour, now.wMinute),
        &RECT { left: hero_r.left + 16, top: hero_r.top + 28, right: hero_r.right - 72, bottom: hero_r.top + 68 },
        f_time,
        tk.text_1,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );
    draw_txt(
        dc,
        &format!("{}, {} {} · {}", wd_short(now.wDayOfWeek), mo_short(now.wMonth), now.wDay, wdata.temp_c),
        &RECT { left: hero_r.left + 16, top: hero_r.bottom - 28, right: hero_r.right - 72, bottom: hero_r.bottom - 12 },
        f_sub,
        tk.text_2,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );

    // Accent icon badge on right side of hero card
    let badge_r = RECT { left: hero_r.right - 64, top: hero_r.top + 25, right: hero_r.right - 16, bottom: hero_r.top + 73 };
    draw_glass_card(dc, &badge_r, 14, tk.accent_rgb, 0.20, tk.accent_rgb, 0.42);
    let glyph = if wdata.cond.to_ascii_lowercase().contains("rain") {
        "\u{E9C0}"
    } else if wdata.cond.to_ascii_lowercase().contains("cloud") {
        "\u{E753}"
    } else {
        "\u{E706}"
    };
    draw_txt(dc, glyph, &badge_r, f_ic, tk.accent_bgr, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

    DeleteObject(f_meta as HGDIOBJ);
    DeleteObject(f_time as HGDIOBJ);
    DeleteObject(f_sub as HGDIOBJ);
    DeleteObject(f_ic as HGDIOBJ);

    // ─── 2. System Telemetry Ring Card ──────────────────────────────────────
    draw_card_shadow(dc, &ring_r, 18);
    draw_glass_card(dc, &ring_r, 18, tk.island_rgb, tk.island_alpha, tk.border_rgb, tk.border_alpha);

    let ram = live_ram_percent();
    let rcx = (ring_r.left + ring_r.right) / 2;
    let rcy = ring_r.top + 56;
    let track_rgb = if tk.light { (15, 23, 42) } else { (160, 170, 190) };
    draw_ring_aa(dc, rcx, rcy, 31.0, 6.0, ram as f32 / 100.0, track_rgb, tk.accent_rgb);

    let f_pct = make_font(15, 700, "Segoe UI Variable Display");
    let f_lbl = make_font(12, 600, "Segoe UI Variable Text");
    let f_tiny = make_font(10, 500, "Segoe UI Variable Small");
    draw_txt(dc, &format!("{}%", ram), &RECT { left: rcx - 32, top: rcy - 14, right: rcx + 32, bottom: rcy + 14 }, f_pct, tk.text_1, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    draw_txt(dc, "System RAM", &RECT { left: ring_r.left + 8, top: ring_r.bottom - 44, right: ring_r.right - 8, bottom: ring_r.bottom - 26 }, f_lbl, tk.text_1, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    draw_txt(dc, "FERRUM · DWM", &RECT { left: ring_r.left + 8, top: ring_r.bottom - 26, right: ring_r.right - 8, bottom: ring_r.bottom - 12 }, f_tiny, tk.text_3, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

    DeleteObject(f_pct as HGDIOBJ);
    DeleteObject(f_lbl as HGDIOBJ);
    DeleteObject(f_tiny as HGDIOBJ);

    // ─── 3. Quick Tasks Card ────────────────────────────────────────────────
    draw_card_shadow(dc, &task_r, 18);
    draw_glass_card(dc, &task_r, 18, tk.island_rgb, tk.island_alpha, tk.border_rgb, tk.border_alpha);

    let f_hdr = make_font(10, 700, "Segoe UI Variable Small Semibold");
    let f_item = make_font(11, 500, "Segoe UI Variable Text");
    draw_txt(dc, "QUICK TASKS", &RECT { left: task_r.left + 14, top: task_r.top + 14, right: task_r.right - 14, bottom: task_r.top + 28 }, f_hdr, tk.text_3, DT_LEFT | DT_VCENTER | DT_SINGLELINE);

    let tasks = [
        (true, "Tri-Island Bar"),
        (true, "Bento Widgets"),
        (false, "Dock Physics"),
        (false, "Push Commits"),
    ];
    for (i, (done, label)) in tasks.iter().enumerate() {
        let ty = task_r.top + 38 + i as i32 * 24;
        let box_r = RECT { left: task_r.left + 14, top: ty + 2, right: task_r.left + 26, bottom: ty + 14 };
        draw_glass_card(
            dc,
            &box_r,
            4,
            if *done { tk.accent_rgb } else { tk.island_rgb },
            if *done { 0.90 } else { 0.25 },
            if *done { tk.accent_rgb } else { tk.border_rgb },
            if *done { 0.95 } else { 0.35 },
        );
        draw_txt(
            dc,
            label,
            &RECT { left: task_r.left + 34, top: ty - 1, right: task_r.right - 10, bottom: ty + 17 },
            f_item,
            if *done { tk.text_3 } else { tk.text_1 },
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
    }
    DeleteObject(f_hdr as HGDIOBJ);
    DeleteObject(f_item as HGDIOBJ);

    // ─── Architectural Blueprint Overlay (toggleable) ───────────────────────
    if is_blueprint() {
        let amber = 0x000B9EF5; // #F59E0B in BGR
        let cyan = 0x00D4B606;  // #06B6D4 in BGR
        let safe_r = RECT { left: 2, top: 52, right: scr_w - 2, bottom: scr_h - 68 };
        draw_dashed_rect(dc, &safe_r, cyan);
        draw_bp_tag(dc, 14, scr_h - 90, "DESKTOP CANVAS · SAFE TOP: 52px · SAFE BOTTOM: 68px · Z: 10", cyan, 0x00161004);

        let zone_r = RECT { left: left_x - 4, top: top_y - 4, right: left_x + wide_w + 4, bottom: ring_r.bottom + 4 };
        draw_dashed_rect(dc, &zone_r, amber);
        draw_bp_tag(dc, left_x, top_y - 20, &format!("BENTO WIDGETS · {} · Z: 100", tk.name.to_uppercase()), amber, 0x000E0A09);

        let icon_zone = RECT { left: scr_w - 114, top: 60, right: scr_w - 12, bottom: scr_h - 78 };
        draw_dashed_rect(dc, &icon_zone, amber);
        draw_bp_tag(dc, scr_w - 178, 42, "ICON GRID · RIGHT · Z: 100", amber, 0x000E0A09);
    }
}
