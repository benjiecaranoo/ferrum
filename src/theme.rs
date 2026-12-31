//! Live system theme: Windows light/dark mode (SystemUsesLightTheme), the
//! accent colour (DWM ColorizationColor) and the "Show accent color on Start
//! and taskbar" switch (ColorPrevalence). Read from the registry once a second
//! so changes in Settings apply to the bar and every panel without a restart.

use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY_CURRENT_USER, KEY_QUERY_VALUE, REG_DWORD,
};

use crate::util::{mix, rgb, wide};

const PERSONALIZE: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";
const DWM: &str = "Software\\Microsoft\\Windows\\DWM";

/// Palette for the bar and all popups. Colours are 0x00BBGGRR (`rgb`).
#[derive(Clone, Copy, PartialEq)]
pub struct Theme {
    pub light: bool,
    pub accent: u32,
    /// Accent shade used for the focused app's running pill.
    pub accent_highlight: u32,
    /// Text drawn on top of a filled accent surface.
    pub accent_contrast: u32,
    /// "Show accent color on Start and taskbar" is enabled.
    pub accent_prevalence: bool,

    // Taskbar.
    pub bar_tint: (u8, u8, u8),
    pub bar_alpha: f32,
    pub bar_fallback: u32,
    pub bar_tile: u32,
    pub bar_hover: u32,
    pub bar_top_border: u32,
    pub indicator_dim: u32,

    // Text.
    pub text: u32,
    pub text_dim: u32,
    pub text_secondary: u32,
    pub text_item: u32,

    // Panels: Start, Quick Settings, jump list, tray flyout, calendar flyout.
    pub panel_bg: u32,
    pub panel_hover: u32,
    pub panel_item_hover: u32,
    pub panel_field: u32,
    pub panel_footer: u32,
    pub panel_tile: u32,
    pub panel_tile_disabled: u32,
    pub flyout_top: u32,
    pub flyout_bottom: u32,
    pub flyout_tile: u32,
    pub flyout_tile_active: u32,
    pub divider: u32,
    pub heading: u32,
    pub today_bg: u32,
    pub today_text: u32,

    // Quick Settings sliders.
    pub slider_pill: u32,
    pub slider_track: u32,
    pub slider_knob: u32,

    // Hover preview chrome.
    pub preview_bg: u32,
    pub preview_header: u32,
    pub preview_text: u32,
    pub preview_icon: u32,
}

impl Theme {
    fn build(light: bool, accent: u32, accent_prevalence: bool) -> Theme {
        let accent_contrast = contrast_text(accent);
        let (mut bar_tint, bar_alpha) = if light {
            ((243u8, 243u8, 246u8), 0.86f32)
        } else {
            ((22u8, 23u8, 27u8), 0.90f32)
        };
        let mut panel_bg = if light { rgb(243, 244, 247) } else { rgb(24, 25, 29) };
        if accent_prevalence {
            // Windows tints the taskbar (and Start) with the accent colour
            // when "Show accent color on Start and taskbar" is on.
            let mixed = if light {
                mix(accent, rgb(243, 244, 247), 0.58)
            } else {
                mix(accent, rgb(18, 19, 23), 0.74)
            };
            bar_tint = (
                (mixed & 0xFF) as u8,
                ((mixed >> 8) & 0xFF) as u8,
                ((mixed >> 16) & 0xFF) as u8,
            );
            panel_bg = mix(panel_bg, accent, 0.08);
        }
        let bar_fallback = rgb(bar_tint.0, bar_tint.1, bar_tint.2);
        let accent_highlight = if light {
            accent
        } else {
            let (r, g, b) = (
                (accent & 0xFF) as u8,
                ((accent >> 8) & 0xFF) as u8,
                ((accent >> 16) & 0xFF) as u8,
            );
            let h = highlight_from_accent(r, g, b);
            rgb((h & 0xFF) as u8, ((h >> 8) & 0xFF) as u8, ((h >> 16) & 0xFF) as u8)
        };
        let flyout_top = if light { rgb(250, 251, 253) } else { rgb(27, 29, 34) };
        let flyout_bottom = if light { rgb(241, 243, 247) } else { rgb(21, 22, 26) };
        Theme {
            light,
            accent,
            accent_highlight,
            accent_contrast,
            accent_prevalence,
            bar_tint,
            bar_alpha,
            bar_fallback,
            bar_tile: bar_fallback,
            bar_hover: if light { rgb(0, 0, 0) } else { rgb(255, 255, 255) },
            bar_top_border: if light { rgb(0, 0, 0) } else { rgb(255, 255, 255) },
            indicator_dim: if light { rgb(120, 124, 134) } else { rgb(148, 154, 166) },
            text: if light { rgb(24, 26, 30) } else { rgb(238, 240, 245) },
            text_dim: if light { rgb(98, 102, 112) } else { rgb(148, 154, 166) },
            text_secondary: if light { rgb(72, 76, 86) } else { rgb(192, 198, 208) },
            text_item: if light { rgb(24, 26, 30) } else { rgb(238, 240, 245) },
            panel_bg,
            panel_hover: if light { rgb(228, 231, 238) } else { rgb(43, 46, 54) },
            panel_item_hover: if light { rgb(234, 237, 243) } else { rgb(40, 43, 51) },
            panel_field: if light { rgb(255, 255, 255) } else { rgb(33, 35, 41) },
            panel_footer: if light { rgb(234, 237, 242) } else { rgb(19, 20, 24) },
            panel_tile: if light { rgb(252, 252, 254) } else { rgb(33, 35, 41) },
            panel_tile_disabled: if light { rgb(236, 238, 242) } else { rgb(28, 30, 35) },
            flyout_top,
            flyout_bottom,
            flyout_tile: if light { rgb(255, 255, 255) } else { rgb(33, 35, 41) },
            flyout_tile_active: if light {
                mix(accent, rgb(250, 251, 253), 0.62)
            } else {
                mix(accent, rgb(27, 29, 34), 0.54)
            },
            divider: if light { rgb(214, 218, 226) } else { rgb(46, 49, 58) },
            heading: if light { rgb(96, 100, 110) } else { rgb(148, 154, 166) },
            today_bg: accent,
            today_text: accent_contrast,
            slider_pill: if light { rgb(255, 255, 255) } else { rgb(33, 35, 41) },
            slider_track: if light { rgb(202, 206, 214) } else { rgb(72, 76, 88) },
            slider_knob: if light { accent } else { rgb(244, 246, 250) },
            preview_bg: if light { rgb(249, 250, 252) } else { rgb(22, 23, 27) },
            preview_header: if light { rgb(238, 240, 245) } else { rgb(30, 32, 38) },
            preview_text: if light { rgb(24, 26, 30) } else { rgb(238, 240, 245) },
            preview_icon: if light { rgb(96, 100, 110) } else { rgb(156, 162, 174) },
        }
    }
}

