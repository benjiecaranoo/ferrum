//! Anti-aliased vector glyphs for the bar.
//!
//! GDI does not anti-alias lines or curves, which made small taskbar glyphs
//! look chunky and uneven. Every glyph is rasterised 8x larger into a
//! temporary 32-bit canvas with GDI primitives, box-filtered down to the
//! requested pixel size, cached per (glyph, size, colour) as premultiplied
//! BGRA and alpha-blended onto the bar canvas. That gives Fluent-style, clean
//! 1.2-1.5 px strokes at any DPI.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::Graphics::Gdi::*;

use crate::canvas::Canvas;
use crate::util::rgb;

pub const START: u8 = 1;
pub const SEARCH: u8 = 2;
pub const TASK_VIEW: u8 = 3;
pub const WIDGETS: u8 = 4;
pub const CHEVRON: u8 = 5;
pub const WIFI: u8 = 6;
pub const VOLUME: u8 = 7;
pub const BELL: u8 = 8;
pub const PLACEHOLDER: u8 = 9;

const SUPERSAMPLE: i32 = 8;

thread_local! {
    static CACHE: RefCell<HashMap<(u8, i32, u32), Rc<Vec<u8>>>> = RefCell::new(HashMap::new());
}

/// Paint glyph `id` centred on (cx, cy) inside a `size` px square.
pub unsafe fn paint(canvas: &mut Canvas, id: u8, cx: i32, cy: i32, size: i32, color: u32) {
    let size = size.max(4);
    let key = (id, size, color);
    let cached = CACHE.with(|c| c.borrow().get(&key).cloned());
    let bitmap = match cached {
        Some(b) => b,
        None => {
            let data = Rc::new(rasterize(id, size, color));
            CACHE.with(|c| {
                c.borrow_mut().insert(key, data.clone());
            });
            data
        }
    };
    canvas.blend_bitmap(&bitmap, size, size, cx - size / 2, cy - size / 2);
}

/// Stroke width in supersampled pixels for a glyph spanning `s` px: about
/// 1.3 logical px at 100% DPI regardless of the icon's size.
fn stroke(s: i32) -> i32 {
    ((s as f32) * 0.076).round().max(1.0) as i32
}

fn fx(v: f32) -> i32 {
    v.round() as i32
}

unsafe fn rasterize(id: u8, size: i32, color: u32) -> Vec<u8> {
    let big = size * SUPERSAMPLE;
    let Some(tmp) = Canvas::new(big, big) else {
        return vec![0u8; (size * size * 4) as usize];
    };
    let white = rgb(255, 255, 255);
    let c = big / 2;
    match id {
        START => draw_start(tmp.dc, white, c, c, big),
        SEARCH => draw_search(tmp.dc, white, c, c, big),
        TASK_VIEW => draw_task_view(tmp.dc, white, c, c, big),
        WIDGETS => draw_widgets(tmp.dc, white, c, c, big),
        CHEVRON => draw_chevron(tmp.dc, white, c, c, big),
        WIFI => draw_wifi(tmp.dc, white, c, c, big),
        VOLUME => draw_volume(tmp.dc, white, c, c, big),
        BELL => draw_bell(tmp.dc, white, c, c, big),
        _ => draw_placeholder(tmp.dc, white, c, c, big),
    }

    // Box-filter the white coverage down to `size`, then tint it with
    // `color` and keep the result premultiplied for cheap blending.
    let src = std::slice::from_raw_parts(tmp.bits, (big * big * 4) as usize);
    let cr = (color & 0xFF) as u32;
    let cg = ((color >> 8) & 0xFF) as u32;
    let cb = ((color >> 16) & 0xFF) as u32;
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
            let a = acc / samples;
            if a == 0 {
                continue;
            }
            let o = ((oy * size + ox) * 4) as usize;
            out[o] = ((cb * a + 127) / 255) as u8;
            out[o + 1] = ((cg * a + 127) / 255) as u8;
            out[o + 2] = ((cr * a + 127) / 255) as u8;
            out[o + 3] = a as u8;
        }
    }
    out
}

