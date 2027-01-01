#![allow(dead_code)]
//! Own Quick Settings panel.
//!
//! A rounded popup anchored above the tray's network/volume group: quick
//! tiles for Wi-Fi radio, mute and focus (do not disturb), a volume slider,
//! a brightness slider when the primary monitor supports it, a battery
//! readout and a shortcut to Windows Settings.

use std::cell::Cell;
use std::ptr::null_mut;

use windows_sys::core::{GUID, HRESULT};
use windows_sys::Win32::Devices::Display::{GetMonitorBrightness, SetMonitorBrightness};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::NetworkManagement::WiFi::{
    dot11_radio_state_off, dot11_radio_state_on, wlan_interface_state_connected,
    wlan_intf_opcode_current_connection, wlan_intf_opcode_radio_state, WlanCloseHandle,
    WlanEnumInterfaces, WlanFreeMemory, WlanOpenHandle, WlanQueryInterface, WlanSetInterface,
    WLAN_CONNECTION_ATTRIBUTES, WLAN_INTERFACE_INFO, WLAN_INTERFACE_INFO_LIST, WLAN_RADIO_STATE,
};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::canvas::Canvas;
use crate::glyphs;
use crate::state::{try_with_state, AppState};
use crate::util::*;

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_WIFI_REFRESH: u32 = WM_APP + 0x55;
const WM_WIFI_NEED_PW: u32 = WM_APP + 0x56;

const PANEL_WIDTH: i32 = 360;

const HOVER_NONE: i32 = -1;
const HOVER_BRIGHT: i32 = -2;
const HOVER_VOLUME: i32 = -3;
const HOVER_SETTINGS: i32 = -4;
const HOVER_MUTE: i32 = -5;
const HOVER_SOUND_OUT: i32 = -6;
const HOVER_WIFI_MORE: i32 = -7;
const HOVER_BT_MORE: i32 = -8;
const HOVER_SUB_BACK: i32 = -10;
const HOVER_SUB_MORE: i32 = -11;
const HOVER_SUB_WIFI_TOGGLE: i32 = -12;
const HOVER_PW_CONNECT: i32 = -13;
const HOVER_PW_CANCEL: i32 = -14;
const HOVER_SUB_BT_TOGGLE: i32 = -15;

#[derive(Clone, Copy, PartialEq, Eq)]
enum QuickView {
    Main,
    Wifi,
    WifiPassword,
    Bluetooth,
    Sound,
}

#[derive(Clone)]
struct WifiEntry {
    ssid: String,
    signal: u32,
    secured: bool,
    connected: bool,
}

#[derive(Clone)]
struct BtEntry {
    name: String,
}

#[derive(Clone)]
struct AudioEntry {
    id: String,
    name: String,
    is_default: bool,
}

struct SubState {
    view: QuickView,
    wifi_list: Vec<WifiEntry>,
    bt_list: Vec<BtEntry>,
    audio_list: Vec<AudioEntry>,
    /// SSID of the network the machine is associated with, shown under the
    /// Wi-Fi tile exactly like Windows 11 does.
    ssid: String,
    scroll: i32,
    pw_ssid: String,
    pw_input: String,
    pw_error: String,
}

impl SubState {
    fn new() -> Self {
        Self {
            view: QuickView::Main,
            wifi_list: Vec::new(),
            bt_list: Vec::new(),
            audio_list: Vec::new(),
            ssid: String::new(),
            scroll: 0,
            pw_ssid: String::new(),
            pw_input: String::new(),
            pw_error: String::new(),
        }
    }
}

thread_local! {
    static SUB: std::cell::RefCell<SubState> = std::cell::RefCell::new(SubState::new());
}

fn current_view() -> QuickView {
    SUB.with(|s| s.borrow().view)
}

static AIRPLANE_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static BT_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
static ENERGY_SAVER_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static NIGHT_LIGHT_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static HAS_BATTERY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static WIFI_CONNECTING: std::sync::OnceLock<std::sync::Mutex<String>> = std::sync::OnceLock::new();
static BT_CONNECTING: std::sync::OnceLock<std::sync::Mutex<String>> = std::sync::OnceLock::new();

fn wifi_connecting() -> &'static std::sync::Mutex<String> {
    WIFI_CONNECTING.get_or_init(|| std::sync::Mutex::new(String::new()))
}

fn bt_connecting() -> &'static std::sync::Mutex<String> {
    BT_CONNECTING.get_or_init(|| std::sync::Mutex::new(String::new()))
}

pub fn has_battery() -> bool {
    HAS_BATTERY.load(std::sync::atomic::Ordering::Relaxed)
}

const DRAG_NONE: i32 = 0;
const DRAG_BRIGHT: i32 = 1;
const DRAG_VOLUME: i32 = 2;

const TILE_COUNT: usize = 6;

