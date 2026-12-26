use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use std::ptr::null_mut;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::state::AppState;
use crate::util::*;

pub const FLYOUT_WIDTH: i32 = 360;
pub const FLYOUT_HEIGHT: i32 = 470;

const TILE_NOTIFICATIONS: usize = 0;
const TILE_TASK_VIEW: usize = 1;
const TILE_SETTINGS: usize = 2;
const TILE_DND: usize = 3;

pub unsafe fn create(hinstance: HINSTANCE) -> HWND {
    let class_name = wide("TaskbarRustFlyout");
    let wnd_class = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(crate::flyout_wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: null_mut(),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        hbrBackground: null_mut(),
        lpszMenuName: null_mut(),
        lpszClassName: class_name.as_ptr(),
        hIconSm: null_mut(),
    };
    RegisterClassExW(&wnd_class);

    CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
        class_name.as_ptr(),
        wide("Flyout").as_ptr(),
        WS_POPUP,
        0,
        0,
        FLYOUT_WIDTH,
        FLYOUT_HEIGHT,
        null_mut(),
        null_mut(),
        hinstance,
        null_mut(),
    )
}

fn scale_of(st: &AppState) -> f64 {
    st.bars
        .get(st.flyout.bar)
        .map(|b| b.scale)
        .unwrap_or(1.0)
}

/// Show the panel above the clock, or hide it if it is already open there.
pub fn toggle_flyout(st: &mut AppState, bar_index: usize) {
    unsafe {
        if st.flyout.visible && st.flyout.bar == bar_index {
            hide(st);
            return;
        }
        hide(st);
        st.flyout.bar = bar_index;
        st.flyout.visible = true;
        st.flyout.month_offset = 0;

        let scale = scale_of(st);
        let width = (FLYOUT_WIDTH as f64 * scale).round() as i32;
        let height = (FLYOUT_HEIGHT as f64 * scale).round() as i32;
        let bar = &st.bars[bar_index];
        let clock = bar.clock_rect;
        let x = clock.right - width;
        // Anchor to the top of the bar itself so the panel never covers it.
        let mut bar_rect: RECT = std::mem::zeroed();
        GetWindowRect(bar.hwnd, &mut bar_rect);
        let y = bar_rect.top - height - 4;

        SetWindowPos(
            st.flyout.hwnd,
            HWND_TOPMOST,
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        InvalidateRect(st.flyout.hwnd, null_mut(), FALSE);
    }
}

pub fn hide(st: &mut AppState) {
    if st.flyout.visible {
        unsafe {
            ShowWindow(st.flyout.hwnd, SW_HIDE);
        }
        st.flyout.visible = false;
    }
}

fn tile_rect(scale: f64, index: usize) -> RECT {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let margin = px(12);
    let gap = px(8);
    let tile_w = (FLYOUT_WIDTH - margin * 2 - gap) / 2;
    let tile_h = px(62);
    let col = (index % 2) as i32;
    let row = (index / 2) as i32;
    RECT {
        left: margin + col * (tile_w + gap),
        top: px(336) + row * (tile_h + px(8)),
        right: margin + col * (tile_w + gap) + tile_w,
        bottom: px(336) + row * (tile_h + px(8)) + tile_h,
    }
}

fn point_in(rect: &RECT, x: i32, y: i32) -> bool {
    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
}

pub unsafe fn on_left_down(st: &mut AppState, x: i32, y: i32) {
    let scale = scale_of(st);
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };

    // Month arrows.
    let prev = RECT { left: px(6), top: px(10), right: px(42), bottom: px(40) };
    let next = RECT {
        left: FLYOUT_WIDTH - px(42),
        top: px(10),
        right: FLYOUT_WIDTH - px(6),
        bottom: px(40),
    };
    if point_in(&prev, x, y) {
        st.flyout.month_offset -= 1;
        InvalidateRect(st.flyout.hwnd, null_mut(), FALSE);
        return;
    }
    if point_in(&next, x, y) {
        st.flyout.month_offset += 1;
        InvalidateRect(st.flyout.hwnd, null_mut(), FALSE);
        return;
    }

    // Action tiles.
    for index in 0..4 {
        if !point_in(&tile_rect(scale, index), x, y) {
            continue;
        }
        match index {
            TILE_NOTIFICATIONS => {
                press_keys(&[VK_LWIN, 0x4E]);
                hide(st);
            }
            TILE_TASK_VIEW => {
                press_keys(&[VK_LWIN, VK_TAB]);
                hide(st);
            }
            TILE_SETTINGS => {
                open_uri("ms-settings:");
                hide(st);
            }
            TILE_DND => {
                st.flyout.dnd = !st.flyout.dnd;
                st.save_settings();
                InvalidateRect(st.flyout.hwnd, null_mut(), FALSE);
            }
            _ => {}
        }
        return;
    }
}

