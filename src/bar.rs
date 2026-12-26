use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use std::ptr::null_mut;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::canvas::Canvas;
use crate::flyout;
use crate::glyphs;
use crate::preview;
use crate::state::{AppState, Drag, DragKind, Hover};
use crate::util::*;

pub const BAR_HEIGHT: i32 = 48;
const START_BUTTON: i32 = 48;
const SEARCH_WIDTH: i32 = 200;
const SEARCH_HEIGHT: i32 = 32;
const TASK_VIEW: i32 = 48;
const WIDGETS_BUTTON: i32 = 48;
const ENTRY_WIDTH: i32 = 46;
const ENTRY_GAP: i32 = 8;
const CHEVRON: i32 = 28;
const QUICK_SETTINGS: i32 = 84;
const BELL: i32 = 36;
const CLOCK_WIDTH: i32 = 84;
const SHOW_DESKTOP: i32 = 4;

pub const COLOR_ACCENT: u32 = rgb(96, 184, 255);
pub const COLOR_START: u32 = rgb(76, 194, 255);
pub const COLOR_TEXT: u32 = rgb(240, 240, 245);
pub const COLOR_HOVER: u32 = rgb(255, 255, 255);

/// Compute the geometry of one bar and cache the hit-test rectangles.
pub fn layout(bar: &mut crate::state::Bar, width: i32, height: i32) {
    let scale = bar.scale;
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };

    // System tray, laid out from the right edge inwards the way Windows 11
    // does: [show desktop][bell][clock + date][quick settings][chevron].
    let desktop = px(SHOW_DESKTOP);
    bar.desktop_rect = RECT {
        left: width - desktop,
        top: 0,
        right: width,
        bottom: height,
    };

    let bell_w = px(BELL);
    bar.bell_rect = RECT {
        left: width - desktop - bell_w,
        top: 0,
        right: width - desktop,
        bottom: height,
    };

    let clock_w = px(CLOCK_WIDTH);
    bar.clock_rect = RECT {
        left: bar.bell_rect.left - clock_w,
        top: 0,
        right: bar.bell_rect.left,
        bottom: height,
    };

    let quick_w = px(QUICK_SETTINGS);
    bar.quick_rect = RECT {
        left: bar.clock_rect.left - quick_w,
        top: 0,
        right: bar.clock_rect.left,
        bottom: height,
    };

    let chev_w = px(CHEVRON);
    bar.chevron_rect = RECT {
        left: bar.quick_rect.left - chev_w,
        top: 0,
        right: bar.quick_rect.left,
        bottom: height,
    };

    // Centred group in Windows 11 order:
    // [Start][Search][Task View][Widgets]  [pinned and running apps]
    let group_width = px(START_BUTTON)
        + px(SEARCH_WIDTH + 8)
        + px(TASK_VIEW)
        + px(WIDGETS_BUTTON)
        + px(ENTRY_GAP)
        + bar.entries.len() as i32 * px(ENTRY_WIDTH);
    let group_left = (width - group_width) / 2;

    let mut x = group_left;
    bar.start_rect = RECT {
        left: x,
        top: 0,
        right: x + px(START_BUTTON),
        bottom: height,
    };
    x += px(START_BUTTON);

    let search_h = px(SEARCH_HEIGHT);
    bar.search_rect = RECT {
        left: x + px(4),
        top: (height - search_h) / 2,
        right: x + px(4) + px(SEARCH_WIDTH),
        bottom: (height + search_h) / 2,
    };
    x += px(SEARCH_WIDTH + 8);

    bar.taskview_rect = RECT {
        left: x,
        top: 0,
        right: x + px(TASK_VIEW),
        bottom: height,
    };
    x += px(TASK_VIEW);

    bar.widgets_rect = RECT {
        left: x,
        top: 0,
        right: x + px(WIDGETS_BUTTON),
        bottom: height,
    };
    x += px(WIDGETS_BUTTON) + px(ENTRY_GAP);

    bar.entry_rects.clear();
    for _ in &bar.entries {
        bar.entry_rects.push(RECT {
            left: x,
            top: 0,
            right: x + px(ENTRY_WIDTH),
            bottom: height,
        });
        x += px(ENTRY_WIDTH);
    }
}

