use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TRACKMOUSEEVENT, TME_LEAVE, VK_MENU};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::canvas::Canvas;
use crate::glyphs;
use crate::state::{AppState, Hover};
use crate::util::*;

/// Windows 11 hover thumbnail card dimensions (at 100% DPI).
pub const PREVIEW_WIDTH: i32 = 264;
pub const PREVIEW_HEADER: i32 = 34;
pub const PREVIEW_BODY: i32 = 152;
const CARD_PAD: i32 = 8;

/// ~400 ms at 30 Hz timer ticks, matching Windows 11's hover dwell.
const DWELL_TICKS: u64 = 12;

static CLOSE_HOVER: AtomicBool = AtomicBool::new(false);
static POINTER_IN_PREVIEW: AtomicBool = AtomicBool::new(false);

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

fn any_panel_open(st: &AppState) -> bool {
    st.jump.visible
        || st.tray.visible
        || st.taskview.visible
        || st.start.visible
        || st.search.visible
        || st.widgets.visible
        || st.quick.visible
        || st.flyout.visible
}

/// The hovered element changed: immediately switch previews if one is already
/// visible, reset the dwell timer otherwise, or schedule hiding.
pub fn hover_changed(st: &mut AppState, bar_index: usize, target: Hover) {
    st.preview.target = target;
    st.preview.bar = bar_index;
    match target {
        Hover::Entry(_) => {
            if any_panel_open(st) {
                hide(st);
                return;
            }
            if st.preview.visible {
                // Switch immediately when gliding between app buttons.
                let next_task = preview_target(st);
                if next_task.is_some() {
                    if next_task != st.preview.task {
                        unsafe { show(st) };
                    }
                } else {
                    hide(st);
                }
            } else {
                st.preview.hover_tick = st.tick;
            }
        }
        _ => {
            st.preview.hover_tick = st.tick;
        }
    }
}

pub fn tick(st: &mut AppState) {
    if any_panel_open(st) {
        if st.preview.visible || st.preview.thumb != 0 {
            hide(st);
        }
        return;
    }

    let mut pt: POINT = unsafe { std::mem::zeroed() };
    let have_cursor = unsafe { GetCursorPos(&mut pt) != 0 };

    let in_preview = if have_cursor && st.preview.visible && !st.preview.hwnd.is_null() {
        let mut prc: RECT = unsafe { std::mem::zeroed() };
        let ok = unsafe { GetWindowRect(st.preview.hwnd, &mut prc) != 0 };
        ok && pt.x >= prc.left && pt.x < prc.right && pt.y >= prc.top && pt.y < prc.bottom
    } else {
        false
    };

    // Recover if WM_MOUSELEAVE was missed on the preview card.
    if POINTER_IN_PREVIEW.load(Ordering::Relaxed) && !in_preview {
        POINTER_IN_PREVIEW.store(false, Ordering::Relaxed);
        CLOSE_HOVER.store(false, Ordering::Relaxed);
        st.preview.hover_tick = st.tick;
        if !st.preview.hwnd.is_null() {
            unsafe { InvalidateRect(st.preview.hwnd, null_mut(), FALSE) };
        }
    }

    let in_entry = if have_cursor {
        if let Hover::Entry(slot) = st.preview.target {
            st.bars
                .get(st.preview.bar)
                .and_then(|bar| {
                    let r = bar.entry_rects.get(slot)?;
                    let left = bar.rc_shown.left + r.left;
                    let top = bar.rc_shown.top + r.top;
                    let right = bar.rc_shown.left + r.right;
                    let bottom = bar.rc_shown.top + r.bottom;
                    Some(pt.x >= left && pt.x < right && pt.y >= top && pt.y < bottom)
                })
                .unwrap_or(false)
        } else {
            false
        }
    } else {
        false
    };

    // Hide immediately if the previewed window no longer exists.
    if st.preview.visible {
        let alive = st
            .preview
            .task
            .and_then(|i| st.tasks.get(i))
            .map(|t| unsafe { IsWindow(t.hwnd) != 0 })
            .unwrap_or(false);
        if !alive {
            hide(st);
            return;
        }
    }

    // Recover if the taskbar missed WM_MOUSELEAVE.
    if matches!(st.preview.target, Hover::Entry(_)) && !in_entry {
        st.preview.target = Hover::None;
        if let Some(bar) = st.bars.get_mut(st.preview.bar) {
            if matches!(bar.hover, Hover::Entry(_)) {
                bar.hover = Hover::None;
                if !bar.hwnd.is_null() {
                    unsafe { InvalidateRect(bar.hwnd, null_mut(), FALSE) };
                }
            }
        }
        st.preview.hover_tick = st.tick;
    }

    match st.preview.target {
        Hover::Entry(_) => {
            if in_entry
                && !st.preview.visible
                && st.tick.saturating_sub(st.preview.hover_tick) >= DWELL_TICKS
            {
                unsafe { show(st) };
            }
        }
        _ => {
            // Short grace period so the pointer can travel from the taskbar up
            // into the preview card without dismissing it.
            if st.preview.visible
                && !in_preview
                && !POINTER_IN_PREVIEW.load(Ordering::Relaxed)
                && st.tick.saturating_sub(st.preview.hover_tick) >= 4
            {
                hide(st);
            }
        }
    }
}

