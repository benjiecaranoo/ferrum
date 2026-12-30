//! Task View: our own full-screen window switcher. The Task View button dims
//! the desktop, lays out every open window as a card and fills each card with
//! a live DWM thumbnail. Click a card to switch to it, use its close button to
//! close the window, or drive the grid from the keyboard (arrows/Tab, Enter,
//! Esc).

use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::canvas::{capture_blurred, Canvas};
use crate::state::{AppState, TaskView, TaskViewCard};
use crate::theme;
use crate::util::*;

/// Height of the title strip under each thumbnail, at 100% DPI.
const TITLE_H: f64 = 40.0;
const WM_MOUSELEAVE: u32 = 0x02A3;

struct VDeskState {
    count: usize,
    active: usize,
    hidden: HashMap<usize, Vec<usize>>,
    hover: i32, // -1 = none, 0..8 = desk, 100 = +New, 200..208 = close desk
}

thread_local! {
    static VDESK: RefCell<VDeskState> = RefCell::new(VDeskState {
        count: 1,
        active: 0,
        hidden: HashMap::new(),
        hover: -1,
    });
}

fn desk_strip_rects(w: i32, h: i32, scale: f64, count: usize) -> (Vec<RECT>, RECT) {
    let px = |v: f64| -> i32 { (v * scale).round() as i32 };
    let cw = px(136.0);
    let ch = px(48.0);
    let gap = px(12.0);
    let new_w = px(136.0);
    let total_w = count as i32 * cw + count as i32 * gap + new_w;
    let start_x = ((w - total_w) / 2).max(px(16.0));
    let top = h - px(74.0);
    let mut desks = Vec::with_capacity(count);
    for i in 0..count {
        let l = start_x + i as i32 * (cw + gap);
        desks.push(RECT { left: l, top, right: l + cw, bottom: top + ch });
    }
    let nl = start_x + count as i32 * (cw + gap);
    let new_r = RECT { left: nl, top, right: nl + new_w, bottom: top + ch };
    (desks, new_r)
}

fn desk_close_rect(r: &RECT, scale: f64) -> RECT {
    let s = (20.0 * scale).round() as i32;
    let p = (6.0 * scale).round() as i32;
    RECT { left: r.right - p - s, top: r.top + p, right: r.right - p, bottom: r.top + p + s }
}

pub unsafe fn switch_desktop(st: &mut AppState, target: usize) {
    let (old, count) = VDESK.with(|v| {
        let v = v.borrow();
        (v.active, v.count)
    });
    if target >= count || target == old {
        return;
    }
    let cur_hwnds: Vec<usize> = st
        .tasks
        .iter()
        .map(|t| t.hwnd as usize)
        .filter(|&h| h != 0 && IsWindow(h as HWND) != 0 && IsWindowVisible(h as HWND) != 0)
        .collect();
    for &h in &cur_hwnds {
        ShowWindow(h as HWND, SW_HIDE);
    }
    let to_show: Vec<usize> = VDESK.with(|v| {
        let mut v = v.borrow_mut();
        v.hidden.insert(old, cur_hwnds);
        v.active = target;
        v.hidden.remove(&target).unwrap_or_default()
    });
    for h in to_show {
        if h != 0 && IsWindow(h as HWND) != 0 {
            ShowWindow(h as HWND, SW_SHOWNA);
        }
    }
    if st.taskview.visible {
        refresh(st);
    }
}

pub unsafe fn new_desktop(st: &mut AppState) {
    let next_idx = VDESK.with(|v| {
        let mut v = v.borrow_mut();
        if v.count >= 8 {
            return None;
        }
        let idx = v.count;
        v.count += 1;
        Some(idx)
    });
    if let Some(idx) = next_idx {
        switch_desktop(st, idx);
    }
}

pub unsafe fn step_desktop(st: &mut AppState, delta: isize) {
    let target = VDESK.with(|v| {
        let v = v.borrow();
        if v.count <= 1 {
            return None;
        }
        let next = (v.active as isize + delta).clamp(0, v.count as isize - 1) as usize;
        if next != v.active { Some(next) } else { None }
    });
    if let Some(t) = target {
        switch_desktop(st, t);
    }
}