pub unsafe fn paint(hwnd: HWND, st: &mut AppState) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() {
        return;
    }
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut client);
    let width = client.right - client.left;
    let height = client.bottom - client.top;

    let scale = scale_of(st);
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };

    let mem_dc = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, width, height);
    let old_bmp = SelectObject(mem_dc, bmp as HGDIOBJ);

    // Panel background.
    fill_gradient(
        mem_dc,
        &client,
        rgb(30, 30, 36),
        rgb(22, 22, 27),
    );

    let font = CreateFontW(
        -(9 * 96 * scale as i32 / 72),
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        CLEARTYPE_QUALITY as u32,
        DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
        wide("Segoe UI").as_ptr(),
    );
    let font_bold = CreateFontW(
        -(13 * 96 * scale as i32 / 72),
        0,
        0,
        0,
        600,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        CLEARTYPE_QUALITY as u32,
        DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
        wide("Segoe UI Semibold").as_ptr(),
    );
    let font_small = CreateFontW(
        -(8 * 96 * scale as i32 / 72),
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        CLEARTYPE_QUALITY as u32,
        DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
        wide("Segoe UI").as_ptr(),
    );

    // Month header.
    let mut now: SYSTEMTIME = std::mem::zeroed();
    GetLocalTime(&mut now);
    let (mut year, mut month) = (now.wYear as i32, now.wMonth as u32);
    let offset = st.flyout.month_offset;
    for _ in 0..offset.abs() {
        if offset > 0 {
            month += 1;
            if month > 12 {
                month = 1;
                year += 1;
            }
        } else {
            if month == 1 {
                month = 12;
                year -= 1;
            } else {
                month -= 1;
            }
        }
    }
    let heading = format!("{} {}", month_name(month), year);
    let mut hr = RECT {
        left: px(42),
        top: px(8),
        right: width - px(42),
        bottom: px(42),
    };
    draw_text(mem_dc, &heading, &mut hr, font_bold, rgb(240, 240, 245), true);

    // Chevron arrows.
    let pen = CreatePen(PS_SOLID, 1, rgb(170, 170, 182));
    let old_pen = SelectObject(mem_dc, pen as HGDIOBJ);
    let cy = px(25);
    let a = px(6);
    let w = px(5);
    let h = px(7);
    MoveToEx(mem_dc, px(26), cy - h, null_mut());
    LineTo(mem_dc, px(26) - w, cy);
    LineTo(mem_dc, px(26), cy + h);
    MoveToEx(mem_dc, width - px(26), cy - h, null_mut());
    LineTo(mem_dc, width - px(26) + w, cy);
    LineTo(mem_dc, width - px(26), cy + h);
    let _ = a;
    SelectObject(mem_dc, old_pen);
    DeleteObject(pen as HGDIOBJ);

    // Weekday header.
    let days = ["S", "M", "T", "W", "T", "F", "S"];
    let grid_left = px(12);
    let grid_width = width - px(24);
    let cell_w = grid_width / 7;
    for (i, d) in days.iter().enumerate() {
        let mut wr = RECT {
            left: grid_left + cell_w * i as i32,
            top: px(52),
            right: grid_left + cell_w * (i as i32 + 1),
            bottom: px(74),
        };
        draw_text(mem_dc, d, &mut wr, font_small, rgb(150, 150, 162), true);
    }

    // Day grid.
    let first_weekday = weekday(year, month, 1) as i32;
    let total = days_in_month(year, month);
    let today = now.wDay as i32;
    let is_current_month = offset == 0;
    let cell_h = px(36);
    for cell in 0..42 {
        let day = cell as i32 - first_weekday + 1;
        if day < 1 || day > total as i32 {
            continue;
        }
        let col = cell % 7;
        let row = cell / 7;
        let rect = RECT {
            left: grid_left + cell_w * col,
            top: px(78) + cell_h * row,
            right: grid_left + cell_w * (col + 1),
            bottom: px(78) + cell_h * (row + 1),
        };
        let is_today = is_current_month && day == today;
        if is_today {
            fill_round_rect(mem_dc, &rect, px(8), rgb(76, 194, 255));
        }
        let mut dr = rect;
        dr.left += px(6);
        dr.right -= px(6);
        dr.top += px(6);
        dr.bottom -= px(6);
        let color = if is_today {
            rgb(20, 24, 30)
        } else if is_current_month {
            rgb(225, 225, 232)
        } else {
            rgb(120, 120, 132)
        };
        draw_text(mem_dc, &format!("{}", day), &mut dr, font, color, true);
    }

    // Divider.
    let div = CreateSolidBrush(rgb(58, 58, 68));
    let mut line = RECT {
        left: px(12),
        top: px(308),
        right: width - px(12),
        bottom: px(309),
    };
    FillRect(mem_dc, &mut line, div);
    DeleteObject(div as HGDIOBJ);

    let mut label = RECT {
        left: px(14),
        top: px(312),
        right: width - px(14),
        bottom: px(332),
    };
    draw_text(mem_dc, "Quick actions", &mut label, font_bold, rgb(225, 225, 232), false);

    // Tiles.
    let tiles: [(&str, &str); 4] = [
        ("Notifications", "Open notification centre"),
        ("Task view", "All windows and desktops"),
        ("Settings", "Open Windows settings"),
        (
            "Do not disturb",
            if st.flyout.dnd { "On" } else { "Off" },
        ),
    ];
    for index in 0..4 {
        let rect = tile_rect(scale, index);
        let active = index == TILE_DND && st.flyout.dnd;
        fill_round_rect(
            mem_dc,
            &rect,
            px(8),
            if active { rgb(46, 92, 130) } else { rgb(38, 38, 46) },
        );
        let mut tr = RECT {
            left: rect.left + px(12),
            top: rect.top + px(10),
            right: rect.right - px(8),
            bottom: rect.top + px(30),
        };
        draw_text(mem_dc, tiles[index].0, &mut tr, font, rgb(235, 235, 240), false);
        let mut sr = RECT {
            left: rect.left + px(12),
            top: rect.top + px(28),
            right: rect.right - px(8),
            bottom: rect.bottom - px(6),
        };
        draw_text(mem_dc, tiles[index].1, &mut sr, font_small, rgb(150, 150, 162), false);
    }

    BitBlt(hdc, 0, 0, width, height, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bmp);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem_dc);
    DeleteObject(font as HGDIOBJ);
    DeleteObject(font_bold as HGDIOBJ);
    DeleteObject(font_small as HGDIOBJ);

    EndPaint(hwnd, &ps);
}