/// Which interactive element sits under the cursor.
pub fn hit_test(bar: &crate::state::Bar, x: i32, y: i32) -> Hover {
    if point_in(&bar.widgets_rect, x, y) {
        return Hover::Widgets;
    }
    if point_in(&bar.start_rect, x, y) {
        return Hover::Start;
    }
    if point_in(&bar.search_rect, x, y) {
        return Hover::Search;
    }
    if point_in(&bar.taskview_rect, x, y) {
        return Hover::TaskView;
    }
    if point_in(&bar.chevron_rect, x, y) {
        return Hover::Chevron;
    }
    if point_in(&bar.quick_rect, x, y) {
        return Hover::Quick;
    }
    if point_in(&bar.bell_rect, x, y) {
        return Hover::Bell;
    }
    if point_in(&bar.clock_rect, x, y) {
        return Hover::Clock;
    }
    if point_in(&bar.desktop_rect, x, y) {
        return Hover::Desktop;
    }
    for (i, rect) in bar.entry_rects.iter().enumerate() {
        if point_in(rect, x, y) {
            return Hover::Entry(i);
        }
    }
    Hover::None
}

fn point_in(rect: &RECT, x: i32, y: i32) -> bool {
    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
}

fn hover_alpha(bar: &crate::state::Bar, target: Hover) -> f32 {
    if bar.hover == target {
        bar.anim_cur
    } else if bar.hover_prev == target {
        bar.anim_prev
    } else {
        0.0
    }
}