unsafe fn close_desktop(st: &mut AppState, idx: usize) {
    let can_close = VDESK.with(|v| v.borrow().count > 1 && idx < v.borrow().count);
    if !can_close {
        return;
    }
    let active = VDESK.with(|v| v.borrow().active);
    if active == idx {
        let fallback = if idx > 0 { idx - 1 } else { 1 };
        switch_desktop(st, fallback);
    }
    let rescued: Vec<usize> = VDESK.with(|v| {
        let mut v = v.borrow_mut();
        let list = v.hidden.remove(&idx).unwrap_or_default();
        let mut new_hidden = HashMap::new();
        for (k, val) in v.hidden.drain() {
            let nk = if k > idx { k - 1 } else { k };
            new_hidden.insert(nk, val);
        }
        v.hidden = new_hidden;
        if v.active > idx {
            v.active -= 1;
        }
        v.count -= 1;
        list
    });
    for h in rescued {
        if h != 0 && IsWindow(h as HWND) != 0 {
            ShowWindow(h as HWND, SW_SHOWNA);
        }
    }
    if st.taskview.visible {
        refresh(st);
    }
}

/// Restore every window hidden on inactive virtual desktops (called on shutdown).
pub unsafe fn restore_all_desktops() {
    let all: Vec<usize> = VDESK.with(|v| {
        let mut v = v.borrow_mut();
        let mut out = Vec::new();
        for (_, list) in v.hidden.drain() {
            out.extend(list);
        }
        v.active = 0;
        v.count = 1;
        out
    });
    for h in all {
        if h != 0 && IsWindow(h as HWND) != 0 {
            ShowWindow(h as HWND, SW_SHOWNA);
        }
    }
}

pub unsafe fn create(hinstance: HINSTANCE) -> HWND {
    let class_name = wide("TaskbarRustTaskView");
    let wnd_class = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wnd_proc),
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
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        class_name.as_ptr(),
        wide("Task View").as_ptr(),
        WS_POPUP,
        0,
        0,
        100,
        100,
        null_mut(),
        null_mut(),
        hinstance,
        null_mut(),
    )
}

fn point(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam as u32 & 0xFFFF) as i32 as i16 as i32;
    let y = ((lparam as u32 >> 16) & 0xFFFF) as i32 as i16 as i32;
    (x, y)
}

fn point_in(rect: &RECT, x: i32, y: i32) -> bool {
    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
}

fn title_h(scale: f64) -> i32 {
    (TITLE_H * scale).round() as i32
}

/// Close button in the right end of a card's title strip.
fn close_rect(card: &RECT, scale: f64) -> RECT {
    let side = (24.0 * scale).round() as i32;
    let th = title_h(scale);
    let top = card.bottom - th + (th - side) / 2;
    let right = card.right - (8.0 * scale).round() as i32;
    RECT {
        left: right - side,
        top,
        right,
        bottom: top + side,
    }
}

/// Toggle the overlay for a bar.
pub fn toggle(st: &mut AppState, bar_index: usize) {
    if st.taskview.visible {
        hide(st);
    } else {
        unsafe { show(st, bar_index) };
    }
}