pub fn hide(st: &mut AppState) {
    CLOSE_HOVER.store(false, Ordering::Relaxed);
    POINTER_IN_PREVIEW.store(false, Ordering::Relaxed);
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
    st.preview.task = None;
}

/// Mouse moved inside the preview card.
pub unsafe fn on_mouse_move(st: &mut AppState, x: i32, y: i32) {
    POINTER_IN_PREVIEW.store(true, Ordering::Relaxed);
    let mut tme: TRACKMOUSEEVENT = std::mem::zeroed();
    tme.cbSize = std::mem::size_of::<TRACKMOUSEEVENT>() as u32;
    tme.dwFlags = TME_LEAVE;
    tme.hwndTrack = st.preview.hwnd;
    TrackMouseEvent(&mut tme);

    let mut client: RECT = std::mem::zeroed();
    GetClientRect(st.preview.hwnd, &mut client);
    let scale = st.bars.get(st.preview.bar).map(|b| b.scale).unwrap_or(1.0);
    let header = (PREVIEW_HEADER as f64 * scale).round() as i32;
    let close_w = (36.0 * scale).round() as i32;
    let over_close = x >= client.right - close_w && x < client.right && y >= 0 && y < header;
    let was = CLOSE_HOVER.swap(over_close, Ordering::Relaxed);
    if was != over_close {
        InvalidateRect(st.preview.hwnd, null_mut(), FALSE);
    }
}

pub fn on_mouse_leave(st: &mut AppState) {
    POINTER_IN_PREVIEW.store(false, Ordering::Relaxed);
    CLOSE_HOVER.store(false, Ordering::Relaxed);
    st.preview.hover_tick = st.tick;
    unsafe {
        InvalidateRect(st.preview.hwnd, null_mut(), FALSE);
    }
}

/// Left-click on the preview: close the window if on the X button, otherwise
/// restore/activate the window just like Windows 11.
pub unsafe fn on_left_down(st: &mut AppState, x: i32, y: i32) {
    let Some(task_index) = st.preview.task else {
        hide(st);
        return;
    };
    let Some(hwnd) = st.tasks.get(task_index).map(|t| t.hwnd) else {
        hide(st);
        return;
    };
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(st.preview.hwnd, &mut client);
    let scale = st.bars.get(st.preview.bar).map(|b| b.scale).unwrap_or(1.0);
    let header = (PREVIEW_HEADER as f64 * scale).round() as i32;
    let close_w = (36.0 * scale).round() as i32;

    if x >= client.right - close_w && x < client.right && y >= 0 && y < header {
        PostMessageW(hwnd, WM_CLOSE, 0, 0);
        hide(st);
        return;
    }

    // Activate or restore the clicked preview's window.
    if IsIconic(hwnd) != 0 {
        ShowWindow(hwnd, SW_RESTORE);
    }
    press_keys(&[VK_MENU]);
    SetForegroundWindow(hwnd);
    hide(st);
}