/// Draw the whole bar into a layered canvas and push it to the screen.
pub unsafe fn render(hwnd: HWND, st: &mut AppState) {
    let Some(index) = st.bar_index_of(hwnd) else {
        return;
    };

    let mut window_rect: RECT = std::mem::zeroed();
    GetWindowRect(hwnd, &mut window_rect);
    let width = window_rect.right - window_rect.left;
    let height = window_rect.bottom - window_rect.top;
    if width <= 0 || height <= 0 {
        return;
    }

    layout(&mut st.bars[index], width, height);
    let scale = st.bars[index].scale;
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };

    let Some(mut canvas) = Canvas::new(width, height) else {
        return;
    };
    let dc = canvas.dc;

    // Frosted glass: blur whatever is behind the bar and tint it. The capture
    // is cached, because grabbing the screen every frame is wasteful.
    st.bars[index].backdrop_age += 1;
    if st.bars[index].backdrop.is_none() || st.bars[index].backdrop_age > 12 {
        st.bars[index].backdrop = crate::canvas::capture_smeared(
            window_rect.left,
            window_rect.top,
            width,
            height,
            10,
        );
        st.bars[index].backdrop_age = 0;
    }
    if let Some(pixels) = st.bars[index].backdrop.clone() {
        canvas.blit_tinted(&pixels, (24, 24, 28), 0.74);
    } else {
        fill_gradient(
            dc,
            &RECT { left: 0, top: 0, right: width, bottom: height },
            rgb(28, 28, 33),
            rgb(20, 20, 24),
        );
    }

    let dpi = st.bars[index].dpi;
    let font = CreateFontW(
        -(9 * dpi as i32 / 72),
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
        -(10 * dpi as i32 / 72),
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

    let bar = &st.bars[index];
    let entries = bar.entries.len();

    // Subtle separator along the top edge, so the bar reads as a distinct surface.
    {
        let pen = CreatePen(PS_SOLID, 1, rgb(62, 62, 72));
        let old = SelectObject(dc, pen as HGDIOBJ);
        MoveToEx(dc, 0, 0, std::ptr::null_mut());
        LineTo(dc, width, 0);
        SelectObject(dc, old);
        DeleteObject(pen as HGDIOBJ);
    }

    // Hover and focus highlights are rounded tiles centred in their slot.
    // Regular buttons get a square 40 px tile; tray items pass their own width
    // (the quick-settings group wraps both glyphs, the clock wraps both lines).
    let box_h = (height - px(8)).max(px(8));
    let tile = |rect: &RECT, want_w: i32| -> RECT {
        let max_w = (rect.right - rect.left).max(px(8));
        let box_w = want_w.min(max_w).max(px(8));
        let cx = (rect.left + rect.right) / 2;
        let cy = (rect.top + rect.bottom) / 2;
        RECT {
            left: cx - box_w / 2,
            top: cy - box_h / 2,
            right: cx - box_w / 2 + box_w,
            bottom: cy - box_h / 2 + box_h,
        }
    };
    let tile_base = rgb(32, 32, 38);

    // Start button.
    {
        let alpha = hover_alpha(&bar, Hover::Start);
        if alpha > 0.0 {
            fill_round_rect(
                dc,
                &tile(&bar.start_rect, box_h),
                px(4),
                mix(tile_base, COLOR_HOVER, alpha * 0.16),
            );
        }
        glyphs::paint(
            &mut canvas,
            glyphs::START,
            (bar.start_rect.left + bar.start_rect.right) / 2,
            height / 2,
            px(22),
            COLOR_START,
        );
    }

    // App buttons: icons only, like Windows 11.
    for i in 0..entries {
        let Some(rect) = bar.entry_rects.get(i).copied() else {
            continue;
        };
        let Some(entry) = bar.entries.get(i) else {
            continue;
        };
        let alpha = hover_alpha(&bar, Hover::Entry(i));
        // Running apps keep a light tile; the focused one is a little brighter.
        let lift = (alpha * 0.16 + if entry.focused { 0.08 } else { 0.0 }).min(0.32);
        if lift > 0.0 {
            fill_round_rect(dc, &tile(&rect, box_h), px(4), mix(tile_base, COLOR_HOVER, lift));
        }

        let s = px(24);
        let ix = (rect.left + rect.right) / 2 - s / 2;
        let iy = height / 2 - s / 2;
        if let Some(icon) = &entry.icon {
            let pixels = icon.bitmap(s);
            canvas.blend_icon(&pixels, s, ix, iy);
        } else {
            glyphs::paint(
                &mut canvas,
                glyphs::PLACEHOLDER,
                ix + s / 2,
                iy + s / 2,
                s - px(2),
                rgb(150, 150, 162),
            );
        }

        // Running indicator: a wide accent pill for the focused app, a short
        // neutral pill for background apps.
        if !entry.tasks.is_empty() {
            let cx = (rect.left + rect.right) / 2;
            let (w, color) = if entry.focused {
                (px(16), COLOR_ACCENT)
            } else {
                (px(6), rgb(150, 150, 160))
            };
            let brush = CreateSolidBrush(color);
            let old = SelectObject(dc, brush as HGDIOBJ);
            let pill_h = px(3);
            let bottom = height - px(6);
            RoundRect(dc, cx - w / 2, bottom - pill_h, cx + w / 2, bottom, pill_h, pill_h);
            SelectObject(dc, old);
            DeleteObject(brush as HGDIOBJ);
        }

    }

    // Search pill: sits right after Start, like Windows 11.
    {
        let alpha = hover_alpha(&bar, Hover::Search);
        let rect = bar.search_rect;
        fill_round_rect(
            dc,
            &rect,
            px(16),
            mix(rgb(44, 44, 50), COLOR_HOVER, 0.02 + alpha * 0.14),
        );
        glyphs::paint(
            &mut canvas,
            glyphs::SEARCH,
            rect.left + px(19),
            (rect.top + rect.bottom) / 2,
            px(16),
            rgb(214, 214, 220),
        );
        let mut tr = RECT {
            left: rect.left + px(35),
            top: rect.top,
            right: rect.right - px(10),
            bottom: rect.bottom,
        };
        draw_text(dc, "Search", &mut tr, font, rgb(214, 214, 220), false);
    }

    // Task view button.
    {
        let alpha = hover_alpha(&bar, Hover::TaskView);
        if alpha > 0.0 {
            fill_round_rect(
                dc,
                &tile(&bar.taskview_rect, box_h),
                px(4),
                mix(tile_base, COLOR_HOVER, alpha * 0.16),
            );
        }
        glyphs::paint(
            &mut canvas,
            glyphs::TASK_VIEW,
            (bar.taskview_rect.left + bar.taskview_rect.right) / 2,
            height / 2,
            px(22),
            rgb(226, 226, 232),
        );
    }

    // Widgets button, after task view.
    {
        let alpha = hover_alpha(&bar, Hover::Widgets);
        if alpha > 0.0 {
            fill_round_rect(
                dc,
                &tile(&bar.widgets_rect, box_h),
                px(4),
                mix(tile_base, COLOR_HOVER, alpha * 0.16),
            );
        }
        glyphs::paint(
            &mut canvas,
            glyphs::WIDGETS,
            (bar.widgets_rect.left + bar.widgets_rect.right) / 2,
            height / 2,
            px(21),
            rgb(226, 226, 232),
        );
    }

    // Tray, left to right: hidden icons, quick settings, clock, bell.
    {
        let alpha = hover_alpha(&bar, Hover::Chevron);
        if alpha > 0.0 {
            fill_round_rect(
                dc,
                &tile(&bar.chevron_rect, px(30)),
                px(4),
                mix(tile_base, COLOR_HOVER, alpha * 0.16),
            );
        }
        glyphs::paint(
            &mut canvas,
            glyphs::CHEVRON,
            (bar.chevron_rect.left + bar.chevron_rect.right) / 2,
            height / 2,
            px(14),
            COLOR_TEXT,
        );
    }

    // Quick settings: Wi-Fi and volume in one hoverable group, as on Windows 11.
    {
        let alpha = hover_alpha(&bar, Hover::Quick);
        if alpha > 0.0 {
            fill_round_rect(
                dc,
                &tile(&bar.quick_rect, px(58)),
                px(4),
                mix(tile_base, COLOR_HOVER, alpha * 0.16),
            );
        }
        let cx = (bar.quick_rect.left + bar.quick_rect.right) / 2;
        let gap = px(13);
        glyphs::paint(
            &mut canvas,
            glyphs::WIFI,
            cx - gap,
            height / 2,
            px(17),
            COLOR_TEXT,
        );
        glyphs::paint(
            &mut canvas,
            glyphs::VOLUME,
            cx + gap,
            height / 2,
            px(17),
            COLOR_TEXT,
        );
    }
    {
        let alpha = hover_alpha(&bar, Hover::Bell);
        if alpha > 0.0 {
            fill_round_rect(
                dc,
                &tile(&bar.bell_rect, px(30)),
                px(4),
                mix(tile_base, COLOR_HOVER, alpha * 0.16),
            );
        }
        glyphs::paint(
            &mut canvas,
            glyphs::BELL,
            (bar.bell_rect.left + bar.bell_rect.right) / 2,
            height / 2,
            px(16),
            COLOR_TEXT,
        );
    }
    {
        let alpha = hover_alpha(&bar, Hover::Clock);
        if alpha > 0.0 {
            fill_round_rect(
                dc,
                &tile(
                    &bar.clock_rect,
                    (bar.clock_rect.right - bar.clock_rect.left) - px(8),
                ),
                px(4),
                mix(tile_base, COLOR_HOVER, alpha * 0.16),
            );
        }
        let mut now: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut now);
        let clock = format!("{:02}:{:02}", now.wHour, now.wMinute);
        let date = format!(
            "{:02}/{:02}/{:04}",
            now.wDay, now.wMonth, now.wYear
        );
        let half = height / 2;
        let mut r1 = bar.clock_rect;
        r1.right -= px(6);
        r1.bottom = half;
        draw_text(dc, &clock, &mut r1, font_bold, COLOR_TEXT, true);
        let mut r2 = bar.clock_rect;
        r2.right -= px(6);
        r2.top = half;
        draw_text(dc, &date, &mut r2, font, COLOR_TEXT, true);
    }

    // Show desktop sliver.
    {
        let pen = CreatePen(PS_SOLID, 1, rgb(90, 90, 100));
        let old = SelectObject(dc, pen as HGDIOBJ);
        Rectangle(
            dc,
            bar.desktop_rect.left + px(1),
            px(8),
            bar.desktop_rect.right - px(1),
            height - px(8),
        );
        SelectObject(dc, old);
        DeleteObject(pen as HGDIOBJ);
    }

    DeleteObject(font as HGDIOBJ);
    DeleteObject(font_bold as HGDIOBJ);

    canvas.apply_shape(0, 255);
    canvas.present(hwnd, window_rect.left, window_rect.top, 255);
}