unsafe fn show(st: &mut AppState, bar_index: usize) {
    let Some(bar) = st.bars.get(bar_index) else {
        return;
    };
    let mon = bar.rc_monitor;
    let scale = bar.scale;
    let hwnd = st.taskview.hwnd;
    if hwnd.is_null() {
        return;
    }
    let w = mon.right - mon.left;
    let h = mon.bottom - mon.top;
    if w <= 0 || h <= 0 {
        return;
    }

    // The overlay takes the foreground, so close anything that was open.
    crate::preview::hide(st);
    crate::flyout::hide(st);
    crate::quick::hide(st);
    crate::start::hide(st);
    crate::widgets::hide(st);
    crate::search::hide(st);
    crate::jump::dismiss(st);
    crate::tray::dismiss(st);

    // Blur what is on screen before the overlay itself appears.
    let th = theme::current();
    let radius = (22.0 * scale).round().max(1.0) as i32;
    let mut backdrop = capture_blurred(mon.left, mon.top, w, h, radius);
    // Windows 11 dims the wallpaper, not the taskbar. Our own bar would
    // otherwise show up as a ghost strip along the bottom, so smear the
    // row just above it down over the band it occupies.
    let bar_band = st
        .bars
        .iter()
        .find(|b| b.rc_monitor.left == mon.left && b.rc_monitor.top == mon.top)
        .map(|b| (b.rc_shown.top - mon.top).max(0) as usize)
        .unwrap_or(h as usize);
    if let Some(pixels) = backdrop.as_mut() {
        let tint: (u8, u8, u8) = if th.light {
            (240, 240, 244)
        } else {
            (14, 14, 18)
        };
        let strength = if th.light { 0.70f32 } else { 0.68f32 };
        let inv = 1.0 - strength;
        for p in pixels.chunks_exact_mut(4) {
            p[0] = (p[0] as f32 * inv + tint.2 as f32 * strength) as u8;
            p[1] = (p[1] as f32 * inv + tint.1 as f32 * strength) as u8;
            p[2] = (p[2] as f32 * inv + tint.0 as f32 * strength) as u8;
            p[3] = 255;
        }

        let rows = h as usize;
        if bar_band > 0 && bar_band < rows {
            let stride = w as usize * 4;
            let src = (bar_band - 1) * stride;
            let row = pixels[src..src + stride].to_vec();
            for y in bar_band..rows {
                let dst = y * stride;
                pixels[dst..dst + stride].copy_from_slice(&row);
            }
        }
    }

    let hwnds: Vec<HWND> = st.tasks.iter().map(|t| t.hwnd).collect();
    let focused = GetForegroundWindow();
    let selected = hwnds
        .iter()
        .position(|&h| h == focused)
        .map(|i| i as i32)
        .unwrap_or(if hwnds.is_empty() { -1 } else { 0 });
    let (cards, cols) = build_layout(&hwnds, w, h, scale);

    let view = &mut st.taskview;
    view.visible = true;
    view.bar = bar_index;
    view.scale = scale;
    view.width = w;
    view.height = h;
    view.cols = cols;
    view.cards = cards;
    view.hwnds = hwnds;
    view.hover = -1;
    view.close_hover = false;
    view.selected = selected;
    view.shown_tick = st.tick;
    view.backdrop = backdrop;

    register_thumbs(view);

    SetWindowPos(hwnd, HWND_TOPMOST, mon.left, mon.top, w, h, SWP_SHOWWINDOW);
    ShowWindow(hwnd, SW_SHOW);
    press_keys(&[VK_MENU]);
    SetForegroundWindow(hwnd);
    SetFocus(hwnd);
    InvalidateRect(hwnd, null_mut(), FALSE);
}

/// Remember the last foreground window that is not one of our own surfaces,
/// so dismissing the overlay can hand focus back to the app the user was on.
pub fn track_foreground(st: &mut AppState) {
    let fg = unsafe { GetForegroundWindow() };
    if fg.is_null() {
        return;
    }
    let own = st.bars.iter().any(|b| b.hwnd == fg)
        || st.flyout.hwnd == fg
        || st.start.hwnd == fg
        || st.quick.hwnd == fg
        || st.jump.hwnd == fg
        || st.tray.hwnd == fg
        || st.preview.hwnd == fg
        || st.taskview.hwnd == fg;
    if !own {
        st.taskview.return_to = fg;
    }
}

/// Set the previous app as the focus target when dismissing the overlay.
fn remember_return(st: &mut AppState) {
    let target = st.taskview.return_to;
    if !target.is_null() {
        let ok = unsafe { IsWindow(target) != 0 && IsWindowVisible(target) != 0 };
        if ok {
            st.taskview_activate = Some(target);
        }
    }
}

/// Called every animation tick while the overlay may be open: if another
/// window has taken the foreground (Alt+Tab, a modal prompt, ...), close.
pub fn tick(st: &mut AppState) {
    if !st.taskview.visible {
        return;
    }
    if st.tick <= st.taskview.shown_tick + 4 {
        return;
    }
    let hwnd = st.taskview.hwnd;
    if hwnd.is_null() {
        return;
    }
    if unsafe { GetForegroundWindow() } == hwnd {
        return;
    }
    // Right after opening, Windows may still be handing foreground to the bar
    // from the click; keep insisting on the overlay during the grace window.
    if st.tick <= st.taskview.shown_tick + 15 {
        unsafe {
            SetForegroundWindow(hwnd);
            SetFocus(hwnd);
        }
        return;
    }
    hide(st);
}

/// Close the overlay and release every DWM thumbnail.
pub fn hide(st: &mut AppState) {
    let view = &mut st.taskview;
    for thumb in view.thumbs.drain(..) {
        if thumb != 0 {
            unsafe {
                DwmUnregisterThumbnail(thumb);
            }
        }
    }
    if view.visible {
        if !view.hwnd.is_null() {
            unsafe {
                ShowWindow(view.hwnd, SW_HIDE);
            }
        }
        view.visible = false;
        view.hover = -1;
        view.close_hover = false;
        view.selected = -1;
        view.backdrop = None;
        view.cards.clear();
        view.hwnds.clear();
    }
}