/// The window a preview should show: the focused one of the group, else the first.
fn preview_target(st: &AppState) -> Option<usize> {
    let Hover::Entry(slot) = st.preview.target else {
        return None;
    };
    let entry = st.bars.get(st.preview.bar)?.entries.get(slot)?;
    if entry.tasks.is_empty() {
        return None;
    }
    let focused = entry.tasks.iter().find(|&&t| {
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
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let width = px(PREVIEW_WIDTH);
    let height = px(PREVIEW_HEADER + PREVIEW_BODY);
    let bar_rect = bar.rc_shown;
    let raw_x = bar_rect.left + button.left + (button.right - button.left - width) / 2;
    let min_x = bar_rect.left + px(8);
    let max_x = (bar_rect.right - width - px(8)).max(min_x);
    let x = raw_x.clamp(min_x, max_x);
    let y = bar_rect.top - height - px(10);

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

        // Fit the live thumbnail with clean Windows 11 padding inside the card.
        let pad = px(CARD_PAD);
        let body_top = px(PREVIEW_HEADER);
        let body_h = (height - body_top - pad).max(1);
        let body_w = (width - pad * 2).max(1);
        let mut draw_w = body_w;
        let mut draw_h = body_h;
        if src_w * draw_h > src_h * draw_w {
            draw_h = (src_h * draw_w) / src_w.max(1);
        } else {
            draw_w = (src_w * draw_h) / src_h.max(1);
        }
        let dest = RECT {
            left: pad + (body_w - draw_w) / 2,
            top: body_top + (body_h - draw_h) / 2,
            right: pad + (body_w - draw_w) / 2 + draw_w,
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
    CLOSE_HOVER.store(false, Ordering::Relaxed);
    InvalidateRect(st.preview.hwnd, null_mut(), FALSE);
}

/// Paint the Windows 11 hover preview card: frosted glass backdrop, 1 px rim
/// border, app icon + regular Segoe UI title, and red-on-hover Close X button.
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
    if width <= 0 || height <= 0 {
        EndPaint(hwnd, &ps);
        return;
    }

    let scale = st.bars.get(st.preview.bar).map(|b| b.scale).unwrap_or(1.0);
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let header = px(PREVIEW_HEADER);
    let th = crate::theme::current();

    let Some(mut canvas) = Canvas::new(width, height) else {
        EndPaint(hwnd, &ps);
        return;
    };
    let dc = canvas.dc;

    // Frosted card surface with subtle 1 px Windows 11 outer rim border.
    let mut win_rect: RECT = std::mem::zeroed();
    GetWindowRect(hwnd, &mut win_rect);
    if let Some(blurred) = crate::canvas::capture_blurred(win_rect.left, win_rect.top, width, height, 14) {
        let tint_a = if th.light { 0.86 } else { 0.82 };
        canvas.blit_tinted(&blurred, th.bar_tint, tint_a);
    } else {
        let bg = CreateSolidBrush(th.preview_bg);
        FillRect(dc, &client, bg);
        DeleteObject(bg as HGDIOBJ);
    }
    canvas.stroke_round_rect_aa(&client, px(8), th.bar_top_border, if th.light { 0.12 } else { 0.14 });

    // Subtle inset backing behind the thumbnail area.
    let pad = px(CARD_PAD);
    let well = RECT {
        left: pad,
        top: header,
        right: width - pad,
        bottom: height - pad,
    };
    canvas.blend_round_rect(&well, px(4), rgb(0, 0, 0), if th.light { 0.04 } else { 0.22 });

    // Header: 16 px app icon + window title.
    let mut text_left = px(12);
    if let Some(task) = st.preview.task.and_then(|i| st.tasks.get(i)) {
        if let Some(icon) = &task.icon {
            let s = px(16);
            let pixels = icon.bitmap(s);
            canvas.blend_icon(&pixels, s, px(10), (header - s) / 2);
            text_left = px(10) + s + px(8);
        }
    }

    let title = st
        .preview
        .task
        .and_then(|i| st.tasks.get(i))
        .map(|t| t.title.clone())
        .unwrap_or_default();
    let font_h = -((9.0 * 96.0 * scale / 72.0).round() as i32);
    let font = CreateFontW(
        font_h,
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
    let close_w = px(36);
    let mut tr = RECT {
        left: text_left,
        top: 0,
        right: width - close_w - px(4),
        bottom: header,
    };
    draw_text(dc, &title, &mut tr, font, th.preview_text, false);

    // Close button: crisp anti-aliased X, red tile on hover (Windows 11 style).
    let close_hover = CLOSE_HOVER.load(Ordering::Relaxed);
    let close_rect = RECT {
        left: width - close_w,
        top: 0,
        right: width,
        bottom: header,
    };
    let x_color = if close_hover {
        canvas.blend_round_rect(&close_rect, px(4), rgb(196, 43, 28), 0.95);
        rgb(255, 255, 255)
    } else {
        th.preview_icon
    };
    glyphs::paint(
        &mut canvas,
        glyphs::CLOSE,
        (close_rect.left + close_rect.right) / 2,
        header / 2,
        px(10),
        x_color,
    );

    BitBlt(hdc, 0, 0, width, height, dc, 0, 0, SRCCOPY);
    DeleteObject(font as HGDIOBJ);
    EndPaint(hwnd, &ps);
}
