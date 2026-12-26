use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::flyout;
use crate::preview;
use crate::state::{AppState, Drag, DragKind, Hover};
use crate::util::*;

pub const BAR_HEIGHT: i32 = 48;
const START_BUTTON: i32 = 48;
const CLOCK_WIDTH: i32 = 92;
const SHOW_DESKTOP: i32 = 12;
const PIN_BUTTON: i32 = 40;
const TASK_MIN_WIDTH: i32 = 64;
const TASK_MAX_WIDTH: i32 = 190;

pub const COLOR_BAR_TOP: u32 = rgb(32, 32, 38);
pub const COLOR_BAR_BOTTOM: u32 = rgb(22, 22, 26);
pub const COLOR_BUTTON: u32 = rgb(46, 46, 54);
pub const COLOR_HOVER: u32 = rgb(78, 78, 90);
pub const COLOR_ACTIVE: u32 = rgb(62, 62, 72);
pub const COLOR_ACCENT: u32 = rgb(76, 194, 255);
pub const COLOR_TEXT: u32 = rgb(238, 238, 242);
pub const COLOR_DIM: u32 = rgb(158, 158, 170);

/// Compute the geometry of one bar and cache the hit-test rectangles.
pub fn layout(bar: &mut crate::state::Bar, width: i32, height: i32) {
    let scale = bar.scale;
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };

    bar.start_rect = RECT { left: 0, top: 0, right: px(START_BUTTON), bottom: height };
    bar.desktop_rect = RECT {
        left: width - px(SHOW_DESKTOP),
        top: 0,
        right: width,
        bottom: height,
    };
    bar.clock_rect = RECT {
        left: width - px(SHOW_DESKTOP + CLOCK_WIDTH),
        top: 0,
        right: width - px(SHOW_DESKTOP),
        bottom: height,
    };

    // Pinned launchers: one slot per global pin.
    bar.pin_rects.clear();
    let mut x = px(START_BUTTON);
    let pin_count = bar.pin_count;
    for _ in 0..pin_count {
        bar.pin_rects.push(RECT { left: x, top: 0, right: x + px(PIN_BUTTON), bottom: height });
        x += px(PIN_BUTTON);
    }

    // Task buttons.
    let task_left = if pin_count == 0 {
        px(START_BUTTON)
    } else {
        x + px(8)
    };
    let available = bar.clock_rect.left - task_left;
    let count = bar.tasks.len() as i32;
    let btn_w = if count > 0 {
        let mut w = available / count;
        if w > px(TASK_MAX_WIDTH) {
            w = px(TASK_MAX_WIDTH);
        }
        if w < px(TASK_MIN_WIDTH) {
            w = px(TASK_MIN_WIDTH);
        }
        w
    } else {
        0
    };

    bar.task_rects.clear();
    for i in 0..count {
        bar.task_rects.push(RECT {
            left: task_left + btn_w * i,
            top: 0,
            right: task_left + btn_w * (i + 1),
            bottom: height,
        });
    }
}