/// Called once a second while the overlay may be open: follow windows that
/// opened or closed and keep titles fresh.
pub fn refresh(st: &mut AppState) {
    if !st.taskview.visible {
        return;
    }
    let hwnds: Vec<HWND> = st.tasks.iter().map(|t| t.hwnd).collect();
    if hwnds != st.taskview.hwnds {
        let selected_hwnd = if st.taskview.selected >= 0 {
            st.taskview
                .cards
                .get(st.taskview.selected as usize)
                .map(|c| c.hwnd)
        } else {
            None
        };
        let (cards, cols) = build_layout(&hwnds, st.taskview.width, st.taskview.height, st.taskview.scale);
        let view = &mut st.taskview;
        view.cards = cards;
        view.cols = cols;
        view.hwnds = hwnds;
        view.hover = -1;
        view.close_hover = false;
        view.selected = selected_hwnd
            .and_then(|h| view.cards.iter().position(|c| c.hwnd == h))
            .map(|i| i as i32)
            .unwrap_or(if view.cards.is_empty() { -1 } else { 0 });
        unsafe {
            register_thumbs(view);
        }
    }
    if !st.taskview.hwnd.is_null() {
        unsafe {
            InvalidateRect(st.taskview.hwnd, null_mut(), FALSE);
        }
    }
}

unsafe fn register_thumbs(view: &mut TaskView) {
    for thumb in view.thumbs.drain(..) {
        if thumb != 0 {
            DwmUnregisterThumbnail(thumb);
        }
    }
    for card in &view.cards {
        let mut thumb: isize = 0;
        let hr = DwmRegisterThumbnail(view.hwnd, card.hwnd, &mut thumb);
        if hr == 0 && thumb != 0 {
            let mut size: SIZE = std::mem::zeroed();
            DwmQueryThumbnailSourceSize(thumb, &mut size);
            let src_w = size.cx.max(1);
            let src_h = size.cy.max(1);
            let box_w = (card.thumb.right - card.thumb.left).max(1);
            let box_h = (card.thumb.bottom - card.thumb.top).max(1);
            let mut draw_w = box_w;
            let mut draw_h = box_h;
            if src_w * draw_h > src_h * draw_w {
                draw_h = (src_h * draw_w) / src_w;
            } else {
                draw_w = (src_w * draw_h) / src_h;
            }
            let left = card.thumb.left + (box_w - draw_w) / 2;
            let top = card.thumb.top + (box_h - draw_h) / 2;
            let props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_VISIBLE | DWM_TNP_OPACITY,
                rcDestination: RECT {
                    left,
                    top,
                    right: left + draw_w,
                    bottom: top + draw_h,
                },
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
            view.thumbs.push(thumb);
        } else {
            view.thumbs.push(0);
        }
    }
}

