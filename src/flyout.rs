#![allow(dead_code)]
//! Notification Center + calendar flyout.
//!
//! Opens from the taskbar clock or the notification bell. The header shows a
//! large clock with the date beneath it, the way the Windows 11 notification
//! centre does, and the top section lists real notifications harvested from
//! the shell's Notification Center through UI Automation: Windows opens it
//! with Win+N, the window is slid offscreen before it can be seen, its XAML
//! tree is read, and it is closed again with Esc before the panel repaints.
//! Clear all, per-app clear and the Do not disturb toggle are forwarded to
//! the same shell tree. Every notification card carries the sending app's
//! initial in a tinted circle and opens that app when clicked; a footer row
//! under the list holds the "Do not disturb" toggle and "Clear all". The
//! bottom section is a calendar card with month navigation, a "Today"
//! shortcut, today/hover/selection highlights and dimmed adjacent-month days.

use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::core::{GUID, HRESULT};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetTickCount64};
use windows_sys::Win32::System::Threading::Sleep;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::state::{with_state, AppState, FlyoutAction, NotifGroup, NotifItem};
use crate::util::*;

pub const FLYOUT_WIDTH: i32 = 400;
const FLYOUT_MAX_HEIGHT: i32 = 760;
const HEADER_H: i32 = 44;
const SUB_H: i32 = 28;
const CAL_H: i32 = 336;
const GROUP_H: i32 = 26;
const CARD_H: i32 = 66;
/// Corner radius shared by the window region and the acrylic rim.
const CORNER_RADIUS: i32 = 8;
/// Height of the notification list's footer row (Do not disturb / Clear all).
const LIST_FOOTER_H: i32 = 32;
const OFFSCREEN: i32 = -4000;

const HOVER_NONE: i32 = -1;
const HOVER_DND: i32 = -2;
const HOVER_CLEAR: i32 = -3;
const HOVER_PREV: i32 = -4;
const HOVER_NEXT: i32 = -5;
const HOVER_TODAY: i32 = -6;
const HOVER_FOCUS_MINUS: i32 = -7;
const HOVER_FOCUS_PLUS: i32 = -8;
const HOVER_FOCUS_TOGGLE: i32 = -9;

static FOCUS_MINS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(30);
static FOCUS_END_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Returns (minus_rect, plus_rect, focus_btn_rect) for the Focus footer bar.
fn focus_rects(footer: &RECT, scale: f64) -> (RECT, RECT, RECT) {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let minus_r = RECT {
        left: footer.left,
        top: footer.top,
        right: footer.left + px(22),
        bottom: footer.bottom,
    };
    let plus_r = RECT {
        left: footer.left + px(84),
        top: footer.top,
        right: footer.left + px(106),
        bottom: footer.bottom,
    };
    let focus_r = RECT {
        left: footer.right - px(68),
        top: footer.top,
        right: footer.right,
        bottom: footer.bottom,
    };
    (minus_r, plus_r, focus_r)
}

/// Called once a second from TIMER_REFRESH to tick an active Focus countdown.
pub unsafe fn tick_focus(st: &AppState) {
    let end = FOCUS_END_MS.load(Ordering::Relaxed);
    if end == 0 {
        return;
    }
    let now = GetTickCount64();
    if now >= end {
        FOCUS_END_MS.store(0, Ordering::Relaxed);
    }
    if st.flyout.visible && !st.flyout.hwnd.is_null() {
        InvalidateRect(st.flyout.hwnd, null_mut(), FALSE);
    }
}
const HOVER_DISMISS_BASE: i32 = 1000;
const HOVER_DAY_BASE: i32 = 2000;

const UIA_TOGGLE_PATTERN: i32 = 10015;
const IID_UIA_TOGGLE: GUID = GUID {
    data1: 0x94cf8058,
    data2: 0x9b8d,
    data3: 0x4ab9,
    data4: [0x8b, 0xfd, 0x4c, 0xd0, 0xa3, 0x3c, 0x8c, 0x70],
};

type ComObj = *mut core::ffi::c_void;

/// True while the shell's Notification Center is being driven offscreen, so
/// the focus loss our own panel sees during it is not treated as a dismissal.
static HARVESTING: AtomicBool = AtomicBool::new(false);
static LAST_HARVEST_END_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

struct HarvestGuard;

impl HarvestGuard {
    fn new() -> Self {
        HARVESTING.store(true, Ordering::SeqCst);
        HarvestGuard
    }
}

impl Drop for HarvestGuard {
    fn drop(&mut self) {
        LAST_HARVEST_END_MS.store(unsafe { GetTickCount64() }, Ordering::Relaxed);
        HARVESTING.store(false, Ordering::SeqCst);
    }
}

fn harvesting() -> bool {
    if HARVESTING.load(Ordering::SeqCst) {
        return true;
    }
    let end = LAST_HARVEST_END_MS.load(Ordering::Relaxed);
    end != 0 && unsafe { GetTickCount64() }.saturating_sub(end) < 600
}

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
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        class_name.as_ptr(),
        wide("Flyout").as_ptr(),
        WS_POPUP,
        0,
        0,
        FLYOUT_WIDTH,
        FLYOUT_MAX_HEIGHT,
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
        .max(0.5)
}

/// Show the panel above the clock, or hide it if it is already open there.
pub fn toggle_flyout(st: &mut AppState, bar_index: usize, from_bell: bool) {
    unsafe {
        if st.flyout.hwnd.is_null() {
            return;
        }
        if st.flyout.visible && st.flyout.bar == bar_index {
            hide(st);
            return;
        }
        let now = GetTickCount64();
        if st.flyout.hidden_at != 0 && now.saturating_sub(st.flyout.hidden_at) < 300 {
            st.flyout.hidden_at = 0;
            return;
        }
        st.flyout.hidden_at = 0;
        show(st, bar_index, from_bell);
    }
}

#[allow(dead_code)]
pub unsafe fn show(st: &mut AppState, bar_index: usize, from_bell: bool) {
    if bar_index >= st.bars.len() || st.flyout.hwnd.is_null() {
        return;
    }
    crate::preview::hide(st);
    crate::start::hide(st);
    crate::quick::hide(st);
    crate::search::hide(st);
    crate::widgets::hide(st);
    crate::taskview::hide(st);
    crate::jump::dismiss(st);
    crate::tray::dismiss(st);

    st.flyout.bar = bar_index;
    st.flyout.opened_from_bell = from_bell;
    st.flyout.month_offset = 0;
    let today = now_date();
    st.flyout.selected_year = today.year;
    st.flyout.selected_month = today.month;
    st.flyout.selected_day = today.day;
    st.flyout.scroll = 0;
    st.flyout.hover = HOVER_NONE;
    st.flyout.visible = true;
    let has_shell = !FindWindowW(wide("Shell_TrayWnd").as_ptr(), null_mut()).is_null();
    st.flyout.loading = has_shell;
    st.flyout.refresh = has_shell;

    let scale = scale_of(st);
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let width = px(FLYOUT_WIDTH);
    let bar = &st.bars[bar_index];
    let max_h = if st.menubar_mode {
        (bar.rc_shown.top - bar.rc_work.top - px(16)).max(px(320))
    } else {
        (bar.rc_shown.top - px(8)).max(px(320))
    };
    let height = px(FLYOUT_MAX_HEIGHT).min(max_h);
    let right_edge = if st.menubar_mode {
        bar.rc_work.right - px(12)
    } else if st.island_mode {
        (bar.rc_shown.left + bar.clock_rect.right + px(12)).min(bar.rc_work.right - px(14))
    } else {
        let right = if bar.clock_rect.right > 0 {
            bar.rc_shown.left + bar.clock_rect.right
        } else {
            bar.rc_work.right - px(12)
        };
        right
    };
    let mut x = right_edge - width;
    if x < bar.rc_monitor.left + px(8) {
        x = bar.rc_monitor.left + px(8);
    }
    let y = if st.menubar_mode {
        bar.rc_work.top + px(8)
    } else {
        bar.rc_shown.top - height - px(4)
    };

    crate::util::round_window_smooth(st.flyout.hwnd, false);

    SetWindowPos(
        st.flyout.hwnd,
        HWND_TOPMOST,
        x,
        y,
        width,
        height,
        SWP_NOACTIVATE | SWP_SHOWWINDOW,
    );
    ShowWindow(st.flyout.hwnd, SW_SHOW);
    SetForegroundWindow(st.flyout.hwnd);
    SetFocus(st.flyout.hwnd);
    InvalidateRect(st.flyout.hwnd, null_mut(), FALSE);
}

