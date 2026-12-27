use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use std::ptr::null_mut;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::state::{AppState, Hover};
use crate::util::*;

pub const PREVIEW_WIDTH: i32 = 340;
pub const PREVIEW_HEADER: i32 = 30;
pub const PREVIEW_BODY: i32 = 210;

/// How long the pointer must rest on a task before the preview appears.
const DWELL_TICKS: u64 = 25;

pub unsafe fn create(hinstance: HINSTANCE) -> HWND {
    let class_name = wide("TaskbarRustPreview");
    let wnd_class = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(crate::preview_wnd_proc),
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
        wide("Preview").as_ptr(),
        WS_POPUP,
        0,
        0,
        PREVIEW_WIDTH,
        PREVIEW_HEADER + PREVIEW_BODY,
        null_mut(),
        null_mut(),
        hinstance,
        null_mut(),
    )
}

/// The hovered element changed: reset the dwell timer or hide the preview.
pub fn hover_changed(st: &mut AppState, bar_index: usize, target: Hover) {
    st.preview.target = target;
    st.preview.bar = bar_index;
    match target {
        Hover::Entry(_) => {
            st.preview.hover_tick = st.tick;
        }
        _ => {
            hide(st);
        }
    }
}

pub fn tick(st: &mut AppState) {
    // The jump list and the hidden-icons flyout own the space above the bar
    // while they are open.
    if st.jump.visible || st.tray.visible || st.taskview.visible {
        if st.preview.visible || st.preview.thumb != 0 {
            hide(st);
        }
        return;
    }
    if let Hover::Entry(_) = st.preview.target {
        if !st.preview.visible && st.tick.saturating_sub(st.preview.hover_tick) >= DWELL_TICKS {
            unsafe { show(st) };
        }
    }
}

pub fn hide(st: &mut AppState) {
    if st.preview.thumb != 0 {
        unsafe {
            DwmUnregisterThumbnail(st.preview.thumb);
        }
        st.preview.thumb = 0;
    }
    if st.preview.visible {
        unsafe {
            ShowWindow(st.preview.hwnd, SW_HIDE);
        }
        st.preview.visible = false;
    }
}

/// The window a preview should show: the focused one of the group, else the first.
fn preview_target(st: &AppState) -> Option<usize> {
    let Hover::Entry(slot) = st.preview.target else {
        return None;
    };
    let entry = st.bars[st.preview.bar].entries.get(slot)?;
    if entry.tasks.is_empty() {
        return None;
    }
    let focused = entry
        .tasks
        .iter()
        .find(|&&t| {
            st.tasks
                .get(t)
                .map(|task| unsafe { GetForegroundWindow() == task.hwnd })
                .unwrap_or(false)
        });
    focused.copied().or_else(|| entry.tasks.first().copied())
}