/// Move a task to a new slot in this bar's order.
pub fn reorder_entries(st: &mut AppState, bar_index: usize, from: usize, to: usize) {
    if from == to {
        return;
    }
    let bar = &mut st.bars[bar_index];
    if from >= bar.entries.len() || to >= bar.entries.len() {
        return;
    }
    bar.entries.swap(from, to);
}

pub unsafe fn activate_entry(st: &mut AppState, bar_index: usize, slot: usize) {
    let Some(entry) = st.bars[bar_index].entries.get(slot) else {
        return;
    };
    if entry.tasks.is_empty() {
        // A pinned app that is not running: launch it.
        if let Some(pin_index) = entry.pin {
            if let Some(pin) = st.pins.get(pin_index) {
                let path = pin.path.clone();
                launch(&path);
            }
        }
        return;
    }

    if entry.tasks.len() == 1 {
        let hwnd = st.tasks[entry.tasks[0]].hwnd;
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
            press_keys(&[VK_MENU]);
            SetForegroundWindow(hwnd);
        } else if GetForegroundWindow() == hwnd {
            ShowWindow(hwnd, SW_MINIMIZE);
        } else {
            press_keys(&[VK_MENU]);
            SetForegroundWindow(hwnd);
        }
        return;
    }

    // Several windows: cycle to the next one, like Windows 11 does.
    let focused = st.tasks[entry.tasks[0]].hwnd;
    let next = entry
        .tasks
        .iter()
        .map(|&t| st.tasks[t].hwnd)
        .find(|&h| h != focused);
    if let Some(hwnd) = next {
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        press_keys(&[VK_MENU]);
        SetForegroundWindow(hwnd);
    }
}