fn build_layout(hwnds: &[HWND], w: i32, h: i32, scale: f64) -> (Vec<TaskViewCard>, usize) {
    let n = hwnds.len();
    if n == 0 {
        return (Vec::new(), 1);
    }
    let px = |v: f64| -> i32 { (v * scale).round() as i32 };
    // Windows 11's Task View overlay has no heading and no keyboard legend,
    // so the grid gets nearly the whole panel.
    let header_h = px(24.0);
    let margin_x = px(56.0);
    let margin_bottom = px(108.0);
    let gap = px(24.0);
    let title = title_h(scale);
    let avail_w = (w - margin_x * 2).max(px(160.0));
    let avail_h = (h - header_h - margin_bottom).max(px(160.0));
    let cap = match n {
        1 => px(720.0),
        2 => px(560.0),
        3..=4 => px(470.0),
        5..=9 => px(410.0),
        _ => px(350.0),
    };

    // Windows 11 sizes every card to the real aspect ratio of its window,
    // so a 4:3 window is not letterboxed inside a 16:9 frame.
    let aspects: Vec<f64> = hwnds
        .iter()
        .map(|&h| unsafe {
            let mut r: RECT = std::mem::zeroed();
            if GetWindowRect(h, &mut r) == 0 {
                16.0 / 9.0
            } else {
                let cw = (r.right - r.left).max(1) as f64;
                let ch = (r.bottom - r.top).max(1) as f64;
                ch / cw
            }
        })
        .collect();

    let mut best_cols = 1usize;
    let mut best_w = 0i32;
    let mut best_score = -1.0f64;
    let max_cols = n.min(6);
    for c in (1..=max_cols).rev() {
        let rows = (n + c - 1) / c;
        let cw_by_w = (avail_w - gap * (c as i32 - 1)) / c as i32;
        let cell_h = (avail_h - gap * (rows as i32 - 1)) / rows as i32;
        let cw_by_h = ((cell_h - title).max(1) as f64 * 16.0 / 9.0).round() as i32;
        let cw = cw_by_w.min(cw_by_h).min(cap);
        if cw < px(70.0) {
            continue;
        }
        let thumb_h = ((cw as f64 * 9.0 / 16.0).round() as i32).max(1);
        let last_fill = (n - (rows - 1) * c) as f64 / c as f64;
        let score = (cw as f64 * thumb_h as f64) * (0.85 + 0.15 * last_fill);
        if score > best_score {
            best_score = score;
            best_cols = c;
            best_w = cw;
        }
    }
    if best_w <= 0 {
        best_cols = 1;
        best_w = ((avail_w as f64 * 0.5) as i32).max(px(120.0));
    }

    let cols = best_cols;
    let card_w = best_w;
    let rows = (n + cols - 1) / cols;

    // Each card's thumbnail follows its window's aspect ratio; a row is as
    // tall as its tallest card.
    let thumb_heights: Vec<i32> = aspects
        .iter()
        .map(|&a| {
            ((card_w as f64 * a).round() as i32)
                .clamp(px(60.0), px(460.0))
                .max(1)
        })
        .collect();
    let row_heights: Vec<i32> = (0..rows)
        .map(|r| {
            let start = r * cols;
            let end = (start + cols).min(n);
            let tallest = thumb_heights[start..end].iter().copied().max().unwrap_or(1);
            tallest + title
        })
        .collect();
    let grid_h: i32 = row_heights.iter().sum::<i32>() + gap * (rows as i32 - 1);
    let grid_top = header_h + ((avail_h - grid_h) / 2).max(0);

    let mut cards = Vec::with_capacity(n);
    for r in 0..rows {
        let row_n = (n - r * cols).min(cols);
        let row_w = row_n as i32 * card_w + (row_n as i32 - 1) * gap;
        let row_left = (w - row_w) / 2;
        let row_top = grid_top + row_heights[..r].iter().sum::<i32>() + gap * r as i32;
        for c in 0..row_n {
            let idx = r * cols + c;
            let left = row_left + c as i32 * (card_w + gap);
            let thumb_h = thumb_heights[idx];
            let rect = RECT {
                left,
                top: row_top,
                right: left + card_w,
                bottom: row_top + row_heights[r],
            };
            let inset = px(2.0).max(1);
            let thumb = RECT {
                left: rect.left + inset,
                top: rect.top + inset,
                right: rect.right - inset,
                bottom: rect.top + thumb_h - inset,
            };
            cards.push(TaskViewCard {
                hwnd: hwnds[idx],
                rect,
                thumb,
            });
        }
    }
    (cards, cols)
}

fn on_mouse_move(st: &mut AppState, x: i32, y: i32) {
    if !st.taskview.visible {
        return;
    }
    let scale = st.taskview.scale;
    let (w, h) = (st.taskview.width, st.taskview.height);
    let mut hover = -1;
    let mut close_hover = false;
    for (i, card) in st.taskview.cards.iter().enumerate() {
        if point_in(&card.rect, x, y) {
            hover = i as i32;
            close_hover = point_in(&close_rect(&card.rect, scale), x, y);
            break;
        }
    }
    let desk_count = VDESK.with(|v| v.borrow().count);
    let (desks, new_r) = desk_strip_rects(w, h, scale, desk_count);
    let mut d_hov = -1;
    if point_in(&new_r, x, y) {
        d_hov = 100;
    } else {
        for (i, dr) in desks.iter().enumerate() {
            if point_in(dr, x, y) {
                if desk_count > 1 && point_in(&desk_close_rect(dr, scale), x, y) {
                    d_hov = 200 + i as i32;
                } else {
                    d_hov = i as i32;
                }
                break;
            }
        }
    }
    let desk_changed = VDESK.with(|v| {
        let mut v = v.borrow_mut();
        if v.hover != d_hov {
            v.hover = d_hov;
            true
        } else {
            false
        }
    });
    if hover != st.taskview.hover || close_hover != st.taskview.close_hover || desk_changed {
        st.taskview.hover = hover;
        st.taskview.close_hover = close_hover;
        unsafe {
            InvalidateRect(st.taskview.hwnd, null_mut(), FALSE);
        }
    }
}