pub fn hide(st: &mut AppState) {
    if st.flyout.visible {
        unsafe {
            ShowWindow(st.flyout.hwnd, SW_HIDE);
        }
        st.flyout.visible = false;
    }
    st.flyout.hover = HOVER_NONE;
    st.flyout.action = None;
}

/// Hide because focus moved elsewhere, remembering when, so the click that
/// caused it does not immediately reopen the panel.
pub fn hide_external(st: &mut AppState) {
    if harvesting() {
        return;
    }
    if st.flyout.visible {
        hide(st);
        st.flyout.hidden_at = unsafe { GetTickCount64() };
    }
}

pub fn hover_active(st: &AppState) -> bool {
    st.flyout.hover != HOVER_NONE
}

fn point_in(rect: &RECT, x: i32, y: i32) -> bool {
    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
}

/// A civil date used by the calendar selection and footer.
#[derive(Clone, Copy, PartialEq, Eq)]
struct CalDate {
    year: i32,
    month: u32,
    day: u32,
}

const _WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

fn now_date() -> CalDate {
    let mut now: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe {
        GetLocalTime(&mut now);
    }
    CalDate {
        year: now.wYear as i32,
        month: now.wMonth as u32,
        day: now.wDay as u32,
    }
}

/// Step a year/month pair by a number of months, in either direction.
fn shift_month(year: i32, month: u32, delta: i32) -> (i32, u32) {
    let total = year * 12 + (month as i32 - 1) + delta;
    let y = total.div_euclid(12);
    let m = total.rem_euclid(12) as u32 + 1;
    (y, m)
}

/// The date shown in one of the 42 calendar cells for the viewed month.
/// The bool is true when the cell belongs to the viewed month.
fn cell_date(offset: i32, cell: usize) -> (i32, u32, u32, bool) {
    let today = now_date();
    let (vy, vm) = shift_month(today.year, today.month, offset);
    let first = weekday(vy, vm, 1) as i32;
    let total = days_in_month(vy, vm) as i32;
    let (py, pm) = shift_month(vy, vm, -1);
    let prev_total = days_in_month(py, pm) as i32;
    let (ny, nm) = shift_month(vy, vm, 1);
    let raw = cell as i32 - first + 1;
    if raw < 1 {
        (py, pm, (prev_total + raw).max(1) as u32, false)
    } else if raw > total {
        (ny, nm, (raw - total) as u32, false)
    } else {
        (vy, vm, raw as u32, true)
    }
}

struct DayCell {
    year: i32,
    month: u32,
    day: u32,
    in_month: bool,
    rect: RECT,
}

struct HeaderGeo {
    group: usize,
    text: RECT,
    dismiss: RECT,
}

struct CardGeo {
    group: usize,
    item: usize,
    rect: RECT,
}

struct Geo {
    dnd: RECT,
    clear: RECT,
    prev: RECT,
    next: RECT,
    today_btn: RECT,
    show_today: bool,
    month_rect: RECT,
    weekday: RECT,
    footer: RECT,
    cal_card: RECT,
    list_left: i32,
    list_right: i32,
    list_top: i32,
    list_bottom: i32,
    headers: Vec<HeaderGeo>,
    cards: Vec<CardGeo>,
    cells: Vec<DayCell>,
    max_scroll: i32,
}

fn geometry(st: &AppState, width: i32, height: i32, scale: f64, scroll: i32) -> Geo {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let pad = px(14);
    let dnd_h = px(28);
    let clear = RECT {
        left: width - pad - px(64),
        top: px(9),
        right: width - pad,
        bottom: px(9) + dnd_h,
    };
    let dnd = RECT {
        left: clear.left - px(8) - dnd_h,
        top: px(9),
        right: clear.left - px(8),
        bottom: px(9) + dnd_h,
    };
    let _sub_top = px(HEADER_H);
    let cal_top = height - px(CAL_H);
    let list_top = px(HEADER_H + SUB_H);
    let list_bottom = cal_top - px(8);
    let list_left = pad - px(2);
    let list_right = width - pad + px(2);

    // Calendar card.
    let cal_card = RECT {
        left: px(8),
        top: cal_top,
        right: width - px(8),
        bottom: height - px(8),
    };
    let hdr_top = cal_card.top + px(8);
    let hdr_h = px(32);
    // Windows 11 places both up/down month arrows right-aligned next to each other.
    let next = RECT {
        left: cal_card.right - px(10) - px(28),
        top: hdr_top + px(2),
        right: cal_card.right - px(10),
        bottom: hdr_top + hdr_h - px(2),
    };
    let prev = RECT {
        left: next.left - px(4) - px(28),
        top: hdr_top + px(2),
        right: next.left - px(4),
        bottom: hdr_top + hdr_h - px(2),
    };
    let today = now_date();
    let show_today = st.flyout.month_offset != 0
        || st.flyout.selected_year != today.year
        || st.flyout.selected_month != today.month
        || st.flyout.selected_day != today.day;
    let today_btn = RECT {
        left: prev.left - px(6) - px(52),
        top: hdr_top + px(4),
        right: prev.left - px(6),
        bottom: hdr_top + hdr_h - px(4),
    };
    let month_rect = RECT {
        left: cal_card.left + px(14),
        top: hdr_top,
        right: if show_today {
            today_btn.left - px(4)
        } else {
            prev.left - px(4)
        },
        bottom: hdr_top + hdr_h,
    };
    let weekday_top = hdr_top + hdr_h + px(2);
    let weekday = RECT {
        left: cal_card.left + px(10),
        top: weekday_top,
        right: cal_card.right - px(10),
        bottom: weekday_top + px(18),
    };
    let footer = RECT {
        left: cal_card.left + px(12),
        top: cal_card.bottom - px(28),
        right: cal_card.right - px(12),
        bottom: cal_card.bottom - px(6),
    };
    let grid_left = weekday.left;
    let cell_w = ((weekday.right - weekday.left) / 7).max(1);
    let grid_top = weekday.bottom + px(2);
    let grid_bottom = footer.top - px(2);
    let cell_h = ((grid_bottom - grid_top) / 6).max(px(22));
    let mut cells = Vec::with_capacity(42);
    for cell in 0..42 {
        let (cy, cm, cd, in_month) = cell_date(st.flyout.month_offset, cell);
        let col = cell % 7;
        let row = cell / 7;
        cells.push(DayCell {
            year: cy,
            month: cm,
            day: cd,
            in_month,
            rect: RECT {
                left: grid_left + cell_w * col as i32,
                top: grid_top + cell_h * row as i32,
                right: grid_left + cell_w * (col as i32 + 1),
                bottom: grid_top + cell_h * (row as i32 + 1),
            },
        });
    }

    let mut y = 0i32;
    let mut headers = Vec::new();
    let mut cards = Vec::new();
    for (gi, g) in st.flyout.groups.iter().enumerate() {
        let top = list_top + y - scroll;
        let dismiss = RECT {
            left: list_right - px(50),
            top: top + px(1),
            right: list_right - px(4),
            bottom: top + px(22),
        };
        let text = RECT {
            left: list_left + px(4),
            top,
            right: dismiss.left - px(4),
            bottom: top + px(22),
        };
        headers.push(HeaderGeo {
            group: gi,
            text,
            dismiss,
        });
        y += px(GROUP_H);
        for (ii, _) in g.items.iter().enumerate() {
            let card_top = list_top + y - scroll;
            cards.push(CardGeo {
                group: gi,
                item: ii,
                rect: RECT {
                    left: list_left,
                    top: card_top,
                    right: list_right,
                    bottom: card_top + px(CARD_H) - px(6),
                },
            });
            y += px(CARD_H);
        }
        y += px(4);
    }
    let content_h = y;
    let view_h = (list_bottom - list_top).max(1);
    let max_scroll = (content_h - view_h).max(0);

    Geo {
        dnd,
        clear,
        prev,
        next,
        today_btn,
        show_today,
        month_rect,
        weekday,
        footer,
        cal_card,
        list_left,
        list_right,
        list_top,
        list_bottom,
        headers,
        cards,
        cells,
        max_scroll,
    }
}

