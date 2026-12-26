use windows_sys::Win32::Graphics::Gdi::*;

use crate::util::rgb;

/// Magnifier, used by the search pill.
pub unsafe fn search(hdc: HDC, color: u32, cx: i32, cy: i32, size: i32) {
    let pen = CreatePen(PS_SOLID, 1, color);
    let old = SelectObject(hdc, pen as HGDIOBJ);
    let brush = CreateSolidBrush(color);
    let old_brush = SelectObject(hdc, brush as HGDIOBJ);
    let r = size / 3;
    Ellipse(hdc, cx - r - size / 6, cy - r - size / 6, cx + r - size / 6, cy + r - size / 6);
    Rectangle(
        hdc,
        cx - size / 6,
        cy - size / 6,
        cx + size / 6,
        cy + size / 6,
    );
    SelectObject(hdc, old);
    SelectObject(hdc, old_brush);
    DeleteObject(pen as HGDIOBJ);
    DeleteObject(brush as HGDIOBJ);
}

/// Bell, used for the notification centre button.
pub unsafe fn bell(hdc: HDC, color: u32, cx: i32, cy: i32, size: i32) {
    let pen = CreatePen(PS_SOLID, 1, color);
    let old = SelectObject(hdc, pen as HGDIOBJ);
    let w = size / 2;
    let h = size / 2;
    // Dome.
    MoveToEx(hdc, cx - w, cy + h / 3, std::ptr::null_mut());
    LineTo(hdc, cx - w / 3, cy - h / 2);
    LineTo(hdc, cx + w / 3, cy - h / 2);
    LineTo(hdc, cx + w, cy + h / 3);
    LineTo(hdc, cx - w, cy + h / 3);
    // Clapper.
    let brush = CreateSolidBrush(color);
    let old_brush = SelectObject(hdc, brush as HGDIOBJ);
    Ellipse(hdc, cx - 3, cy + h / 3, cx + 3, cy + h / 3 + 5);
    SelectObject(hdc, old_brush);
    DeleteObject(brush as HGDIOBJ);
    SelectObject(hdc, old);
    DeleteObject(pen as HGDIOBJ);
}

/// Up chevron for the system tray overflow.
pub unsafe fn chevron_up(hdc: HDC, color: u32, cx: i32, cy: i32, size: i32) {
    let pen = CreatePen(PS_SOLID, 1, color);
    let old = SelectObject(hdc, pen as HGDIOBJ);
    let w = size / 2;
    let h = size / 4;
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

/// Widgets: a 2x2 grid of rounded squares.
pub unsafe fn widgets(hdc: HDC, color: u32, cx: i32, cy: i32, size: i32) {
    let pen = CreatePen(PS_SOLID, 1, color);
    let old = SelectObject(hdc, pen as HGDIOBJ);
    let cell = size / 2;
    let gap = (size - cell * 2) / 3;
    for row in 0..2 {
        for col in 0..2 {
            let left = cx - size / 2 + col * (cell + gap);
            let top = cy - size / 2 + row * (cell + gap);
            RoundRect(
                hdc,
                left,
                top,
                left + cell,
                top + cell,
                cell / 3,
                cell / 3,
            );
        }
    }
    SelectObject(hdc, old);
    DeleteObject(pen as HGDIOBJ);
}

/// Small filled dot, used for the running indicator.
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