fn on_left_down(st: &mut AppState, x: i32, y: i32) {
    if !st.taskview.visible {
        return;
    }
    let scale = st.taskview.scale;
    let (w, h) = (st.taskview.width, st.taskview.height);
    let desk_count = VDESK.with(|v| v.borrow().count);
    let (desks, new_r) = desk_strip_rects(w, h, scale, desk_count);
    if point_in(&new_r, x, y) {
        unsafe { new_desktop(st); }
        return;
    }
    for (i, dr) in desks.iter().enumerate() {
        if point_in(dr, x, y) {
            if desk_count > 1 && point_in(&desk_close_rect(dr, scale), x, y) {
                unsafe { close_desktop(st, i); }
            } else {
                unsafe { switch_desktop(st, i); }
            }
            return;
        }
    }
    let hit = st
        .taskview
        .cards
        .iter()
        .find(|c| point_in(&c.rect, x, y))
        .map(|c| (c.hwnd, point_in(&close_rect(&c.rect, scale), x, y)));
    match hit {
        Some((hwnd, true)) => {
            unsafe {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
        }
        Some((hwnd, false)) => {
            st.taskview_activate = Some(hwnd);
            hide(st);
        }
        None => {
            remember_return(st);
            hide(st);
        }
    }
}

fn on_key(st: &mut AppState, vk: u16) {
    if !st.taskview.visible {
        return;
    }
    match vk {
        VK_ESCAPE => {
            remember_return(st);
            hide(st);
        }
        VK_RETURN => {
            let hwnd = if st.taskview.selected >= 0 {
                st.taskview
                    .cards
                    .get(st.taskview.selected as usize)
                    .map(|c| c.hwnd)
            } else {
                None
            };
            if let Some(hwnd) = hwnd {
                st.taskview_activate = Some(hwnd);
                hide(st);
            }
        }
        VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_TAB | VK_HOME | VK_END => {
            let n = st.taskview.cards.len() as i32;
            if n == 0 {
                return;
            }
            let cols = st.taskview.cols.max(1) as i32;
            let cur = if st.taskview.selected >= 0 {
                st.taskview.selected.min(n - 1)
            } else {
                0
            };
            let shift = unsafe { (GetKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0 };
            let next = match vk {
                VK_LEFT => (cur - 1).max(0),
                VK_RIGHT => (cur + 1).min(n - 1),
                VK_UP => {
                    if cur >= cols {
                        cur - cols
                    } else {
                        cur
                    }
                }
                VK_DOWN => {
                    if cur + cols < n {
                        cur + cols
                    } else {
                        cur
                    }
                }
                VK_HOME => 0,
                VK_END => n - 1,
                VK_TAB => {
                    if shift {
                        (cur + n - 1) % n
                    } else {
                        (cur + 1) % n
                    }
                }
                _ => cur,
            };
            if next != st.taskview.selected {
                st.taskview.selected = next;
                unsafe {
                    InvalidateRect(st.taskview.hwnd, null_mut(), FALSE);
                }
            }
        }
        _ => {}
    }
}

/// Bring the chosen window to the front once the state borrow has ended.
unsafe fn focus_window(hwnd: HWND) {
    if hwnd.is_null() || IsWindow(hwnd) == 0 {
        return;
    }
    if IsIconic(hwnd) != 0 {
        ShowWindow(hwnd, SW_RESTORE);
    }
    press_keys(&[VK_MENU]);
    SetForegroundWindow(hwnd);
}

unsafe fn outline_round_rect(hdc: HDC, rect: &RECT, radius: i32, color: u32, thickness: i32) {
    let pen = CreatePen(PS_SOLID, thickness, color);
    let old_pen = SelectObject(hdc, pen as HGDIOBJ);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);
    RoundRect(
        hdc,
        rect.left,
        rect.top,
        rect.right,
        rect.bottom,
        radius * 2,
        radius * 2,
    );
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as HGDIOBJ);
}

