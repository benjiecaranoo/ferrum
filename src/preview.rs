use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TRACKMOUSEEVENT, TME_LEAVE, VK_MENU};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::canvas::Canvas;
use crate::glyphs;
use crate::state::{AppState, Hover};
use crate::util::*;

/// Windows 11 hover thumbnail strip (at 100% DPI). Windows 11 shows one card
/// per open window of the hovered app, side by side, with the live window
/// thumbnail filling the card and a close button in its top-right corner.
pub const PREVIEW_HEIGHT: i32 = 186;
const CARD_MIN_WIDTH: i32 = 148;
const CARD_MAX_WIDTH: i32 = 300;
const CARD_GAP: i32 = 8;
const CARD_PAD: i32 = 4;
/// The band reserved at the top of each card for the close button: DWM draws
/// the live thumbnail over the card, so the button cannot live on top of it.
const CARD_CLOSE_BAND: i32 = 24;

/// ~400 ms at 30 Hz timer ticks, matching Windows 11's hover dwell.
const DWELL_TICKS: u64 = 12;

/// Index of the card whose close button is under the pointer, or -1.
static CLOSE_HOVER: AtomicI32 = AtomicI32::new(-1);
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
        320,
        PREVIEW_HEIGHT,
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
                let next_tasks = preview_targets(st);
                if !next_tasks.is_empty() {
                    if next_tasks != st.preview.tasks {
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
        if st.preview.visible || !st.preview.thumbs.is_empty() {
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
        CLOSE_HOVER.store(-1, Ordering::Relaxed);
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
        let alive = st.preview.tasks.iter().any(|&i| {
            st.tasks
                .get(i)
                .map(|t| unsafe { IsWindow(t.hwnd) != 0 })
                .unwrap_or(false)
        });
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
    CLOSE_HOVER.store(-1, Ordering::Relaxed);
    POINTER_IN_PREVIEW.store(false, Ordering::Relaxed);
    for thumb in st.preview.thumbs.drain(..) {
        unsafe {
            DwmUnregisterThumbnail(thumb);
        }
    }
    st.preview.cards.clear();
    st.preview.dests.clear();
    st.preview.tasks.clear();
    if st.preview.visible {
        unsafe {
            ShowWindow(st.preview.hwnd, SW_HIDE);
        }
        st.preview.visible = false;
    }
}

/// Mouse moved inside the preview strip.
pub unsafe fn on_mouse_move(st: &mut AppState, x: i32, y: i32) {
    POINTER_IN_PREVIEW.store(true, Ordering::Relaxed);
    let mut tme: TRACKMOUSEEVENT = std::mem::zeroed();
    tme.cbSize = std::mem::size_of::<TRACKMOUSEEVENT>() as u32;
    tme.dwFlags = TME_LEAVE;
    tme.hwndTrack = st.preview.hwnd;
    TrackMouseEvent(&mut tme);

    let scale = st.bars.get(st.preview.bar).map(|b| b.scale).unwrap_or(1.0);
    let over_close = close_button_under(st, x, y, scale);
    let over_snap = snap_button_under(st, x, y, scale);
    let was_c = CLOSE_HOVER.swap(over_close, Ordering::Relaxed);
    let was_s = SNAP_HOVER.swap(over_snap, Ordering::Relaxed);
    if was_c != over_close || was_s != over_snap {
        InvalidateRect(st.preview.hwnd, null_mut(), FALSE);
    }
}

pub fn on_mouse_leave(st: &mut AppState) {
    POINTER_IN_PREVIEW.store(false, Ordering::Relaxed);
    CLOSE_HOVER.store(-1, Ordering::Relaxed);
    SNAP_HOVER.store(-1, Ordering::Relaxed);
    st.preview.hover_tick = st.tick;
    unsafe {
        InvalidateRect(st.preview.hwnd, null_mut(), FALSE);
    }
}

static SNAP_HOVER: AtomicI32 = AtomicI32::new(-1);

/// Index of the close button under the pointer, or -1.
fn close_button_under(st: &AppState, x: i32, y: i32, scale: f64) -> i32 {
    let band = (CARD_CLOSE_BAND as f64 * scale).round() as i32;
    let size = (18.0 * scale).round() as i32;
    for (i, card) in st.preview.cards.iter().enumerate() {
        let bx = card.right - size - (4.0 * scale).round() as i32;
        let by = (card.top + band - size) / 2;
        if x >= bx && x < bx + size && y >= by && y < by + size {
            return i as i32;
        }
    }
    -1
}

/// Index of the Snap/Tile button (to the left of close) under the pointer, or -1.
fn snap_button_under(st: &AppState, x: i32, y: i32, scale: f64) -> i32 {
    let band = (CARD_CLOSE_BAND as f64 * scale).round() as i32;
    let size = (18.0 * scale).round() as i32;
    let gap = (4.0 * scale).round() as i32;
    for (i, card) in st.preview.cards.iter().enumerate() {
        let bx = card.right - size * 2 - gap * 2;
        let by = (card.top + band - size) / 2;
        if x >= bx && x < bx + size && y >= by && y < by + size {
            return i as i32;
        }
    }
    -1
}

/// Left-click on the preview: close the window on X, open Snap Layouts on the
/// tile icon, otherwise restore/activate the window just like Windows 11.
/// Middle-click on a preview card closes that window immediately.
pub unsafe fn on_middle_down(st: &mut AppState, x: i32, y: i32) {
    if st.preview.tasks.is_empty() || st.preview.cards.is_empty() {
        return;
    }
    let mut card = None;
    for (i, r) in st.preview.cards.iter().enumerate() {
        if x >= r.left && x < r.right && y >= r.top && y < r.bottom {
            card = Some(i);
            break;
        }
    }
    let Some(card) = card else { return; };
    let Some(task_index) = st.preview.tasks.get(card).copied() else { return; };
    let Some(hwnd) = st.tasks.get(task_index).map(|t| t.hwnd) else { return; };
    PostMessageW(hwnd, WM_CLOSE, 0, 0);
    hide(st);
}

pub unsafe fn on_left_down(st: &mut AppState, x: i32, y: i32) {
    if st.preview.tasks.is_empty() || st.preview.cards.is_empty() {
        hide(st);
        return;
    }
    let scale = st.bars.get(st.preview.bar).map(|b| b.scale).unwrap_or(1.0);
    let over_close = close_button_under(st, x, y, scale);
    let over_snap = snap_button_under(st, x, y, scale);

    // Which card was clicked? The strip lays the cards out left to right.
    let mut card = st.preview.cards.len() as i32 - 1;
    for (i, r) in st.preview.cards.iter().enumerate() {
        if x < r.right {
            card = i as i32;
            break;
        }
    }
    let card = card.clamp(0, st.preview.tasks.len() as i32 - 1) as usize;
    let Some(task_index) = st.preview.tasks.get(card).copied() else {
        hide(st);
        return;
    };
    let Some(hwnd) = st.tasks.get(task_index).map(|t| t.hwnd) else {
        hide(st);
        return;
    };

    if over_close == card as i32 {
        PostMessageW(hwnd, WM_CLOSE, 0, 0);
        hide(st);
        return;
    }
    if over_snap == card as i32 {
        hide(st);
        crate::snap::toggle_for(hwnd);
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

/// Show the thumbnail strip for a taskbar button on demand. Windows 11 pops
/// this list up when you click an app that has several windows open, so you
/// can pick the one you want instead of silently cycling through them.
pub fn show_entry(st: &mut AppState, bar_index: usize, slot: usize) {
    st.preview.target = Hover::Entry(slot);
    st.preview.bar = bar_index;
    st.preview.hover_tick = st.tick;
    unsafe { show(st) };
}

/// The windows a preview should show: every window of the hovered app, with
/// the focused one first, exactly like the Windows 11 thumbnail strip.
fn preview_targets(st: &AppState) -> Vec<usize> {
    let Hover::Entry(slot) = st.preview.target else {
        return Vec::new();
    };
    let Some(entry) = st.bars.get(st.preview.bar).and_then(|b| b.entries.get(slot)) else {
        return Vec::new();
    };
    if entry.tasks.is_empty() {
        return Vec::new();
    }
    let focused = entry.tasks.iter().copied().find(|&t| {
        st.tasks
            .get(t)
            .map(|task| unsafe { GetForegroundWindow() == task.hwnd })
            .unwrap_or(false)
    });
    let mut out: Vec<usize> = Vec::with_capacity(entry.tasks.len());
    if let Some(f) = focused {
        out.push(f);
    }
    for &t in &entry.tasks {
        if Some(t) != focused {
            out.push(t);
        }
    }
    out
}

unsafe fn show(st: &mut AppState) {
    let tasks = preview_targets(st);
    if tasks.is_empty() {
        return;
    }

    let bar = &st.bars[st.preview.bar];
    let Hover::Entry(slot) = st.preview.target else {
        return;
    };
    let Some(button) = bar.entry_rects.get(slot).copied() else {
        return;
    };
    let scale = bar.scale;
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let bar_rect = bar.rc_shown;

    // Drop the previous strip's thumbnails before registering new ones.
    for thumb in st.preview.thumbs.drain(..) {
        DwmUnregisterThumbnail(thumb);
    }
    st.preview.cards.clear();
    st.preview.dests.clear();
    st.preview.tasks.clear();
    let mut thumbs: Vec<isize> = Vec::new();

    // Register one live thumbnail per window and read the source sizes so the
    // cards can be sized to each window's aspect ratio, like Windows 11 does.
    // Each entry keeps its task index, its thumbnail handle and its source
    // size together so the cards, the task list and the thumbnails stay
    // aligned even when a window refuses to register.
    let mut entries: Vec<(usize, isize, i32, i32)> = Vec::new();
    for &task_index in &tasks {
        let Some(task) = st.tasks.get(task_index) else {
            continue;
        };
        let mut thumb: isize = 0;
        if DwmRegisterThumbnail(st.preview.hwnd, task.hwnd, &mut thumb) == 0 && thumb != 0 {
            let mut size: SIZE = std::mem::zeroed();
            DwmQueryThumbnailSourceSize(thumb, &mut size);
            entries.push((task_index, thumb, size.cx.max(1), size.cy.max(1)));
        } else {
            entries.push((task_index, 0, 16, 10));
        }
    }
    if entries.is_empty() {
        return;
    }

    // Every card is the same height; the width follows the window's aspect
    // ratio, clamped to a sensible range.
    let card_h = px(PREVIEW_HEIGHT) - px(CARD_PAD) * 2;
    let min_w = px(CARD_MIN_WIDTH);
    let max_w = px(CARD_MAX_WIDTH);
    let mut widths: Vec<i32> = Vec::with_capacity(entries.len());
    for &(_, _, sw, sh) in &entries {
        let mut w = (card_h * sw / sh.max(1)).clamp(min_w, max_w);
        if w % 2 == 1 {
            w += 1;
        }
        widths.push(w);
    }
    let gap = px(CARD_GAP);
    let pad = px(CARD_PAD);
    let total_w = widths.iter().sum::<i32>() + gap * (widths.len() as i32 - 1) + pad * 2;
    let total_h = px(PREVIEW_HEIGHT);

    // Centre the strip over the taskbar button, clamped to the monitor.
    let raw_x = bar_rect.left + button.left + (button.right - button.left - total_w) / 2;
    let min_x = bar_rect.left + px(8);
    let max_x = (bar_rect.right - total_w - px(8)).max(min_x);
    let x = raw_x.clamp(min_x, max_x);
    let y = bar_rect.top - total_h - px(10);

    crate::util::round_window_smooth(st.preview.hwnd, false);

    SetWindowPos(
        st.preview.hwnd,
        HWND_TOPMOST,
        x,
        y,
        total_w,
        total_h,
        SWP_NOACTIVATE | SWP_SHOWWINDOW,
    );

    // Lay the cards out left to right and fit each thumbnail into its card.
    let band = px(CARD_CLOSE_BAND);
    let mut cursor_x = pad;
    for (i, w) in widths.iter().enumerate() {
        let card = RECT {
            left: cursor_x,
            top: pad,
            right: cursor_x + w,
            bottom: pad + card_h,
        };
        st.preview.cards.push(card);

        let (task_index, thumb, src_w, src_h) = entries[i];
        st.preview.tasks.push(task_index);
        if thumb == 0 {
            cursor_x += w + gap;
            continue;
        }
        thumbs.push(thumb);
        // Windows 11 fills the card with the window image and crops the
        // overflow, rather than letterboxing a thin strip inside a big card.
        let body_h = (card_h - band - px(4)).max(1);
        let body_w = (w - px(6)).max(1);
        let dest = RECT {
            left: card.left + px(3),
            top: card.top + band,
            right: card.left + px(3) + body_w,
            bottom: card.top + band + body_h,
        };
        st.preview.dests.push(dest);

        let scale = (body_w as f32 / src_w as f32).max(body_h as f32 / src_h as f32);
        let vis_w = ((body_w as f32 / scale).round() as i32).clamp(1, src_w);
        let vis_h = ((body_h as f32 / scale).round() as i32).clamp(1, src_h);
        let src_x = (src_w - vis_w) / 2;
        let src_y = (src_h - vis_h) / 2;

        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_VISIBLE | DWM_TNP_OPACITY,
            rcDestination: dest,
            rcSource: RECT {
                left: src_x,
                top: src_y,
                right: src_x + vis_w,
                bottom: src_y + vis_h,
            },
            opacity: 255,
            fVisible: TRUE,
            fSourceClientAreaOnly: FALSE,
        };
        DwmUpdateThumbnailProperties(thumb, &props);

        cursor_x += w + gap;
    }

    st.preview.thumbs = thumbs;
    st.preview.visible = true;
    CLOSE_HOVER.store(-1, Ordering::Relaxed);
    InvalidateRect(st.preview.hwnd, null_mut(), FALSE);
}

/// Paint the Windows 11 hover thumbnail strip: a frosted backdrop, one rounded
/// card per open window with a live thumbnail, and a close button in each
/// card's top-right corner.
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
        EndPaint(hwnd, &mut ps);
        return;
    }

    let scale = st.bars.get(st.preview.bar).map(|b| b.scale).unwrap_or(1.0);
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let band = px(CARD_CLOSE_BAND);
    let th = crate::theme::current();

    let Some(mut canvas) = Canvas::new(width, height) else {
        EndPaint(hwnd, &mut ps);
        return;
    };
    let dc = canvas.dc;

    // Frosted backdrop behind the cards.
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

    let close_hover = CLOSE_HOVER.load(Ordering::Relaxed);
    let snap_hover = SNAP_HOVER.load(Ordering::Relaxed);
    let btn = px(18);
    let gap = px(4);
    for (i, card) in st.preview.cards.iter().enumerate() {
        // Card surface and rim.
        canvas.blend_round_rect(
            card,
            px(6),
            th.preview_bg,
            if th.light { 0.72 } else { 0.86 },
        );
        canvas.stroke_round_rect_aa(
            card,
            px(6),
            crate::theme::rim_colors().rim,
            if th.light { 0.40 } else { 0.34 },
        );

        // Snap/Tile button (2×2 grid icon) to the left of the close button.
        let sx = card.right - btn * 2 - gap * 2;
        let sy = (card.top + band - btn) / 2;
        let snap_rect = RECT {
            left: sx,
            top: sy,
            right: sx + btn,
            bottom: sy + btn,
        };
        let tile_color = if snap_hover == i as i32 {
            canvas.blend_round_rect(&snap_rect, px(4), th.accent, 0.90);
            rgb(255, 255, 255)
        } else {
            th.preview_icon
        };
        let sq = px(4);
        let sg = px(2);
        let gx = (snap_rect.left + snap_rect.right - (sq * 2 + sg)) / 2;
        let gy = (snap_rect.top + snap_rect.bottom - (sq * 2 + sg)) / 2;
        for (rx, ry) in [(0, 0), (sq + sg, 0), (0, sq + sg), (sq + sg, sq + sg)] {
            let cell = RECT {
                left: gx + rx,
                top: gy + ry,
                right: gx + rx + sq,
                bottom: gy + ry + sq,
            };
            canvas.stroke_round_rect_aa(&cell, px(1), tile_color, 0.92);
        }

        // Close button in the card's top-right corner.
        let bx = card.right - btn - gap;
        let by = (card.top + band - btn) / 2;
        let btn_rect = RECT {
            left: bx,
            top: by,
            right: bx + btn,
            bottom: by + btn,
        };
        let x_color = if close_hover == i as i32 {
            canvas.blend_round_rect(&btn_rect, px(4), rgb(196, 43, 28), 0.95);
            rgb(255, 255, 255)
        } else {
            th.preview_icon
        };
        glyphs::paint(
            &mut canvas,
            glyphs::CLOSE,
            (btn_rect.left + btn_rect.right) / 2,
            (btn_rect.top + btn_rect.bottom) / 2,
            px(10),
            x_color,
        );
    }

    BitBlt(hdc, 0, 0, width, height, dc, 0, 0, SRCCOPY);
    EndPaint(hwnd, &mut ps);
}
