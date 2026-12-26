use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::Graphics::Gdi::*;

use crate::util::rgb;

/// Magnifier: a hollow ring with a diagonal handle.
pub unsafe fn search(hdc: HDC, color: u32, cx: i32, cy: i32, size: i32) {
    let pen = CreatePen(PS_SOLID, 1, color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);
    let r = size / 2;
    let ring_cx = cx - size / 8;
    let ring_cy = cy - size / 8;
    Ellipse(
        hdc,
        ring_cx - r,
        ring_cy - r,
        ring_cx + r,
        ring_cy + r,
    );
    MoveToEx(hdc, ring_cx + r / 2, ring_cy + r / 2, std::ptr::null_mut());
    LineTo(hdc, cx + size / 2, cy + size / 2);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

/// Bell: a solid silhouette with a domed top, flared skirt and round clapper.
pub unsafe fn bell(hdc: HDC, color: u32, cx: i32, cy: i32, size: i32) {
    let s = size.max(10) as f32;
    let fx = cx as f32;
    let fy = cy as f32;

    let mut pts: Vec<POINT> = Vec::with_capacity(24);
    // Left flank, bottom to dome.
    pts.push(POINT { x: (fx - 0.44 * s) as i32, y: (fy + 0.30 * s) as i32 });
    pts.push(POINT { x: (fx - 0.33 * s) as i32, y: (fy + 0.10 * s) as i32 });
    // Dome: half ellipse from the left shoulder over the top to the right.
    let dome_cy = fy - 0.02 * s;
    let rx = 0.28 * s;
    let ry = 0.34 * s;
    let steps = 10;
    for i in 0..=steps {
        let t = std::f32::consts::PI * (1.0 - i as f32 / steps as f32);
        pts.push(POINT {
            x: (fx + rx * t.cos()) as i32,
            y: (dome_cy - ry * t.sin()) as i32,
        });
    }
    // Right flank back down to the skirt.
    pts.push(POINT { x: (fx + 0.33 * s) as i32, y: (fy + 0.10 * s) as i32 });
    pts.push(POINT { x: (fx + 0.44 * s) as i32, y: (fy + 0.30 * s) as i32 });

    let brush = CreateSolidBrush(color);
    let old_brush = SelectObject(hdc, brush as HGDIOBJ);
    let pen = CreatePen(PS_SOLID, 1, color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    Polygon(hdc, pts.as_ptr(), pts.len() as i32);
    // Clapper.
    let cr = (0.10 * s) as i32;
    let cy_top = (fy + 0.36 * s) as i32;
    Ellipse(hdc, cx - cr, cy_top, cx + cr, cy_top + cr * 2);
    SelectObject(hdc, old_pen);
    SelectObject(hdc, old_brush);
    DeleteObject(pen as HGDIOBJ);
    DeleteObject(brush as HGDIOBJ);
}

/// Up chevron for the system tray overflow.
pub unsafe fn chevron_up(hdc: HDC, color: u32, cx: i32, cy: i32, size: i32) {
    let pen = CreatePen(PS_SOLID, 2, color);
    let old = SelectObject(hdc, pen as HGDIOBJ);
    let w = size / 2;
    let h = size / 3;
    MoveToEx(hdc, cx - w, cy + h / 2, std::ptr::null_mut());
    LineTo(hdc, cx, cy - h / 2);
    LineTo(hdc, cx + w, cy + h / 2);
    SelectObject(hdc, old);
    DeleteObject(pen as HGDIOBJ);
}

/// Task view: two overlapping rounded cards, like the Windows 11 glyph.
pub unsafe fn task_view(hdc: HDC, color: u32, cx: i32, cy: i32, size: i32) {
    let pen = CreatePen(PS_SOLID, 1, color);
    let old = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);
    // Two equal cards: one anchored top-left, the other bottom-right, so they
    // overlap in the middle like the Windows 11 "copy" style glyph.
    let card = (size * 7 / 10).max(6);
    let left = cx - size / 2;
    let top = cy - size / 2;
    let round = (size / 6).max(2);
    RoundRect(hdc, left, top, left + card, top + card, round, round);
    RoundRect(
        hdc,
        cx + size / 2 - card,
        cy + size / 2 - card,
        cx + size / 2,
        cy + size / 2,
        round,
        round,
    );
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old);
    DeleteObject(pen as HGDIOBJ);
}

/// Widgets: a dashboard board — a rounded frame split into a tall left
/// panel and two stacked right panels, the Windows 11 widgets glyph.
pub unsafe fn widgets(hdc: HDC, color: u32, cx: i32, cy: i32, size: i32) {
    let pen = CreatePen(PS_SOLID, 1, color);
    let old = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);
    let w = size / 2;
    let h = size / 2;
    let round = (size / 5).max(2);
    RoundRect(hdc, cx - w, cy - h, cx + w, cy + h, round, round);

    let split = cx - w / 4;
    MoveToEx(hdc, split, cy - h + 1, std::ptr::null_mut());
    LineTo(hdc, split, cy + h - 1);
    MoveToEx(hdc, split, cy, std::ptr::null_mut());
    LineTo(hdc, cx + w - 1, cy);

    SelectObject(hdc, old_brush);
    SelectObject(hdc, old);
    DeleteObject(pen as HGDIOBJ);
}