unsafe fn show(st: &mut AppState) {
    let Some(task_index) = preview_target(st) else {
        return;
    };
    let Some(task) = st.tasks.get(task_index) else {
        return;
    };
    let source = task.hwnd;

    let bar = &st.bars[st.preview.bar];
    let Hover::Entry(slot) = st.preview.target else {
        return;
    };
    let Some(button) = bar.entry_rects.get(slot).copied() else {
        return;
    };
    let scale = bar.scale;
    let width = (PREVIEW_WIDTH as f64 * scale).round() as i32;
    let height = ((PREVIEW_HEADER + PREVIEW_BODY) as f64 * scale).round() as i32;
    let x = button.left + (button.right - button.left - width) / 2;
    // Anchor to the top of the bar itself so the preview never covers it.
    let bar_rect = bar.rc_shown;
    let y = bar_rect.top - height - 6;

    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, px(8) * 2, px(8) * 2);
    if !region.is_null() {
        SetWindowRgn(st.preview.hwnd, region, TRUE);
    }

    if st.preview.thumb != 0 {
        DwmUnregisterThumbnail(st.preview.thumb);
        st.preview.thumb = 0;
    }

    SetWindowPos(
        st.preview.hwnd,
        HWND_TOPMOST,
        x,
        y,
        width,
        height,
        SWP_NOACTIVATE | SWP_SHOWWINDOW,
    );

    let mut thumb: isize = 0;
    let hr = DwmRegisterThumbnail(st.preview.hwnd, source, &mut thumb);
    if hr == 0 && thumb != 0 {
        st.preview.thumb = thumb;

        let mut size: SIZE = std::mem::zeroed();
        DwmQueryThumbnailSourceSize(thumb, &mut size);
        let src_w = size.cx.max(1);
        let src_h = size.cy.max(1);

        // Letterbox the preview inside the body area.
        let body_top = (PREVIEW_HEADER as f64 * scale).round() as i32;
        let body_h = height - body_top;
        let body_w = width;
        let mut draw_w = body_w;
        let mut draw_h = body_h;
        if src_w * draw_h > src_h * draw_w {
            draw_h = (src_h * draw_w) / src_w.max(1);
        } else {
            draw_w = (src_w * draw_h) / src_h.max(1);
        }
        let dest = RECT {
            left: (body_w - draw_w) / 2,
            top: body_top + (body_h - draw_h) / 2,
            right: (body_w - draw_w) / 2 + draw_w,
            bottom: body_top + (body_h - draw_h) / 2 + draw_h,
        };

        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY,
            rcDestination: dest,
            rcSource: RECT {
                left: 0,
                top: 0,
                right: src_w,
                bottom: src_h,
            },
            opacity: 255,
            fVisible: TRUE,
            fSourceClientAreaOnly: FALSE,
        };
        DwmUpdateThumbnailProperties(thumb, &props);
    }

    st.preview.visible = true;
    st.preview.task = Some(task_index);
    InvalidateRect(st.preview.hwnd, null_mut(), FALSE);
}

/// Paint the preview chrome (the title strip above the live thumbnail).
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

    let scale = st
        .bars
        .get(st.preview.bar)
        .map(|b| b.scale)
        .unwrap_or(1.0);
    let header = (PREVIEW_HEADER as f64 * scale).round() as i32;
    let th = crate::theme::current();

    let mem_dc = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, width, height);
    let old_bmp = SelectObject(mem_dc, bmp as HGDIOBJ);

    // Body background (visible if the thumbnail cannot be created).
    let bg = CreateSolidBrush(th.preview_bg);
    let mut body = client;
    body.top = header;
    FillRect(mem_dc, &mut body, bg);
    DeleteObject(bg as HGDIOBJ);

    // Header.
    let head = CreateSolidBrush(th.preview_header);
    let mut head_rect = client;
    head_rect.bottom = header;
    FillRect(mem_dc, &mut head_rect, head);
    DeleteObject(head as HGDIOBJ);

    let title = st
        .preview
        .task
        .and_then(|i| st.tasks.get(i))
        .map(|t| t.title.clone())
        .unwrap_or_default();
    let font = CreateFontW(
        -(9 * 96 * scale as i32 / 72),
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
    let mut tr = RECT {
        left: 10,
        top: 0,
        right: width - 34,
        bottom: header,
    };
    draw_text(mem_dc, &title, &mut tr, font, th.preview_text, false);

    // Close button: a crisp cross in the header's right corner.
    let pen = CreatePen(
        PS_SOLID,
        ((1.5 * scale).round() as i32).max(1),
        th.preview_icon,
    );
    let old_pen = SelectObject(mem_dc, pen as HGDIOBJ);
    let cx = width - 18;
    let cy = header / 2;
    let s = (4.0 * scale).round().max(2.0) as i32;
    MoveToEx(mem_dc, cx - s, cy - s, null_mut());
    LineTo(mem_dc, cx + s, cy + s);
    MoveToEx(mem_dc, cx + s, cy - s, null_mut());
    LineTo(mem_dc, cx - s, cy + s);
    SelectObject(mem_dc, old_pen);
    DeleteObject(pen as HGDIOBJ);

    BitBlt(hdc, 0, 0, width, height, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bmp);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem_dc);
    DeleteObject(font as HGDIOBJ);

    EndPaint(hwnd, &ps);
}