/// Which interactive element sits under the cursor.
pub fn hit_test(bar: &crate::state::Bar, x: i32, y: i32) -> Hover {
    if point_in(&bar.start_rect, x, y) {
        return Hover::Start;
    }
    if point_in(&bar.clock_rect, x, y) {
        return Hover::Clock;
    }
    if point_in(&bar.desktop_rect, x, y) {
        return Hover::Desktop;
    }
    for (i, rect) in bar.pin_rects.iter().enumerate() {
        if point_in(rect, x, y) {
            return Hover::Pin(i);
        }
    }
    for (i, rect) in bar.task_rects.iter().enumerate() {
        if point_in(rect, x, y) {
            return Hover::Task(i);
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

pub unsafe fn paint(hwnd: HWND, st: &mut AppState) {
    let Some(index) = st.bar_index_of(hwnd) else {
        return;
    };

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

    st.bars[index].pin_count = st.pins.len();
    layout(&mut st.bars[index], width, height);

    let bar = &st.bars[index];
    let tasks = &st.tasks;
    let pins = &st.pins;

    let mem_dc = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, width, height);
    let old_bmp = SelectObject(mem_dc, bmp as HGDIOBJ);

    fill_gradient(
        mem_dc,
        &RECT { left: 0, top: 0, right: width, bottom: height },
        COLOR_BAR_TOP,
        COLOR_BAR_BOTTOM,
    );

    let dpi = bar.dpi;
    let px = |v: i32| -> i32 { (v as f64 * bar.scale).round() as i32 };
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

    // Start button.
    {
        let alpha = hover_alpha(bar, Hover::Start);
        if alpha > 0.0 {
            fill_round_rect(
                mem_dc,
                &RECT {
                    left: px(4),
                    top: px(4),
                    right: px(START_BUTTON - 4),
                    bottom: height - px(4),
                },
                px(7),
                mix(COLOR_BAR_TOP, COLOR_HOVER, alpha),
            );
        }
        let s = px(20);
        let x = px(14);
        let y = (height - s) / 2;
        let pen = CreatePen(PS_SOLID, 1, COLOR_TEXT);
        let old_pen = SelectObject(mem_dc, pen as HGDIOBJ);
        let brush = CreateSolidBrush(COLOR_TEXT);
        let old_brush = SelectObject(mem_dc, brush as HGDIOBJ);
        let g = s / 4;
        for (ox, oy) in [(0, 0), (g + 1, 0), (0, g + 1), (g + 1, g + 1)] {
            Rectangle(mem_dc, x + ox, y + oy, x + ox + g, y + oy + g);
        }
        SelectObject(mem_dc, old_pen);
        SelectObject(mem_dc, old_brush);
        DeleteObject(pen as HGDIOBJ);
        DeleteObject(brush as HGDIOBJ);
    }

    // Pinned launchers.
    for (i, rect) in bar.pin_rects.iter().enumerate() {
        let alpha = hover_alpha(bar, Hover::Pin(i));
        if alpha > 0.0 {
            fill_round_rect(
                mem_dc,
                &RECT {
                    left: rect.left + px(3),
                    top: px(4),
                    right: rect.right - px(3),
                    bottom: height - px(4),
                },
                px(7),
                mix(COLOR_BAR_TOP, COLOR_HOVER, alpha),
            );
        }
        let Some(pin) = pins.get(i) else {
            continue;
        };
        if !pin.icon.is_null() {
            let s = px(20);
            DrawIconEx(
                mem_dc,
                rect.left + (rect.right - rect.left - s) / 2,
                (height - s) / 2,
                pin.icon,
                s,
                s,
                0,
                std::ptr::null_mut(),
                DI_NORMAL,
            );
        }
    }

    // Task buttons.
    for (i, rect) in bar.task_rects.iter().enumerate() {
        let alpha = hover_alpha(bar, Hover::Task(i));
        let Some(&task_index) = bar.tasks.get(i) else {
            continue;
        };
        let Some(task) = tasks.get(task_index) else {
            continue;
        };
        let focused = GetForegroundWindow() == task.hwnd;

        let base = if focused { COLOR_ACTIVE } else { COLOR_BUTTON };
        fill_round_rect(
            mem_dc,
            &RECT {
                left: rect.left + px(2),
                top: px(4),
                right: rect.right - px(2),
                bottom: height - px(4),
            },
            px(7),
            mix(base, COLOR_HOVER, alpha),
        );

        if focused {
            let accent = CreateSolidBrush(COLOR_ACCENT);
            let mut line = RECT {
                left: rect.left + px(8),
                top: height - px(6),
                right: rect.right - px(8),
                bottom: height - px(3),
            };
            FillRect(mem_dc, &mut line, accent);
            DeleteObject(accent as HGDIOBJ);
        }

        if !task.icon.is_null() {
            let s = px(20);
            DrawIconEx(
                mem_dc,
                rect.left + px(7),
                (height - s) / 2,
                task.icon,
                s,
                s,
                0,
                std::ptr::null_mut(),
                DI_NORMAL,
            );
        }

        let mut tr = RECT {
            left: rect.left + px(31),
            top: 0,
            right: rect.right - px(6),
            bottom: height,
        };
        let color = if focused { COLOR_TEXT } else { COLOR_DIM };
        draw_text(mem_dc, &task.title, &mut tr, font, color, false);
    }

    // Clock and date.
    {
        let alpha = hover_alpha(bar, Hover::Clock);
        if alpha > 0.0 {
            fill_round_rect(
                mem_dc,
                &RECT {
                    left: bar.clock_rect.left + px(2),
                    top: px(4),
                    right: bar.clock_rect.right - px(2),
                    bottom: height - px(4),
                },
                px(7),
                mix(COLOR_BAR_TOP, COLOR_HOVER, alpha),
            );
        }
        let mut st_time: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut st_time);
        let clock = format!("{:02}:{:02}", st_time.wHour, st_time.wMinute);
        let date = format!(
            "{:02}/{:02}/{:04}",
            st_time.wDay, st_time.wMonth, st_time.wYear
        );
        let half = height / 2;
        let mut r1 = bar.clock_rect;
        r1.bottom = half;
        draw_text(mem_dc, &clock, &mut r1, font_bold, COLOR_TEXT, true);
        let mut r2 = bar.clock_rect;
        r2.top = half;
        draw_text(mem_dc, &date, &mut r2, font, COLOR_DIM, true);
    }

    // Show desktop.
    {
        let alpha = hover_alpha(bar, Hover::Desktop);
        if alpha > 0.0 {
            fill_round_rect(
                mem_dc,
                &RECT {
                    left: bar.desktop_rect.left + px(2),
                    top: px(4),
                    right: bar.desktop_rect.right - px(2),
                    bottom: height - px(4),
                },
                px(7),
                mix(COLOR_BAR_TOP, COLOR_HOVER, alpha),
            );
        }
        let pen = CreatePen(PS_SOLID, 1, COLOR_DIM);
        let old_pen = SelectObject(mem_dc, pen as HGDIOBJ);
        Rectangle(
            mem_dc,
            bar.desktop_rect.left + px(4),
            px(6),
            bar.desktop_rect.right - px(3),
            height - px(6),
        );
        SelectObject(mem_dc, old_pen);
        DeleteObject(pen as HGDIOBJ);
    }

    BitBlt(hdc, 0, 0, width, height, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bmp);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem_dc);
    DeleteObject(font as HGDIOBJ);
    DeleteObject(font_bold as HGDIOBJ);

    EndPaint(hwnd, &ps);
}