fn cell() -> &'static Mutex<Theme> {
    static THEME: OnceLock<Mutex<Theme>> = OnceLock::new();
    THEME.get_or_init(|| Mutex::new(Theme::build(false, rgb(0, 120, 212), false)))
}

static AETHER_ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_aether_active(on: bool) {
    AETHER_ACTIVE.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn is_aether_active() -> bool {
    AETHER_ACTIVE.load(std::sync::atomic::Ordering::Relaxed)
}

/// The palette currently in effect.
pub fn current() -> Theme {
    let base = *cell().lock().unwrap_or_else(|e| e.into_inner());
    if is_aether_active() {
        let tk = crate::macwidgets::tokens();
        let acc = rgb(tk.accent_rgb.0, tk.accent_rgb.1, tk.accent_rgb.2);
        let mut t = Theme::build(tk.light, acc, false);
        if !tk.light {
            t.accent_contrast = rgb(11, 13, 18); // crisp dark ink on bright accents
            t.today_text = rgb(11, 13, 18);
            t.panel_bg = rgb(24, 30, 44);        // spec glass_elevated
        }
        return t;
    }
    base
}

unsafe fn read_dword(subkey: &str, name: &str) -> Option<u32> {
    let mut hkey: windows_sys::Win32::System::Registry::HKEY = std::ptr::null_mut();
    if RegOpenKeyExW(HKEY_CURRENT_USER, wide(subkey).as_ptr(), 0, KEY_QUERY_VALUE, &mut hkey) != 0 {
        return None;
    }
    let name_w = wide(name);
    let mut ty = 0u32;
    let mut val = 0u32;
    let mut size = 4u32;
    let res = RegQueryValueExW(
        hkey,
        name_w.as_ptr(),
        std::ptr::null(),
        &mut ty,
        &mut val as *mut u32 as *mut u8,
        &mut size,
    );
    RegCloseKey(hkey);
    if res == 0 && ty == REG_DWORD && size == 4 {
        Some(val)
    } else {
        None
    }
}

unsafe fn read_theme() -> Theme {
    let light = read_dword(PERSONALIZE, "SystemUsesLightTheme").unwrap_or(0) != 0;
    let prevalence = read_dword(PERSONALIZE, "ColorPrevalence").unwrap_or(0) != 0;
    let accent = match read_dword(DWM, "ColorizationColor") {
        Some(v) => rgb(((v >> 16) & 0xFF) as u8, ((v >> 8) & 0xFF) as u8, (v & 0xFF) as u8),
        None => match read_dword(DWM, "AccentColor") {
            // AccentColor is stored as 0xAABBGGRR.
            Some(v) => rgb((v & 0xFF) as u8, ((v >> 8) & 0xFF) as u8, ((v >> 16) & 0xFF) as u8),
            None => rgb(0, 120, 212),
        },
    };
    Theme::build(light, accent, prevalence)
}

/// Re-read the system theme. Returns true when light/dark, the accent colour
/// or the accent-on-taskbar switch changed, so open surfaces can repaint.
pub fn refresh() -> bool {
    let next = unsafe { read_theme() };
    let mut guard = cell().lock().unwrap_or_else(|e| e.into_inner());
    let changed = guard.light != next.light
        || guard.accent != next.accent
        || guard.accent_prevalence != next.accent_prevalence;
    *guard = next;
    changed
}

/// Dynamic edge/rim palette selected in Settings → Ferrum Suite (`rim=...`).
#[derive(Clone, Copy, PartialEq)]
pub struct RimColors {
    pub rim: u32,
    pub rim_hover: u32,
    pub sheen: u32,
    /// COLORREF (`0x00BBGGRR`) for `DWMWA_BORDER_COLOR`.
    pub dwm_border: u32,
}

fn read_rim_preset() -> String {
    let Ok(app) = std::env::var("APPDATA") else {
        return "rust".to_string();
    };
    let path = std::path::PathBuf::from(app)
        .join("winrust-taskbar")
        .join("settings.txt");
    let Ok(text) = std::fs::read_to_string(path) else {
        return "rust".to_string();
    };
    for line in text.lines() {
        if let Some(v) = line.trim().strip_prefix("rim=") {
            return v.trim().to_ascii_lowercase();
        }
    }
    "rust".to_string()
}

pub fn current_rim_name() -> String {
    read_rim_preset()
}

pub fn set_rim_preset(preset: &str) {
    let Ok(app) = std::env::var("APPDATA") else {
        return;
    };
    let path = std::path::PathBuf::from(app)
        .join("winrust-taskbar")
        .join("settings.txt");
    let mut lines: Vec<String> = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim().starts_with("rim="))
        .map(|l| l.to_string())
        .collect();
    lines.push(format!("rim={}", preset));
    let _ = std::fs::write(path, format!("{}\n", lines.join("\n")));
}