fn client_size(hwnd: HWND) -> (i32, i32) {
    let mut rc: RECT = unsafe { std::mem::zeroed() };
    unsafe {
        GetClientRect(hwnd, &mut rc);
    }
    (rc.right - rc.left, rc.bottom - rc.top)
}

fn hit_test(st: &AppState, x: i32, y: i32) -> i32 {
    let (width, height) = client_size(st.flyout.hwnd);
    if width <= 0 || height <= 0 {
        return HOVER_NONE;
    }
    let scale = scale_of(st);
    let geo = geometry(st, width, height, scale, st.flyout.scroll.max(0));
    if point_in(&geo.dnd, x, y) {
        return HOVER_DND;
    }
    let has_items = !st.flyout.groups.is_empty();
    if has_items && point_in(&geo.clear, x, y) {
        return HOVER_CLEAR;
    }
    if point_in(&geo.prev, x, y) {
        return HOVER_PREV;
    }
    if point_in(&geo.next, x, y) {
        return HOVER_NEXT;
    }
    if geo.show_today && point_in(&geo.today_btn, x, y) {
        return HOVER_TODAY;
    }
    let (minus_r, plus_r, focus_r) = focus_rects(&geo.footer, scale);
    if point_in(&minus_r, x, y) {
        return HOVER_FOCUS_MINUS;
    }
    if point_in(&plus_r, x, y) {
        return HOVER_FOCUS_PLUS;
    }
    if point_in(&focus_r, x, y) {
        return HOVER_FOCUS_TOGGLE;
    }
    for (i, c) in geo.cells.iter().enumerate() {
        if point_in(&c.rect, x, y) {
            return HOVER_DAY_BASE + i as i32;
        }
    }
    for h in &geo.headers {
        if point_in(&h.dismiss, x, y) {
            return HOVER_DISMISS_BASE + h.group as i32;
        }
    }
    for (i, c) in geo.cards.iter().enumerate() {
        if point_in(&c.rect, x, y) {
            return i as i32;
        }
    }
    HOVER_NONE
}

pub unsafe fn on_mouse_move(st: &mut AppState, x: i32, y: i32) -> bool {
    let hit = hit_test(st, x, y);
    if st.flyout.hover != hit {
        st.flyout.hover = hit;
        true
    } else {
        false
    }
}

pub fn on_mouse_leave(st: &mut AppState) -> bool {
    if st.flyout.hover != HOVER_NONE {
        st.flyout.hover = HOVER_NONE;
        true
    } else {
        false
    }
}

fn clamp_scroll(st: &mut AppState) {
    if st.flyout.hwnd.is_null() {
        return;
    }
    let (width, height) = client_size(st.flyout.hwnd);
    if width <= 0 || height <= 0 {
        return;
    }
    let scale = scale_of(st);
    let scroll = st.flyout.scroll.max(0);
    let geo = geometry(st, width, height, scale, scroll);
    st.flyout.scroll = scroll.min(geo.max_scroll);
}

pub unsafe fn on_wheel(st: &mut AppState, delta: i32) {
    let scale = scale_of(st);
    let step = (48.0 * scale).round() as i32;
    let notches = delta / 120;
    if notches == 0 {
        return;
    }
    st.flyout.scroll = (st.flyout.scroll - notches * step).max(0);
    clamp_scroll(st);
    InvalidateRect(st.flyout.hwnd, null_mut(), FALSE);
}

pub unsafe fn on_key_down(st: &mut AppState, vk: u16) {
    let scale = scale_of(st);
    let step = (48.0 * scale).round() as i32;
    let page = (200.0 * scale).round() as i32;
    let delta = match vk {
        VK_ESCAPE => {
            // Never let our own synthetic Escape (used to close the shell's
            // offscreen Notification Center during refresh) dismiss us.
            if !harvesting() {
                hide(st);
            }
            return;
        }
        VK_UP => -step,
        VK_DOWN => step,
        VK_PRIOR => -page,
        VK_NEXT => page,
        _ => return,
    };
    st.flyout.scroll = (st.flyout.scroll + delta).max(0);
    clamp_scroll(st);
    InvalidateRect(st.flyout.hwnd, null_mut(), FALSE);
}