/// Windows 11 Start logo: four softly rounded panes.
unsafe fn draw_start(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let pen = CreatePen(PS_SOLID, 1, color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let brush = CreateSolidBrush(color);
    let old_brush = SelectObject(hdc, brush as HGDIOBJ);

    let gap = 0.08 * f;
    let total = 0.80 * f;
    let cell = (total - gap) / 2.0;
    let left = cx as f32 - total / 2.0;
    let top = cy as f32 - total / 2.0;
    let round = (cell * 0.32) as i32;
    for (col, row) in [(0.0f32, 0.0f32), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
        let x = left + col * (cell + gap);
        let y = top + row * (cell + gap);
        RoundRect(hdc, fx(x), fx(y), fx(x + cell), fx(y + cell), round, round);
    }

    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(brush as HGDIOBJ);
    DeleteObject(pen as HGDIOBJ);
}

/// Magnifier: hollow ring with a diagonal handle, as in the search pill.
unsafe fn draw_search(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let pw = stroke(s);
    let pen = CreatePen(PS_SOLID, pw, color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);

    let r = 0.27 * f;
    let ox = cx as f32 - 0.07 * f;
    let oy = cy as f32 - 0.07 * f;
    Ellipse(hdc, fx(ox - r), fx(oy - r), fx(ox + r), fx(oy + r));

    let k = 0.7071f32;
    let sx = ox + r * k;
    let sy = oy + r * k;
    MoveToEx(hdc, fx(sx), fx(sy), std::ptr::null_mut());
    LineTo(hdc, fx(sx + 0.20 * f), fx(sy + 0.20 * f));

    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// Task View: two overlapping rounded cards.
unsafe fn draw_task_view(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let pw = stroke(s);
    let pen = CreatePen(PS_SOLID, pw, color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);

    let card = 0.62 * f;
    let ext = 0.42 * f;
    let corner = (0.22 * f) as i32;
    let cxf = cx as f32;
    let cyf = cy as f32;
    RoundRect(
        hdc,
        fx(cxf - ext),
        fx(cyf - ext),
        fx(cxf - ext + card),
        fx(cyf - ext + card),
        corner,
        corner,
    );
    RoundRect(
        hdc,
        fx(cxf + ext - card),
        fx(cyf + ext - card),
        fx(cxf + ext),
        fx(cyf + ext),
        corner,
        corner,
    );

    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// Widgets: dashboard board split into a tall left panel and two stacked
/// right panels.
unsafe fn draw_widgets(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let pw = stroke(s);
    let pen = CreatePen(PS_SOLID, pw, color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);

    let ext = 0.36 * f;
    let corner = (0.20 * f) as i32;
    let cxf = cx as f32;
    let cyf = cy as f32;
    let (l, t, r, b) = (cxf - ext, cyf - ext, cxf + ext, cyf + ext);
    RoundRect(hdc, fx(l), fx(t), fx(r), fx(b), corner, corner);

    let split = cxf - ext * 0.34;
    MoveToEx(hdc, fx(split), fx(t), std::ptr::null_mut());
    LineTo(hdc, fx(split), fx(b));
    MoveToEx(hdc, fx(split), cy, std::ptr::null_mut());
    LineTo(hdc, fx(r), cy);

    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// Up chevron for the hidden-icons flyout.
unsafe fn draw_chevron(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let pen = CreatePen(PS_SOLID, stroke(s), color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);

    MoveToEx(hdc, fx(cx as f32 - 0.30 * f), fx(cy as f32 + 0.12 * f), std::ptr::null_mut());
    LineTo(hdc, cx, fx(cy as f32 - 0.16 * f));
    LineTo(hdc, fx(cx as f32 + 0.30 * f), fx(cy as f32 + 0.12 * f));

    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// Wi-Fi: three thin fan arcs over a dot, the Windows 11 tray network glyph.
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

/// Volume: a solid speaker cone with two thin sound waves to its right.
unsafe fn draw_volume(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let cxf = cx as f32;
    let cyf = cy as f32;

    // Speaker body + cone as one filled polygon, with a soft same-colour edge
    // to round the corners before downsampling.
    let pts = [
        POINT { x: fx(cxf - 0.46 * f), y: fx(cyf - 0.15 * f) },
        POINT { x: fx(cxf - 0.20 * f), y: fx(cyf - 0.15 * f) },
        POINT { x: fx(cxf + 0.02 * f), y: fx(cyf - 0.42 * f) },
        POINT { x: fx(cxf + 0.02 * f), y: fx(cyf + 0.42 * f) },
        POINT { x: fx(cxf - 0.20 * f), y: fx(cyf + 0.15 * f) },
        POINT { x: fx(cxf - 0.46 * f), y: fx(cyf + 0.15 * f) },
    ];
    let brush = CreateSolidBrush(color);
    let old_b = SelectObject(hdc, brush as HGDIOBJ);
    let edge = CreatePen(PS_SOLID, (stroke(s) / 3).max(1), color);
    let old_e = SelectObject(hdc, edge as HGDIOBJ);
    Polygon(hdc, pts.as_ptr(), pts.len() as i32);
    SelectObject(hdc, old_e);
    DeleteObject(edge as HGDIOBJ);
    SelectObject(hdc, old_b);
    DeleteObject(brush as HGDIOBJ);

    // Sound waves.
    let pen = CreatePen(PS_SOLID, stroke(s), color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_nb = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);
    let ox = cxf + 0.02 * f;
    let sin = 0.6157f32;
    let cos = 0.7880f32;
    for &frac in &[0.27f32, 0.46] {
        let r = frac * f;
        let dx = r * sin;
        let dy = r * cos;
        Arc(
            hdc,
            fx(ox - r),
            fx(cyf - r),
            fx(ox + r),
            fx(cyf + r),
            fx(ox + dx),
            fx(cyf + dy),
            fx(ox + dx),
            fx(cyf - dy),
        );
    }
    SelectObject(hdc, old_nb);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// Bell: a solid silhouette with a domed top, flared skirt and round clapper.
unsafe fn draw_bell(hdc: HDC, color: u32, cx: i32, cy: i32, s: i32) {
    let f = s as f32;
    let bx = cx as f32;
    let by = cy as f32;

    let mut pts: Vec<POINT> = Vec::with_capacity(32);
    // Left flank, bottom to shoulder.
    pts.push(POINT { x: fx(bx - 0.44 * f), y: fx(by + 0.28 * f) });
    pts.push(POINT { x: fx(bx - 0.34 * f), y: fx(by + 0.09 * f) });
    // Dome: half ellipse from the left shoulder over the top to the right.
    let dome_cy = by - 0.03 * f;
    let rx = 0.27 * f;
    let ry = 0.33 * f;
    let steps = 16;
    for i in 0..=steps {
        let t = std::f32::consts::PI * (1.0 - i as f32 / steps as f32);
        pts.push(POINT {
            x: fx(bx + rx * t.cos()),
            y: fx(dome_cy - ry * t.sin()),
        });
    }
    // Right flank back down to the skirt.
    pts.push(POINT { x: fx(bx + 0.34 * f), y: fx(by + 0.09 * f) });
    pts.push(POINT { x: fx(bx + 0.44 * f), y: fx(by + 0.28 * f) });

    let brush = CreateSolidBrush(color);
    let old_b = SelectObject(hdc, brush as HGDIOBJ);
    let pen = CreatePen(PS_SOLID, 2, color);
    let old_p = SelectObject(hdc, pen as HGDIOBJ);
    Polygon(hdc, pts.as_ptr(), pts.len() as i32);

    // Clapper.
    let cr = 0.095 * f;
    let clap_top = by + 0.34 * f;
    Ellipse(hdc, fx(bx - cr), fx(clap_top), fx(bx + cr), fx(clap_top + 2.0 * cr));

    SelectObject(hdc, old_p);
    SelectObject(hdc, old_b);
    DeleteObject(pen as HGDIOBJ);
    DeleteObject(brush as HGDIOBJ);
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