pub fn rim_colors() -> RimColors {
    if is_aether_active() {
        let tk = crate::macwidgets::tokens();
        let bcol = if tk.light {
            rgb(203, 213, 225)
        } else if crate::macwidgets::material() == crate::macwidgets::Material::Cyber {
            rgb(165, 243, 252)
        } else {
            rgb(64, 82, 114) // crisp Lumina 11 refractive rim
        };
        let acc = rgb(tk.accent_rgb.0, tk.accent_rgb.1, tk.accent_rgb.2);
        return RimColors {
            rim: rgb(tk.border_rgb.0, tk.border_rgb.1, tk.border_rgb.2),
            rim_hover: acc,
            sheen: rgb(255, 255, 255),
            dwm_border: bcol,
        };
    }
    match read_rim_preset().as_str() {
        "ice" => RimColors {
            rim: rgb(218, 230, 248),
            rim_hover: rgb(242, 248, 255),
            sheen: rgb(235, 244, 255),
            dwm_border: rgb(88, 104, 126),
        },
        "gold" => RimColors {
            rim: rgb(208, 168, 72),
            rim_hover: rgb(238, 198, 98),
            sheen: rgb(252, 232, 182),
            dwm_border: rgb(168, 126, 52),
        },
        "emerald" => RimColors {
            rim: rgb(56, 168, 124),
            rim_hover: rgb(82, 202, 152),
            sheen: rgb(188, 242, 218),
            dwm_border: rgb(46, 136, 92),
        },
        _ => RimColors {
            rim: rgb(198, 108, 62),
            rim_hover: rgb(228, 134, 78),
            sheen: rgb(245, 200, 170),
            dwm_border: rgb(168, 88, 48),
        },
    }
}

/// Black or white, whichever stays readable on top of `color`.
fn contrast_text(color: u32) -> u32 {
    let r = (color & 0xFF) as f32;
    let g = ((color >> 8) & 0xFF) as f32;
    let b = ((color >> 16) & 0xFF) as f32;
    let lum = (0.299 * r + 0.587 * g + 0.114 * b) / 255.0;
    if lum > 0.62 {
        rgb(20, 20, 20)
    } else {
        rgb(255, 255, 255)
    }
}

fn rgb_to_hsv(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d == 0.0 {
        0.0
    } else if max == r {
        60.0 * (((g - b) / d) % 6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let h = if h < 0.0 { h + 360.0 } else { h };
    let s = if max == 0.0 { 0.0 } else { d / max };
    (h, s, max)
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> (f32, f32, f32) {
    let c = v * s;
    let hp = (h.rem_euclid(360.0)) / 60.0;
    let x = c * (1.0 - ((hp % 2.0) - 1.0).abs());
    let (r1, g1, b1) = match hp as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    (r1 + m, g1 + m, b1 + m)
}

/// Light accent shade used for the focused taskbar indicator in dark mode.
/// Windows derives its "accent light" palette from the DWM colourisation
/// colour; warm hues are nudged toward the light highlight and desaturated.
fn highlight_from_accent(r: u8, g: u8, b: u8) -> u32 {
    let (h, s, v) = rgb_to_hsv(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
    let h2 = if h < 40.0 || h > 320.0 {
        (h + 16.0) % 360.0
    } else {
        h
    };
    let (r2, g2, b2) = hsv_to_rgb(h2, s * 0.59, v.max(0.953));
    rgb(
        (r2 * 255.0).round().clamp(0.0, 255.0) as u8,
        (g2 * 255.0).round().clamp(0.0, 255.0) as u8,
        (b2 * 255.0).round().clamp(0.0, 255.0) as u8,
    )
}