/// Move a task to a new slot in this bar's order.
pub fn reorder_tasks(st: &mut AppState, bar_index: usize, from: usize, to: usize) {
    if from == to {
        return;
    }
    let bar = &mut st.bars[bar_index];
    if from >= bar.task_order.len() || to >= bar.task_order.len() {
        return;
    }
    bar.task_order.swap(from, to);
    let hwnds = bar.task_order.clone();
    bar.tasks = hwnds
        .iter()
        .filter_map(|h| st.tasks.iter().position(|t| t.hwnd == *h))
        .collect();
}

/// Move a pinned launcher to a new slot.
pub fn reorder_pins(st: &mut AppState, from: usize, to: usize) {
    if from == to {
        return;
    }
    if from >= st.pins.len() || to >= st.pins.len() {
        return;
    }
    st.pins.swap(from, to);
    st.save_pins();
}

pub unsafe fn activate_task(st: &mut AppState, bar_index: usize, slot: usize) {
    let Some(&task_index) = st.bars[bar_index].tasks.get(slot) else {
        return;
    };
    let Some(hwnd) = st.tasks.get(task_index).map(|t| t.hwnd) else {
        return;
    };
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
}

pub unsafe fn show_desktop(st: &AppState) {
    for task in &st.tasks {
        ShowWindow(task.hwnd, SW_MINIMIZE);
    }
}

pub unsafe fn open_start_menu() {
    press_keys(&[VK_LWIN]);
}

