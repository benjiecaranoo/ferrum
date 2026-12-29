//! Anti-aliased vector glyphs for the bar.
//!
//! GDI does not anti-alias lines or curves, which made small taskbar glyphs
//! look chunky and uneven. Every glyph is rasterised 8x larger into a
//! temporary 32-bit canvas with GDI primitives, box-filtered down to the
//! requested pixel size, then coloured per pixel (flat colour, gradients for
//! the Start logo and Search magnifier, translucent fills for the Task View
//! cards) and cached as premultiplied BGRA.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::Graphics::Gdi::*;

use crate::canvas::Canvas;
use crate::util::{mix, rgb};

pub const START: u8 = 1;
pub const SEARCH: u8 = 2;
pub const TASK_BACK: u8 = 3;
pub const CHEVRON: u8 = 5;
pub const WIFI: u8 = 6;
pub const VOLUME: u8 = 7;
pub const PLACEHOLDER: u8 = 9;
pub const SEARCH_LENS: u8 = 10;
pub const TASK_FRONT: u8 = 11;
pub const ETHERNET: u8 = 12;
pub const POWER: u8 = 13;
pub const MAGNIFY: u8 = 14;
pub const GEAR: u8 = 15;
pub const SUN: u8 = 16;
pub const MOON: u8 = 17;
pub const PIN: u8 = 18;
pub const WINDOW_PLUS: u8 = 19;
pub const FOLDER: u8 = 20;
pub const CLOSE: u8 = 21;
pub const WIDGETS: u8 = 22;
pub const BELL: u8 = 23;
pub const DOT: u8 = 24;
pub const DOC: u8 = 25;
pub const DOWNLOAD: u8 = 26;
pub const GLOBE: u8 = 27;
pub const USER_FOLDER: u8 = 28;
pub const VOLUME_MUTE: u8 = 29;
pub const BLUETOOTH: u8 = 30;
pub const AIRPLANE: u8 = 31;
pub const LEAF: u8 = 32;
pub const CHEVRON_RIGHT: u8 = 33;
pub const ACCESSIBILITY: u8 = 34;

const SUPERSAMPLE: i32 = 8;

thread_local! {
    static CACHE: RefCell<HashMap<(u8, i32, u32, u8), Rc<Vec<u8>>>> = RefCell::new(HashMap::new());
}

/// Clear cached supersampled glyphs (e.g. on system theme change).
pub fn clear_cache() {
    CACHE.with(|c| c.borrow_mut().clear());
}

/// Paint glyph `id` centred on (cx, cy) inside a `size` px square.
pub unsafe fn paint(canvas: &mut Canvas, id: u8, cx: i32, cy: i32, size: i32, color: u32) {
    paint_alpha(canvas, id, cx, cy, size, color, 1.0);
}