pub unsafe fn show_desktop(st: &AppState) {
    for task in &st.tasks {
        ShowWindow(task.hwnd, SW_MINIMIZE);
    }
}

pub unsafe fn open_start_menu() {
    press_keys(&[VK_LWIN]);
}

pub unsafe fn open_search() {
    press_keys(&[VK_LWIN, 0x53]);
}

pub unsafe fn open_task_view() {
    press_keys(&[VK_LWIN, VK_TAB]);
}

pub unsafe fn open_widgets() {
    press_keys(&[VK_LWIN, 0x57]);
}

pub unsafe fn open_notification_centre() {
    press_keys(&[VK_LWIN, 0x4E]);
}

/// Bring up the shell's quick settings panel (Wi-Fi, volume, battery).
pub unsafe fn open_quick_settings() {
    press_keys(&[VK_LWIN, 0x41]);
}

/// Bring up the shell's own "hidden icons" flyout.
pub unsafe fn open_tray_overflow() {
    let shell = FindWindowW(wide("NotifyIconOverflowWindow").as_ptr(), null_mut());
    if !shell.is_null() {
        ShowWindow(shell, SW_SHOW);
        return;
    }
    press_keys(&[VK_LWIN, 0x42]);
}

const MENU_SEPARATOR: usize = 0;
const MENU_CLOSE_ALL: usize = 1002;
const MENU_PIN_BASE: usize = 1100;
const MENU_WINDOW_BASE: usize = 2000;

