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

/// Bell: narrow top, flared body, clapper.
pub unsafe fn bell(hdc: HDC, color: u32, cx: i32, cy: i32, size: i32) {
    let w = size / 2;
    let h = size / 2;
    let pen = CreatePen(PS_SOLID, 1, color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);

    // Handle on top.
    MoveToEx(hdc, cx - 2, cy - h, std::ptr::null_mut());
    LineTo(hdc, cx + 2, cy - h);

    // Body.
    MoveToEx(hdc, cx - w / 3, cy - h + 2, std::ptr::null_mut());
    LineTo(hdc, cx - w, cy + h / 3);
    LineTo(hdc, cx + w, cy + h / 3);
    LineTo(hdc, cx + w / 3, cy - h + 2);
    LineTo(hdc, cx - w / 3, cy - h + 2);

    // Clapper.
    let brush = CreateSolidBrush(color);
    let old_brush = SelectObject(hdc, brush as HGDIOBJ);
    Ellipse(hdc, cx - 3, cy + h / 3, cx + 3, cy + h / 3 + 5);
    SelectObject(hdc, old_brush);
    DeleteObject(brush as HGDIOBJ);

    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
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

/// Task view: two overlapping squares.
pub unsafe fn task_view(hdc: HDC, color: u32, cx: i32, cy: i32, size: i32) {
    let pen = CreatePen(PS_SOLID, 1, color);
    let old = SelectObject(hdc, pen as HGDIOBJ);
    let w = size / 2;
    let h = size / 2;
    Rectangle(hdc, cx - w, cy - h, cx, cy);
    Rectangle(hdc, cx - w / 2, cy - h / 2, cx + w, cy + h / 2);
    SelectObject(hdc, old);
    DeleteObject(pen as HGDIOBJ);
}

/// Widgets: a sun over a small cloud, so it never looks like the Start logo.
pub unsafe fn widgets(hdc: HDC, color: u32, cx: i32, cy: i32, size: i32) {
    let pen = CreatePen(PS_SOLID, 1, color);
    let old = SelectObject(hdc, pen as HGDIOBJ);

    // Sun.
    let sr = size / 4;
    let sun_cx = cx - size / 4;
    let sun_cy = cy - size / 4;
    Ellipse(hdc, sun_cx - sr, sun_cy - sr, sun_cx + sr, sun_cy + sr);

    // Cloud.
    MoveToEx(hdc, cx - size / 2, cy + size / 4, std::ptr::null_mut());
    LineTo(hdc, cx + size / 2, cy + size / 4);
    LineTo(hdc, cx + size / 3, cy);
    LineTo(hdc, cx - size / 3, cy);
    LineTo(hdc, cx - size / 2, cy + size / 4);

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

/// The Windows logo, four squares.
pub unsafe fn windows_logo(hdc: HDC, color: u32, cx: i32, cy: i32, size: i32) {
    let pen = CreatePen(PS_SOLID, 1, color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let brush = CreateSolidBrush(color);
    let old_brush = SelectObject(hdc, brush as HGDIOBJ);
    let g = size / 4;
    for (ox, oy) in [(0, 0), (g + 1, 0), (0, g + 1), (g + 1, g + 1)] {
        Rectangle(
            hdc,
            cx - size / 2 + ox,
            cy - size / 2 + oy,
            cx - size / 2 + ox + g,
            cy - size / 2 + oy + g,
        );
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

#[allow(dead_code)]
pub const COLOR_ACCENT: u32 = rgb(96, 184, 255);