pub enum QuickAction {
    None,
    Settings,
    OpenUri(&'static str),
}

struct Layout {
    tiles: [RECT; TILE_COUNT],
    tile_labels: [RECT; TILE_COUNT],
    /// Second caption line under a tile, e.g. the connected network name.
    tile_sub: [RECT; TILE_COUNT],
    bright: RECT,
    bright_track: RECT,
    volume: RECT,
    volume_mute: RECT,
    volume_track: RECT,
    sound_out: RECT,
    divider_y: i32,
    settings: RECT,
    settings_label: RECT,
    footer_text: RECT,
}

pub unsafe fn create(hinstance: HINSTANCE) -> HWND {
    let class_name = wide("TaskbarRustQuick");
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
        wide("Quick Settings").as_ptr(),
        WS_POPUP,
        0,
        0,
        PANEL_WIDTH,
        220,
        null_mut(),
        null_mut(),
        hinstance,
        null_mut(),
    )
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            try_with_state(|st| paint(hwnd, st));
            0
        }
        WM_ERASEBKGND => 1,
        WM_WIFI_REFRESH => {
            SUB.with(|s| {
                let mut sub = s.borrow_mut();
                if sub.view == QuickView::Wifi {
                    sub.wifi_list = scan_wifi();
                }
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_WIFI_NEED_PW => {
            let ssid = wifi_connecting()
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            if let Ok(mut g) = wifi_connecting().lock() {
                g.clear();
            }
            if !ssid.is_empty() {
                SUB.with(|s| {
                    let mut sub = s.borrow_mut();
                    sub.view = QuickView::WifiPassword;
                    sub.pw_ssid = ssid;
                    sub.pw_input.clear();
                    sub.pw_error.clear();
                });
                try_with_state(|st| {
                    st.quick.hover = HOVER_NONE;
                    resize_for_view(st, QuickView::WifiPassword);
                });
                SetFocus(hwnd);
            }
            0
        }
        WM_CHAR => {
            if current_view() == QuickView::WifiPassword {
                let ch = wparam as u32;
                SUB.with(|s| {
                    let mut sub = s.borrow_mut();
                    if ch == 8 {
                        sub.pw_input.pop();
                        sub.pw_error.clear();
                    } else if ch >= 32 && ch < 127 && sub.pw_input.len() < 63 {
                        if let Some(c) = char::from_u32(ch) {
                            sub.pw_input.push(c);
                            sub.pw_error.clear();
                        }
                    }
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            0
        }
        WM_MOUSEMOVE => {
            let (x, y) = point(lparam);
            try_with_state(|st| on_mouse_move(st, x, y));
            let mut tme: TRACKMOUSEEVENT = std::mem::zeroed();
            tme.cbSize = std::mem::size_of::<TRACKMOUSEEVENT>() as u32;
            tme.dwFlags = TME_LEAVE;
            tme.hwndTrack = hwnd;
            TrackMouseEvent(&mut tme);
            0
        }
        WM_MOUSELEAVE => {
            try_with_state(|st| {
                if st.quick.hover != HOVER_NONE && st.quick.drag == DRAG_NONE {
                    st.quick.hover = HOVER_NONE;
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
            });
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = point(lparam);
            let action = try_with_state(|st| on_left_down(st, x, y));
            match action {
                Some(QuickAction::Settings) => {
                    try_with_state(|st| hide(st));
                    open_settings(None);
                }
                Some(QuickAction::OpenUri(uri)) => {
                    try_with_state(|st| hide(st));
                    open_uri(uri);
                }
                _ => {}
            }
            0
        }
        WM_RBUTTONDOWN => {
            let (x, y) = point(lparam);
            let uri = try_with_state(|st| on_right_down(st, x, y)).flatten();
            if let Some(u) = uri {
                try_with_state(|st| hide(st));
                open_uri(u);
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = (((wparam >> 16) & 0xFFFF) as u16 as i16) as i32;
            try_with_state(|st| {
                if current_view() == QuickView::Main {
                    step_volume(st, delta);
                } else {
                    scroll_sub(st, delta);
                }
            });
            0
        }
        WM_LBUTTONUP => {
            try_with_state(|st| on_left_up(st));
            0
        }
        WM_CAPTURECHANGED => {
            try_with_state(|st| {
                if st.quick.drag != DRAG_NONE {
                    st.quick.drag = DRAG_NONE;
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
            });
            0
        }
        WM_SETCURSOR => {
            let hand = try_with_state(|st| st.quick.hover != HOVER_NONE).unwrap_or(false);
            if hand {
                SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                1
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_KEYDOWN => {
            let vk = wparam as u16;
            if current_view() == QuickView::WifiPassword {
                if vk == VK_RETURN {
                    submit_wifi_password(hwnd);
                    return 0;
                }
                if vk == VK_ESCAPE {
                    try_with_state(|st| enter_view(st, QuickView::Wifi));
                    return 0;
                }
            }
            if vk == VK_ESCAPE {
                try_with_state(|st| {
                    if current_view() != QuickView::Main {
                        enter_view(st, QuickView::Main);
                    } else {
                        hide(st);
                    }
                });
            }
            0
        }
        WM_ACTIVATE => {
            let active = (wparam as u32 & 0xFFFF) != 0;
            if !active {
                try_with_state(|st| hide_external(st));
            }
            0
        }
        WM_CLOSE => {
            try_with_state(|st| hide(st));
            0
        }
        WM_DESTROY => {
            try_with_state(|st| {
                st.quick.visible = false;
                st.quick.hwnd = null_mut();
            });
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn point(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam as u32 & 0xFFFF) as i32 as i16 as i32;
    let y = ((lparam as u32 >> 16) & 0xFFFF) as i32 as i16 as i32;
    (x, y)
}

fn point_in(rect: &RECT, x: i32, y: i32) -> bool {
    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
}

fn scale_of(st: &AppState) -> f64 {
    st.bars
        .get(st.quick.bar)
        .map(|b| b.scale)
        .unwrap_or(1.0)
        .max(0.5)
}

fn empty_rect() -> RECT {
    RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    }
}

fn panel_height(scale: f64, show_bright: bool, show_volume: bool) -> i32 {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    // Header (34) + top pad (20) + 2 rows of (48 tile + 34 two-line caption) + row gap + sliders
    // + footer.
    let mut h = 54 + 82 + 12 + 82 + 16;
    if show_bright {
        h += 40 + 10;
    }
    if show_volume {
        h += 40 + 14;
    }
    // 1 px divider + 48 px footer bar
    h += 1 + 48;
    px(h)
}

fn track_of(scale: f64, row: &RECT, right_reserve: i32) -> RECT {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let cy = (row.top + row.bottom) / 2;
    RECT {
        left: row.left + px(42),
        top: cy - px(2),
        right: row.right - px(right_reserve),
        bottom: cy + px(2),
    }
}

fn compute_layout(width: i32, scale: f64, show_bright: bool, show_volume: bool) -> Layout {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let margin = px(20);
    let col_gap = px(12);
    let row_gap = px(12);
    let tile_h = px(48);
    // Two caption lines under every tile: the action name and, where Windows
    // shows one, the current state (network name, "Not connected", ...).
    let label_h = px(34);
    let tile_w = ((width - margin * 2 - col_gap * 2) / 3).max(px(64));

    let mut tiles = [empty_rect(); TILE_COUNT];
    let mut tile_labels = [empty_rect(); TILE_COUNT];
    let mut tile_sub = [empty_rect(); TILE_COUNT];
    for i in 0..TILE_COUNT {
        let col = (i % 3) as i32;
        let row = (i / 3) as i32;
        let left = margin + col * (tile_w + col_gap);
        let top = px(54) + row * (tile_h + label_h + row_gap);
        tiles[i] = RECT {
            left,
            top,
            right: left + tile_w,
            bottom: top + tile_h,
        };
        tile_labels[i] = RECT {
            left: left - px(4),
            top: top + tile_h + px(4),
            right: left + tile_w + px(4),
            bottom: top + tile_h + px(20),
        };
        tile_sub[i] = RECT {
            left: left - px(4),
            top: top + tile_h + px(20),
            right: left + tile_w + px(4),
            bottom: top + tile_h + px(36),
        };
    }

    let mut y = px(54) + (tile_h + label_h) * 2 + row_gap + px(16);
    let row_h = px(40);

    let mut bright = empty_rect();
    let mut bright_track = empty_rect();
    if show_bright {
        bright = RECT {
            left: margin,
            top: y,
            right: width - margin,
            bottom: y + row_h,
        };
        bright_track = track_of(scale, &bright, 10);
        y += row_h + px(10);
    }

    let mut volume = empty_rect();
    let mut volume_mute = empty_rect();
    let mut volume_track = empty_rect();
    let mut sound_out = empty_rect();
    if show_volume {
        volume = RECT {
            left: margin,
            top: y,
            right: width - margin,
            bottom: y + row_h,
        };
        volume_mute = RECT {
            left: volume.left,
            top: volume.top + px(4),
            right: volume.left + px(32),
            bottom: volume.bottom - px(4),
        };
        sound_out = RECT {
            left: volume.right - px(32),
            top: volume.top + px(4),
            right: volume.right,
            bottom: volume.bottom - px(4),
        };
        volume_track = track_of(scale, &volume, 42);
        y += row_h + px(14);
    }

    let divider_y = y;
    let footer_top = divider_y + 1;
    let footer_h = px(48);
    // Windows 11's footer ends with a gear icon and the "All settings" label.
    let btn = px(22);
    let settings = RECT {
        left: width - margin - btn,
        top: footer_top + (footer_h - btn) / 2,
        right: width - margin,
        bottom: footer_top + (footer_h + btn) / 2,
    };
    let settings_label = RECT {
        left: settings.left - px(74),
        top: footer_top,
        right: settings.left - px(6),
        bottom: footer_top + footer_h,
    };
    let footer_text = RECT {
        left: margin + px(2),
        top: footer_top,
        right: settings_label.left - px(8),
        bottom: footer_top + footer_h,
    };

    Layout {
        tiles,
        tile_labels,
        tile_sub,
        bright,
        bright_track,
        volume,
        volume_mute,
        volume_track,
        sound_out,
        divider_y,
        settings,
        settings_label,
        footer_text,
    }
}

unsafe fn layout_for(hwnd: HWND, st: &AppState) -> Option<(i32, i32, Layout)> {
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut client);
    let width = client.right - client.left;
    let height = client.bottom - client.top;
    if width <= 0 || height <= 0 {
        return None;
    }
    Some((
        width,
        height,
        compute_layout(width, scale_of(st), st.quick.brightness_ok, st.quick.audio_ok),
    ))
}

fn split_right_rect(tile: &RECT) -> RECT {
    let w = (tile.right - tile.left) / 2;
    RECT {
        left: tile.left + w,
        top: tile.top,
        right: tile.right,
        bottom: tile.bottom,
    }
}

fn hit(lay: &Layout, st: &AppState, x: i32, y: i32) -> i32 {
    for i in 0..TILE_COUNT {
        if point_in(&lay.tiles[i], x, y) {
            if i == 0 && point_in(&split_right_rect(&lay.tiles[0]), x, y) {
                return HOVER_WIFI_MORE;
            }
            if i == 1 && point_in(&split_right_rect(&lay.tiles[1]), x, y) {
                return HOVER_BT_MORE;
            }
            return i as i32;
        }
    }
    if st.quick.brightness_ok && point_in(&lay.bright, x, y) {
        return HOVER_BRIGHT;
    }
    if st.quick.audio_ok {
        if point_in(&lay.volume_mute, x, y) {
            return HOVER_MUTE;
        }
        if point_in(&lay.sound_out, x, y) {
            return HOVER_SOUND_OUT;
        }
        if point_in(&lay.volume, x, y) {
            return HOVER_VOLUME;
        }
    }
    if point_in(&lay.settings, x, y) || point_in(&lay.settings_label, x, y) {
        return HOVER_SETTINGS;
    }
    HOVER_NONE
}

fn slider_value(track: &RECT, x: i32) -> f32 {
    let w = (track.right - track.left).max(1);
    ((x - track.left) as f32 / w as f32).clamp(0.0, 1.0)
}

unsafe fn repaint_bars(st: &AppState) {
    for bar in &st.bars {
        if !bar.hwnd.is_null() {
            InvalidateRect(bar.hwnd, null_mut(), FALSE);
        }
    }
}

unsafe fn apply_slider(st: &mut AppState, brightness: bool, v: f32) {
    if brightness {
        st.quick.brightness = v;
        set_brightness(v, st.quick.bright_min, st.quick.bright_max);
    } else {
        st.quick.volume = v;
        if st.quick.muted {
            set_audio_mute(false);
            st.quick.muted = false;
        }
        set_audio_volume(v);
        repaint_bars(st);
    }
    InvalidateRect(st.quick.hwnd, null_mut(), FALSE);
}

/// Toggle master mute immediately and repaint Quick Settings + all bars.
pub unsafe fn toggle_mute(st: &mut AppState) {
    let (_, muted, ok) = read_audio();
    if !ok {
        return;
    }
    let next = !muted;
    set_audio_mute(next);
    st.quick.audio_ok = true;
    st.quick.muted = next;
    repaint_bars(st);
    if st.quick.visible && !st.quick.hwnd.is_null() {
        InvalidateRect(st.quick.hwnd, null_mut(), FALSE);
    }
}

unsafe fn on_right_down(st: &AppState, x: i32, y: i32) -> Option<&'static str> {
    let (_, _, lay) = layout_for(st.quick.hwnd, st)?;
    for i in 0..TILE_COUNT {
        if point_in(&lay.tiles[i], x, y) {
            return Some(match i {
                0 => {
                    if st.quick.wifi_available {
                        "ms-settings:network-wifi"
                    } else {
                        "ms-settings:network-ethernet"
                    }
                }
                1 => "ms-settings:bluetooth",
                2 => "ms-settings:network-airplanemode",
                3 => "ms-settings:powersleep",
                4 => "ms-settings:nightlight",
                _ => "ms-settings:quiethours",
            });
        }
    }
    if st.quick.audio_ok && point_in(&lay.volume, x, y) {
        return Some("ms-settings:sound");
    }
    None
}

/// Adjust master volume in 4% steps from a mouse-wheel scroll.
pub unsafe fn step_volume(st: &mut AppState, delta: i32) {
    let (vol, muted, ok) = read_audio();
    if !ok {
        return;
    }
    let dir = if delta > 0 { 1.0f32 } else { -1.0f32 };
    let next = (vol + dir * 0.04).clamp(0.0, 1.0);
    st.quick.audio_ok = true;
    st.quick.volume = next;
    if muted && delta > 0 {
        set_audio_mute(false);
        st.quick.muted = false;
    } else {
        st.quick.muted = muted;
    }
    set_audio_volume(next);
    if st.quick.visible && !st.quick.hwnd.is_null() {
        InvalidateRect(st.quick.hwnd, null_mut(), FALSE);
    } else if let Some(bar) = st.bars.first() {
        crate::osd::show(st.quick.volume, st.quick.muted, &bar.rc_shown, bar.scale);
    }
    repaint_bars(st);
}

/// True when Windows 11's native Quick Settings panel is currently open.
pub unsafe fn is_native_open() -> bool {
    let cc = FindWindowW(wide("ControlCenterWindow").as_ptr(), null_mut());
    !cc.is_null() && IsWindowVisible(cc) != 0
}

pub fn toggle(st: &mut AppState, bar_index: usize) {
    unsafe {
        if st.quick.hwnd.is_null() {
            return;
        }
        if st.quick.visible {
            hide(st);
            return;
        }
        let now = GetTickCount64();
        if st.quick.hidden_at != 0 && now.saturating_sub(st.quick.hidden_at) < 300 {
            st.quick.hidden_at = 0;
            return;
        }
        st.quick.hidden_at = 0;
        show(st, bar_index);
    }
}

pub fn hide(st: &mut AppState) {
    if st.quick.visible {
        unsafe {
            ShowWindow(st.quick.hwnd, SW_HIDE);
        }
        st.quick.visible = false;
    }
    st.quick.hover = HOVER_NONE;
    st.quick.drag = DRAG_NONE;
}

fn hide_external(st: &mut AppState) {
    if st.quick.visible {
        hide(st);
        st.quick.hidden_at = unsafe { GetTickCount64() };
    }
}

#[allow(dead_code)]
pub unsafe fn show(st: &mut AppState, bar_index: usize) {
    if bar_index >= st.bars.len() {
        return;
    }
    crate::widgets::hide(st);
    crate::search::hide(st);
    crate::start::hide(st);
    crate::flyout::hide(st);
    crate::tray::dismiss(st);
    crate::jump::dismiss(st);
    refresh_state(st);
    let ssid = current_ssid();
    SUB.with(|s| {
        let mut sub = s.borrow_mut();
        sub.view = QuickView::Main;
        sub.scroll = 0;
        sub.ssid = ssid;
    });
    st.quick.bar = bar_index;
    st.quick.hover = HOVER_NONE;
    st.quick.drag = DRAG_NONE;
    st.quick.visible = true;

    let scale = st.bars[bar_index].scale.max(0.5);
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let bar_rect = st.bars[bar_index].rc_shown;
    let work = st.bars[bar_index].rc_work;

    let width = px(PANEL_WIDTH);
    let height = panel_height(scale, st.quick.brightness_ok, st.quick.audio_ok);
    let right = work.right - px(12);
    let mut x = right - width;
    let min_x = work.left + px(8);
    let max_x = work.right - width - px(8);
    if max_x >= min_x {
        x = x.clamp(min_x, max_x);
    }
    let mut y = if st.menubar_mode {
        work.top + px(8)
    } else {
        bar_rect.top - height - px(12)
    };
    if y < work.top + px(8) {
        y = work.top + px(8);
    }

    crate::util::round_window_smooth(st.quick.hwnd, false);
    SetWindowPos(st.quick.hwnd, HWND_TOPMOST, x, y, width, height, SWP_SHOWWINDOW);
    ShowWindow(st.quick.hwnd, SW_SHOW);
    SetForegroundWindow(st.quick.hwnd);
    SetFocus(st.quick.hwnd);
    InvalidateRect(st.quick.hwnd, null_mut(), FALSE);
}

pub fn refresh_audio(st: &mut AppState) {
    let old_vol = st.quick.volume;
    let old_muted = st.quick.muted;
    let (vol, muted, audio_ok) = unsafe { read_audio() };
    st.quick.audio_ok = audio_ok;
    if audio_ok {
        st.quick.volume = vol;
        st.quick.muted = muted;
        let icon_changed = (old_muted != muted)
            || ((old_vol <= 0.001) != (vol <= 0.001));
        if icon_changed {
            unsafe {
                repaint_bars(st);
            }
        }
        let vol_changed = (old_vol - vol).abs() > 0.005 || old_muted != muted;
        if st.quick.visible && vol_changed {
            unsafe {
                InvalidateRect(st.quick.hwnd, null_mut(), FALSE);
            }
        } else if !st.quick.visible && vol_changed {
            // Windows 11 pops the volume OSD for every level change, including
            // the first one coming up from silence.
            if let Some(bar) = st.bars.first() {
                unsafe {
                    crate::osd::show(vol, muted, &bar.rc_shown, bar.scale);
                }
            }
        }
    }
}

pub fn refresh_state(st: &mut AppState) {
    let (vol, muted, audio_ok) = unsafe { read_audio() };
    st.quick.audio_ok = audio_ok;
    if audio_ok {
        st.quick.volume = vol;
        st.quick.muted = muted;
    }
    let (wifi_available, wifi_on) = read_wifi();
    st.quick.wifi_available = wifi_available;
    st.quick.wifi_on = wifi_on;
    let (bright_ok, bright, bmin, bmax) = read_brightness();
    st.quick.brightness_ok = bright_ok;
    if bright_ok {
        st.quick.brightness = bright;
        st.quick.bright_min = bmin;
        st.quick.bright_max = bmax;
    }
    AIRPLANE_ON.store(read_airplane_mode(), std::sync::atomic::Ordering::Relaxed);
    refresh_bluetooth_async(st.quick.hwnd);
    refresh_battery(st);
}

fn refresh_bluetooth_async(hwnd: HWND) {
    let hw = hwnd as usize;
    std::thread::spawn(move || {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let script = "Add-Type -AssemblyName System.Runtime.WindowsRuntime; $m = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' })[0]; function Aw($t,$r){ $n=$m.MakeGenericMethod($r).Invoke($null,@($t)); $n.Wait(-1)|Out-Null; $n.Result }; [Windows.Devices.Radios.Radio,Windows.System.Devices,ContentType=WindowsRuntime]|Out-Null; $rs = Aw ([Windows.Devices.Radios.Radio]::GetRadiosAsync()) ([System.Collections.Generic.IReadOnlyList[Windows.Devices.Radios.Radio]]); $bt = $rs | Where-Object { $_.Kind -eq 'Bluetooth' } | Select-Object -First 1; if($bt){ Write-Output $bt.State }";
        if let Ok(out) = std::process::Command::new("powershell")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", script])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if txt == "On" || txt == "Off" {
                BT_ON.store(txt == "On", std::sync::atomic::Ordering::Relaxed);
                unsafe {
                    let h = hw as HWND;
                    if !h.is_null() {
                        InvalidateRect(h, null_mut(), FALSE);
                    }
                }
            }
        }
    });
}

fn set_bluetooth_async(hwnd: HWND, on: bool) {
    let hw = hwnd as usize;
    let state = if on { "On" } else { "Off" };
    std::thread::spawn(move || {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let script = format!(
            "Add-Type -AssemblyName System.Runtime.WindowsRuntime; $m = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {{ $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' }})[0]; function Aw($t,$r){{ $n=$m.MakeGenericMethod($r).Invoke($null,@($t)); $n.Wait(-1)|Out-Null; $n.Result }}; [Windows.Devices.Radios.Radio,Windows.System.Devices,ContentType=WindowsRuntime]|Out-Null; $rs = Aw ([Windows.Devices.Radios.Radio]::GetRadiosAsync()) ([System.Collections.Generic.IReadOnlyList[Windows.Devices.Radios.Radio]]); $bt = $rs | Where-Object {{ $_.Kind -eq 'Bluetooth' }} | Select-Object -First 1; if($bt){{ $null = Aw ($bt.SetStateAsync([Windows.Devices.Radios.RadioState]::{})) ([Windows.Devices.Radios.RadioAccessStatus]); Write-Output $bt.State }}",
            state
        );
        if let Ok(out) = std::process::Command::new("powershell")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if txt == "On" || txt == "Off" {
                BT_ON.store(txt == "On", std::sync::atomic::Ordering::Relaxed);
                unsafe {
                    let h = hw as HWND;
                    if !h.is_null() {
                        InvalidateRect(h, null_mut(), FALSE);
                    }
                }
            }
        }
    });
}

fn set_energy_saver_async(saver: bool) {
    std::thread::spawn(move || {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // Standard Windows Power Saver / Balanced scheme GUIDs.
        let guid = if saver {
            "a1841308-3541-4fab-bc81-f71556f20b4a"
        } else {
            "381b4222-f694-41f0-9685-ff5bb260df2e"
        };
        let _ = std::process::Command::new("powercfg")
            .args(["/setactive", guid])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    });
}

fn read_airplane_mode() -> bool {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
    };
    unsafe {
        let mut hkey: HKEY = null_mut();
        let sub = wide("SYSTEM\\CurrentControlSet\\Control\\RadioManagement\\SystemRadioState");
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, sub.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return false;
        }
        let mut val: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        let ok = RegQueryValueExW(
            hkey,
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut val as *mut u32 as *mut u8,
            &mut size,
        ) == 0;
        RegCloseKey(hkey);
        ok && val != 0
    }
}

pub fn refresh_battery(st: &mut AppState) {
    let old_pct = st.quick.battery_percent;
    let old_ch = st.quick.battery_charging;
    let mut sps: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetSystemPowerStatus(&mut sps) } != 0;
    if ok {
        // BatteryFlag 128: no system battery; BatteryLifePercent 255: unknown.
        if sps.BatteryFlag & 128 != 0 || sps.BatteryLifePercent == 255 {
            st.quick.battery_percent = -1;
            st.quick.battery_charging = false;
            HAS_BATTERY.store(false, std::sync::atomic::Ordering::Relaxed);
        } else {
            st.quick.battery_percent = sps.BatteryLifePercent as i32;
            st.quick.battery_charging = sps.BatteryFlag & 8 != 0;
            HAS_BATTERY.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    } else {
        st.quick.battery_percent = -1;
        st.quick.battery_charging = false;
        HAS_BATTERY.store(false, std::sync::atomic::Ordering::Relaxed);
    }
    if (old_pct != st.quick.battery_percent || old_ch != st.quick.battery_charging)
        && !st.quick.hwnd.is_null()
    {
        unsafe {
            InvalidateRect(st.quick.hwnd, null_mut(), FALSE);
        }
    }
}

unsafe fn resize_for_view(st: &AppState, view: QuickView) {
    let Some(bar) = st.bars.get(st.quick.bar) else {
        return;
    };
    let scale = bar.scale.max(0.5);
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let width = px(PANEL_WIDTH);
    let height = match view {
        QuickView::Main => panel_height(scale, st.quick.brightness_ok, st.quick.audio_ok),
        QuickView::Wifi => px(360),
        QuickView::WifiPassword => px(252),
        QuickView::Bluetooth => px(290),
        QuickView::Sound => px(320),
    };
    let bar_rect = bar.rc_shown;
    let work = bar.rc_work;
    let right = work.right - px(12);
    let mut x = right - width;
    let min_x = work.left + px(8);
    let max_x = work.right - width - px(8);
    if max_x >= min_x {
        x = x.clamp(min_x, max_x);
    }
    let mut y = if st.menubar_mode {
        work.top + px(8)
    } else {
        bar_rect.top - height - px(12)
    };
    if y < work.top + px(8) {
        y = work.top + px(8);
    }
    crate::util::round_window_smooth(st.quick.hwnd, false);
    SetWindowPos(
        st.quick.hwnd,
        HWND_TOPMOST,
        x,
        y,
        width,
        height,
        SWP_SHOWWINDOW | SWP_NOACTIVATE,
    );
    InvalidateRect(st.quick.hwnd, null_mut(), FALSE);
}

unsafe fn enter_view(st: &mut AppState, view: QuickView) {
    SUB.with(|s| {
        let mut sub = s.borrow_mut();
        sub.view = view;
        sub.scroll = 0;
        match view {
            QuickView::Wifi => {
                sub.wifi_list = scan_wifi();
            }
            QuickView::Bluetooth => {
                sub.bt_list = scan_bluetooth();
            }
            QuickView::Sound => {
                sub.audio_list = scan_audio_outputs();
            }
            QuickView::Main | QuickView::WifiPassword => {}
        }
    });
    st.quick.hover = HOVER_NONE;
    st.quick.drag = DRAG_NONE;
    resize_for_view(st, view);
}

unsafe fn scroll_sub(st: &AppState, delta: i32) {
    let step = if delta > 0 { -1 } else { 1 };
    let changed = SUB.with(|s| {
        let mut sub = s.borrow_mut();
        let count = match sub.view {
            QuickView::Wifi => sub.wifi_list.len() as i32,
            QuickView::Bluetooth => sub.bt_list.len() as i32,
            QuickView::Sound => sub.audio_list.len() as i32,
            QuickView::Main | QuickView::WifiPassword => 0,
        };
        let max_scroll = (count - 4).max(0);
        let next = (sub.scroll + step).clamp(0, max_scroll);
        if next != sub.scroll {
            sub.scroll = next;
            true
        } else {
            false
        }
    });
    if changed {
        InvalidateRect(st.quick.hwnd, null_mut(), FALSE);
    }
}

fn sub_hit(view: QuickView, width: i32, height: i32, scale: f64, x: i32, y: i32) -> i32 {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let back_rc = RECT {
        left: px(12),
        top: px(10),
        right: px(44),
        bottom: px(42),
    };
    if point_in(&back_rc, x, y) {
        return HOVER_SUB_BACK;
    }
    if view == QuickView::WifiPassword {
        let cancel_rc = RECT {
            left: px(20),
            top: height - px(52),
            right: width / 2 - px(6),
            bottom: height - px(16),
        };
        let connect_rc = RECT {
            left: width / 2 + px(6),
            top: height - px(52),
            right: width - px(20),
            bottom: height - px(16),
        };
        if point_in(&connect_rc, x, y) {
            return HOVER_PW_CONNECT;
        }
        if point_in(&cancel_rc, x, y) {
            return HOVER_PW_CANCEL;
        }
        return HOVER_NONE;
    }
    if view == QuickView::Wifi || view == QuickView::Bluetooth {
        let tog_rc = RECT {
            left: width - px(62),
            top: px(14),
            right: width - px(18),
            bottom: px(38),
        };
        if point_in(&tog_rc, x, y) {
            return if view == QuickView::Wifi {
                HOVER_SUB_WIFI_TOGGLE
            } else {
                HOVER_SUB_BT_TOGGLE
            };
        }
    }
    let footer_top = height - px(44);
    if y >= footer_top {
        return HOVER_SUB_MORE;
    }
    let list_top = px(56);
    let list_bot = footer_top - px(6);
    if y >= list_top && y < list_bot {
        let row_h = px(48);
        let (scroll, count) = SUB.with(|s| {
            let sub = s.borrow();
            let c = match view {
                QuickView::Wifi => sub.wifi_list.len(),
                QuickView::Bluetooth => sub.bt_list.len(),
                QuickView::Sound => sub.audio_list.len(),
                QuickView::Main | QuickView::WifiPassword => 0,
            };
            (sub.scroll, c)
        });
        let idx = ((y - list_top) / row_h) + scroll;
        if idx >= 0 && (idx as usize) < count {
            return idx;
        }
    }
    HOVER_NONE
}

pub unsafe fn on_mouse_move(st: &mut AppState, x: i32, y: i32) {
    let hwnd = st.quick.hwnd;
    let Some((width, height, lay)) = layout_for(hwnd, st) else {
        return;
    };
    let view = current_view();
    if view != QuickView::Main {
        let h = sub_hit(view, width, height, scale_of(st), x, y);
        if h != st.quick.hover {
            st.quick.hover = h;
            InvalidateRect(hwnd, null_mut(), FALSE);
        }
        return;
    }
    if st.quick.drag != DRAG_NONE {
        let brightness = st.quick.drag == DRAG_BRIGHT;
        if brightness && !st.quick.brightness_ok {
            return;
        }
        if !brightness && !st.quick.audio_ok {
            return;
        }
        let track = if brightness {
            lay.bright_track
        } else {
            lay.volume_track
        };
        if track.right > track.left {
            let v = slider_value(&track, x);
            apply_slider(st, brightness, v);
        }
        return;
    }
    let h = hit(&lay, st, x, y);
    if h != st.quick.hover {
        st.quick.hover = h;
        InvalidateRect(hwnd, null_mut(), FALSE);
    }
}

pub unsafe fn on_left_down(st: &mut AppState, x: i32, y: i32) -> QuickAction {
    let hwnd = st.quick.hwnd;
    let Some((width, height, lay)) = layout_for(hwnd, st) else {
        return QuickAction::None;
    };
    let view = current_view();
    if view != QuickView::Main {
        let h = sub_hit(view, width, height, scale_of(st), x, y);
        match h {
            HOVER_SUB_BACK => {
                if view == QuickView::WifiPassword {
                    enter_view(st, QuickView::Wifi);
                } else {
                    enter_view(st, QuickView::Main);
                }
            }
            HOVER_PW_CANCEL => {
                enter_view(st, QuickView::Wifi);
            }
            HOVER_PW_CONNECT => {
                submit_wifi_password(hwnd);
            }
            HOVER_SUB_WIFI_TOGGLE => {
                if st.quick.wifi_available {
                    let target = !st.quick.wifi_on;
                    if set_wifi(target) {
                        st.quick.wifi_on = target;
                    }
                    SUB.with(|s| {
                        s.borrow_mut().wifi_list = scan_wifi();
                    });
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
            }
            HOVER_SUB_BT_TOGGLE => {
                let next = !BT_ON.load(std::sync::atomic::Ordering::Relaxed);
                BT_ON.store(next, std::sync::atomic::Ordering::Relaxed);
                set_bluetooth_async(hwnd, next);
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            HOVER_SUB_MORE => {
                return QuickAction::OpenUri(match view {
                    QuickView::Wifi => {
                        if st.quick.wifi_available {
                            "ms-settings:network-wifi"
                        } else {
                            "ms-settings:network-ethernet"
                        }
                    }
                    QuickView::Bluetooth => "ms-settings:bluetooth",
                    QuickView::Sound => "ms-settings:sound",
                    QuickView::Main | QuickView::WifiPassword => "ms-settings:",
                });
            }
            idx if idx >= 0 => match view {
                QuickView::Wifi => {
                    let info = SUB.with(|s| {
                        s.borrow()
                            .wifi_list
                            .get(idx as usize)
                            .map(|w| (w.ssid.clone(), w.connected))
                    });
                    if let Some((name, connected)) = info {
                        if connected {
                            disconnect_wifi_async(hwnd);
                        } else {
                            if let Ok(mut g) = wifi_connecting().lock() {
                                *g = name.clone();
                            }
                            connect_wifi_async(hwnd, name);
                        }
                        InvalidateRect(hwnd, null_mut(), FALSE);
                    }
                }
                QuickView::Bluetooth => {
                    let name = SUB.with(|s| s.borrow().bt_list.get(idx as usize).map(|b| b.name.clone()));
                    if let Some(dev_name) = name {
                        if let Ok(mut g) = bt_connecting().lock() {
                            *g = dev_name.clone();
                        }
                        connect_bt_async(hwnd, dev_name);
                        InvalidateRect(hwnd, null_mut(), FALSE);
                    }
                }
                QuickView::Sound => {
                    let id = SUB.with(|s| s.borrow().audio_list.get(idx as usize).map(|a| a.id.clone()));
                    if let Some(dev_id) = id {
                        set_default_audio(&dev_id);
                        SUB.with(|s| {
                            s.borrow_mut().audio_list = scan_audio_outputs();
                        });
                        refresh_audio(st);
                        InvalidateRect(hwnd, null_mut(), FALSE);
                    }
                }
                QuickView::Main | QuickView::WifiPassword => {}
            },
            _ => {}
        }
        return QuickAction::None;
    }
    let h = hit(&lay, st, x, y);
    match h {
        HOVER_WIFI_MORE => {
            enter_view(st, QuickView::Wifi);
        }
        HOVER_BT_MORE => {
            enter_view(st, QuickView::Bluetooth);
        }
        0 => {
            if st.quick.wifi_available {
                let target = !st.quick.wifi_on;
                if set_wifi(target) {
                    st.quick.wifi_on = target;
                }
                InvalidateRect(hwnd, null_mut(), FALSE);
            } else {
                enter_view(st, QuickView::Wifi);
            }
        }
        1 => {
            let next = !BT_ON.load(std::sync::atomic::Ordering::Relaxed);
            BT_ON.store(next, std::sync::atomic::Ordering::Relaxed);
            set_bluetooth_async(hwnd, next);
            InvalidateRect(hwnd, null_mut(), FALSE);
        }
        2 => return QuickAction::OpenUri("ms-settings:network-airplanemode"),
        3 => {
            let next = !ENERGY_SAVER_ON.load(std::sync::atomic::Ordering::Relaxed);
            ENERGY_SAVER_ON.store(next, std::sync::atomic::Ordering::Relaxed);
            set_energy_saver_async(next);
            InvalidateRect(hwnd, null_mut(), FALSE);
        }
        4 => {
            let next = !NIGHT_LIGHT_ON.load(std::sync::atomic::Ordering::Relaxed);
            NIGHT_LIGHT_ON.store(next, std::sync::atomic::Ordering::Relaxed);
            InvalidateRect(hwnd, null_mut(), FALSE);
        }
        5 => {
            // Windows 11's Accessibility tile opens the accessibility
            // settings; the notification centre owns the Do Not Disturb
            // toggle.
            return QuickAction::OpenUri("ms-settings:easeofaccess");
        }
        HOVER_MUTE => {
            if st.quick.audio_ok {
                let mute = !st.quick.muted;
                set_audio_mute(mute);
                st.quick.muted = mute;
                repaint_bars(st);
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
        }
        HOVER_SOUND_OUT => {
            enter_view(st, QuickView::Sound);
        }
        HOVER_BRIGHT => {
            if st.quick.brightness_ok {
                st.quick.drag = DRAG_BRIGHT;
                SetCapture(hwnd);
                let v = slider_value(&lay.bright_track, x);
                apply_slider(st, true, v);
            }
        }
        HOVER_VOLUME => {
            if st.quick.audio_ok {
                st.quick.drag = DRAG_VOLUME;
                SetCapture(hwnd);
                let v = slider_value(&lay.volume_track, x);
                apply_slider(st, false, v);
            }
        }
        HOVER_SETTINGS => return QuickAction::Settings,
        _ => {}
    }
    QuickAction::None
}

pub unsafe fn on_left_up(st: &mut AppState) {
    if st.quick.drag != DRAG_NONE {
        ReleaseCapture();
        st.quick.drag = DRAG_NONE;
        InvalidateRect(st.quick.hwnd, null_mut(), FALSE);
    }
}

// ---------------------------------------------------------------------------
// Core Audio: master volume and mute of the default render endpoint.
// ---------------------------------------------------------------------------

const CLSID_MM_DEVICE_ENUMERATOR: GUID = GUID {
    data1: 0xBCDE0395,
    data2: 0xE52F,
    data3: 0x467C,
    data4: [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E],
};
const IID_IMM_DEVICE_ENUMERATOR: GUID = GUID {
    data1: 0xA95664D2,
    data2: 0x9614,
    data3: 0x4F35,
    data4: [0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6],
};
const IID_IAUDIO_ENDPOINT_VOLUME: GUID = GUID {
    data1: 0x5CDF2C82,
    data2: 0x841E,
    data3: 0x4546,
    data4: [0x97, 0x22, 0x0C, 0xF7, 0x40, 0x78, 0x22, 0x9A],
};
const CLSCTX_ALL: u32 = 23;

type ReleaseFn = unsafe extern "system" fn(*mut core::ffi::c_void) -> u32;
type GetDefaultEndpointFn = unsafe extern "system" fn(
    *mut core::ffi::c_void,
    u32,
    u32,
    *mut *mut core::ffi::c_void,
) -> HRESULT;
type ActivateFn = unsafe extern "system" fn(
    *mut core::ffi::c_void,
    *const GUID,
    u32,
    *mut core::ffi::c_void,
    *mut *mut core::ffi::c_void,
) -> HRESULT;
type GetScalarFn = unsafe extern "system" fn(*mut core::ffi::c_void, *mut f32) -> HRESULT;
type SetScalarFn =
    unsafe extern "system" fn(*mut core::ffi::c_void, f32, *mut GUID) -> HRESULT;
type GetMuteFn = unsafe extern "system" fn(*mut core::ffi::c_void, *mut i32) -> HRESULT;
type SetMuteFn = unsafe extern "system" fn(*mut core::ffi::c_void, i32, *mut GUID) -> HRESULT;

thread_local! {
    static COM_READY: Cell<bool> = Cell::new(false);
    static CACHED_EP: Cell<*mut core::ffi::c_void> = Cell::new(null_mut());
    static CACHED_EP_AGE: Cell<u32> = Cell::new(0);
}

unsafe fn vtable_entry<T: Copy>(obj: *mut core::ffi::c_void, index: usize) -> T {
    let table = *(obj as *const *const *const core::ffi::c_void);
    let slot = *table.add(index);
    std::mem::transmute_copy::<*const core::ffi::c_void, T>(&slot)
}

unsafe fn release(obj: *mut core::ffi::c_void) {
    if !obj.is_null() {
        let f: ReleaseFn = vtable_entry(obj, 2);
        f(obj);
    }
}

unsafe fn endpoint_volume() -> *mut core::ffi::c_void {
    COM_READY.with(|ready| {
        if !ready.get() {
            ready.set(true);
            let _ = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        }
    });
    let mut enumerator: *mut core::ffi::c_void = null_mut();
    if CoCreateInstance(
        &CLSID_MM_DEVICE_ENUMERATOR,
        null_mut(),
        CLSCTX_INPROC_SERVER,
        &IID_IMM_DEVICE_ENUMERATOR,
        &mut enumerator,
    ) != 0
        || enumerator.is_null()
    {
        return null_mut();
    }
    let get_default: GetDefaultEndpointFn = vtable_entry(enumerator, 4);
    let mut device: *mut core::ffi::c_void = null_mut();
    // eRender = 0, eConsole = 0
    let hr = get_default(enumerator, 0, 0, &mut device);
    release(enumerator);
    if hr != 0 || device.is_null() {
        return null_mut();
    }
    let activate: ActivateFn = vtable_entry(device, 3);
    let mut ep: *mut core::ffi::c_void = null_mut();
    let hr = activate(device, &IID_IAUDIO_ENDPOINT_VOLUME, CLSCTX_ALL, null_mut(), &mut ep);
    release(device);
    if hr != 0 || ep.is_null() {
        return null_mut();
    }
    ep
}

unsafe fn read_audio() -> (f32, bool, bool) {
    let ep = CACHED_EP.with(|c| {
        let cur = c.get();
        let age = CACHED_EP_AGE.with(|a| a.get());
        if !cur.is_null() && age < 15 {
            CACHED_EP_AGE.with(|a| a.set(age + 1));
            cur
        } else {
            if !cur.is_null() {
                release(cur);
            }
            let fresh = endpoint_volume();
            c.set(fresh);
            CACHED_EP_AGE.with(|a| a.set(0));
            fresh
        }
    });
    if ep.is_null() {
        return (0.5, false, false);
    }
    let get_scalar: GetScalarFn = vtable_entry(ep, 9);
    let get_mute: GetMuteFn = vtable_entry(ep, 15);
    let mut v = 0.5f32;
    let mut m = 0i32;
    let hr1 = get_scalar(ep, &mut v);
    let hr2 = get_mute(ep, &mut m);
    if hr1 != 0 && hr2 != 0 {
        CACHED_EP.with(|c| {
            release(c.get());
            c.set(null_mut());
        });
        CACHED_EP_AGE.with(|a| a.set(0));
        return (0.5, false, false);
    }
    (v.clamp(0.0, 1.0), m != 0, true)
}

unsafe fn set_audio_volume(v: f32) {
    let ep = endpoint_volume();
    if ep.is_null() {
        return;
    }
    let set_scalar: SetScalarFn = vtable_entry(ep, 7);
    let _ = set_scalar(ep, v.clamp(0.0, 1.0), null_mut());
    release(ep);
}

unsafe fn set_audio_mute(mute: bool) {
    let ep = endpoint_volume();
    if ep.is_null() {
        return;
    }
    let set_mute: SetMuteFn = vtable_entry(ep, 14);
    let _ = set_mute(ep, if mute { 1 } else { 0 }, null_mut());
    release(ep);
}

// ---------------------------------------------------------------------------
// Wi-Fi radio state through the native WLAN API.
// ---------------------------------------------------------------------------

fn read_wifi() -> (bool, bool) {
    unsafe {
        let mut handle: HANDLE = null_mut();
        let mut negotiated = 0u32;
        if WlanOpenHandle(2, std::ptr::null(), &mut negotiated, &mut handle) != 0
            || handle.is_null()
        {
            return (false, false);
        }
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = null_mut();
        if WlanEnumInterfaces(handle, std::ptr::null(), &mut list) != 0 || list.is_null() {
            WlanCloseHandle(handle, std::ptr::null());
            return (false, false);
        }
        let count = (*list).dwNumberOfItems as usize;
        if count == 0 {
            WlanFreeMemory(list as *const _);
            WlanCloseHandle(handle, std::ptr::null());
            return (false, false);
        }
        let info_ptr = std::ptr::addr_of!((*list).InterfaceInfo).cast::<WLAN_INTERFACE_INFO>();
        let guid = (*info_ptr).InterfaceGuid;
        WlanFreeMemory(list as *const _);
        let on = wifi_radio_state(handle, &guid).unwrap_or(false);
        WlanCloseHandle(handle, std::ptr::null());
        (true, on)
    }
}

/// The SSID of the Wi-Fi network this machine is currently associated with.
/// Windows 11 shows it as the second line of the Wi-Fi quick-action tile.
fn current_ssid() -> String {
    unsafe {
        let mut handle: HANDLE = null_mut();
        let mut negotiated = 0u32;
        if WlanOpenHandle(2, std::ptr::null(), &mut negotiated, &mut handle) != 0
            || handle.is_null()
        {
            return String::new();
        }
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = null_mut();
        if WlanEnumInterfaces(handle, std::ptr::null(), &mut list) != 0 || list.is_null() {
            WlanCloseHandle(handle, std::ptr::null());
            return String::new();
        }
        let count = (*list).dwNumberOfItems as usize;
        let base = std::ptr::addr_of!((*list).InterfaceInfo).cast::<WLAN_INTERFACE_INFO>();
        let mut ssid = String::new();
        for i in 0..count {
            let info = &*base.add(i);
            if info.isState != wlan_interface_state_connected {
                continue;
            }
            let mut size = 0u32;
            let mut data: *mut core::ffi::c_void = null_mut();
            let mut value_type = 0i32;
            if WlanQueryInterface(
                handle,
                &info.InterfaceGuid,
                wlan_intf_opcode_current_connection,
                std::ptr::null(),
                &mut size,
                &mut data,
                &mut value_type,
            ) != 0
                || data.is_null()
            {
                continue;
            }
            let attrs = &*(data as *const WLAN_CONNECTION_ATTRIBUTES);
            let len = (attrs.wlanAssociationAttributes.dot11Ssid.uSSIDLength as usize).min(32);
            ssid = String::from_utf8_lossy(
                &attrs.wlanAssociationAttributes.dot11Ssid.ucSSID[..len],
            )
            .trim()
            .to_string();
            WlanFreeMemory(data as *const _);
            break;
        }
        WlanFreeMemory(list as *const _);
        WlanCloseHandle(handle, std::ptr::null());
        ssid
    }
}

unsafe fn wifi_radio_state(handle: HANDLE, guid: &GUID) -> Option<bool> {
    let mut size = 0u32;
    let mut data: *mut core::ffi::c_void = null_mut();
    let mut value_type = 0i32;
    if WlanQueryInterface(
        handle,
        guid,
        wlan_intf_opcode_radio_state,
        std::ptr::null(),
        &mut size,
        &mut data,
        &mut value_type,
    ) != 0
        || data.is_null()
    {
        return None;
    }
    let rs = &*(data as *const WLAN_RADIO_STATE);
    let n = (rs.dwNumberOfPhys as usize).min(64);
    let mut on = n > 0;
    for i in 0..n {
        let phy = rs.PhyRadioState[i];
        if phy.dot11SoftwareRadioState != dot11_radio_state_on
            || phy.dot11HardwareRadioState == dot11_radio_state_off
        {
            on = false;
        }
    }
    WlanFreeMemory(data as *const _);
    Some(on)
}

fn set_wifi(enabled: bool) -> bool {
    unsafe {
        let mut handle: HANDLE = null_mut();
        let mut negotiated = 0u32;
        if WlanOpenHandle(2, std::ptr::null(), &mut negotiated, &mut handle) != 0
            || handle.is_null()
        {
            return false;
        }
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = null_mut();
        if WlanEnumInterfaces(handle, std::ptr::null(), &mut list) != 0 || list.is_null() {
            WlanCloseHandle(handle, std::ptr::null());
            return false;
        }
        let count = (*list).dwNumberOfItems as usize;
        if count == 0 {
            WlanFreeMemory(list as *const _);
            WlanCloseHandle(handle, std::ptr::null());
            return false;
        }
        let info_ptr = std::ptr::addr_of!((*list).InterfaceInfo).cast::<WLAN_INTERFACE_INFO>();
        let guid = (*info_ptr).InterfaceGuid;
        WlanFreeMemory(list as *const _);

        let mut size = 0u32;
        let mut data: *mut core::ffi::c_void = null_mut();
        let mut value_type = 0i32;
        if WlanQueryInterface(
            handle,
            &guid,
            wlan_intf_opcode_radio_state,
            std::ptr::null(),
            &mut size,
            &mut data,
            &mut value_type,
        ) != 0
            || data.is_null()
        {
            WlanCloseHandle(handle, std::ptr::null());
            return false;
        }
        let rs: WLAN_RADIO_STATE = std::ptr::read(data as *const WLAN_RADIO_STATE);
        WlanFreeMemory(data as *const _);
        let n = (rs.dwNumberOfPhys as usize).min(64);
        let target = if enabled {
            dot11_radio_state_on
        } else {
            dot11_radio_state_off
        };
        // Per Microsoft docs, WlanSetInterface(wlan_intf_opcode_radio_state)
        // expects a single WLAN_PHY_RADIO_STATE (12 bytes), NOT the whole
        // WLAN_RADIO_STATE array.
        let mut any_ok = false;
        for i in 0..n {
            let mut phy = rs.PhyRadioState[i];
            phy.dot11SoftwareRadioState = target;
            let res = WlanSetInterface(
                handle,
                &guid,
                wlan_intf_opcode_radio_state,
                std::mem::size_of_val(&phy) as u32,
                &phy as *const _ as *const core::ffi::c_void,
                std::ptr::null(),
            );
            if res == 0 {
                any_ok = true;
            }
        }
        WlanCloseHandle(handle, std::ptr::null());
        any_ok
    }
}

// ---------------------------------------------------------------------------
// Monitor brightness (laptop panels and DDC/CI capable displays).
// ---------------------------------------------------------------------------

fn primary_monitor() -> HMONITOR {
    unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) }
}

fn read_brightness() -> (bool, f32, u32, u32) {
    unsafe {
        let mon = primary_monitor();
        if mon.is_null() {
            return (false, 0.5, 0, 0);
        }
        let mut min = 0u32;
        let mut cur = 0u32;
        let mut max = 0u32;
        if GetMonitorBrightness(mon, &mut min, &mut cur, &mut max) == 0 || max <= min {
            return (false, 0.5, 0, 0);
        }
        let pct = ((cur - min) as f32 / (max - min) as f32).clamp(0.0, 1.0);
        (true, pct, min, max)
    }
}

fn set_brightness(scale: f32, min: u32, max: u32) {
    unsafe {
        let mon = primary_monitor();
        if mon.is_null() || max <= min {
            return;
        }
        let val = min + ((max - min) as f32 * scale.clamp(0.0, 1.0)).round() as u32;
        let _ = SetMonitorBrightness(mon, val.min(max));
    }
}

// ---------------------------------------------------------------------------
// Painting.
// ---------------------------------------------------------------------------

unsafe fn draw_text_flags(
    dc: HDC,
    text: &str,
    rect: &mut RECT,
    font: HFONT,
    color: u32,
    flags: u32,
) {
    if text.is_empty() {
        return;
    }
    let buf = wide(text);
    let old_font = SelectObject(dc, font as HGDIOBJ);
    let old_color = SetTextColor(dc, color);
    SetBkMode(dc, TRANSPARENT as i32);
    DrawTextW(
        dc,
        buf.as_ptr(),
        buf.len() as i32 - 1,
        rect,
        flags | DT_NOPREFIX,
    );
    SelectObject(dc, old_font);
    SetTextColor(dc, old_color);
}

unsafe fn make_font(pt: i32, dpi: i32, weight: i32, face: &str) -> HFONT {
    let face_w = wide(face);
    CreateFontW(
        -(pt * dpi / 72),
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
        4, // ANTIALIASED_QUALITY — crisp grayscale AA with zero RGB fringing on dark obsidian
        DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
        face_w.as_ptr(),
    )
}

unsafe fn make_icon_font(px_h: i32) -> HFONT {
    let face_w = wide("Segoe Fluent Icons");
    CreateFontW(
        -px_h,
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
        4, // ANTIALIASED_QUALITY
        DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
        face_w.as_ptr(),
    )
}

unsafe fn draw_slider(
    canvas: &mut Canvas,
    row: &RECT,
    track: &RECT,
    icon_rect: Option<&RECT>,
    out_rect: Option<&RECT>,
    value: f32,
    glyph_id: u8,
    hover: i32,
    slider_hover: i32,
    accent: u32,
    scale: f64,
) {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let th = crate::theme::current();
    let cy = (row.top + row.bottom) / 2;

    if let Some(ir) = icon_rect {
        if hover == HOVER_MUTE {
            canvas.blend_round_rect(
                ir,
                px(4),
                rgb(255, 255, 255),
                if th.light { 0.55 } else { 0.085 },
            );
        }
        glyphs::paint(
            canvas,
            glyph_id,
            (ir.left + ir.right) / 2,
            (ir.top + ir.bottom) / 2,
            px(18),
            th.text,
        );
    } else {
        glyphs::paint(canvas, glyph_id, row.left + px(16), cy, px(18), th.text);
    }

    if let Some(orr) = out_rect {
        if hover == HOVER_SOUND_OUT {
            canvas.blend_round_rect(
                orr,
                px(4),
                rgb(255, 255, 255),
                if th.light { 0.55 } else { 0.085 },
            );
        }
        glyphs::paint(
            canvas,
            glyphs::CHEVRON_RIGHT,
            (orr.left + orr.right) / 2,
            (orr.top + orr.bottom) / 2,
            px(14),
            if hover == HOVER_SOUND_OUT { th.text } else { th.text_secondary },
        );
    }

    let aether = crate::theme::is_aether_active();
    let eff_accent = accent;
    let track_r = if aether {
        RECT { left: track.left, top: cy - px(7), right: track.right, bottom: cy + px(7) }
    } else {
        *track
    };
    let track_rad = if aether { px(7) } else { px(4) };
    let track_h = px(6).max(4);
    let track_r = RECT {
        left: track_r.left,
        top: cy - track_h / 2,
        right: track_r.right,
        bottom: cy + track_h / 2,
    };
    canvas.blend_round_rect(
        &track_r,
        track_rad,
        if th.light { rgb(120, 120, 120) } else { rgb(43, 46, 54) },
        if th.light { 0.30 } else { 1.0 },
    );
    let knob_x = track_r.left as f32 + value.clamp(0.0, 1.0) * (track_r.right - track_r.left) as f32;
    if value > 0.005 {
        let fill_r = (knob_x.round() as i32).max(track_r.left + px(4));
        let fw = (fill_r - track_r.left).max(1);
        // Silky-smooth per-pixel-column Periwinkle Blue (#6AA8FF) -> Prism Violet (#9E7BFF) gradient
        let r_cap = (track_h / 2).max(1) as f32;
        let cy_f = (track_r.top + track_r.bottom) as f32 * 0.5;
        for x in track_r.left..fill_r {
            let t = (x - track_r.left) as f32 / fw as f32;
            let col = mix(rgb(106, 168, 255), rgb(158, 123, 255), t);
            let dx_l = (track_r.left as f32 + r_cap) - (x as f32 + 0.5);
            let dx_r = (x as f32 + 0.5) - (fill_r as f32 - r_cap);
            let dx = dx_l.max(dx_r).max(0.0);
            let max_dy = (r_cap * r_cap - dx * dx).max(0.0).sqrt();
            let y0 = (cy_f - max_dy).round() as i32;
            let y1 = (cy_f + max_dy).round() as i32;
            if y1 > y0 {
                canvas.blend_vline(x, y0, y1, col, 1.0);
            }
        }
    }

    // Crisp pure-white circular thumb with soft Prism Violet halo
    let r = px(9);
    let kx = knob_x.round() as i32;
    let halo = RECT {
        left: kx - r - px(3),
        top: cy - r - px(3),
        right: kx + r + px(3),
        bottom: cy + r + px(3),
    };
    canvas.blend_round_rect(&halo, r + px(3), rgb(158, 123, 255), 0.34);
    let outer = RECT {
        left: kx - r,
        top: cy - r,
        right: kx + r,
        bottom: cy + r,
    };
    canvas.blend_round_rect(&outer, r, rgb(255, 255, 255), 1.0);
    canvas.stroke_round_rect_aa(&outer, r, rgb(158, 123, 255), 0.45);
    let _ = (hover, slider_hover, eff_accent);
}

unsafe fn draw_drag_badge(
    canvas: &mut Canvas,
    track: &RECT,
    value: f32,
    font: HFONT,
    scale: f64,
) {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let th = crate::theme::current();
    let pct = (value.clamp(0.0, 1.0) * 100.0).round() as i32;
    let text = format!("{}", pct);
    let kx = (track.left as f32 + value.clamp(0.0, 1.0) * (track.right - track.left) as f32)
        .round() as i32;
    let bw = px(32);
    let bh = px(22);
    let cy = (track.top + track.bottom) / 2;
    let badge = RECT {
        left: kx - bw / 2,
        top: cy - px(36),
        right: kx + bw / 2,
        bottom: cy - px(36) + bh,
    };
    let bg = if th.light { rgb(249, 249, 249) } else { rgb(44, 44, 44) };
    canvas.blend_round_rect(&badge, px(4), bg, 0.96);
    canvas.stroke_round_rect_aa(&badge, px(4), rgb(255, 255, 255), if th.light { 0.4 } else { 0.14 });
    let mut tr = badge;
    draw_text_flags(
        canvas.dc,
        &text,
        &mut tr,
        font,
        th.text,
        DT_SINGLELINE | DT_VCENTER | DT_CENTER,
    );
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
    let dpi = (96.0 * scale).round().max(48.0) as i32;
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let lay = compute_layout(width, scale, st.quick.brightness_ok, st.quick.audio_ok);

    let Some(mut canvas) = Canvas::new(width, height) else {
        EndPaint(hwnd, &ps);
        return;
    };
    let dc = canvas.dc;
    let th = crate::theme::current();
    let accent = th.accent;

    let label_font = make_font(9, dpi, 400, "Segoe UI Variable Small");
    let semi_font = make_font(9, dpi, 500, "Segoe UI Variable Text");
    let title_font = make_font(9, dpi, 600, "Segoe UI Variable Display");
    let icon_font = make_icon_font(px(17));
    let chev_font = make_icon_font(px(12));
    let sm_icon_font = make_icon_font(px(13));

    let is_lumina = st.island_mode;
    if is_lumina {
        // Obsidian Frosted Glass UI: Smoked Obsidian (#181B22) solid panel
        canvas.blend_round_rect(&client, px(8), rgb(24, 27, 34), 1.0);
    } else {
        canvas.paint_mica_panel(&client, px(8));
    }

    let view = current_view();
    if view != QuickView::Main {
        paint_sub_view(
            &mut canvas,
            st,
            view,
            width,
            height,
            scale,
            title_font,
            label_font,
        );
        if is_lumina {
            canvas.stroke_round_rect_aa(&client, px(8), rgb(255, 255, 255), 0.22);
        }
        BitBlt(hdc, 0, 0, width, height, canvas.dc, 0, 0, SRCCOPY);
        drop(canvas);
        DeleteObject(title_font as HGDIOBJ);
        DeleteObject(semi_font as HGDIOBJ);
        DeleteObject(label_font as HGDIOBJ);
        DeleteObject(icon_font as HGDIOBJ);
        DeleteObject(chev_font as HGDIOBJ);
        DeleteObject(sm_icon_font as HGDIOBJ);
        EndPaint(hwnd, &ps);
        return;
    }

    // Header strip: crisp Fluent sparkle mark + "QUICK SETTINGS" + right battery pill with icon
    {
        let mut mark_r = RECT {
            left: px(18),
            top: px(12),
            right: px(36),
            bottom: px(40),
        };
        draw_text_flags(
            dc,
            "\u{E734}",
            &mut mark_r,
            sm_icon_font,
            rgb(158, 123, 255),
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
        let mut htr = RECT {
            left: px(38),
            top: px(12),
            right: width - px(124),
            bottom: px(40),
        };
        draw_text_flags(
            dc,
            "QUICK SETTINGS",
            &mut htr,
            title_font,
            rgb(218, 224, 236),
            DT_SINGLELINE | DT_VCENTER | DT_LEFT,
        );
        let bat_txt = if st.quick.battery_percent >= 0 {
            if st.quick.battery_charging {
                format!("{}% · Charging", st.quick.battery_percent)
            } else {
                format!("{}%", st.quick.battery_percent)
            }
        } else {
            "AC Power".to_string()
        };
        let pill_r = RECT {
            left: width - px(122),
            top: px(14),
            right: width - px(20),
            bottom: px(38),
        };
        canvas.blend_round_rect(&pill_r, px(7), rgb(43, 46, 54), 1.0);
        canvas.stroke_round_rect_aa(&pill_r, px(7), rgb(255, 255, 255), 0.14);
        let mut bir = RECT {
            left: pill_r.left + px(8),
            top: pill_r.top,
            right: pill_r.left + px(24),
            bottom: pill_r.bottom,
        };
        draw_text_flags(
            dc,
            "\u{E83F}",
            &mut bir,
            sm_icon_font,
            rgb(208, 214, 226),
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
        let mut btr = RECT {
            left: pill_r.left + px(26),
            top: pill_r.top,
            right: pill_r.right - px(6),
            bottom: pill_r.bottom,
        };
        draw_text_flags(
            dc,
            &bat_txt,
            &mut btr,
            label_font,
            rgb(208, 214, 226),
            DT_SINGLELINE | DT_VCENTER | DT_LEFT,
        );
    }
    DeleteObject(title_font as HGDIOBJ);

    // 3x2 Windows 11 Quick Settings tiles with split buttons & labels underneath.
    let airplane_on = AIRPLANE_ON.load(std::sync::atomic::Ordering::Relaxed);
    let ssid = SUB.with(|s| s.borrow().ssid.clone());
    for i in 0..TILE_COUNT {
        let rect = lay.tiles[i];
        let is_split = i == 0 || i == 1;
        let (active, enabled, label, glyph_id) = match i {
            0 => (
                st.quick.wifi_on || (!st.quick.wifi_available && !st.wifi),
                true,
                if st.quick.wifi_available {
                    "Wi-Fi"
                } else {
                    "Ethernet"
                },
                if st.quick.wifi_available {
                    glyphs::WIFI
                } else {
                    glyphs::ETHERNET
                },
            ),
            1 => (
                BT_ON.load(std::sync::atomic::Ordering::Relaxed),
                true,
                "Bluetooth",
                glyphs::BLUETOOTH,
            ),
            2 => (airplane_on, true, "Airplane mode", glyphs::AIRPLANE),
            3 => (
                ENERGY_SAVER_ON.load(std::sync::atomic::Ordering::Relaxed),
                true,
                "Energy saver",
                glyphs::LEAF,
            ),
            4 => (
                NIGHT_LIGHT_ON.load(std::sync::atomic::Ordering::Relaxed),
                true,
                "Night light",
                glyphs::SUN,
            ),
            _ => (false, true, "Accessibility", glyphs::ACCESSIBILITY),
        };
        // Windows 11 puts the current state on a second caption line: the
        // connected network under Wi-Fi, "Available" when the radio is on but
        // not joined, "Not connected" when it is off.
        let sub_caption: String = match i {
            0 => {
                if !st.quick.wifi_available {
                    "Connected".to_string()
                } else if !st.quick.wifi_on {
                    "Not connected".to_string()
                } else if ssid.is_empty() {
                    "Available".to_string()
                } else {
                    ssid.clone()
                }
            }
            1 => {
                if BT_ON.load(std::sync::atomic::Ordering::Relaxed) {
                    "Not connected".to_string()
                } else {
                    "Off".to_string()
                }
            }
            2 => {
                if airplane_on {
                    "On".to_string()
                } else {
                    "Off".to_string()
                }
            }
            3 => {
                if ENERGY_SAVER_ON.load(std::sync::atomic::Ordering::Relaxed) {
                    "On".to_string()
                } else {
                    "Off".to_string()
                }
            }
            4 => {
                if NIGHT_LIGHT_ON.load(std::sync::atomic::Ordering::Relaxed) {
                    "On".to_string()
                } else {
                    "Off".to_string()
                }
            }
            _ => "Quick Assist".to_string(),
        };
        let left_hovered = st.quick.hover == i as i32 && enabled;
        let right_hovered = (i == 0 && st.quick.hover == HOVER_WIFI_MORE)
            || (i == 1 && st.quick.hover == HOVER_BT_MORE);
        let any_hovered = left_hovered || right_hovered;
        let pill_rad = if is_lumina { px(10) } else { px(6) };
        let active_col = if is_lumina && i == 0 {
            rgb(104, 232, 250) // #68E8FA Electric Cyan Glow
        } else if is_lumina && i == 1 {
            rgb(106, 168, 255) // #6AA8FF Periwinkle Blue
        } else if is_lumina {
            rgb(158, 123, 255) // #9E7BFF Prism Violet
        } else {
            accent
        };
        if active {
            let fill = if any_hovered && !is_split {
                mix(active_col, rgb(255, 255, 255), 0.10)
            } else {
                active_col
            };
            canvas.blend_round_rect(&rect, pill_rad, fill, 1.0);
            if is_split {
                let mid = (rect.left + rect.right) / 2;
                if left_hovered {
                    let lr = RECT { right: mid, ..rect };
                    canvas.blend_round_rect(&lr, pill_rad, rgb(255, 255, 255), 0.12);
                } else if right_hovered {
                    let rr = RECT { left: mid, ..rect };
                    canvas.blend_round_rect(&rr, pill_rad, rgb(255, 255, 255), 0.12);
                }
            }
            canvas.stroke_round_rect_aa(&rect, pill_rad, rgb(255, 255, 255), 0.24);
        } else {
            let slate = if any_hovered && !is_split {
                rgb(54, 58, 68)
            } else {
                rgb(43, 46, 54) // #2B2E36 Frosted Slate
            };
            if is_lumina {
                canvas.blend_round_rect(&rect, pill_rad, slate, 1.0);
            } else {
                let fill_alpha = if !enabled {
                    0.03
                } else if any_hovered && !is_split {
                    if th.light { 0.82 } else { 0.12 }
                } else if th.light {
                    0.55
                } else {
                    0.07
                };
                canvas.blend_round_rect(&rect, pill_rad, rgb(255, 255, 255), fill_alpha);
            }
            if is_split {
                let mid = (rect.left + rect.right) / 2;
                if left_hovered {
                    let lr = RECT { right: mid, ..rect };
                    canvas.blend_round_rect(&lr, pill_rad, rgb(255, 255, 255), if th.light { 0.5 } else { 0.08 });
                } else if right_hovered {
                    let rr = RECT { left: mid, ..rect };
                    canvas.blend_round_rect(&rr, pill_rad, rgb(255, 255, 255), if th.light { 0.5 } else { 0.08 });
                }
            }
            canvas.stroke_round_rect_aa(
                &rect,
                pill_rad,
                rgb(255, 255, 255),
                if th.light { 0.55 } else { 0.14 },
            );
        }
        let fg = if !enabled {
            th.text_dim
        } else if active {
            if is_lumina { rgb(15, 23, 42) } else { th.accent_contrast }
        } else {
            th.text
        };
        let fluent_glyph = match i {
            0 => if st.quick.wifi_available { "\u{E701}" } else { "\u{E839}" },
            1 => "\u{E702}",
            2 => "\u{E709}",
            3 => "\u{EC0A}",
            4 => "\u{E706}",
            _ => "\u{E776}",
        };
        let _ = glyph_id;
        if is_split {
            let mid = (rect.left + rect.right) / 2;
            canvas.blend_vline(
                mid,
                rect.top + px(1),
                rect.bottom - px(1),
                if active { rgb(0, 0, 0) } else { rgb(255, 255, 255) },
                if active { 0.16 } else { 0.08 },
            );
            let mut lr = RECT { right: mid, ..rect };
            let mut rr = RECT { left: mid, ..rect };
            draw_text_flags(dc, fluent_glyph, &mut lr, icon_font, fg, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            draw_text_flags(dc, "\u{E76C}", &mut rr, chev_font, fg, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
        } else {
            let mut cr = rect;
            draw_text_flags(dc, fluent_glyph, &mut cr, icon_font, fg, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
        }

        let mut lr = lay.tile_labels[i];
        draw_text_flags(
            dc,
            label,
            &mut lr,
            semi_font,
            th.text,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_END_ELLIPSIS,
        );
        let sub_col = if is_lumina && active {
            active_col
        } else {
            th.text_dim
        };
        let mut sr = lay.tile_sub[i];
        draw_text_flags(
            dc,
            &sub_caption,
            &mut sr,
            label_font,
            sub_col,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_END_ELLIPSIS,
        );
    }

    // Sliders: brightness above volume, matching Windows 11.
    if st.quick.brightness_ok {
        draw_slider(
            &mut canvas,
            &lay.bright,
            &lay.bright_track,
            None,
            None,
            st.quick.brightness,
            glyphs::SUN,
            st.quick.hover,
            HOVER_BRIGHT,
            if crate::theme::is_aether_active() { rgb(56, 189, 248) } else { accent },
            scale,
        );
        if st.quick.drag == DRAG_BRIGHT {
            draw_drag_badge(&mut canvas, &lay.bright_track, st.quick.brightness, label_font, scale);
        }
    }
    if st.quick.audio_ok {
        let vol_glyph = if st.quick.muted || st.quick.volume <= 0.001 {
            glyphs::VOLUME_MUTE
        } else {
            glyphs::VOLUME
        };
        let shown_vol = if st.quick.muted { 0.0 } else { st.quick.volume };
        draw_slider(
            &mut canvas,
            &lay.volume,
            &lay.volume_track,
            Some(&lay.volume_mute),
            Some(&lay.sound_out),
            shown_vol,
            vol_glyph,
            st.quick.hover,
            HOVER_VOLUME,
            if crate::theme::is_aether_active() { rgb(167, 139, 250) } else { accent },
            scale,
        );
        if st.quick.drag == DRAG_VOLUME {
            draw_drag_badge(&mut canvas, &lay.volume_track, shown_vol, label_font, scale);
        }
    }

    // 1 px footer separator line.
    canvas.blend_hline(
        0,
        width,
        lay.divider_y,
        rgb(255, 255, 255),
        if th.light { 0.14 } else { 0.07 },
    );

    // Footer: Fluent network icon + live status on left + Frosted Slate "All settings [gear]" pill on right.
    let (net_ic, status) = if st.wifi {
        ("\u{E701}", "Wi-Fi  ·  Connected")
    } else {
        ("\u{E839}", "Ethernet  ·  Connected")
    };
    let mut nir = RECT {
        left: lay.footer_text.left,
        top: lay.footer_text.top,
        right: lay.footer_text.left + px(20),
        bottom: lay.footer_text.bottom,
    };
    draw_text_flags(dc, net_ic, &mut nir, sm_icon_font, rgb(188, 198, 214), DT_SINGLELINE | DT_VCENTER | DT_CENTER);
    let mut tr = RECT {
        left: lay.footer_text.left + px(24),
        ..lay.footer_text
    };
    draw_text_flags(
        dc,
        status,
        &mut tr,
        label_font,
        rgb(196, 204, 218),
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
    );
    let gear_hover = st.quick.hover == HOVER_SETTINGS;
    let pill_all = RECT {
        left: lay.settings_label.left - px(8),
        top: lay.settings.top - px(4),
        right: lay.settings.right + px(4),
        bottom: lay.settings.bottom + px(4),
    };
    canvas.blend_round_rect(
        &pill_all,
        px(8),
        if gear_hover { rgb(56, 60, 72) } else { rgb(43, 46, 54) },
        1.0,
    );
    canvas.stroke_round_rect_aa(&pill_all, px(8), rgb(255, 255, 255), if gear_hover { 0.28 } else { 0.16 });
    let mut gr = lay.settings;
    draw_text_flags(dc, "\u{E713}", &mut gr, sm_icon_font, rgb(240, 244, 252), DT_SINGLELINE | DT_VCENTER | DT_CENTER);
    let mut sr = lay.settings_label;
    draw_text_flags(
        dc,
        "All settings",
        &mut sr,
        label_font,
        rgb(240, 244, 252),
        DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_END_ELLIPSIS,
    );

    if is_lumina {
        canvas.stroke_round_rect_aa(&client, px(8), rgb(255, 255, 255), 0.22);
    }

    BitBlt(hdc, 0, 0, width, height, dc, 0, 0, SRCCOPY);
    drop(canvas);

    DeleteObject(semi_font as HGDIOBJ);
    DeleteObject(label_font as HGDIOBJ);
    DeleteObject(icon_font as HGDIOBJ);
    DeleteObject(chev_font as HGDIOBJ);
    DeleteObject(sm_icon_font as HGDIOBJ);
    EndPaint(hwnd, &ps);
}

// ---------------------------------------------------------------------------
// Inline sub-views: Wi-Fi networks, Bluetooth devices, Sound output devices.
// ---------------------------------------------------------------------------

unsafe fn draw_back_arrow(canvas: &mut Canvas, cx: i32, cy: i32, size: i32, color: u32) {
    let pen = CreatePen(PS_SOLID, (size / 9).max(1), color);
    let old_p = SelectObject(canvas.dc, pen as HGDIOBJ);
    let old_b = SelectObject(canvas.dc, GetStockObject(NULL_BRUSH) as HGDIOBJ);
    let hs = size / 2;
    let qs = size / 3;
    MoveToEx(canvas.dc, cx + hs - 1, cy, null_mut());
    LineTo(canvas.dc, cx - hs + 2, cy);
    MoveToEx(canvas.dc, cx - hs + 1 + qs, cy - qs, null_mut());
    LineTo(canvas.dc, cx - hs + 1, cy);
    LineTo(canvas.dc, cx - hs + 1 + qs, cy + qs);
    SelectObject(canvas.dc, old_b);
    SelectObject(canvas.dc, old_p);
    DeleteObject(pen as HGDIOBJ);
}

unsafe fn paint_sub_view(
    canvas: &mut Canvas,
    st: &AppState,
    view: QuickView,
    width: i32,
    height: i32,
    scale: f64,
    title_font: HFONT,
    label_font: HFONT,
) {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let th = crate::theme::current();
    let accent = th.accent;
    let dc = canvas.dc;
    let hover = st.quick.hover;

    // Header bar with Back arrow + title + optional Wi-Fi toggle switch.
    let back_rc = RECT {
        left: px(12),
        top: px(10),
        right: px(44),
        bottom: px(42),
    };
    if hover == HOVER_SUB_BACK {
        canvas.blend_round_rect(&back_rc, px(4), rgb(255, 255, 255), if th.light { 0.55 } else { 0.085 });
    }
    draw_back_arrow(
        canvas,
        (back_rc.left + back_rc.right) / 2,
        (back_rc.top + back_rc.bottom) / 2,
        px(14),
        th.text,
    );

    let title = match view {
        QuickView::Wifi => "Wi-Fi",
        QuickView::WifiPassword => "Enter security key",
        QuickView::Bluetooth => "Bluetooth",
        QuickView::Sound => "Select a sound output",
        QuickView::Main => "",
    };
    let mut title_rc = RECT {
        left: px(50),
        top: px(10),
        right: width - px(70),
        bottom: px(42),
    };
    draw_text_flags(
        dc,
        title,
        &mut title_rc,
        title_font,
        th.text,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
    );

    if view == QuickView::Wifi || view == QuickView::Bluetooth {
        let tog_rc = RECT {
            left: width - px(62),
            top: px(14),
            right: width - px(18),
            bottom: px(38),
        };
        let on = if view == QuickView::Wifi {
            st.quick.wifi_on
        } else {
            BT_ON.load(std::sync::atomic::Ordering::Relaxed)
        };
        let bg = if on {
            accent
        } else if th.light {
            rgb(200, 200, 200)
        } else {
            rgb(80, 80, 80)
        };
        canvas.blend_round_rect(&tog_rc, px(12), bg, 1.0);
        if !on {
            canvas.stroke_round_rect_aa(&tog_rc, px(12), rgb(255, 255, 255), 0.25);
        }
        let kr = px(8);
        let kx = if on { tog_rc.right - px(12) } else { tog_rc.left + px(12) };
        let ky = (tog_rc.top + tog_rc.bottom) / 2;
        let knob = RECT {
            left: kx - kr,
            top: ky - kr,
            right: kx + kr,
            bottom: ky + kr,
        };
        canvas.blend_round_rect(
            &knob,
            kr,
            if on { th.accent_contrast } else { rgb(230, 230, 230) },
            1.0,
        );
    }

    canvas.blend_hline(0, width, px(50), rgb(255, 255, 255), if th.light { 0.14 } else { 0.07 });

    if view == QuickView::WifiPassword {
        let (ssid, pw, err) = SUB.with(|s| {
            let sub = s.borrow();
            (sub.pw_ssid.clone(), sub.pw_input.clone(), sub.pw_error.clone())
        });
        let mut s_rc = RECT {
            left: px(20),
            top: px(64),
            right: width - px(20),
            bottom: px(88),
        };
        draw_text_flags(
            dc,
            &format!("Network: {}", ssid),
            &mut s_rc,
            label_font,
            th.text,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
        );

        let box_rc = RECT {
            left: px(20),
            top: px(98),
            right: width - px(20),
            bottom: px(136),
        };
        canvas.blend_round_rect(
            &box_rc,
            px(6),
            if th.light { rgb(255, 255, 255) } else { rgb(30, 30, 30) },
            0.95,
        );
        canvas.stroke_round_rect_aa(&box_rc, px(6), accent, 0.85);
        let masked: String = if pw.is_empty() {
            "Password…".to_string()
        } else {
            format!("{}|", "•".repeat(pw.chars().count()))
        };
        let mut p_rc = RECT {
            left: box_rc.left + px(12),
            top: box_rc.top,
            right: box_rc.right - px(12),
            bottom: box_rc.bottom,
        };
        draw_text_flags(
            dc,
            &masked,
            &mut p_rc,
            label_font,
            if pw.is_empty() { th.text_dim } else { th.text },
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
        );

        if !err.is_empty() {
            let mut e_rc = RECT {
                left: px(20),
                top: px(144),
                right: width - px(20),
                bottom: px(170),
            };
            draw_text_flags(
                dc,
                &err,
                &mut e_rc,
                label_font,
                rgb(0xE8, 0x45, 0x45),
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
            );
        }

        let cancel_rc = RECT {
            left: px(20),
            top: height - px(52),
            right: width / 2 - px(6),
            bottom: height - px(16),
        };
        let connect_rc = RECT {
            left: width / 2 + px(6),
            top: height - px(52),
            right: width - px(20),
            bottom: height - px(16),
        };
        canvas.blend_round_rect(
            &cancel_rc,
            px(6),
            rgb(255, 255, 255),
            if hover == HOVER_PW_CANCEL { 0.14 } else { 0.08 },
        );
        canvas.blend_round_rect(
            &connect_rc,
            px(6),
            accent,
            if hover == HOVER_PW_CONNECT { 1.0 } else { 0.90 },
        );
        let mut cr = cancel_rc;
        draw_text_flags(
            dc,
            "Cancel",
            &mut cr,
            label_font,
            th.text,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
        let mut okr = connect_rc;
        draw_text_flags(
            dc,
            "Connect",
            &mut okr,
            label_font,
            th.accent_contrast,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
        return;
    }

    // Scrollable list area.
    let footer_top = height - px(44);
    let list_top = px(56);
    let row_h = px(48);
    let max_vis = ((footer_top - px(6) - list_top) / row_h).max(1) as usize;

    let (scroll, rows): (usize, Vec<(String, String, bool, u8)>) = SUB.with(|s| {
        let sub = s.borrow();
        let r = match view {
            QuickView::Wifi => {
                let connecting = wifi_connecting()
                    .lock()
                    .map(|g| g.clone())
                    .unwrap_or_default();
                sub.wifi_list
                    .iter()
                    .map(|w| {
                        let subtxt = if !connecting.is_empty() && w.ssid == connecting {
                            "Connecting…".to_string()
                        } else if w.connected {
                            format!("Connected · {}%", w.signal)
                        } else if w.secured {
                            format!("Secured · {}%", w.signal)
                        } else {
                            format!("Open · {}%", w.signal)
                        };
                        (w.ssid.clone(), subtxt, w.connected, glyphs::WIFI)
                    })
                    .collect()
            }
            QuickView::Bluetooth => {
                let connecting = bt_connecting()
                    .lock()
                    .map(|g| g.clone())
                    .unwrap_or_default();
                sub.bt_list
                    .iter()
                    .map(|b| {
                        let subtxt = if !connecting.is_empty() && b.name == connecting {
                            "Connecting…".to_string()
                        } else {
                            "Paired · Click to connect".to_string()
                        };
                        (b.name.clone(), subtxt, false, glyphs::BLUETOOTH)
                    })
                    .collect()
            }
            QuickView::Sound => sub
                .audio_list
                .iter()
                .map(|a| {
                    let subtxt = if a.is_default {
                        "Default output device".to_string()
                    } else {
                        "Click to switch output".to_string()
                    };
                    (a.name.clone(), subtxt, a.is_default, glyphs::VOLUME)
                })
                .collect(),
            QuickView::Main | QuickView::WifiPassword => Vec::new(),
        };
        (sub.scroll.max(0) as usize, r)
    });

    if rows.is_empty() {
        let msg = match view {
            QuickView::Wifi => {
                if !st.quick.wifi_available {
                    "No Wi-Fi adapter detected"
                } else if !st.quick.wifi_on {
                    "Wi-Fi is turned off"
                } else {
                    "No Wi-Fi networks found"
                }
            }
            QuickView::Bluetooth => {
                if !BT_ON.load(std::sync::atomic::Ordering::Relaxed) {
                    "Bluetooth is turned off"
                } else {
                    "No paired Bluetooth devices"
                }
            }
            QuickView::Sound => "No audio output devices",
            QuickView::Main | QuickView::WifiPassword => "",
        };
        let mut mr = RECT {
            left: px(20),
            top: list_top,
            right: width - px(20),
            bottom: footer_top - px(8),
        };
        draw_text_flags(
            dc,
            msg,
            &mut mr,
            label_font,
            th.text_secondary,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
    } else {
        for (slot, (idx, (name, subtxt, active, glyph_id))) in rows
            .iter()
            .enumerate()
            .skip(scroll)
            .take(max_vis)
            .enumerate()
        {
            let top = list_top + slot as i32 * row_h;
            let row_rc = RECT {
                left: px(10),
                top: top + px(2),
                right: width - px(10),
                bottom: top + row_h - px(2),
            };
            let is_hot = hover == idx as i32;
            if is_hot || *active {
                let alpha = if is_hot {
                    if th.light { 0.72 } else { 0.11 }
                } else if th.light {
                    0.45
                } else {
                    0.06
                };
                canvas.blend_round_rect(&row_rc, px(6), rgb(255, 255, 255), alpha);
            }
            if *active {
                let bar_rc = RECT {
                    left: row_rc.left + px(2),
                    top: row_rc.top + px(11),
                    right: row_rc.left + px(5),
                    bottom: row_rc.bottom - px(11),
                };
                canvas.blend_round_rect(&bar_rc, px(2), accent, 1.0);
            }
            glyphs::paint(
                canvas,
                *glyph_id,
                row_rc.left + px(22),
                (row_rc.top + row_rc.bottom) / 2,
                px(16),
                if *active { accent } else { th.text },
            );
            let mut nr = RECT {
                left: row_rc.left + px(42),
                top: row_rc.top + px(5),
                right: row_rc.right - px(10),
                bottom: row_rc.top + px(23),
            };
            draw_text_flags(
                dc,
                name,
                &mut nr,
                label_font,
                th.text,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
            );
            let mut sr = RECT {
                left: row_rc.left + px(42),
                top: row_rc.top + px(22),
                right: row_rc.right - px(10),
                bottom: row_rc.bottom - px(4),
            };
            draw_text_flags(
                dc,
                subtxt,
                &mut sr,
                label_font,
                th.text_secondary,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
            );
        }
    }

    // Footer divider + "More ... settings" link.
    canvas.blend_hline(0, width, footer_top, rgb(255, 255, 255), if th.light { 0.14 } else { 0.07 });
    let link_rc = RECT {
        left: px(12),
        top: footer_top + px(6),
        right: width - px(12),
        bottom: height - px(6),
    };
    if hover == HOVER_SUB_MORE {
        canvas.blend_round_rect(&link_rc, px(4), rgb(255, 255, 255), if th.light { 0.55 } else { 0.07 });
    }
    let more_text = match view {
        QuickView::Wifi => "More Wi-Fi settings",
        QuickView::Bluetooth => "More Bluetooth settings",
        QuickView::Sound => "More volume settings",
        QuickView::Main | QuickView::WifiPassword => "",
    };
    let mut lr = RECT {
        left: px(20),
        top: footer_top,
        right: width - px(20),
        bottom: height,
    };
    draw_text_flags(
        dc,
        more_text,
        &mut lr,
        label_font,
        if hover == HOVER_SUB_MORE { th.text } else { th.text_secondary },
        DT_SINGLELINE | DT_VCENTER | DT_LEFT,
    );
}

fn scan_wifi() -> Vec<WifiEntry> {
    use windows_sys::Win32::NetworkManagement::WiFi::{
        WlanGetAvailableNetworkList, WLAN_AVAILABLE_NETWORK, WLAN_AVAILABLE_NETWORK_LIST,
    };
    unsafe {
        let mut handle: HANDLE = null_mut();
        let mut negotiated = 0u32;
        if WlanOpenHandle(2, std::ptr::null(), &mut negotiated, &mut handle) != 0
            || handle.is_null()
        {
            return Vec::new();
        }
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = null_mut();
        if WlanEnumInterfaces(handle, std::ptr::null(), &mut list) != 0 || list.is_null() {
            WlanCloseHandle(handle, std::ptr::null());
            return Vec::new();
        }
        if (*list).dwNumberOfItems == 0 {
            WlanFreeMemory(list as *const _);
            WlanCloseHandle(handle, std::ptr::null());
            return Vec::new();
        }
        let info_ptr = std::ptr::addr_of!((*list).InterfaceInfo).cast::<WLAN_INTERFACE_INFO>();
        let guid = (*info_ptr).InterfaceGuid;
        WlanFreeMemory(list as *const _);

        let mut net_list: *mut WLAN_AVAILABLE_NETWORK_LIST = null_mut();
        let mut out = Vec::new();
        if WlanGetAvailableNetworkList(handle, &guid, 0, std::ptr::null(), &mut net_list) == 0
            && !net_list.is_null()
        {
            let count = (*net_list).dwNumberOfItems as usize;
            let base = std::ptr::addr_of!((*net_list).Network).cast::<WLAN_AVAILABLE_NETWORK>();
            for i in 0..count {
                let net = &*base.add(i);
                let len = (net.dot11Ssid.uSSIDLength as usize).min(32);
                if len == 0 {
                    continue;
                }
                let ssid = String::from_utf8_lossy(&net.dot11Ssid.ucSSID[..len]).to_string();
                if ssid.trim().is_empty() || out.iter().any(|w: &WifiEntry| w.ssid == ssid) {
                    continue;
                }
                let connected = (net.dwFlags & 1) != 0; // WLAN_AVAILABLE_NETWORK_CONNECTED
                out.push(WifiEntry {
                    ssid,
                    signal: net.wlanSignalQuality,
                    secured: net.bSecurityEnabled != 0,
                    connected,
                });
            }
            WlanFreeMemory(net_list as *const _);
        }
        WlanCloseHandle(handle, std::ptr::null());
        out.sort_by(|a, b| b.connected.cmp(&a.connected).then(b.signal.cmp(&a.signal)));
        out
    }
}

fn connect_wifi_async(hwnd: HWND, ssid: String) {
    let hw = hwnd as usize;
    std::thread::spawn(move || {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = std::process::Command::new("netsh")
            .args(["wlan", "connect", &format!("name={}", ssid)])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        let ok = out.as_ref().map(|o| o.status.success()).unwrap_or(false);
        if !ok {
            // No saved profile (needs a password): prompt INLINE inside Quick
            // Settings instead of opening the Windows Settings app.
            unsafe {
                let h = hw as HWND;
                if !h.is_null() {
                    PostMessageW(h, WM_WIFI_NEED_PW, 0, 0);
                }
            }
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(1400));
        if let Ok(mut g) = wifi_connecting().lock() {
            g.clear();
        }
        unsafe {
            let h = hw as HWND;
            if !h.is_null() {
                PostMessageW(h, WM_WIFI_REFRESH, 0, 0);
            }
        }
    });
}

unsafe fn submit_wifi_password(hwnd: HWND) {
    let (ssid, pw) = SUB.with(|s| {
        let mut sub = s.borrow_mut();
        if sub.pw_input.len() < 8 {
            sub.pw_error = "Password must be at least 8 characters.".to_string();
            return (String::new(), String::new());
        }
        let pair = (sub.pw_ssid.clone(), sub.pw_input.clone());
        sub.view = QuickView::Wifi;
        sub.pw_input.clear();
        sub.pw_error.clear();
        pair
    });
    if ssid.is_empty() {
        InvalidateRect(hwnd, null_mut(), FALSE);
        return;
    }
    if let Ok(mut g) = wifi_connecting().lock() {
        *g = ssid.clone();
    }
    try_with_state(|st| resize_for_view(st, QuickView::Wifi));
    let hw = hwnd as usize;
    std::thread::spawn(move || {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
        let xml = format!(
            "<?xml version=\"1.0\"?>\
<WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\">\
<name>{n}</name><SSIDConfig><SSID><name>{n}</name></SSID></SSIDConfig>\
<connectionType>ESS</connectionType><connectionMode>auto</connectionMode>\
<MSM><security><authEncryption><authentication>WPA2PSK</authentication>\
<encryption>AES</encryption><useOneX>false</useOneX></authEncryption>\
<sharedKey><keyType>passPhrase</keyType><protected>false</protected>\
<keyMaterial>{k}</keyMaterial></sharedKey></security></MSM></WLANProfile>",
            n = esc(&ssid),
            k = esc(&pw),
        );
        let tmp = std::env::temp_dir().join(format!("winrust-wifi-{}.xml", std::process::id()));
        if std::fs::write(&tmp, xml).is_ok() {
            let _ = std::process::Command::new("netsh")
                .args(["wlan", "add", "profile", &format!("filename={}", tmp.to_string_lossy())])
                .creation_flags(CREATE_NO_WINDOW)
                .output();
            let _ = std::fs::remove_file(&tmp);
            let _ = std::process::Command::new("netsh")
                .args(["wlan", "connect", &format!("name={}", ssid)])
                .creation_flags(CREATE_NO_WINDOW)
                .output();
        }
        std::thread::sleep(std::time::Duration::from_millis(1800));
        if let Ok(mut g) = wifi_connecting().lock() {
            g.clear();
        }
        unsafe {
            let h = hw as HWND;
            if !h.is_null() {
                PostMessageW(h, WM_WIFI_REFRESH, 0, 0);
            }
        }
    });
}

fn disconnect_wifi_async(hwnd: HWND) {
    let hw = hwnd as usize;
    std::thread::spawn(move || {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("netsh")
            .args(["wlan", "disconnect"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        std::thread::sleep(std::time::Duration::from_millis(800));
        unsafe {
            let h = hw as HWND;
            if !h.is_null() {
                PostMessageW(h, WM_WIFI_REFRESH, 0, 0);
            }
        }
    });
}

fn connect_bt_async(hwnd: HWND, name: String) {
    let hw = hwnd as usize;
    std::thread::spawn(move || {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let escaped = name.replace('\'', "''");
        let script = format!(
            "Add-Type -AssemblyName System.Runtime.WindowsRuntime; $d = Get-PnpDevice -Class Bluetooth | Where-Object {{ $_.FriendlyName -eq '{}' }} | Select-Object -First 1; if($d -and $d.Status -ne 'OK'){{ Enable-PnpDevice -InstanceId $d.InstanceId -Confirm:$false -ErrorAction SilentlyContinue }}",
            escaped
        );
        let _ = std::process::Command::new("powershell")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        std::thread::sleep(std::time::Duration::from_millis(1200));
        if let Ok(mut g) = bt_connecting().lock() {
            g.clear();
        }
        unsafe {
            let h = hw as HWND;
            if !h.is_null() {
                InvalidateRect(h, null_mut(), FALSE);
            }
        }
    });
}

fn scan_bluetooth() -> Vec<BtEntry> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE,
        KEY_READ,
    };
    let mut out = Vec::new();
    unsafe {
        let mut root: HKEY = null_mut();
        let sub = wide("SYSTEM\\CurrentControlSet\\Services\\BTHPORT\\Parameters\\Devices");
        if RegOpenKeyExW(HKEY_LOCAL_MACHINE, sub.as_ptr(), 0, KEY_READ, &mut root) != 0 {
            return out;
        }
        let mut idx = 0u32;
        loop {
            let mut key_buf = [0u16; 128];
            let mut key_len = key_buf.len() as u32;
            if RegEnumKeyExW(
                root,
                idx,
                key_buf.as_mut_ptr(),
                &mut key_len,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            ) != 0
            {
                break;
            }
            idx += 1;
            let mut dev_key: HKEY = null_mut();
            if RegOpenKeyExW(root, key_buf.as_ptr(), 0, KEY_READ, &mut dev_key) == 0 {
                let mut name_buf = [0u8; 256];
                let mut name_len = name_buf.len() as u32;
                let val_name = wide("Name");
                if RegQueryValueExW(
                    dev_key,
                    val_name.as_ptr(),
                    null_mut(),
                    null_mut(),
                    name_buf.as_mut_ptr(),
                    &mut name_len,
                ) == 0
                    && name_len > 0
                {
                    let slice = &name_buf[..(name_len as usize).min(name_buf.len())];
                    let trimmed: Vec<u8> = slice.iter().copied().take_while(|&b| b != 0).collect();
                    let name = String::from_utf8_lossy(&trimmed).trim().to_string();
                    if !name.is_empty() {
                        out.push(BtEntry { name });
                    }
                }
                RegCloseKey(dev_key);
            }
        }
        RegCloseKey(root);
    }
    out
}

#[repr(C)]
struct PropertyKey {
    fmtid: GUID,
    pid: u32,
}

#[repr(C)]
struct PropVariantRaw {
    vt: u16,
    r1: u16,
    r2: u16,
    r3: u16,
    ptr: *mut u16,
    pad: usize,
}

const PKEY_DEVICE_FRIENDLY_NAME: PropertyKey = PropertyKey {
    fmtid: GUID {
        data1: 0xa45c254e,
        data2: 0xdf1c,
        data3: 0x4efd,
        data4: [0x80, 0x20, 0x67, 0xd1, 0x46, 0xa8, 0x50, 0xe0],
    },
    pid: 14,
};

unsafe fn pwstr_to_string(p: *mut u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *p.add(len) != 0 && len < 512 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
}

unsafe fn scan_audio_outputs() -> Vec<AudioEntry> {
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    COM_READY.with(|ready| {
        if !ready.get() {
            ready.set(true);
            let _ = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        }
    });
    let mut out = Vec::new();
    let mut enumerator: *mut core::ffi::c_void = null_mut();
    if CoCreateInstance(
        &CLSID_MM_DEVICE_ENUMERATOR,
        null_mut(),
        CLSCTX_INPROC_SERVER,
        &IID_IMM_DEVICE_ENUMERATOR,
        &mut enumerator,
    ) != 0
        || enumerator.is_null()
    {
        return out;
    }

    // Read default render endpoint ID.
    let get_default: GetDefaultEndpointFn = vtable_entry(enumerator, 4);
    let mut def_dev: *mut core::ffi::c_void = null_mut();
    let mut default_id = String::new();
    if get_default(enumerator, 0, 0, &mut def_dev) == 0 && !def_dev.is_null() {
        let get_id: unsafe extern "system" fn(*mut core::ffi::c_void, *mut *mut u16) -> HRESULT =
            vtable_entry(def_dev, 5);
        let mut id_ptr: *mut u16 = null_mut();
        if get_id(def_dev, &mut id_ptr) == 0 && !id_ptr.is_null() {
            default_id = pwstr_to_string(id_ptr);
            CoTaskMemFree(id_ptr as _);
        }
        release(def_dev);
    }

    // EnumAudioEndpoints(eRender = 0, DEVICE_STATE_ACTIVE = 1, &mut collection)
    let enum_endpoints: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        u32,
        u32,
        *mut *mut core::ffi::c_void,
    ) -> HRESULT = vtable_entry(enumerator, 3);
    let mut coll: *mut core::ffi::c_void = null_mut();
    if enum_endpoints(enumerator, 0, 1, &mut coll) == 0 && !coll.is_null() {
        let get_count: unsafe extern "system" fn(*mut core::ffi::c_void, *mut u32) -> HRESULT =
            vtable_entry(coll, 3);
        let item_fn: unsafe extern "system" fn(
            *mut core::ffi::c_void,
            u32,
            *mut *mut core::ffi::c_void,
        ) -> HRESULT = vtable_entry(coll, 4);
        let mut count = 0u32;
        if get_count(coll, &mut count) == 0 {
            for i in 0..count {
                let mut dev: *mut core::ffi::c_void = null_mut();
                if item_fn(coll, i, &mut dev) != 0 || dev.is_null() {
                    continue;
                }
                let get_id: unsafe extern "system" fn(
                    *mut core::ffi::c_void,
                    *mut *mut u16,
                ) -> HRESULT = vtable_entry(dev, 5);
                let mut id_ptr: *mut u16 = null_mut();
                let mut id = String::new();
                if get_id(dev, &mut id_ptr) == 0 && !id_ptr.is_null() {
                    id = pwstr_to_string(id_ptr);
                    CoTaskMemFree(id_ptr as _);
                }

                let open_props: unsafe extern "system" fn(
                    *mut core::ffi::c_void,
                    u32,
                    *mut *mut core::ffi::c_void,
                ) -> HRESULT = vtable_entry(dev, 4);
                let mut store: *mut core::ffi::c_void = null_mut();
                let mut name = String::new();
                if open_props(dev, 0, &mut store) == 0 && !store.is_null() {
                    let get_val: unsafe extern "system" fn(
                        *mut core::ffi::c_void,
                        *const PropertyKey,
                        *mut PropVariantRaw,
                    ) -> HRESULT = vtable_entry(store, 5);
                    let mut pv = PropVariantRaw {
                        vt: 0,
                        r1: 0,
                        r2: 0,
                        r3: 0,
                        ptr: null_mut(),
                        pad: 0,
                    };
                    if get_val(store, &PKEY_DEVICE_FRIENDLY_NAME, &mut pv) == 0
                        && pv.vt == 31
                        && !pv.ptr.is_null()
                    {
                        name = pwstr_to_string(pv.ptr);
                        CoTaskMemFree(pv.ptr as _);
                    }
                    release(store);
                }
                release(dev);
                if !id.is_empty() && !name.is_empty() {
                    let is_default = !default_id.is_empty() && id == default_id;
                    out.push(AudioEntry {
                        id,
                        name,
                        is_default,
                    });
                }
            }
        }
        release(coll);
    }
    release(enumerator);
    out.sort_by(|a, b| b.is_default.cmp(&a.is_default).then(a.name.cmp(&b.name)));
    out
}

unsafe fn set_default_audio(device_id: &str) {
    const CLSID_POLICY_CONFIG: GUID = GUID {
        data1: 0x870af99c,
        data2: 0x171d,
        data3: 0x4f9e,
        data4: [0xaf, 0x0d, 0xe6, 0x3d, 0xf4, 0x0c, 0x2b, 0xc9],
    };
    const IID_IPOLICY_CONFIG: GUID = GUID {
        data1: 0xf8679f50,
        data2: 0x850a,
        data3: 0x41cf,
        data4: [0x9c, 0x72, 0x43, 0x0f, 0x29, 0x02, 0x90, 0xc8],
    };
    let mut cfg: *mut core::ffi::c_void = null_mut();
    if CoCreateInstance(
        &CLSID_POLICY_CONFIG,
        null_mut(),
        CLSCTX_ALL,
        &IID_IPOLICY_CONFIG,
        &mut cfg,
    ) != 0
        || cfg.is_null()
    {
        return;
    }
    let set_default: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *const u16,
        u32,
    ) -> HRESULT = vtable_entry(cfg, 13);
    let wid = wide(device_id);
    // Apply to eConsole (0), eMultimedia (1), and eCommunications (2).
    for role in 0..3u32 {
        let _ = set_default(cfg, wid.as_ptr(), role);
    }
    release(cfg);
}