/// Right-click menu for an app button.
pub unsafe fn entry_context_menu(hwnd: HWND, st: &mut AppState, bar_index: usize, slot: usize) {
    let Some(entry) = st.bars[bar_index].entries.get(slot) else {
        return;
    };
    let tasks = entry.tasks.clone();
    let pin_index = entry.pin;
    let title = st
        .tasks
        .get(tasks.first().copied().unwrap_or(0))
        .map(|t| t.title.clone())
        .unwrap_or_default();

    let menu = CreatePopupMenu();
    if tasks.len() > 1 {
        for (i, &task_index) in tasks.iter().enumerate() {
            let Some(task) = st.tasks.get(task_index) else {
                continue;
            };
            let label = wide(&format!("  {}", task.title));
            AppendMenuW(menu, MF_STRING, MENU_WINDOW_BASE + i, label.as_ptr());
        }
        AppendMenuW(menu, MF_SEPARATOR, MENU_SEPARATOR, std::ptr::null());
    } else {
        let header = wide(&format!("  {}", title));
        AppendMenuW(menu, MF_STRING, MENU_WINDOW_BASE, header.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, MENU_SEPARATOR, std::ptr::null());
    }

    if !tasks.is_empty() {
        AppendMenuW(
            menu,
            MF_STRING,
            MENU_CLOSE_ALL,
            wide(if tasks.len() > 1 {
                "Close all windows"
            } else {
                "Close window"
            })
            .as_ptr(),
        );
    }
    AppendMenuW(menu, MF_SEPARATOR, MENU_SEPARATOR, std::ptr::null());

    match pin_index {
        Some(idx) => {
            let label = wide(&format!("Unpin {}", st.pins[idx].label));
            AppendMenuW(menu, MF_STRING, MENU_PIN_BASE + idx, label.as_ptr());
        }
        None => {
            if let Some(&task_index) = tasks.first() {
                let label = wide("Pin to taskbar");
                AppendMenuW(menu, MF_STRING, MENU_PIN_BASE + task_index, label.as_ptr());
            }
        }
    }

    let mut point: POINT = std::mem::zeroed();
    GetCursorPos(&mut point);
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON,
        point.x,
        point.y,
        0,
        hwnd,
        std::ptr::null(),
    );
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);

    let cmd = cmd as usize;
    if cmd >= MENU_WINDOW_BASE && cmd < MENU_WINDOW_BASE + tasks.len() {
        if let Some(&task_index) = tasks.get(cmd - MENU_WINDOW_BASE) {
            let target = st.tasks[task_index].hwnd;
            ShowWindow(target, SW_RESTORE);
            press_keys(&[VK_MENU]);
            SetForegroundWindow(target);
        }
        return;
    }
    if cmd == MENU_CLOSE_ALL {
        for &task_index in &tasks {
            let target = st.tasks[task_index].hwnd;
            PostMessageW(target, WM_CLOSE, 0, 0);
        }
        return;
    }
    if cmd >= MENU_PIN_BASE {
        if pin_index.is_some() {
            if let Some(idx) = pin_index {
                let path = st.pins[idx].path.clone();
                if let Some(pos) = st.pins.iter().position(|p| p.path == path) {
                    st.pins.remove(pos);
                    st.save_pins();
                }
            }
        } else if let Some(&task_index) = tasks.first() {
            st.toggle_pin(task_index);
        }
    }
}

/// Handle a mouse-down on the bar.
pub unsafe fn on_left_down(hwnd: HWND, st: &mut AppState, bar_index: usize, x: i32, y: i32) {
    let target = hit_test(&st.bars[bar_index], x, y);
    match target {
        Hover::Widgets => open_widgets(),
        Hover::Start => open_start_menu(),
        Hover::Search => open_search(),
        Hover::TaskView => open_task_view(),
        Hover::Chevron => open_tray_overflow(),
        Hover::Quick => open_quick_settings(),
        Hover::Bell => open_notification_centre(),
        Hover::Clock => flyout::toggle_flyout(st, bar_index),
        Hover::Desktop => show_desktop(st),
        Hover::Entry(slot) => {
            st.bars[bar_index].drag = Some(Drag {
                kind: DragKind::Entry,
                from: slot,
                to: slot,
            });
            let _ = SetCapture(hwnd);
        }
        Hover::None => {}
    }
}

/// Mouse move: hover tracking plus live drag reordering.
pub unsafe fn on_mouse_move(st: &mut AppState, bar_index: usize, x: i32, y: i32) {
    let target = hit_test(&st.bars[bar_index], x, y);

    if st.bars[bar_index].hover != target {
        st.bars[bar_index].hover = target;
        preview::hover_changed(st, bar_index, target);
    }

    if let Some(drag) = st.bars[bar_index].drag {
        if let Hover::Entry(slot) = target {
            if slot != drag.to {
                reorder_entries(st, bar_index, drag.to, slot);
                if let Some(d) = st.bars[bar_index].drag.as_mut() {
                    d.to = slot;
                }
            }
        }
    }
}

pub unsafe fn on_left_up(st: &mut AppState, bar_index: usize, x: i32, y: i32) {
    let dragged = st.bars[bar_index].drag.take();
    ReleaseCapture();
    if let Some(drag) = dragged {
        if drag.kind == DragKind::Entry {
            let same = hit_test(&st.bars[bar_index], x, y);
            if let Hover::Entry(slot) = same {
                if slot == drag.from {
                    activate_entry(st, bar_index, slot);
                }
            }
        }
    }
}