unsafe fn paint(hwnd: HWND, st: &AppState) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() {
        return;
    }
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut client);
    let w = client.right - client.left;
    let h = client.bottom - client.top;
    let view = &st.taskview;
    if w <= 0 || h <= 0 {
        EndPaint(hwnd, &ps);
        return;
    }
    let Some(mut canvas) = Canvas::new(w, h) else {
        EndPaint(hwnd, &ps);
        return;
    };
    let dc = canvas.dc;
    let th = theme::current();
    let scale = view.scale;
    let px = |v: f64| -> i32 { (v * scale).round() as i32 };

    let total = (w as usize) * (h as usize) * 4;
    let copied = view
        .backdrop
        .as_ref()
        .map(|bg| {
            if bg.len() >= total {
                std::ptr::copy_nonoverlapping(bg.as_ptr(), canvas.bits, total);
                true
            } else {
                false
            }
        })
        .unwrap_or(false);
    if !copied {
        let brush = CreateSolidBrush(th.panel_bg);
        FillRect(dc, &mut client, brush);
        DeleteObject(brush as HGDIOBJ);
    }

    let dpi = (scale * 96.0).round() as i32;
    let font_title = CreateFontW(
        -(px(27.0)),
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
        6, // CLEARTYPE_NATURAL_QUALITY
        DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
        wide("Segoe UI Semibold").as_ptr(),
    );
    let font_item = CreateFontW(
        -(9 * dpi / 72),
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
        6, // CLEARTYPE_NATURAL_QUALITY
        DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
        wide("Segoe UI").as_ptr(),
    );
    let font_hint = CreateFontW(
        -(px(13.0)),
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
        6, // CLEARTYPE_NATURAL_QUALITY
        DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
        wide("Segoe UI").as_ptr(),
    );

    // Windows 11's Task View overlay shows no heading and no keyboard
    // legend, so the window grid gets the whole panel.
    let _ = (&font_title, &font_hint);

    if view.cards.is_empty() {
        let mut centered = RECT {
            left: 0,
            top: h / 2 - px(20.0),
            right: w,
            bottom: h / 2 + px(20.0),
        };
        let buf = wide("No open windows");
        let old_font = SelectObject(dc, font_title as HGDIOBJ);
        let old_color = SetTextColor(dc, th.text_dim);
        SetBkMode(dc, TRANSPARENT as i32);
        DrawTextW(
            dc,
            buf.as_ptr(),
            buf.len() as i32 - 1,
            &mut centered,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
        );
        SelectObject(dc, old_font);
        SetTextColor(dc, old_color);
    }

    let radius = px(9.0).max(2);
    let title = title_h(scale);
    let icon_sz = px(20.0).max(8);
    for (i, card) in view.cards.iter().enumerate() {
        let hovered = view.hover == i as i32;
        let selected = view.selected == i as i32;
        let active = hovered || selected;
        let bg = if active { th.panel_hover } else { th.panel_bg };
        fill_round_rect(dc, &card.rect, radius, bg);
        if active {
            outline_round_rect(dc, &card.rect, radius, th.accent, px(2.0).max(2));
        } else {
            outline_round_rect(dc, &card.rect, radius, th.divider, 1);
        }

        let task = st.tasks.iter().find(|t| t.hwnd == card.hwnd);
        let title_top = card.rect.bottom - title;
        if let Some(task) = task {
            let icon_left = card.rect.left + px(12.0);
            if let Some(icon) = &task.icon {
                let pixels = icon.bitmap(icon_sz);
                canvas.blend_icon(&pixels, icon_sz, icon_left, title_top + (title - icon_sz) / 2);
            }
            let mut tr = RECT {
                left: icon_left + icon_sz + px(8.0),
                top: title_top,
                right: card.rect.right - px(8.0) - if active { px(26.0) } else { 0 },
                bottom: card.rect.bottom,
            };
            draw_text(dc, &task.title, &mut tr, font_item, th.text, false);
        }

        // Fallback art when DWM could not register a thumbnail.
        let has_thumb = view.thumbs.get(i).map(|&t| t != 0).unwrap_or(false);
        if !has_thumb {
            if let Some(task) = task {
                if let Some(icon) = &task.icon {
                    let big = px(56.0).max(16);
                    let bx = (card.thumb.left + card.thumb.right) / 2 - big / 2;
                    let by = (card.thumb.top + card.thumb.bottom) / 2 - big / 2;
                    let pixels = icon.bitmap(big);
                    canvas.blend_icon(&pixels, big, bx, by);
                }
            }
        }

        if active {
            let cr = close_rect(&card.rect, scale);
            if hovered && view.close_hover {
                fill_round_rect(dc, &cr, px(5.0).max(2), th.panel_field);
            }
            let pen = CreatePen(PS_SOLID, px(1.5).max(1), th.text);
            let old_pen = SelectObject(dc, pen as HGDIOBJ);
            let old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH) as HGDIOBJ);
            let cx = (cr.left + cr.right) / 2;
            let cy = (cr.top + cr.bottom) / 2;
            let s = px(5.0).max(3);
            MoveToEx(dc, cx - s, cy - s, null_mut());
            LineTo(dc, cx + s, cy + s);
            MoveToEx(dc, cx + s, cy - s, null_mut());
            LineTo(dc, cx - s, cy + s);
            SelectObject(dc, old_brush);
            SelectObject(dc, old_pen);
            DeleteObject(pen as HGDIOBJ);
        }
    }

    // Bottom Virtual Desktops strip (Windows 11 style)
    let (d_count, d_active, d_hover) = VDESK.with(|v| {
        let v = v.borrow();
        (v.count, v.active, v.hover)
    });
    let (desks, new_r) = desk_strip_rects(w, h, scale, d_count);
    for (i, dr) in desks.iter().enumerate() {
        let is_act = i == d_active;
        let is_hov = d_hover == i as i32 || d_hover == 200 + i as i32;
        let fill = if is_act { th.panel_hover } else if is_hov { th.panel_item_hover } else { th.panel_tile };
        fill_round_rect(dc, dr, px(8.0), fill);
        if is_act {
            outline_round_rect(dc, dr, px(8.0), th.accent, px(2.0).max(1));
        }
        let mut lbl_r = RECT {
            left: dr.left + px(10.0),
            top: dr.top,
            right: dr.right - if d_count > 1 { px(26.0) } else { px(10.0) },
            bottom: dr.bottom,
        };
        draw_text(dc, &format!("Desktop {}", i + 1), &mut lbl_r, font_item, if is_act { th.text } else { th.text_dim }, false);
        if d_count > 1 && is_hov {
            let dcr = desk_close_rect(dr, scale);
            let mut xr = dcr;
            let w_x = wide("×");
            let old_f = SelectObject(dc, font_item as HGDIOBJ);
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, th.text_dim);
            DrawTextW(dc, w_x.as_ptr(), w_x.len() as i32 - 1, &mut xr, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX);
            SelectObject(dc, old_f);
        }
    }
    let new_hov = d_hover == 100;
    fill_round_rect(dc, &new_r, px(8.0), if new_hov { th.panel_hover } else { th.panel_tile });
    let mut nr = new_r;
    let w_new = wide("+ New desktop");
    let old_f = SelectObject(dc, font_item as HGDIOBJ);
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, if new_hov { th.text } else { th.text_dim });
    DrawTextW(dc, w_new.as_ptr(), w_new.len() as i32 - 1, &mut nr, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX);
    SelectObject(dc, old_f);

    BitBlt(hdc, 0, 0, w, h, dc, 0, 0, SRCCOPY);

    DeleteObject(font_title as HGDIOBJ);
    DeleteObject(font_item as HGDIOBJ);
    DeleteObject(font_hint as HGDIOBJ);
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let _ = crate::state::try_with_state(|st| paint(hwnd, st));
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEMOVE => {
            let (x, y) = point(lparam);
            let _ = crate::state::try_with_state(|st| on_mouse_move(st, x, y));
            let mut tme: TRACKMOUSEEVENT = std::mem::zeroed();
            tme.cbSize = std::mem::size_of::<TRACKMOUSEEVENT>() as u32;
            tme.dwFlags = TME_LEAVE;
            tme.hwndTrack = hwnd;
            TrackMouseEvent(&mut tme);
            0
        }
        WM_MOUSELEAVE => {
            let _ = crate::state::try_with_state(|st| {
                if st.taskview.hover != -1 || st.taskview.close_hover {
                    st.taskview.hover = -1;
                    st.taskview.close_hover = false;
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
            });
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = point(lparam);
            let mut activate = None;
            let _ = crate::state::try_with_state(|st| {
                on_left_down(st, x, y);
                activate = st.taskview_activate.take();
            });
            if let Some(h) = activate {
                focus_window(h);
            }
            0
        }
        WM_KEYDOWN => {
            let vk = wparam as u16;
            let mut activate = None;
            let _ = crate::state::try_with_state(|st| {
                on_key(st, vk);
                activate = st.taskview_activate.take();
            });
            if let Some(h) = activate {
                focus_window(h);
            }
            0
        }
        WM_CLOSE => {
            let _ = crate::state::try_with_state(|st| hide(st));
            0
        }
        WM_DESTROY => {
            let _ = crate::state::try_with_state(|st| {
                hide(st);
                st.taskview.hwnd = null_mut();
            });
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