/// Paint glyph `id` with an extra opacity multiplier in 0..=1.
pub unsafe fn paint_alpha(
    canvas: &mut Canvas,
    id: u8,
    cx: i32,
    cy: i32,
    size: i32,
    color: u32,
    opacity: f32,
) {
    let size = size.max(4);
    let op = (opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
    let key = (id, size, color, op);
    let cached = CACHE.with(|c| c.borrow().get(&key).cloned());
    let bitmap = match cached {
        Some(b) => b,
        None => {
            let data = Rc::new(rasterize(id, size, color, op));
            CACHE.with(|c| {
                let mut map = c.borrow_mut();
                if map.len() > 256 {
                    map.clear();
                }
                map.insert(key, data.clone());
            });
            data
        }
    };
    canvas.blend_bitmap(&bitmap, size, size, cx - size / 2, cy - size / 2);
}

/// Stroke width in supersampled pixels: about 1.5 logical px at 100% DPI.
fn stroke(s: i32) -> i32 {
    ((s as f32) * 0.095).round().max(1.0) as i32
}

fn fx(v: f32) -> i32 {
    v.round() as i32
}

unsafe fn rasterize(id: u8, size: i32, color: u32, opacity: u8) -> Vec<u8> {
    let big = size * SUPERSAMPLE;
    let Some(tmp) = Canvas::new(big, big) else {
        return vec![0u8; (size * size * 4) as usize];
    };
    let white = rgb(255, 255, 255);
    let c = big / 2;
    match id {
        START => draw_start(tmp.dc, white, c, c, big),
        SEARCH => draw_search(tmp.dc, white, c, c, big),
        SEARCH_LENS => draw_search_lens(tmp.dc, white, c, c, big),
        TASK_BACK => draw_task_card(tmp.dc, white, c, c, big, 1.0, -1.0),
        TASK_FRONT => draw_task_card(tmp.dc, white, c, c, big, -1.0, 1.0),
        CHEVRON => draw_chevron(tmp.dc, white, c, c, big),
        WIFI => draw_wifi(tmp.dc, white, c, c, big),
        ETHERNET => draw_ethernet(tmp.dc, white, c, c, big),
        VOLUME => draw_volume(tmp.dc, white, c, c, big),
        POWER => draw_power(tmp.dc, white, c, c, big),
        MAGNIFY => draw_magnify(tmp.dc, white, c, c, big),
        GEAR => draw_gear(tmp.dc, white, c, c, big),
        SUN => draw_sun(tmp.dc, white, c, c, big),
        MOON => draw_moon(tmp.dc, white, c, c, big),
        PIN => draw_pin(tmp.dc, white, c, c, big),
        WINDOW_PLUS => draw_window_plus(tmp.dc, white, c, c, big),
        FOLDER => draw_folder(tmp.dc, white, c, c, big),
        CLOSE => draw_close(tmp.dc, white, c, c, big),
        WIDGETS => draw_widgets(tmp.dc, white, c, c, big),
        BELL => draw_bell(tmp.dc, white, c, c, big),
        DOT => draw_dot(tmp.dc, white, c, c, big),
        DOC => draw_doc(tmp.dc, white, c, c, big),
        DOWNLOAD => draw_download(tmp.dc, white, c, c, big),
        GLOBE => draw_globe(tmp.dc, white, c, c, big),
        USER_FOLDER => draw_user_folder(tmp.dc, white, c, c, big),
        VOLUME_MUTE => draw_volume_mute(tmp.dc, white, c, c, big),
        BLUETOOTH => draw_bluetooth(tmp.dc, white, c, c, big),
        AIRPLANE => draw_airplane(tmp.dc, white, c, c, big),
        LEAF => draw_leaf(tmp.dc, white, c, c, big),
        CHEVRON_RIGHT => draw_chevron_right(tmp.dc, white, c, c, big),
        ACCESSIBILITY => draw_accessibility(tmp.dc, white, c, c, big),
        _ => draw_placeholder(tmp.dc, white, c, c, big),
    }

    // Box-filter the white coverage down to `size`, then shade each pixel.
    let src = std::slice::from_raw_parts(tmp.bits, (big * big * 4) as usize);
    let samples = (SUPERSAMPLE * SUPERSAMPLE) as u32;
    let mut out = vec![0u8; (size * size * 4) as usize];
    for oy in 0..size {
        for ox in 0..size {
            let mut acc = 0u32;
            for sy in 0..SUPERSAMPLE {
                let base = ((oy * SUPERSAMPLE + sy) * big + ox * SUPERSAMPLE) * 4;
                for sx in 0..SUPERSAMPLE {
                    let i = (base + sx * 4) as usize;
                    acc += src[i].max(src[i + 1]).max(src[i + 2]) as u32;
                }
            }
            let cov = acc / samples;
            if cov == 0 {
                continue;
            }
            let (shade, alpha_scale) = pixel_style(id, ox, oy, size, color);
            let alpha = ((cov as f32) * alpha_scale * (opacity as f32 / 255.0)).round() as u32;
            let alpha = alpha.min(255);
            if alpha == 0 {
                continue;
            }
            let cr = (shade & 0xFF) as u32;
            let cg = ((shade >> 8) & 0xFF) as u32;
            let cb = ((shade >> 16) & 0xFF) as u32;
            let o = ((oy * size + ox) * 4) as usize;
            out[o] = ((cb * alpha + 127) / 255) as u8;
            out[o + 1] = ((cg * alpha + 127) / 255) as u8;
            out[o + 2] = ((cr * alpha + 127) / 255) as u8;
            out[o + 3] = alpha as u8;
        }
    }
    out
}

/// Colour and opacity for an output pixel of a glyph.
fn pixel_style(id: u8, ox: i32, oy: i32, size: i32, base: u32) -> (u32, f32) {
    let f = size as f32;
    match id {
        START => {
            // Diagonal gradient from light sky blue (top-left) to deep blue
            // (bottom-right), weighted slightly toward the vertical axis.
            let denom = (f - 1.0).max(1.0);
            let u = ox as f32 / denom;
            let v = oy as f32 / denom;
            let t = (0.35 * u + 0.65 * v).clamp(0.0, 1.0);
            (mix(rgb(127, 222, 255), rgb(12, 157, 255), t), 1.0)
        }
        WIDGETS => {
            // Windows 11 Fluent Widgets dashboard: bright cyan left pane
            // transitioning to cobalt blue across the stacked right panes.
            let denom = (f - 1.0).max(1.0);
            let u = ox as f32 / denom;
            let v = oy as f32 / denom;
            if u < 0.48 {
                let t = (0.25 * u + 0.75 * v).clamp(0.0, 1.0);
                (mix(rgb(125, 228, 255), rgb(38, 168, 255), t), 1.0)
            } else {
                let t = (0.3 * (u - 0.48) + 0.7 * v).clamp(0.0, 1.0);
                (mix(rgb(76, 194, 255), rgb(0, 120, 212), t), 1.0)
            }
        }
        SEARCH => {
            // The ring is accent blue, warming to teal and green across the
            // upper-right arc; the diagonal handle stays accent blue.
            let c = f / 2.0;
            let rcx = c - 0.046 * f;
            let rcy = c - 0.062 * f;
            let dx = (ox as f32 + 0.5) - rcx;
            let dy = (oy as f32 + 0.5) - rcy;
            let ang = dy.atan2(dx).to_degrees();
            let blue = rgb(0, 120, 211);
            let stops: [(f32, u32); 7] = [
                (-145.0, blue),
                (-115.0, rgb(34, 158, 178)),
                (-75.0, rgb(86, 216, 128)),
                (-40.0, rgb(95, 226, 119)),
                (0.0, rgb(65, 193, 148)),
                (25.0, rgb(14, 147, 196)),
                (40.0, blue),
            ];
            if ang < stops[0].0 || ang > stops[6].0 {
                return (blue, 1.0);
            }
            for w in stops.windows(2) {
                let (a0, c0) = w[0];
                let (a1, c1) = w[1];
                if ang >= a0 && ang <= a1 {
                    let t = if a1 > a0 { (ang - a0) / (a1 - a0) } else { 0.0 };
                    return (mix(c0, c1, t), 1.0);
                }
            }
            (blue, 1.0)
        }
        SEARCH_LENS => (base, 0.17),
        TASK_BACK => {
            // Light card, top-right: 18x16 with a soft top-to-bottom falloff.
            let w = 0.75 * f;
            let h = 0.6667 * f;
            let left = f / 2.0 + 0.125 * f - w / 2.0;
            let top = f / 2.0 - 0.125 * f - h / 2.0;
            let u = (((ox as f32 + 0.5) - left) / w).clamp(0.0, 1.0);
            let v = (((oy as f32 + 0.5) - top) / h).clamp(0.0, 1.0);
            let g = (255.0 - 10.0 * u - 24.0 * v).clamp(0.0, 255.0) as u8;
            (rgb(g, g, g), 1.0)
        }
        TASK_FRONT => {
            // Translucent grey card, bottom-left, drawn over the light card.
            let w = 0.75 * f;
            let h = 0.6667 * f;
            let left = f / 2.0 - 0.125 * f - w / 2.0;
            let top = f / 2.0 + 0.125 * f - h / 2.0;
            let u = (((ox as f32 + 0.5) - left) / w).clamp(0.0, 1.0);
            let v = (((oy as f32 + 0.5) - top) / h).clamp(0.0, 1.0);
            let g = (167.0 - 15.0 * u - 26.0 * v).clamp(0.0, 255.0) as u8;
            (rgb(g, g, g), 0.589)
        }
        _ => (base, 1.0),
    }
}

/// Windows 11 Start logo: four sharp panes with a 1 px cross gap, filling the
/// whole glyph box (23 px at 100% DPI).
unsafe fn draw_start(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let brush = CreateSolidBrush(color);
    let old_b = SelectObject(hdc, brush as HGDIOBJ);
    let old_p = SelectObject(hdc, GetStockObject(NULL_PEN) as HGDIOBJ);

    let gap = (f / 23.0).round().max(1.0);
    let cell = ((f - gap) / 2.0).round();
    let total = cell * 2.0 + gap;
    let left = (cx as f32 - total / 2.0).round();
    let top = (cy as f32 - total / 2.0).round();
    for (col, row) in [(0.0f32, 0.0f32), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
        let x = left + col * (cell + gap);
        let y = top + row * (cell + gap);
        Rectangle(hdc, x as i32, y as i32, (x + cell) as i32, (y + cell) as i32);
    }

    SelectObject(hdc, old_p);
    SelectObject(hdc, old_b);
    DeleteObject(brush as HGDIOBJ);
}

/// Magnifier for the icon-only Search button: thick ring, diagonal handle
/// with a rounded tip.
unsafe fn draw_search(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let pw = ((f * 0.108).round() as i32).max(2);
    let pen = CreatePen(PS_SOLID, pw, color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);

    let r = 0.338 * f;
    let ox = cx as f32 - 0.046 * f;
    let oy = cy as f32 - 0.062 * f;
    Ellipse(hdc, fx(ox - r), fx(oy - r), fx(ox + r), fx(oy + r));

    let k = 0.70710678f32;
    let sx = ox + r * k;
    let sy = oy + r * k;
    let ex = sx + 0.20 * f;
    let ey = sy + 0.20 * f;
    MoveToEx(hdc, fx(sx), fx(sy), std::ptr::null_mut());
    LineTo(hdc, fx(ex), fx(ey));

    // Rounded cap at the end of the handle.
    let cap = (pw as f32 / 2.0).round() as i32;
    let brush = CreateSolidBrush(color);
    let old_b = SelectObject(hdc, brush as HGDIOBJ);
    let old_np = SelectObject(hdc, GetStockObject(NULL_PEN) as HGDIOBJ);
    Ellipse(hdc, fx(ex) - cap, fx(ey) - cap, fx(ex) + cap, fx(ey) + cap);
    SelectObject(hdc, old_np);
    SelectObject(hdc, old_b);
    DeleteObject(brush as HGDIOBJ);

    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// Filled disc that becomes the translucent lens interior of the magnifier.
unsafe fn draw_search_lens(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let brush = CreateSolidBrush(color);
    let old_b = SelectObject(hdc, brush as HGDIOBJ);
    let old_p = SelectObject(hdc, GetStockObject(NULL_PEN) as HGDIOBJ);
    let r = 0.338 * f;
    let ox = cx as f32 - 0.046 * f;
    let oy = cy as f32 - 0.062 * f;
    Ellipse(hdc, fx(ox - r), fx(oy - r), fx(ox + r), fx(oy + r));
    SelectObject(hdc, old_p);
    SelectObject(hdc, old_b);
    DeleteObject(brush as HGDIOBJ);
}

/// One card of the Task View icon: 18x16 px at 24 px glyph size, nudged to a
/// corner by (sx, sy).
unsafe fn draw_task_card(
    hdc: HDC,
    color: u32,
    cx: i32,
    cy: i32,
    s: i32,
    sx: f32,
    sy: f32,
) {
    let f = s as f32;
    let brush = CreateSolidBrush(color);
    let old_b = SelectObject(hdc, brush as HGDIOBJ);
    let old_p = SelectObject(hdc, GetStockObject(NULL_PEN) as HGDIOBJ);
    let w = 0.75 * f;
    let h = 0.6667 * f;
    let mx = cx as f32 + sx * 0.125 * f;
    let my = cy as f32 + sy * 0.125 * f;
    let corner = (0.125 * f) as i32;
    RoundRect(
        hdc,
        fx(mx - w / 2.0),
        fx(my - h / 2.0),
        fx(mx + w / 2.0),
        fx(my + h / 2.0),
        corner,
        corner,
    );
    SelectObject(hdc, old_p);
    SelectObject(hdc, old_b);
    DeleteObject(brush as HGDIOBJ);
}

/// Up chevron for the hidden-icons flyout.
unsafe fn draw_chevron(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let pen = CreatePen(PS_SOLID, stroke(s), color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);

    MoveToEx(
        hdc,
        fx(cx as f32 - 0.32 * f),
        fx(cy as f32 + 0.13 * f),
        std::ptr::null_mut(),
    );
    LineTo(hdc, cx, fx(cy as f32 - 0.20 * f));
    LineTo(hdc, fx(cx as f32 + 0.32 * f), fx(cy as f32 + 0.13 * f));

    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// Wired Ethernet tray glyph: a monitor outline, a plug on its right side and
/// the cable running down. Drawn on a 16x16 pixel grid so every line lands on
/// exact pixels at 100% DPI.
unsafe fn draw_ethernet(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let cell = f / 16.0;
    let left = cx as f32 - f / 2.0;
    let top = cy as f32 - f / 2.0;
    let brush = CreateSolidBrush(color);
    let old_b = SelectObject(hdc, brush as HGDIOBJ);
    let old_p = SelectObject(hdc, GetStockObject(NULL_PEN) as HGDIOBJ);

    let fill = |x0: i32, y0: i32, x1: i32, y1: i32| {
        let l = fx(left + x0 as f32 * cell);
        let t = fx(top + y0 as f32 * cell);
        let r = fx(left + (x1 + 1) as f32 * cell);
        let b = fx(top + (y1 + 1) as f32 * cell);
        Rectangle(hdc, l, t, r, b);
    };

    // Monitor: left column, top bar, bottom bar.
    fill(0, 0, 0, 12);
    fill(0, 0, 9, 0);
    fill(0, 12, 11, 12);
    // Plug body on the monitor's right, with a divider near the top.
    fill(11, 0, 15, 0);
    fill(11, 2, 15, 2);
    fill(11, 6, 15, 6);
    fill(11, 0, 11, 6);
    fill(15, 0, 15, 6);
    // Cable from the plug down to the baseline.
    fill(13, 6, 13, 15);
    // Stand: two legs and a foot.
    fill(5, 13, 5, 14);
    fill(10, 13, 10, 14);
    fill(3, 15, 11, 15);

    SelectObject(hdc, old_p);
    SelectObject(hdc, old_b);
    DeleteObject(brush as HGDIOBJ);
}

/// Wi-Fi: three thin fan arcs over a dot, shown when an 802.11 link is up.
unsafe fn draw_wifi(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let pen = CreatePen(PS_SOLID, stroke(s), color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);

    let apex_x = cx as f32;
    let apex_y = cy as f32 + 0.34 * f;
    // 38 degrees either side of vertical: keeps the widest arc inside the box.
    let sin = 0.6157f32;
    let cos = 0.7880f32;
    for &frac in &[0.30f32, 0.52, 0.74] {
        let r = frac * f;
        let ox = r * sin;
        let oy = r * cos;
        Arc(
            hdc,
            fx(apex_x - r),
            fx(apex_y - r),
            fx(apex_x + r),
            fx(apex_y + r),
            fx(apex_x + ox),
            fx(apex_y - oy),
            fx(apex_x - ox),
            fx(apex_y - oy),
        );
    }

    // Dot under the arcs.
    let dr = 0.085 * f;
    let brush = CreateSolidBrush(color);
    let old_b = SelectObject(hdc, brush as HGDIOBJ);
    let dot_pen = CreatePen(PS_SOLID, 1, color);
    let old_p = SelectObject(hdc, dot_pen as HGDIOBJ);
    Ellipse(hdc, fx(apex_x - dr), fx(apex_y - dr), fx(apex_x + dr), fx(apex_y + dr));
    SelectObject(hdc, old_p);
    SelectObject(hdc, old_b);
    DeleteObject(dot_pen as HGDIOBJ);
    DeleteObject(brush as HGDIOBJ);

    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// Volume: a hollow speaker outline with three sound waves to its right.
unsafe fn draw_volume(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let cxf = cx as f32;
    let cyf = cy as f32;

    // Speaker outline: short body on the left, cone flaring out to the right.
    let pts = [
        POINT { x: fx(cxf - 0.469 * f), y: fx(cyf - 0.156 * f) },
        POINT { x: fx(cxf - 0.219 * f), y: fx(cyf - 0.156 * f) },
        POINT { x: fx(cxf - 0.094 * f), y: fx(cyf - 0.344 * f) },
        POINT { x: fx(cxf - 0.094 * f), y: fx(cyf + 0.344 * f) },
        POINT { x: fx(cxf - 0.219 * f), y: fx(cyf + 0.156 * f) },
        POINT { x: fx(cxf - 0.469 * f), y: fx(cyf + 0.156 * f) },
    ];
    let pen = CreatePen(PS_SOLID, ((f * 0.068).round() as i32).max(2), color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);
    Polygon(hdc, pts.as_ptr(), pts.len() as i32);

    // Sound waves: three arcs centred just right of the speaker, spanning
    // about 50 degrees either side of horizontal.
    let ox = cxf - 0.094 * f;
    let oy = cyf;
    let cos = 0.694f32;
    let sin = 0.72f32;
    for &frac in &[0.1875f32, 0.375, 0.5625] {
        let r = frac * f;
        let dx = r * cos;
        let dy = r * sin;
        Arc(
            hdc,
            fx(ox - r),
            fx(oy - r),
            fx(ox + r),
            fx(oy + r),
            fx(ox + dx),
            fx(oy + dy),
            fx(ox + dx),
            fx(oy - dy),
        );
    }
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// Power symbol: a ring open at the top with a vertical stroke through the
/// gap, as on the Start menu's power button.
unsafe fn draw_power(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let pw = ((f * 0.082).round() as i32).max(2);
    let pen = CreatePen(PS_SOLID, pw, color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);

    let r = 0.34 * f;
    let ox = r * 0.574;
    let oy = r * 0.819;
    // Start on the left lip of the gap and end on the right lip so the arc
    // runs the long way around the bottom.
    Arc(
        hdc,
        fx(cx as f32 - r),
        fx(cy as f32 - r),
        fx(cx as f32 + r),
        fx(cy as f32 + r),
        fx(cx as f32 - ox),
        fx(cy as f32 - oy),
        fx(cx as f32 + ox),
        fx(cy as f32 - oy),
    );

    MoveToEx(hdc, cx, fx(cy as f32 - 0.50 * f), std::ptr::null_mut());
    LineTo(hdc, cx, fx(cy as f32 - 0.02 * f));

    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// Thin magnifier for the Start menu search field.
unsafe fn draw_magnify(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let pen = CreatePen(PS_SOLID, stroke(s), color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);

    let r = 0.29 * f;
    let ox = cx as f32 - 0.06 * f;
    let oy = cy as f32 - 0.06 * f;
    Ellipse(hdc, fx(ox - r), fx(oy - r), fx(ox + r), fx(oy + r));

    let k = 0.70710678f32;
    let sx = ox + r * k;
    let sy = oy + r * k;
    MoveToEx(hdc, fx(sx), fx(sy), std::ptr::null_mut());
    LineTo(hdc, fx(sx + 0.22 * f), fx(sy + 0.22 * f));

    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// Settings cog: a ring with eight teeth, for the Quick Settings footer.
unsafe fn draw_gear(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let pw = ((f * 0.11).round() as i32).max(2);
    let pen = CreatePen(PS_SOLID, pw, color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_b = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);

    let r = 0.23 * f;
    Ellipse(hdc, fx(cx as f32 - r), fx(cy as f32 - r), fx(cx as f32 + r), fx(cy as f32 + r));
    for k in 0..8 {
        let ang = (k as f32) * std::f32::consts::FRAC_PI_4;
        let (sn, cs) = ang.sin_cos();
        let r1 = 0.32 * f;
        let r2 = 0.46 * f;
        MoveToEx(
            hdc,
            fx(cx as f32 + cs * r1),
            fx(cy as f32 + sn * r1),
            std::ptr::null_mut(),
        );
        LineTo(hdc, fx(cx as f32 + cs * r2), fx(cy as f32 + sn * r2));
    }

    SelectObject(hdc, old_b);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// Brightness sun: filled centre disc with eight short rays.
unsafe fn draw_sun(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let cxf = cx as f32;
    let cyf = cy as f32;
    let brush = CreateSolidBrush(color);
    let old_b = SelectObject(hdc, brush as HGDIOBJ);
    let old_p = SelectObject(hdc, GetStockObject(NULL_PEN) as HGDIOBJ);
    let r = 0.16 * f;
    Ellipse(hdc, fx(cxf - r), fx(cyf - r), fx(cxf + r), fx(cyf + r));
    SelectObject(hdc, old_p);
    SelectObject(hdc, old_b);

    let pw = ((f * 0.08).round() as i32).max(2);
    let pen = CreatePen(PS_SOLID, pw, color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    for k in 0..8 {
        let ang = (k as f32) * std::f32::consts::FRAC_PI_4;
        let (sn, cs) = ang.sin_cos();
        let r1 = 0.27 * f;
        let r2 = 0.42 * f;
        MoveToEx(
            hdc,
            fx(cxf + cs * r1),
            fx(cyf + sn * r1),
            std::ptr::null_mut(),
        );
        LineTo(hdc, fx(cxf + cs * r2), fx(cyf + sn * r2));
    }
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// Crescent moon for the Focus (do not disturb) tile.
unsafe fn draw_moon(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let cxf = cx as f32;
    let cyf = cy as f32;
    let brush = CreateSolidBrush(color);
    let old_b = SelectObject(hdc, brush as HGDIOBJ);
    let old_p = SelectObject(hdc, GetStockObject(NULL_PEN) as HGDIOBJ);
    let r = 0.34 * f;
    Ellipse(hdc, fx(cxf - r), fx(cyf - r), fx(cxf + r), fx(cyf + r));
    SelectObject(hdc, old_p);
    SelectObject(hdc, old_b);
    DeleteObject(brush as HGDIOBJ);

    // Cut a bite out of the upper right with a black disc; the supersampled
    // canvas starts black, so painting black erases coverage.
    let black = CreateSolidBrush(0);
    let old_b2 = SelectObject(hdc, black as HGDIOBJ);
    let old_p2 = SelectObject(hdc, GetStockObject(NULL_PEN) as HGDIOBJ);
    let br = 0.31 * f;
    let bx = cxf + 0.15 * f;
    let by = cyf - 0.07 * f;
    Ellipse(hdc, fx(bx - br), fx(by - br), fx(bx + br), fx(by + br));
    SelectObject(hdc, old_p2);
    SelectObject(hdc, old_b2);
    DeleteObject(black as HGDIOBJ);
}

/// Pushpin for "Pin to taskbar": rounded head, collar and a needle down.
unsafe fn draw_pin(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let cxf = cx as f32;
    let cyf = cy as f32;

    let pw = ((f * 0.085).round() as i32).max(2);
    let pen = CreatePen(PS_SOLID, pw, color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    MoveToEx(hdc, cx, fx(cyf + 0.06 * f), std::ptr::null_mut());
    LineTo(hdc, cx, fx(cyf + 0.46 * f));

    let brush = CreateSolidBrush(color);
    let old_b = SelectObject(hdc, brush as HGDIOBJ);
    let old_p = SelectObject(hdc, GetStockObject(NULL_PEN) as HGDIOBJ);
    let corner = fx(0.22 * f);
    RoundRect(
        hdc,
        fx(cxf - 0.28 * f),
        fx(cyf - 0.48 * f),
        fx(cxf + 0.28 * f),
        fx(cyf - 0.20 * f),
        corner,
        corner,
    );
    Rectangle(
        hdc,
        fx(cxf - 0.38 * f),
        fx(cyf - 0.20 * f),
        fx(cxf + 0.38 * f),
        fx(cyf - 0.06 * f),
    );
    SelectObject(hdc, old_p);
    SelectObject(hdc, old_b);
    SelectObject(hdc, old_pen);
    DeleteObject(brush as HGDIOBJ);
    DeleteObject(pen as HGDIOBJ);
}

/// Window outline with a plus, for "Open new window".
unsafe fn draw_window_plus(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let cxf = cx as f32;
    let cyf = cy as f32;
    let pw = ((f * 0.085).round() as i32).max(2);
    let pen = CreatePen(PS_SOLID, pw, color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_b = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);

    let half = 0.40 * f;
    let corner = fx(0.16 * f);
    RoundRect(
        hdc,
        fx(cxf - half),
        fx(cyf - half),
        fx(cxf + half),
        fx(cyf + half),
        corner,
        corner,
    );
    let arm = 0.19 * f;
    MoveToEx(hdc, cx, fx(cyf - arm), std::ptr::null_mut());
    LineTo(hdc, cx, fx(cyf + arm));
    MoveToEx(hdc, fx(cxf - arm), cy, std::ptr::null_mut());
    LineTo(hdc, fx(cxf + arm), cy);

    SelectObject(hdc, old_b);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// Folder outline with a tab, for "Open file location".
unsafe fn draw_folder(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let cxf = cx as f32;
    let cyf = cy as f32;
    let pw = ((f * 0.085).round() as i32).max(2);
    let pen = CreatePen(PS_SOLID, pw, color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_b = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);

    let l = cxf - 0.42 * f;
    let r = cxf + 0.42 * f;
    let t = cyf - 0.32 * f;
    let b = cyf + 0.34 * f;
    let pts = [
        POINT { x: fx(l), y: fx(t) },
        POINT { x: fx(l + 0.30 * f), y: fx(t) },
        POINT { x: fx(l + 0.40 * f), y: fx(t + 0.12 * f) },
        POINT { x: fx(r), y: fx(t + 0.12 * f) },
        POINT { x: fx(r), y: fx(b) },
        POINT { x: fx(l), y: fx(b) },
    ];
    Polygon(hdc, pts.as_ptr(), pts.len() as i32);

    SelectObject(hdc, old_b);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// Diagonal cross, for "Close window".
unsafe fn draw_close(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let cxf = cx as f32;
    let cyf = cy as f32;
    let pw = ((f * 0.09).round() as i32).max(2);
    let pen = CreatePen(PS_SOLID, pw, color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);

    let e = 0.30 * f;
    MoveToEx(hdc, fx(cxf - e), fx(cyf - e), std::ptr::null_mut());
    LineTo(hdc, fx(cxf + e), fx(cyf + e));
    MoveToEx(hdc, fx(cxf + e), fx(cyf - e), std::ptr::null_mut());
    LineTo(hdc, fx(cxf - e), fx(cyf + e));

    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// Widgets: a rounded board with one tall left pane and two stacked right
/// panes, the Windows 11 dashboard glyph.
unsafe fn draw_widgets(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let brush = CreateSolidBrush(color);
    let old_b = SelectObject(hdc, brush as HGDIOBJ);
    let old_p = SelectObject(hdc, GetStockObject(NULL_PEN) as HGDIOBJ);
    let total = 0.74 * f;
    let left = cx as f32 - total / 2.0;
    let top = cy as f32 - total / 2.0;
    let gap = (0.07 * f).max(1.0);
    let corner = fx(0.09 * f).max(1);
    let left_w = ((total - gap) * 0.42).round();
    let right_x = left + left_w + gap;
    let right_w = left + total - right_x;
    let right_top_h = ((total - gap) * 0.42).round();
    // Left tall pane.
    RoundRect(hdc, fx(left), fx(top), fx(left + left_w), fx(top + total), corner, corner);
    // Right top pane.
    RoundRect(
        hdc,
        fx(right_x),
        fx(top),
        fx(right_x + right_w),
        fx(top + right_top_h),
        corner,
        corner,
    );
    // Right bottom pane.
    RoundRect(
        hdc,
        fx(right_x),
        fx(top + right_top_h + gap),
        fx(right_x + right_w),
        fx(top + total),
        corner,
        corner,
    );
    SelectObject(hdc, old_p);
    SelectObject(hdc, old_b);
    DeleteObject(brush as HGDIOBJ);
}

/// Windows 11 Fluent outline notification bell: clean stroked dome, flared
/// bottom rim and small clapper arc matching the tray icon stroke weight.
unsafe fn draw_bell(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let cxf = cx as f32;
    let cyf = cy as f32;
    let pw = stroke(s);
    let pen = CreatePen(PS_SOLID, pw, color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);

    // Bell dome upper arc.
    let rx = 0.27 * f;
    let ry = 0.27 * f;
    let dcy = cyf - 0.11 * f;
    Arc(
        hdc,
        fx(cxf - rx),
        fx(dcy - ry),
        fx(cxf + rx),
        fx(dcy + ry),
        fx(cxf + rx),
        fx(dcy),
        fx(cxf - rx),
        fx(dcy),
    );
    // Slightly flared sides down to the rim.
    MoveToEx(hdc, fx(cxf - rx), fx(dcy), std::ptr::null_mut());
    LineTo(hdc, fx(cxf - rx), fx(cyf + 0.12 * f));
    LineTo(hdc, fx(cxf - 0.37 * f), fx(cyf + 0.25 * f));
    MoveToEx(hdc, fx(cxf + rx), fx(dcy), std::ptr::null_mut());
    LineTo(hdc, fx(cxf + rx), fx(cyf + 0.12 * f));
    LineTo(hdc, fx(cxf + 0.37 * f), fx(cyf + 0.25 * f));
    // Bottom rim bar.
    MoveToEx(hdc, fx(cxf - 0.37 * f), fx(cyf + 0.25 * f), std::ptr::null_mut());
    LineTo(hdc, fx(cxf + 0.37 * f), fx(cyf + 0.25 * f));
    // Clapper lower arc.
    let cr = 0.10 * f;
    Arc(
        hdc,
        fx(cxf - cr),
        fx(cyf + 0.25 * f - cr * 0.4),
        fx(cxf + cr),
        fx(cyf + 0.25 * f + cr * 1.6),
        fx(cxf - cr),
        fx(cyf + 0.25 * f),
        fx(cxf + cr),
        fx(cyf + 0.25 * f),
    );

    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// Solid dot, used for the bell's unread indicator.
unsafe fn draw_dot(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let r = (s as f32) * 0.44;
    let brush = CreateSolidBrush(color);
    let old_b = SelectObject(hdc, brush as HGDIOBJ);
    let old_p = SelectObject(hdc, GetStockObject(NULL_PEN) as HGDIOBJ);
    Ellipse(
        hdc,
        fx(cx as f32 - r),
        fx(cy as f32 - r),
        fx(cx as f32 + r),
        fx(cy as f32 + r),
    );
    SelectObject(hdc, old_p);
    SelectObject(hdc, old_b);
    DeleteObject(brush as HGDIOBJ);
}

/// Fluent outline document page with a folded top-right corner.
unsafe fn draw_doc(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let cxf = cx as f32;
    let cyf = cy as f32;
    let pen = CreatePen(PS_SOLID, stroke(s), color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);

    let l = cxf - 0.28 * f;
    let r = cxf + 0.28 * f;
    let t = cyf - 0.38 * f;
    let b = cyf + 0.38 * f;
    let fold = 0.20 * f;

    MoveToEx(hdc, fx(l), fx(t), std::ptr::null_mut());
    LineTo(hdc, fx(r - fold), fx(t));
    LineTo(hdc, fx(r), fx(t + fold));
    LineTo(hdc, fx(r), fx(b));
    LineTo(hdc, fx(l), fx(b));
    LineTo(hdc, fx(l), fx(t));
    // Inner fold crease.
    MoveToEx(hdc, fx(r - fold), fx(t), std::ptr::null_mut());
    LineTo(hdc, fx(r - fold), fx(t + fold));
    LineTo(hdc, fx(r), fx(t + fold));

    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// Fluent outline download arrow pointing down into a tray bar.
unsafe fn draw_download(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let cxf = cx as f32;
    let cyf = cy as f32;
    let pen = CreatePen(PS_SOLID, stroke(s), color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);

    // Vertical shaft.
    let top = cyf - 0.36 * f;
    let tip = cyf + 0.16 * f;
    MoveToEx(hdc, fx(cxf), fx(top), std::ptr::null_mut());
    LineTo(hdc, fx(cxf), fx(tip));
    // Arrow head.
    let wing = 0.22 * f;
    MoveToEx(hdc, fx(cxf - wing), fx(tip - wing), std::ptr::null_mut());
    LineTo(hdc, fx(cxf), fx(tip));
    LineTo(hdc, fx(cxf + wing), fx(tip - wing));
    // Bottom tray bar.
    let tray_y = cyf + 0.36 * f;
    MoveToEx(hdc, fx(cxf - 0.32 * f), fx(tray_y), std::ptr::null_mut());
    LineTo(hdc, fx(cxf + 0.32 * f), fx(tray_y));

    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// Fluent outline globe icon for Network in the Start menu footer.
unsafe fn draw_globe(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let cxf = cx as f32;
    let cyf = cy as f32;
    let pen = CreatePen(PS_SOLID, stroke(s), color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);

    let r = 0.36 * f;
    Ellipse(hdc, fx(cxf - r), fx(cyf - r), fx(cxf + r), fx(cyf + r));
    // Meridian oval.
    let rx = 0.17 * f;
    Ellipse(hdc, fx(cxf - rx), fx(cyf - r), fx(cxf + rx), fx(cyf + r));
    // Equator line.
    MoveToEx(hdc, fx(cxf - r), fx(cyf), std::ptr::null_mut());
    LineTo(hdc, fx(cxf + r), fx(cyf));

    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// Fluent outline personal folder icon (folder with subtle badge dot).
unsafe fn draw_user_folder(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let cxf = cx as f32;
    let cyf = cy as f32;
    let pen = CreatePen(PS_SOLID, stroke(s), color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);

    // Folder outline.
    let l = cxf - 0.38 * f;
    let r = cxf + 0.38 * f;
    let t = cyf - 0.28 * f;
    let b = cyf + 0.30 * f;
    let tab_r = cxf - 0.04 * f;
    let tab_y = t + 0.10 * f;
    MoveToEx(hdc, fx(l), fx(t), std::ptr::null_mut());
    LineTo(hdc, fx(tab_r), fx(t));
    LineTo(hdc, fx(tab_r + 0.08 * f), fx(tab_y));
    LineTo(hdc, fx(r), fx(tab_y));
    LineTo(hdc, fx(r), fx(b));
    LineTo(hdc, fx(l), fx(b));
    LineTo(hdc, fx(l), fx(t));

    // Tiny head circle inside the folder.
    let hr = 0.08 * f;
    let hcy = cyf + 0.04 * f;
    Ellipse(hdc, fx(cxf - hr), fx(hcy - hr), fx(cxf + hr), fx(hcy + hr));

    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// Fluent outline muted speaker (speaker cone + small X on the right).
unsafe fn draw_volume_mute(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let cxf = cx as f32;
    let cyf = cy as f32;

    let pts = [
        POINT { x: fx(cxf - 0.469 * f), y: fx(cyf - 0.156 * f) },
        POINT { x: fx(cxf - 0.219 * f), y: fx(cyf - 0.156 * f) },
        POINT { x: fx(cxf - 0.094 * f), y: fx(cyf - 0.344 * f) },
        POINT { x: fx(cxf - 0.094 * f), y: fx(cyf + 0.344 * f) },
        POINT { x: fx(cxf - 0.219 * f), y: fx(cyf + 0.156 * f) },
        POINT { x: fx(cxf - 0.469 * f), y: fx(cyf + 0.156 * f) },
    ];
    let pen = CreatePen(PS_SOLID, ((f * 0.068).round() as i32).max(2), color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);
    Polygon(hdc, pts.as_ptr(), pts.len() as i32);

    // X mark right of the speaker cone.
    let x1 = cxf + 0.08 * f;
    let x2 = cxf + 0.38 * f;
    let y1 = cyf - 0.15 * f;
    let y2 = cyf + 0.15 * f;
    MoveToEx(hdc, fx(x1), fx(y1), std::ptr::null_mut());
    LineTo(hdc, fx(x2), fx(y2));
    MoveToEx(hdc, fx(x2), fx(y1), std::ptr::null_mut());
    LineTo(hdc, fx(x1), fx(y2));

    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// Crisp Fluent Bluetooth rune.
unsafe fn draw_bluetooth(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let cxf = cx as f32;
    let cyf = cy as f32;
    let pen = CreatePen(PS_SOLID, ((f * 0.075).round() as i32).max(2), color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);

    let top = cyf - 0.36 * f;
    let bot = cyf + 0.36 * f;
    let lx = cxf - 0.22 * f;
    let rx = cxf + 0.22 * f;
    let mid_up = cyf - 0.18 * f;
    let mid_dn = cyf + 0.18 * f;

    MoveToEx(hdc, fx(lx), fx(mid_up), std::ptr::null_mut());
    LineTo(hdc, fx(rx), fx(mid_dn));
    LineTo(hdc, fx(cxf), fx(bot));
    LineTo(hdc, fx(cxf), fx(top));
    LineTo(hdc, fx(rx), fx(mid_up));
    LineTo(hdc, fx(lx), fx(mid_dn));

    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// Crisp Fluent airplane silhouette.
unsafe fn draw_airplane(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let cxf = cx as f32;
    let cyf = cy as f32;
    let pen = CreatePen(PS_SOLID, ((f * 0.068).round() as i32).max(2), color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let brush = CreateSolidBrush(color);
    let old_brush = SelectObject(hdc, brush as HGDIOBJ);

    let pts = [
        // Nose
        POINT { x: fx(cxf + 0.00 * f), y: fx(cyf - 0.38 * f) },
        // Right upper fuselage
        POINT { x: fx(cxf + 0.07 * f), y: fx(cyf - 0.12 * f) },
        // Right wing tip
        POINT { x: fx(cxf + 0.38 * f), y: fx(cyf + 0.06 * f) },
        POINT { x: fx(cxf + 0.38 * f), y: fx(cyf + 0.14 * f) },
        POINT { x: fx(cxf + 0.07 * f), y: fx(cyf + 0.04 * f) },
        // Right lower fuselage
        POINT { x: fx(cxf + 0.06 * f), y: fx(cyf + 0.24 * f) },
        // Right tail
        POINT { x: fx(cxf + 0.19 * f), y: fx(cyf + 0.33 * f) },
        POINT { x: fx(cxf + 0.19 * f), y: fx(cyf + 0.39 * f) },
        POINT { x: fx(cxf + 0.00 * f), y: fx(cyf + 0.33 * f) },
        // Left tail
        POINT { x: fx(cxf - 0.19 * f), y: fx(cyf + 0.39 * f) },
        POINT { x: fx(cxf - 0.19 * f), y: fx(cyf + 0.33 * f) },
        POINT { x: fx(cxf - 0.06 * f), y: fx(cyf + 0.24 * f) },
        // Left lower fuselage
        POINT { x: fx(cxf - 0.07 * f), y: fx(cyf + 0.04 * f) },
        // Left wing tip
        POINT { x: fx(cxf - 0.38 * f), y: fx(cyf + 0.14 * f) },
        POINT { x: fx(cxf - 0.38 * f), y: fx(cyf + 0.06 * f) },
        POINT { x: fx(cxf - 0.07 * f), y: fx(cyf - 0.12 * f) },
    ];
    Polygon(hdc, pts.as_ptr(), pts.len() as i32);

    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(brush as HGDIOBJ);
    DeleteObject(pen as HGDIOBJ);
}

/// Fluent outline energy-saver leaf.
unsafe fn draw_leaf(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let cxf = cx as f32;
    let cyf = cy as f32;
    let pen = CreatePen(PS_SOLID, ((f * 0.072).round() as i32).max(2), color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);

    let pts = [
        POINT { x: fx(cxf - 0.26 * f), y: fx(cyf + 0.26 * f) },
        POINT { x: fx(cxf - 0.30 * f), y: fx(cyf - 0.06 * f) },
        POINT { x: fx(cxf - 0.08 * f), y: fx(cyf - 0.28 * f) },
        POINT { x: fx(cxf + 0.30 * f), y: fx(cyf - 0.30 * f) },
        POINT { x: fx(cxf + 0.26 * f), y: fx(cyf + 0.08 * f) },
        POINT { x: fx(cxf + 0.02 * f), y: fx(cyf + 0.28 * f) },
    ];
    Polygon(hdc, pts.as_ptr(), pts.len() as i32);
    // Mid-vein.
    MoveToEx(hdc, fx(cxf - 0.32 * f), fx(cyf + 0.32 * f), std::ptr::null_mut());
    LineTo(hdc, fx(cxf + 0.14 * f), fx(cyf - 0.14 * f));

    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// Small right-pointing chevron (›) for Quick Settings rows.
unsafe fn draw_chevron_right(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let cxf = cx as f32;
    let cyf = cy as f32;
    let pen = CreatePen(PS_SOLID, ((f * 0.085).round() as i32).max(2), color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);

    MoveToEx(hdc, fx(cxf - 0.12 * f), fx(cyf - 0.26 * f), std::ptr::null_mut());
    LineTo(hdc, fx(cxf + 0.14 * f), fx(cyf));
    LineTo(hdc, fx(cxf - 0.12 * f), fx(cyf + 0.26 * f));

    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// Placeholder for an app whose icon could not be extracted.
unsafe fn draw_placeholder(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let pen = CreatePen(PS_SOLID, stroke(s), color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);

    let ext = 0.36 * f;
    let corner = (0.14 * f) as i32;
    let cxf = cx as f32;
    let cyf = cy as f32;
    RoundRect(hdc, fx(cxf - ext), fx(cyf - ext), fx(cxf + ext), fx(cyf + ext), corner, corner);
    MoveToEx(hdc, fx(cxf - ext), fx(cyf - 0.10 * f), std::ptr::null_mut());
    LineTo(hdc, fx(cxf + ext), fx(cyf - 0.10 * f));

    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// The Windows "universal access" symbol: a head, outstretched arms and two
/// legs. Used for the Accessibility quick action.
unsafe fn draw_accessibility(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let cxf = cx as f32;
    let cyf = cy as f32;
    let pen = CreatePen(PS_SOLID, ((f * 0.075).round() as i32).max(2), color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);

    // Head.
    let head_r = 0.115 * f;
    let hy = cyf - 0.27 * f;
    let brush = CreateSolidBrush(color);
    let old_b = SelectObject(hdc, brush as HGDIOBJ);
    let old_p = SelectObject(hdc, GetStockObject(NULL_PEN) as HGDIOBJ);
    Ellipse(
        hdc,
        fx(cxf - head_r),
        fx(hy - head_r),
        fx(cxf + head_r),
        fx(hy + head_r),
    );
    SelectObject(hdc, old_p);
    SelectObject(hdc, old_b);
    DeleteObject(brush as HGDIOBJ);

    // Arms.
    MoveToEx(hdc, fx(cxf - 0.36 * f), fx(cyf - 0.05 * f), std::ptr::null_mut());
    LineTo(hdc, fx(cxf + 0.36 * f), fx(cyf - 0.05 * f));
    // Torso.
    MoveToEx(hdc, fx(cxf), fx(cyf - 0.15 * f), std::ptr::null_mut());
    LineTo(hdc, fx(cxf), fx(cyf + 0.06 * f));
    // Legs.
    MoveToEx(hdc, fx(cxf), fx(cyf + 0.06 * f), std::ptr::null_mut());
    LineTo(hdc, fx(cxf - 0.21 * f), fx(cyf + 0.35 * f));
    MoveToEx(hdc, fx(cxf), fx(cyf + 0.06 * f), std::ptr::null_mut());
    LineTo(hdc, fx(cxf + 0.21 * f), fx(cyf + 0.35 * f));

    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}