/// Placeholder for an app whose icon could not be extracted.
pub unsafe fn app_placeholder(hdc: HDC, color: u32, cx: i32, cy: i32, size: i32) {
    let pen = CreatePen(PS_SOLID, 1, color);
    let old = SelectObject(hdc, pen as HGDIOBJ);
    let w = size / 2;
    let h = size / 2;
    // Hollow window outline.
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);
    Rectangle(hdc, cx - w, cy - h, cx + w, cy + h);
    // Title bar.
    MoveToEx(hdc, cx - w, cy - h / 2, std::ptr::null_mut());
    LineTo(hdc, cx + w, cy - h / 2);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old);
    DeleteObject(pen as HGDIOBJ);
}

/// Small filled dot.
#[allow(dead_code)]
pub unsafe fn dot(hdc: HDC, color: u32, cx: i32, cy: i32, size: i32) {
    let brush = CreateSolidBrush(color);
    let old = SelectObject(hdc, brush as HGDIOBJ);
    Ellipse(hdc, cx - size / 2, cy - size / 2, cx + size / 2, cy + size / 2);
    SelectObject(hdc, old);
    DeleteObject(brush as HGDIOBJ);
}

/// The Windows 11 logo: four subtly rounded panes, centred on (cx, cy).
pub unsafe fn windows_logo(hdc: HDC, color: u32, cx: i32, cy: i32, size: i32) {
    let pen = CreatePen(PS_SOLID, 1, color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let brush = CreateSolidBrush(color);
    let old_brush = SelectObject(hdc, brush as HGDIOBJ);

    let gap = (size / 10).max(1);
    let cell = (size - gap) / 2;
    let total = cell * 2 + gap;
    let left = cx - total / 2;
    let top = cy - total / 2;
    let round = (cell / 3).max(1);
    for (col, row) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        let x = left + col * (cell + gap);
        let y = top + row * (cell + gap);
        RoundRect(hdc, x, y, x + cell, y + cell, round, round);
    }

    SelectObject(hdc, old_pen);
    SelectObject(hdc, old_brush);
    DeleteObject(pen as HGDIOBJ);
    DeleteObject(brush as HGDIOBJ);
}

/// A small rounded rectangle outline, used by the snap-layouts button.
#[allow(dead_code)]
pub unsafe fn snap_layouts(hdc: HDC, color: u32, cx: i32, cy: i32, size: i32) {
    let pen = CreatePen(PS_SOLID, 1, color);
    let old = SelectObject(hdc, pen as HGDIOBJ);
    let w = size / 2;
    let h = size / 2;
    Rectangle(hdc, cx - w, cy - h, cx, cy);
    Rectangle(hdc, cx, cy - h, cx + w, cy);
    Rectangle(hdc, cx - w, cy, cx, cy + h);
    Rectangle(hdc, cx, cy, cx + w, cy + h);
    SelectObject(hdc, old);
    DeleteObject(pen as HGDIOBJ);
}

/// Wi-Fi: three fan-shaped arcs over a dot, as in the Windows 11 tray.
pub unsafe fn wifi(hdc: HDC, color: u32, cx: i32, cy: i32, size: i32) {
    let pen = CreatePen(PS_SOLID, if size >= 16 { 2 } else { 1 }, color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);

    let base_y = cy + size / 2 - 4;
    let radii = [size / 2, (size as f32 * 0.33) as i32, size / 9];
    for &r in &radii {
        if r <= 0 {
            continue;
        }
        let off = (r as f32 * 0.7071) as i32;
        // Ellipse box is centred on the fan's apex; the arc from the right
        // shoulder to the left shoulder passes over the top.
        Arc(
            hdc,
            cx - r,
            base_y - r,
            cx + r,
            base_y + r,
            cx + off,
            base_y - off,
            cx - off,
            base_y - off,
        );
    }

    // Dot under the innermost arc.
    let dot = (size / 5).max(2);
    let brush = CreateSolidBrush(color);
    let old_b = SelectObject(hdc, brush as HGDIOBJ);
    Ellipse(
        hdc,
        cx - dot / 2,
        base_y,
        cx + dot / 2 + 1,
        base_y + dot + 1,
    );
    SelectObject(hdc, old_b);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(brush as HGDIOBJ);
    DeleteObject(pen as HGDIOBJ);
}

/// Volume: a solid speaker cone with two sound waves to its right.
pub unsafe fn volume(hdc: HDC, color: u32, cx: i32, cy: i32, size: i32) {
    let s = size.max(8);

    // Speaker body as a filled polygon.
    let brush = CreateSolidBrush(color);
    let old_brush = SelectObject(hdc, brush as HGDIOBJ);
    let pts = [
        POINT { x: cx - s * 7 / 16, y: cy - s * 3 / 16 },
        POINT { x: cx - s * 4 / 16, y: cy - s * 3 / 16 },
        POINT { x: cx + s / 16, y: cy - s * 8 / 16 },
        POINT { x: cx + s / 16, y: cy + s * 8 / 16 },
        POINT { x: cx - s * 4 / 16, y: cy + s * 3 / 16 },
        POINT { x: cx - s * 7 / 16, y: cy + s * 3 / 16 },
    ];
    Polygon(hdc, pts.as_ptr(), pts.len() as i32);
    SelectObject(hdc, old_brush);
    DeleteObject(brush as HGDIOBJ);

    // Sound waves.
    let pen = CreatePen(PS_SOLID, if size >= 16 { 2 } else { 1 }, color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_b = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);
    let ox = cx + s / 16;
    for &r in &[s * 5 / 16, s * 9 / 16] {
        let off = (r as f32 * 0.7071) as i32;
        Arc(
            hdc,
            ox - r,
            cy - r,
            ox + r,
            cy + r,
            ox + off,
            cy + off,
            ox + off,
            cy - off,
        );
    }
    SelectObject(hdc, old_b);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

#[allow(dead_code)]
pub const COLOR_ACCENT: u32 = rgb(96, 184, 255);