pub unsafe fn on_left_down(st: &mut AppState, x: i32, y: i32) {
    let hit = hit_test(st, x, y);
    match hit {
        HOVER_DND => {
            st.flyout.dnd = !st.flyout.dnd;
            st.save_settings();
            st.flyout.action = Some(FlyoutAction::ToggleDnd);
            InvalidateRect(st.flyout.hwnd, null_mut(), FALSE);
        }
        HOVER_CLEAR => {
            if !st.flyout.groups.is_empty() {
                st.flyout.action = Some(FlyoutAction::ClearAll);
            }
        }
        HOVER_PREV => {
            st.flyout.month_offset -= 1;
            InvalidateRect(st.flyout.hwnd, null_mut(), FALSE);
        }
        HOVER_NEXT => {
            st.flyout.month_offset += 1;
            InvalidateRect(st.flyout.hwnd, null_mut(), FALSE);
        }
        HOVER_TODAY => {
            let today = now_date();
            st.flyout.month_offset = 0;
            st.flyout.selected_year = today.year;
            st.flyout.selected_month = today.month;
            st.flyout.selected_day = today.day;
            InvalidateRect(st.flyout.hwnd, null_mut(), FALSE);
        }
        HOVER_FOCUS_MINUS => {
            if FOCUS_END_MS.load(Ordering::Relaxed) == 0 {
                let cur = FOCUS_MINS.load(Ordering::Relaxed);
                FOCUS_MINS.store(cur.saturating_sub(15).max(15), Ordering::Relaxed);
                InvalidateRect(st.flyout.hwnd, null_mut(), FALSE);
            }
        }
        HOVER_FOCUS_PLUS => {
            if FOCUS_END_MS.load(Ordering::Relaxed) == 0 {
                let cur = FOCUS_MINS.load(Ordering::Relaxed);
                FOCUS_MINS.store((cur + 15).min(240), Ordering::Relaxed);
                InvalidateRect(st.flyout.hwnd, null_mut(), FALSE);
            }
        }
        HOVER_FOCUS_TOGGLE => {
            if FOCUS_END_MS.load(Ordering::Relaxed) != 0 {
                FOCUS_END_MS.store(0, Ordering::Relaxed);
            } else {
                let mins = FOCUS_MINS.load(Ordering::Relaxed) as u64;
                FOCUS_END_MS.store(GetTickCount64() + mins * 60_000, Ordering::Relaxed);
            }
            InvalidateRect(st.flyout.hwnd, null_mut(), FALSE);
        }
        h if (HOVER_DAY_BASE..HOVER_DAY_BASE + 42).contains(&h) => {
            let cell = (h - HOVER_DAY_BASE) as usize;
            let (cy, cm, cd, _) = cell_date(st.flyout.month_offset, cell);
            st.flyout.selected_year = cy;
            st.flyout.selected_month = cm;
            st.flyout.selected_day = cd;
            // Jump to the clicked day's month when it sits in an adjacent one.
            let today = now_date();
            st.flyout.month_offset =
                (cy - today.year) * 12 + (cm as i32 - today.month as i32);
            InvalidateRect(st.flyout.hwnd, null_mut(), FALSE);
        }
        h if h >= HOVER_DISMISS_BASE => {
            let gi = (h - HOVER_DISMISS_BASE) as usize;
            if let Some(g) = st.flyout.groups.get(gi) {
                st.flyout.action = Some(FlyoutAction::DismissApp(g.app.clone()));
            }
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Painting.
// ---------------------------------------------------------------------------

unsafe fn make_font(pt: i32, weight: i32, face: &str, scale: f64) -> HFONT {
    let height = -((pt as f64) * 96.0 * scale / 72.0).round() as i32;
    CreateFontW(
        height,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        6, // CLEARTYPE_NATURAL_QUALITY
        (DEFAULT_PITCH | FF_DONTCARE) as u32,
        wide(face).as_ptr(),
    )
}

unsafe fn draw_centered(dc: HDC, text: &str, rect: &mut RECT, font: HFONT, color: u32) {
    let buf = wide(text);
    let old_font = SelectObject(dc, font as HGDIOBJ);
    let old_color = SetTextColor(dc, color);
    SetBkMode(dc, TRANSPARENT as i32);
    DrawTextW(
        dc,
        buf.as_ptr(),
        buf.len() as i32 - 1,
        rect,
        DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    SelectObject(dc, old_font);
    SetTextColor(dc, old_color);
}

unsafe fn draw_wrapped(dc: HDC, text: &str, rect: &mut RECT, font: HFONT, color: u32) {
    let buf = wide(text);
    let old_font = SelectObject(dc, font as HGDIOBJ);
    let old_color = SetTextColor(dc, color);
    SetBkMode(dc, TRANSPARENT as i32);
    DrawTextW(
        dc,
        buf.as_ptr(),
        buf.len() as i32 - 1,
        rect,
        DT_WORDBREAK | DT_END_ELLIPSIS | DT_NOPREFIX | DT_LEFT | DT_TOP,
    );
    SelectObject(dc, old_font);
    SetTextColor(dc, old_color);
}

unsafe fn text_width(dc: HDC, text: &str, font: HFONT) -> i32 {
    let buf = wide(text);
    let old = SelectObject(dc, font as HGDIOBJ);
    let mut size = std::mem::zeroed();
    GetTextExtentPoint32W(dc, buf.as_ptr(), buf.len() as i32 - 1, &mut size);
    SelectObject(dc, old);
    size.cx
}

/// Crescent with a disc cut out in the background colour, for the DND pill.
unsafe fn draw_moon(dc: HDC, cx: i32, cy: i32, size: i32, color: u32, bg: u32) {
    let f = size as f32;
    let brush = CreateSolidBrush(color);
    let old_b = SelectObject(dc, brush as HGDIOBJ);
    let old_p = SelectObject(dc, GetStockObject(NULL_PEN) as HGDIOBJ);
    let r = 0.36 * f;
    Ellipse(
        dc,
        (cx as f32 - r) as i32,
        (cy as f32 - r) as i32,
        (cx as f32 + r) as i32,
        (cy as f32 + r) as i32,
    );
    DeleteObject(brush as HGDIOBJ);
    let cut = CreateSolidBrush(bg);
    SelectObject(dc, cut as HGDIOBJ);
    let br = 0.33 * f;
    let bx = cx as f32 + 0.16 * f;
    let by = cy as f32 - 0.08 * f;
    Ellipse(
        dc,
        (bx - br) as i32,
        (by - br) as i32,
        (bx + br) as i32,
        (by + br) as i32,
    );
    SelectObject(dc, old_p);
    SelectObject(dc, old_b);
    DeleteObject(cut as HGDIOBJ);
}

/// Solid bell silhouette for the empty state.
#[allow(dead_code)]
unsafe fn draw_bell(dc: HDC, cx: i32, cy: i32, size: i32, color: u32) {
    let f = size as f32;
    let cxf = cx as f32;
    let cyf = cy as f32;
    let brush = CreateSolidBrush(color);
    let old_b = SelectObject(dc, brush as HGDIOBJ);
    let old_p = SelectObject(dc, GetStockObject(NULL_PEN) as HGDIOBJ);
    let r = |v: f32| -> i32 { v.round() as i32 };
    Ellipse(
        dc,
        r(cxf - 0.09 * f),
        r(cyf - 0.52 * f),
        r(cxf + 0.09 * f),
        r(cyf - 0.32 * f),
    );
    Ellipse(
        dc,
        r(cxf - 0.29 * f),
        r(cyf - 0.44 * f),
        r(cxf + 0.29 * f),
        r(cyf + 0.16 * f),
    );
    Rectangle(
        dc,
        r(cxf - 0.29 * f),
        r(cyf - 0.10 * f),
        r(cxf + 0.29 * f),
        r(cyf + 0.24 * f),
    );
    RoundRect(
        dc,
        r(cxf - 0.40 * f),
        r(cyf + 0.20 * f),
        r(cxf + 0.40 * f),
        r(cyf + 0.32 * f),
        r(0.10 * f),
        r(0.10 * f),
    );
    Ellipse(
        dc,
        r(cxf - 0.11 * f),
        r(cyf + 0.34 * f),
        r(cxf + 0.11 * f),
        r(cyf + 0.54 * f),
    );
    SelectObject(dc, old_p);
    SelectObject(dc, old_b);
    DeleteObject(brush as HGDIOBJ);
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
    if width <= 0 || height <= 0 {
        EndPaint(hwnd, &ps);
        return;
    }

    let scale = scale_of(st);
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let th = crate::theme::current();
    let requested = st.flyout.scroll.max(0);
    let geo = geometry(st, width, height, scale, requested);
    let scroll = requested.min(geo.max_scroll);
    let geo = if scroll != requested {
        geometry(st, width, height, scale, scroll)
    } else {
        geo
    };

    let Some(mut canvas) = crate::canvas::Canvas::new(width, height) else {
        EndPaint(hwnd, &ps);
        return;
    };
    let mem_dc = canvas.dc;

    let is_lumina = st.island_mode;
    if is_lumina {
        canvas.paint_acrylic_panel(hwnd, &client, px(CORNER_RADIUS), 0.56, 0.68);
        canvas.blend_round_rect(&client, 0, rgb(22, 28, 42), 0.24);
    } else {
        canvas.paint_mica_panel(&client, px(CORNER_RADIUS));
    }

    let f_small = make_font(8, 400, "Segoe UI", scale);
    let f_body = make_font(9, 400, "Segoe UI", scale);
    let f_semi = make_font(9, 600, "Segoe UI Semibold", scale);
    let f_head = make_font(13, 600, "Segoe UI Semibold", scale);
    let f_day = make_font(10, 400, "Segoe UI", scale);
    let f_day_semi = make_font(10, 600, "Segoe UI Semibold", scale);
    let f_weekday = make_font(8, 600, "Segoe UI Semibold", scale);
    let f_cal_month = make_font(12, 600, "Segoe UI Semibold", scale);
    let f_year = make_font(10, 400, "Segoe UI", scale);

    // Header: title + icon-only Do Not Disturb button + Clear all pill (Windows 11 style).
    {
        let mut hr = RECT {
            left: px(16),
            top: px(8),
            right: geo.dnd.left - px(8),
            bottom: px(42),
        };
        draw_text(mem_dc, "Notifications", &mut hr, f_head, th.text, false);

        let active = st.flyout.dnd;
        let hovered = st.flyout.hover == HOVER_DND;
        let pill_bg = if active {
            th.accent
        } else {
            th.flyout_tile
        };
        if active {
            canvas.blend_round_rect(&geo.dnd, px(5), th.accent, 1.0);
        } else {
            let a = if th.light { 0.75 } else { 0.08 } + if hovered { 0.05 } else { 0.0 };
            canvas.blend_round_rect(&geo.dnd, px(5), th.bar_hover, a);
            canvas.stroke_round_rect_aa(&geo.dnd, px(5), th.bar_top_border, 0.12);
        }
        let cx = (geo.dnd.left + geo.dnd.right) / 2;
        let cy = (geo.dnd.top + geo.dnd.bottom) / 2;
        let moon_color = if active { th.accent_contrast } else { th.text };
        draw_moon(mem_dc, cx, cy, px(13), moon_color, pill_bg);

        // Clear all rounded pill button right beside Do Not Disturb.
        let chov = st.flyout.hover == HOVER_CLEAR;
        let ca = if th.light { 0.75 } else { 0.08 } + if chov { 0.05 } else { 0.0 };
        canvas.blend_round_rect(&geo.clear, px(5), th.bar_hover, ca);
        canvas.stroke_round_rect_aa(&geo.clear, px(5), th.bar_top_border, 0.12);
        let mut crect = geo.clear;
        draw_centered(
            mem_dc,
            "Clear all",
            &mut crect,
            f_small,
            if st.flyout.groups.is_empty() {
                th.text_dim
            } else {
                th.text
            },
        );
    }

    // Sub-header: notification count.
    let total_items: usize = st.flyout.groups.iter().map(|g| g.items.len()).sum();
    {
        let count_text = if total_items > 0 {
            format!(
                "{} notification{}",
                total_items,
                if total_items == 1 { "" } else { "s" }
            )
        } else {
            String::new()
        };
        if !count_text.is_empty() {
            let mut cr = RECT {
                left: px(16),
                top: px(HEADER_H),
                right: width - px(16),
                bottom: px(HEADER_H + 22),
            };
            draw_text(mem_dc, &count_text, &mut cr, f_small, th.text_dim, false);
        }
    }

    // Notifications list, clipped to its viewport while scrolling.
    let saved = SaveDC(mem_dc);
    IntersectClipRect(
        mem_dc,
        geo.list_left,
        geo.list_top,
        geo.list_right,
        geo.list_bottom,
    );
    if st.flyout.groups.is_empty() {
        let cy = (geo.list_top + geo.list_bottom) / 2;
        if st.flyout.loading {
            let mut r = RECT {
                left: geo.list_left,
                top: cy - px(12),
                right: geo.list_right,
                bottom: cy + px(12),
            };
            draw_centered(mem_dc, "Checking notifications…", &mut r, f_body, th.text_dim);
        } else {
            crate::glyphs::paint(&mut canvas, crate::glyphs::BELL, width / 2, cy - px(20), px(30), th.text_dim);
            let mut r1 = RECT {
                left: geo.list_left,
                top: cy + px(2),
                right: geo.list_right,
                bottom: cy + px(24),
            };
            draw_centered(mem_dc, "No new notifications", &mut r1, f_semi, th.text);
            let mut r2 = RECT {
                left: geo.list_left,
                top: cy + px(24),
                right: geo.list_right,
                bottom: cy + px(44),
            };
            draw_centered(mem_dc, "You're all caught up", &mut r2, f_small, th.text_dim);
        }
    } else {
        for h in &geo.headers {
            let Some(g) = st.flyout.groups.get(h.group) else {
                continue;
            };
            let mut tr = h.text;
            draw_text(mem_dc, &g.app, &mut tr, f_semi, th.text, false);
            let hovered = st.flyout.hover == HOVER_DISMISS_BASE + h.group as i32;
            if hovered {
                fill_round_rect(mem_dc, &h.dismiss, px(6), mix(th.flyout_tile, th.text, 0.08));
            }
            let mut dr = h.dismiss;
            draw_centered(
                mem_dc,
                "Clear",
                &mut dr,
                f_small,
                if hovered { th.text } else { th.text_dim },
            );
        }
        for (ci, c) in geo.cards.iter().enumerate() {
            let Some(g) = st.flyout.groups.get(c.group) else {
                continue;
            };
            let Some(item) = g.items.get(c.item) else {
                continue;
            };
            let hovered = st.flyout.hover == ci as i32;
            let card_a = if th.light { 0.68 } else { 0.065 } + if hovered { 0.04 } else { 0.0 };
            canvas.blend_round_rect(&c.rect, px(8), th.bar_hover, card_a);
            canvas.stroke_round_rect_aa(&c.rect, px(8), th.bar_top_border, 0.09);
            let inner_right = c.rect.right - px(12);
            let mut title_rect = RECT {
                left: c.rect.left + px(12),
                top: c.rect.top + px(6),
                right: inner_right,
                bottom: c.rect.top + px(24),
            };
            if !item.time.is_empty() {
                let mut tm = RECT {
                    left: inner_right - px(72),
                    top: c.rect.top + px(6),
                    right: inner_right,
                    bottom: c.rect.top + px(22),
                };
                draw_text(mem_dc, &item.time, &mut tm, f_small, th.text_dim, true);
                title_rect.right = tm.left - px(6);
            }
            draw_text(mem_dc, &item.title, &mut title_rect, f_semi, th.text, false);
            if !item.body.is_empty() {
                let mut br = RECT {
                    left: c.rect.left + px(12),
                    top: c.rect.top + px(25),
                    right: inner_right,
                    bottom: c.rect.bottom - px(5),
                };
                draw_wrapped(mem_dc, &item.body, &mut br, f_body, th.text_dim);
            }
        }
    }
    if saved != 0 {
        RestoreDC(mem_dc, saved);
    }

    // Calendar card: translucent elevated frosted tile with 1 px Fluent 2 rim
    // border holding the month header, weekday row, 6x7 day grid and footer.
    let cal_a = if th.light { 0.72 } else { 0.065 };
    canvas.blend_round_rect(&geo.cal_card, px(10), th.bar_hover, cal_a);
    canvas.stroke_round_rect_aa(&geo.cal_card, px(10), th.bar_top_border, 0.10);

    let today = now_date();
    let (view_y, view_m) = shift_month(today.year, today.month, st.flyout.month_offset);

    // Month heading: month name followed by the year, left aligned after the
    // previous-month chevron.
    {
        let mtext = month_name(view_m);
        let mw = text_width(mem_dc, mtext, f_cal_month);
        let mut mr = RECT {
            left: geo.month_rect.left,
            top: geo.month_rect.top,
            right: (geo.month_rect.left + mw + px(10)).min(geo.month_rect.right),
            bottom: geo.month_rect.bottom,
        };
        draw_text(mem_dc, mtext, &mut mr, f_cal_month, th.text, false);
        let ytext = format!("{}", view_y);
        let mut yr = RECT {
            left: mr.right,
            top: geo.month_rect.top + px(2),
            right: geo.month_rect.right,
            bottom: geo.month_rect.bottom,
        };
        draw_text(mem_dc, &ytext, &mut yr, f_year, th.text_dim, false);
    }

    // Month navigation up/down triangle arrows (Windows 11 style).
    {
        for (rect, hover, up) in [
            (&geo.prev, HOVER_PREV, true),
            (&geo.next, HOVER_NEXT, false),
        ] {
            let hovered = st.flyout.hover == hover;
            if hovered {
                canvas.blend_round_rect(rect, px(5), th.bar_hover, 0.12);
            }
            let col = if hovered { th.text } else { th.text_dim };
            let brush = CreateSolidBrush(col);
            let old_b = SelectObject(mem_dc, brush as HGDIOBJ);
            let old_p = SelectObject(mem_dc, GetStockObject(NULL_PEN) as HGDIOBJ);
            let cx = (rect.left + rect.right) / 2;
            let cy = (rect.top + rect.bottom) / 2;
            let hw = px(4);
            let hh = px(3);
            let pts = if up {
                [
                    POINT { x: cx, y: cy - hh },
                    POINT { x: cx - hw, y: cy + hh },
                    POINT { x: cx + hw, y: cy + hh },
                ]
            } else {
                [
                    POINT { x: cx - hw, y: cy - hh },
                    POINT { x: cx + hw, y: cy - hh },
                    POINT { x: cx, y: cy + hh },
                ]
            };
            Polygon(mem_dc, pts.as_ptr(), 3);
            SelectObject(mem_dc, old_p);
            SelectObject(mem_dc, old_b);
            DeleteObject(brush as HGDIOBJ);
        }
    }

    // "Today" shortcut while browsing another month or selection.
    if geo.show_today {
        let hovered = st.flyout.hover == HOVER_TODAY;
        if hovered {
            fill_round_rect(mem_dc, &geo.today_btn, px(11), mix(th.flyout_tile, th.text, 0.10));
        }
        let mut tr = geo.today_btn;
        draw_centered(
            mem_dc,
            "Today",
            &mut tr,
            f_small,
            if hovered { th.text } else { th.accent },
        );
    }

    // Single-letter weekday headings, matching Windows 11 Calendar.
    {
        let days = ["S", "M", "T", "W", "T", "F", "S"];
        let col_w = ((geo.weekday.right - geo.weekday.left) / 7).max(1);
        for (i, d) in days.iter().enumerate() {
            let mut wr = RECT {
                left: geo.weekday.left + col_w * i as i32,
                top: geo.weekday.top,
                right: geo.weekday.left + col_w * (i as i32 + 1),
                bottom: geo.weekday.bottom,
            };
            draw_centered(mem_dc, d, &mut wr, f_weekday, th.text_dim);
        }
    }

    // Day grid: circular highlight for today, hover and selection.
    for (i, c) in geo.cells.iter().enumerate() {
        let hovered = st.flyout.hover == HOVER_DAY_BASE + i as i32;
        let is_today =
            c.year == today.year && c.month == today.month && c.day == today.day;
        let is_selected = c.year == st.flyout.selected_year
            && c.month == st.flyout.selected_month
            && c.day == st.flyout.selected_day;
        let cx = (c.rect.left + c.rect.right) / 2;
        let cy = (c.rect.top + c.rect.bottom) / 2;
        let cw = c.rect.right - c.rect.left;
        let ch = c.rect.bottom - c.rect.top;
        let half = (cw.min(ch) / 2 - px(4)).max(px(10));
        let circle = RECT {
            left: cx - half,
            top: cy - half,
            right: cx + half,
            bottom: cy + half,
        };
        let aether = crate::theme::is_aether_active();
        let today_col = if aether {
            rgb(129, 140, 248) // #818CF8 Lumina 11 luminous indigo today dot
        } else {
            th.today_bg
        };
        let today_fg = if aether {
            rgb(255, 255, 255)
        } else {
            th.today_text
        };
        let today_rad = half;
        if is_today {
            canvas.blend_round_rect(&circle, today_rad, today_col, 1.0);
        } else if hovered {
            canvas.blend_round_rect(&circle, today_rad, th.bar_hover, 0.12);
        } else if is_selected {
            canvas.blend_round_rect(&circle, today_rad, today_col, 0.18);
        }
        if is_selected && !is_today {
            canvas.stroke_round_rect_aa(&circle, today_rad, today_col, 0.90);
        }
        let color = if is_today {
            today_fg
        } else if is_selected {
            today_col
        } else if c.in_month {
            th.text
        } else {
            mix(th.text_dim, th.flyout_tile, 0.45)
        };
        let font = if is_today || is_selected {
            f_day_semi
        } else {
            f_day
        };
        let mut dr = c.rect;
        draw_centered(mem_dc, &format!("{}", c.day), &mut dr, font, color);
    }

    // Footer: Windows 11 Focus bar ("-  30 mins  +" + "Focus" button) and date.
    {
        canvas.blend_hline(
            geo.footer.left,
            geo.footer.right,
            geo.footer.top - px(4),
            th.bar_top_border,
            if th.light { 0.08 } else { 0.09 },
        );

        let (minus_r, plus_r, focus_r) = focus_rects(&geo.footer, scale);
        let end_ms = FOCUS_END_MS.load(Ordering::Relaxed);
        let now_ms = GetTickCount64();
        let active = end_ms > now_ms;
        let btn_a = if th.light { 0.70 } else { 0.08 };
        for (r, hov_id) in [(&minus_r, HOVER_FOCUS_MINUS), (&plus_r, HOVER_FOCUS_PLUS)] {
            let hov = st.flyout.hover == hov_id;
            canvas.blend_round_rect(r, px(4), th.bar_hover, btn_a + if hov { 0.06 } else { 0.0 });
            canvas.stroke_round_rect_aa(r, px(4), th.bar_top_border, 0.10);
        }
        if active {
            let hov = st.flyout.hover == HOVER_FOCUS_TOGGLE;
            canvas.blend_round_rect(&focus_r, px(4), th.accent, if hov { 1.0 } else { 0.90 });
        } else {
            let hov = st.flyout.hover == HOVER_FOCUS_TOGGLE;
            canvas.blend_round_rect(&focus_r, px(4), th.bar_hover, btn_a + if hov { 0.06 } else { 0.0 });
            canvas.stroke_round_rect_aa(&focus_r, px(4), th.bar_top_border, 0.10);
        }
        let mut mr = minus_r;
        draw_centered(mem_dc, "\u{2212}", &mut mr, f_small, if active { th.text_dim } else { th.text });
        let mut dur_r = RECT {
            left: minus_r.right,
            top: geo.footer.top,
            right: plus_r.left,
            bottom: geo.footer.bottom,
        };
        let dur_label = if active {
            let rem_s = (end_ms - now_ms) / 1000;
            format!("{:02}:{:02}", rem_s / 60, rem_s % 60)
        } else {
            format!("{} mins", FOCUS_MINS.load(Ordering::Relaxed))
        };
        draw_centered(mem_dc, &dur_label, &mut dur_r, f_small, if active { th.text } else { th.text_dim });
        let mut pr = plus_r;
        draw_centered(mem_dc, "+", &mut pr, f_small, if active { th.text_dim } else { th.text });
        let mut fr_btn = focus_r;
        draw_centered(
            mem_dc,
            if active { "\u{25a0} Stop" } else { "\u{25b8} Focus" },
            &mut fr_btn,
            f_small,
            if active { th.accent_contrast } else { th.text },
        );
    }

    if is_lumina {
        canvas.stroke_round_rect_aa(&client, px(CORNER_RADIUS), rgb(255, 255, 255), 0.20);
    }

    BitBlt(hdc, 0, 0, width, height, mem_dc, 0, 0, SRCCOPY);
    drop(canvas);
    DeleteObject(f_small as HGDIOBJ);
    DeleteObject(f_body as HGDIOBJ);
    DeleteObject(f_semi as HGDIOBJ);
    DeleteObject(f_head as HGDIOBJ);
    DeleteObject(f_day as HGDIOBJ);
    DeleteObject(f_day_semi as HGDIOBJ);
    DeleteObject(f_weekday as HGDIOBJ);
    DeleteObject(f_cal_month as HGDIOBJ);
    DeleteObject(f_year as HGDIOBJ);

    EndPaint(hwnd, &ps);
}

// ---------------------------------------------------------------------------
// Shell integration: notifications through UI Automation.
// ---------------------------------------------------------------------------

unsafe fn nc_window() -> HWND {
    let cls = wide("Windows.UI.Core.CoreWindow");
    let title = wide("Notification Center");
    FindWindowW(cls.as_ptr(), title.as_ptr())
}

/// The shell keeps its Notification Center window alive for the whole
/// session and marks it cloaked with DWM while closed. IsWindowVisible
/// stays true even then, so the cloaked state is what tells open from closed.
unsafe fn nc_cloaked(nc: HWND) -> bool {
    let mut cloaked: u32 = 0;
    let hr = DwmGetWindowAttribute(
        nc,
        DWMWA_CLOAKED as u32,
        &mut cloaked as *mut u32 as *mut core::ffi::c_void,
        std::mem::size_of::<u32>() as u32,
    );
    hr == 0 && cloaked != 0
}

/// Where the shell normally places its right-hand Notification Center.
fn nc_home() -> RECT {
    unsafe {
        let sw = GetSystemMetrics(SM_CXSCREEN);
        let sh = GetSystemMetrics(SM_CYSCREEN);
        let w = 360.min(sw.max(1));
        let h = (sh - 48).max(240).min(sh.max(1));
        RECT {
            left: (sw - w).max(0),
            top: 0,
            right: sw.max(1),
            bottom: h,
        }
    }
}

/// Make the shell's Notification Center visible and immediately slide it
/// offscreen. Returns the shell window and the window that had focus before.
unsafe fn open_nc() -> Option<(HWND, HWND)> {
    let prev = GetForegroundWindow();
    let mut nc = nc_window();
    if nc.is_null() {
        press_keys(&[VK_LWIN, 0x4E]);
        for _ in 0..100 {
            nc = nc_window();
            if !nc.is_null() {
                break;
            }
            Sleep(10);
        }
        if nc.is_null() {
            return None;
        }
    }
    if nc_cloaked(nc) {
        // XAML only builds the notification tree once the window has a
        // sensible on-screen rect, so place it at its usual right-edge spot
        // while still cloaked. The shell brings it up with Win+N; move it
        // offscreen as soon as it uncloaks, before a frame is presented.
        let home = nc_home();
        SetWindowPos(
            nc,
            null_mut(),
            home.left,
            home.top,
            home.right - home.left,
            home.bottom - home.top,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        Sleep(30);
        press_keys(&[VK_LWIN, 0x4E]);
        let mut opened = false;
        for _ in 0..200 {
            if !nc_cloaked(nc) {
                opened = true;
                break;
            }
            Sleep(10);
        }
        if !opened {
            return None;
        }
    }
    SetWindowPos(
        nc,
        null_mut(),
        OFFSCREEN,
        OFFSCREEN,
        0,
        0,
        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
    );
    Some((nc, prev))
}

/// Close the shell's Notification Center again and hand focus back.
unsafe fn close_nc(nc: HWND, prev: HWND) {
    if !nc_cloaked(nc) {
        if GetForegroundWindow() != nc {
            SetForegroundWindow(nc);
            Sleep(25);
        }
        // Only press a global Escape when the shell's Notification Center
        // actually holds focus; otherwise the key would hit our own flyout.
        if GetForegroundWindow() == nc {
            keybd_event(VK_ESCAPE as u8, 0, 0, 0);
            Sleep(20);
            keybd_event(VK_ESCAPE as u8, 0, KEYEVENTF_KEYUP, 0);
            for _ in 0..60 {
                if nc_cloaked(nc) {
                    break;
                }
                Sleep(10);
            }
        }
        if !nc_cloaked(nc) {
            PostMessageW(nc, WM_CLOSE, 0, 0);
            Sleep(40);
        }
    }
    // Park the hidden window back at its usual right-edge rect so the
    // shell's own Win+N keeps opening it on screen when we are not running.
    if !nc.is_null() && nc_cloaked(nc) {
        let home = nc_home();
        SetWindowPos(
            nc,
            null_mut(),
            home.left,
            home.top,
            home.right - home.left,
            home.bottom - home.top,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    if !prev.is_null() && IsWindow(prev) != 0 {
        SetForegroundWindow(prev);
    }
}

/// Run the closure with the UI Automation root of the notification list,
/// waiting for the XAML tree to populate after the window becomes visible.
unsafe fn nc_tree<R>(nc: HWND, f: impl FnOnce(ComObj, ComObj) -> R) -> Option<R> {
    let uia = crate::tray::uia_new()?;
    let Some(root) = crate::tray::element_from_handle(uia, nc) else {
        crate::tray::release(uia);
        return None;
    };
    for _ in 0..80 {
        let probe = crate::tray::descendants(uia, root);
        let count = probe.len();
        for e in probe {
            crate::tray::release(e);
        }
        if count > 4 {
            break;
        }
        Sleep(20);
    }
    let result = f(uia, root);
    crate::tray::release(root);
    crate::tray::release(uia);
    Some(result)
}

unsafe fn toggle_state(elem: ComObj) -> Option<i32> {
    let get_pattern: extern "system" fn(ComObj, i32, *const GUID, *mut ComObj) -> HRESULT =
        crate::tray::vtable_entry(elem, 14);
    let mut pat: ComObj = null_mut();
    if get_pattern(elem, UIA_TOGGLE_PATTERN, &IID_UIA_TOGGLE, &mut pat) < 0 || pat.is_null() {
        return None;
    }
    let get_current: extern "system" fn(ComObj, *mut i32) -> HRESULT =
        crate::tray::vtable_entry(pat, 4);
    let mut state = 0i32;
    let hr = get_current(pat, &mut state);
    crate::tray::release(pat);
    if hr < 0 {
        None
    } else {
        Some(state)
    }
}

unsafe fn toggle_element(elem: ComObj) -> bool {
    let get_pattern: extern "system" fn(ComObj, i32, *const GUID, *mut ComObj) -> HRESULT =
        crate::tray::vtable_entry(elem, 14);
    let mut pat: ComObj = null_mut();
    if get_pattern(elem, UIA_TOGGLE_PATTERN, &IID_UIA_TOGGLE, &mut pat) < 0 || pat.is_null() {
        return false;
    }
    let toggle: extern "system" fn(ComObj) -> HRESULT = crate::tray::vtable_entry(pat, 3);
    let hr = toggle(pat);
    crate::tray::release(pat);
    hr >= 0
}

struct Harvest {
    groups: Vec<NotifGroup>,
    dnd_on: Option<bool>,
}

/// Walk the flat Notification Center tree in document order. Each app group
/// is a ListViewHeaderItem named "Notifications from <App>"; inside it, every
/// notification is a ListViewItem whose Title is followed by a Content block.
/// Header and subgroup titles have no Content after them, which keeps them
/// out of the list.
unsafe fn parse_notifications(elems: &[ComObj], out: &mut Harvest) {
    let mut current: Option<usize> = None;
    let mut last_ts = 0usize;
    let n = elems.len();
    for i in 0..n {
        let e = elems[i];
        let id = crate::tray::elem_automation_id(e);
        let class = crate::tray::elem_class_name(e);
        if class == "ListViewHeaderItem" {
            let raw = crate::tray::elem_name(e);
            let raw = raw.trim();
            let app = raw
                .strip_prefix("Notifications from ")
                .unwrap_or(raw)
                .trim()
                .to_string();
            if !app.is_empty() {
                out.groups.push(NotifGroup {
                    app,
                    items: Vec::new(),
                });
                current = Some(out.groups.len() - 1);
            }
            continue;
        }
        if id == "DoNotDisturbButton" {
            if let Some(state) = toggle_state(e) {
                out.dnd_on = Some(state == 1);
            }
            continue;
        }
        if id != "Title" || class != "TextBlock" {
            continue;
        }
        let mut content_idx: Option<usize> = None;
        for j in (i + 1)..n.min(i + 12) {
            let jid = crate::tray::elem_automation_id(elems[j]);
            if jid == "Content" {
                content_idx = Some(j);
                break;
            }
            if jid == "Title"
                || jid == "TimeStamp"
                || crate::tray::elem_class_name(elems[j]) == "ListViewHeaderItem"
            {
                break;
            }
        }
        let Some(ci) = content_idx else {
            continue;
        };
        let title = crate::tray::elem_name(e).trim().to_string();
        if title.is_empty() {
            continue;
        }
        let body = crate::tray::elem_name(elems[ci]).trim().to_string();
        let mut time = String::new();
        let start = i.saturating_sub(14);
        for j in (start..i).rev() {
            if last_ts != 0 && j <= last_ts {
                break;
            }
            if crate::tray::elem_automation_id(elems[j]) == "TimeStamp" {
                time = crate::tray::elem_name(elems[j]).trim().to_string();
                last_ts = j;
                break;
            }
        }
        let total: usize = out.groups.iter().map(|g| g.items.len()).sum();
        if total >= 60 {
            continue;
        }
        let item = NotifItem { title, body, time };
        match current {
            Some(gi) => out.groups[gi].items.push(item),
            None => {
                out.groups.push(NotifGroup {
                    app: "Notifications".to_string(),
                    items: vec![item],
                });
                current = Some(out.groups.len() - 1);
            }
        }
    }
    out.groups.retain(|g| !g.items.is_empty());
}

/// Harvest notifications from the shell's Notification Center. Runs outside
/// the state borrow because it blocks while the shell window is driven.
pub unsafe fn refresh() {
    let _guard = HarvestGuard::new();
    let mut harvest = Harvest {
        groups: Vec::new(),
        dnd_on: None,
    };
    let mut ok = false;
    if let Some((nc, prev)) = open_nc() {
        if let Some(h) = nc_tree(nc, |uia, root| {
            let elems = crate::tray::descendants(uia, root);
            let mut h = Harvest {
                groups: Vec::new(),
                dnd_on: None,
            };
            parse_notifications(&elems, &mut h);
            for e in elems {
                crate::tray::release(e);
            }
            h
        }) {
            harvest = h;
            ok = true;
        }
        close_nc(nc, prev);
    }
    with_state(|st| {
        st.flyout.refresh = false;
        st.flyout.loading = false;
        st.flyout.harvested = true;
        if ok {
            st.flyout.groups = harvest.groups;
            if let Some(on) = harvest.dnd_on {
                if st.flyout.dnd != on {
                    st.flyout.dnd = on;
                    st.save_settings();
                }
            }
            st.flyout.hover = HOVER_NONE;
            clamp_scroll(st);
        }
        if st.flyout.visible && !st.flyout.hwnd.is_null() {
            SetForegroundWindow(st.flyout.hwnd);
            SetFocus(st.flyout.hwnd);
        }
        InvalidateRect(st.flyout.hwnd, null_mut(), FALSE);
    });
}

/// Run a shell action requested from the panel (Clear all, clear one app's
/// notifications, or toggle Do not disturb) through the same offscreen
/// Notification Center.
pub unsafe fn run_action(action: FlyoutAction) {
    let _guard = HarvestGuard::new();
    match action {
        FlyoutAction::ToggleDnd => {
            let mut new_state: Option<bool> = None;
            if let Some((nc, prev)) = open_nc() {
                new_state = nc_tree(nc, |uia, root| {
                    let elems = crate::tray::descendants(uia, root);
                    let mut target: Option<ComObj> = None;
                    for e in elems {
                        if target.is_none()
                            && crate::tray::elem_automation_id(e) == "DoNotDisturbButton"
                        {
                            target = Some(e);
                        } else {
                            crate::tray::release(e);
                        }
                    }
                    let mut result = None;
                    if let Some(btn) = target {
                        let before = toggle_state(btn);
                        if toggle_element(btn) {
                            let after = toggle_state(btn);
                            result = match (after, before) {
                                (Some(a), _) => Some(a == 1),
                                (None, Some(b)) => Some(b != 1),
                                _ => None,
                            };
                        }
                        crate::tray::release(btn);
                    }
                    result
                })
                .flatten();
                close_nc(nc, prev);
            }
            with_state(|st| {
                if let Some(on) = new_state {
                    st.flyout.dnd = on;
                }
                st.save_settings();
                InvalidateRect(st.flyout.hwnd, null_mut(), FALSE);
            });
        }
        FlyoutAction::ClearAll => {
            let mut ok = false;
            if let Some((nc, prev)) = open_nc() {
                ok = nc_tree(nc, |uia, root| {
                    let elems = crate::tray::descendants(uia, root);
                    let mut target: Option<ComObj> = None;
                    for e in elems {
                        if target.is_none()
                            && crate::tray::elem_automation_id(e) == "ClearAllButton"
                        {
                            target = Some(e);
                        } else {
                            crate::tray::release(e);
                        }
                    }
                    let mut done = false;
                    if let Some(btn) = target {
                        done = crate::tray::invoke_element(btn);
                        crate::tray::release(btn);
                    }
                    done
                })
                .unwrap_or(false);
                close_nc(nc, prev);
            }
            with_state(|st| {
                if ok {
                    st.flyout.groups.clear();
                    st.flyout.scroll = 0;
                    st.flyout.hover = HOVER_NONE;
                }
                InvalidateRect(st.flyout.hwnd, null_mut(), FALSE);
            });
        }
        FlyoutAction::DismissApp(app) => {
            let target_name = format!("Notifications from {}", app);
            let mut ok = false;
            if let Some((nc, prev)) = open_nc() {
                ok = nc_tree(nc, |uia, root| {
                    let elems = crate::tray::descendants(uia, root);
                    let mut header: Option<ComObj> = None;
                    for e in elems {
                        if header.is_none()
                            && crate::tray::elem_class_name(e) == "ListViewHeaderItem"
                            && crate::tray::elem_name(e).trim() == target_name
                        {
                            header = Some(e);
                        } else {
                            crate::tray::release(e);
                        }
                    }
                    let mut done = false;
                    if let Some(h) = header {
                        let kids = crate::tray::descendants(uia, h);
                        crate::tray::release(h);
                        for k in kids {
                            if !done && crate::tray::elem_automation_id(k) == "DismissButton" {
                                done = crate::tray::invoke_element(k);
                            }
                            crate::tray::release(k);
                        }
                    }
                    done
                })
                .unwrap_or(false);
                close_nc(nc, prev);
            }
            with_state(|st| {
                if ok {
                    st.flyout.groups.retain(|g| g.app != app);
                    st.flyout.hover = HOVER_NONE;
                    clamp_scroll(st);
                }
                InvalidateRect(st.flyout.hwnd, null_mut(), FALSE);
            });
        }
    }
}