pub unsafe fn launch_pin(st: &AppState, slot: usize) {
    let Some(pin) = st.pins.get(slot) else {
        return;
    };
    launch(&pin.path);
}

const MENU_SWITCH: usize = 1001;
const MENU_MINIMIZE: usize = 1002;
const MENU_CLOSE: usize = 1003;
const MENU_PIN: usize = 1004;

/// Right-click menu for a task button.
pub unsafe fn task_context_menu(hwnd: HWND, st: &mut AppState, bar_index: usize, slot: usize) {
    let Some(&task_index) = st.bars[bar_index].tasks.get(slot) else {
        return;
    };
    let Some(task) = st.tasks.get(task_index) else {
        return;
    };
    let title = task.title.clone();
    let target = task.hwnd;
    let path = exe_path(target);
    let pinned = st.pins.iter().any(|p| p.path.eq_ignore_ascii_case(&path));

    let menu = CreatePopupMenu();
    let header = wide(&format!("  {}", title));
    AppendMenuW(menu, MF_STRING, MENU_SWITCH, header.as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    AppendMenuW(menu, MF_STRING, MENU_MINIMIZE, wide("Minimise").as_ptr());
    AppendMenuW(menu, MF_STRING, MENU_CLOSE, wide("Close").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    if pinned {
        AppendMenuW(menu, MF_STRING, MENU_PIN, wide("Unpin from taskbar").as_ptr());
    } else {
        AppendMenuW(menu, MF_STRING, MENU_PIN, wide("Pin to taskbar").as_ptr());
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

    match cmd as usize {
        MENU_SWITCH => {
            ShowWindow(target, SW_RESTORE);
            press_keys(&[VK_MENU]);
            SetForegroundWindow(target);
        }
        MENU_MINIMIZE => {
            let _ = ShowWindow(target, SW_MINIMIZE);
        }
        MENU_CLOSE => {
            let _ = PostMessageW(target, WM_CLOSE, 0, 0);
        }
        MENU_PIN => st.toggle_pin(task_index),
        _ => {}
    }
}

/// Handle a mouse-down on the bar.
pub unsafe fn on_left_down(hwnd: HWND, st: &mut AppState, bar_index: usize, x: i32, y: i32) {
    let target = hit_test(&st.bars[bar_index], x, y);
    match target {
        Hover::Start => open_start_menu(),
        Hover::Clock => flyout::toggle_flyout(st, bar_index),
        Hover::Desktop => show_desktop(st),
        Hover::Pin(slot) => {
            launch_pin(st, slot);
            st.bars[bar_index].drag = Some(Drag { kind: DragKind::Pin, from: slot, to: slot });
            let _ = SetCapture(hwnd);
        }
        Hover::Task(slot) => {
            st.bars[bar_index].drag = Some(Drag { kind: DragKind::Task, from: slot, to: slot });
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
        match drag.kind {
            DragKind::Task => {
                if let Hover::Task(slot) = target {
                    if slot != drag.to {
                        reorder_tasks(st, bar_index, drag.to, slot);
                        if let Some(d) = st.bars[bar_index].drag.as_mut() {
                            d.to = slot;
                        }
                    }
                }
            }
            DragKind::Pin => {
                if let Hover::Pin(slot) = target {
                    if slot != drag.to {
                        reorder_pins(st, drag.to, slot);
                        if let Some(d) = st.bars[bar_index].drag.as_mut() {
                            d.to = slot;
                        }
                    }
                }
            }
        }
    }
}

pub unsafe fn on_left_up(st: &mut AppState, bar_index: usize, x: i32, y: i32) {
    let dragged = st.bars[bar_index].drag.take();
    ReleaseCapture();
    if let Some(drag) = dragged {
        if drag.kind == DragKind::Task {
            let same = hit_test(&st.bars[bar_index], x, y);
            if let Hover::Task(slot) = same {
                if slot == drag.from {
                    activate_task(st, bar_index, slot);
                }
            }
        }
    }
}
