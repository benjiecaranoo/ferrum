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
    dot11_radio_state_off, dot11_radio_state_on, wlan_intf_opcode_radio_state, WlanCloseHandle,
    WlanEnumInterfaces, WlanFreeMemory, WlanOpenHandle, WlanQueryInterface, WlanSetInterface,
    WLAN_INTERFACE_INFO, WLAN_INTERFACE_INFO_LIST, WLAN_RADIO_STATE,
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

const PANEL_WIDTH: i32 = 360;

const HOVER_NONE: i32 = -1;
const HOVER_BRIGHT: i32 = -2;
const HOVER_VOLUME: i32 = -3;
const HOVER_SETTINGS: i32 = -4;

const DRAG_NONE: i32 = 0;
const DRAG_BRIGHT: i32 = 1;
const DRAG_VOLUME: i32 = 2;

const COLOR_BG: u32 = rgb(32, 32, 32);
const COLOR_TILE: u32 = rgb(50, 50, 50);
const COLOR_TEXT: u32 = rgb(255, 255, 255);
const COLOR_DIM: u32 = rgb(130, 130, 130);
const COLOR_FOOTER_TEXT: u32 = rgb(210, 210, 210);

pub enum QuickAction {
    None,
    Settings,
}

struct Layout {
    tiles: [RECT; 3],
    bright: RECT,
    bright_track: RECT,
    volume: RECT,
    volume_track: RECT,
    settings: RECT,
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
            if let Some(QuickAction::Settings) = action {
                try_with_state(|st| hide(st));
                open_uri("ms-settings:");
            }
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
            if wparam as u16 == VK_ESCAPE {
                try_with_state(|st| hide(st));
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

fn panel_height(scale: f64, show_bright: bool, show_volume: bool) -> i32 {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let mut h = 12 + 56;
    if show_bright {
        h += 8 + 40;
    }
    if show_volume {
        h += 8 + 40;
    }
    h += 8 + 36 + 12;
    px(h)
}

fn track_of(scale: f64, pill: &RECT) -> RECT {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let cy = (pill.top + pill.bottom) / 2;
    RECT {
        left: pill.left + px(44),
        top: cy - px(2),
        right: pill.right - px(16),
        bottom: cy + px(2),
    }
}

fn compute_layout(width: i32, scale: f64, show_bright: bool, show_volume: bool) -> Layout {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let height = panel_height(scale, show_bright, show_volume);
    let margin = px(12);
    let gap = px(8);
    let tile_h = px(56);
    let tile_w = ((width - margin * 2 - gap * 2) / 3).max(px(40));
    let top = px(12);
    let mut tiles: [RECT; 3] = [
        RECT { left: 0, top: 0, right: 0, bottom: 0 },
        RECT { left: 0, top: 0, right: 0, bottom: 0 },
        RECT { left: 0, top: 0, right: 0, bottom: 0 },
    ];
    for i in 0..3 {
        let left = margin + i as i32 * (tile_w + gap);
        tiles[i] = RECT {
            left,
            top,
            right: left + tile_w,
            bottom: top + tile_h,
        };
    }
    let mut y = top + tile_h + gap;
    let pill_h = px(40);
    let mut bright = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    let mut bright_track = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    if show_bright {
        bright = RECT {
            left: margin,
            top: y,
            right: width - margin,
            bottom: y + pill_h,
        };
        bright_track = track_of(scale, &bright);
        y += pill_h + gap;
    }
    let mut volume = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    let mut volume_track = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    if show_volume {
        volume = RECT {
            left: margin,
            top: y,
            right: width - margin,
            bottom: y + pill_h,
        };
        volume_track = track_of(scale, &volume);
        y += pill_h + gap;
    }
    let btn = px(36);
    let settings = RECT {
        left: width - margin - btn,
        top: y,
        right: width - margin,
        bottom: y + btn,
    };
    let footer_text = RECT {
        left: margin + px(4),
        top: y,
        right: settings.left - px(8),
        bottom: y + btn,
    };
    let _ = height;
    Layout {
        tiles,
        bright,
        bright_track,
        volume,
        volume_track,
        settings,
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

fn hit(lay: &Layout, st: &AppState, x: i32, y: i32) -> i32 {
    for i in 0..3 {
        if point_in(&lay.tiles[i], x, y) {
            return i as i32;
        }
    }
    if st.quick.brightness_ok && point_in(&lay.bright, x, y) {
        return HOVER_BRIGHT;
    }
    if st.quick.audio_ok && point_in(&lay.volume, x, y) {
        return HOVER_VOLUME;
    }
    if point_in(&lay.settings, x, y) {
        return HOVER_SETTINGS;
    }
    HOVER_NONE
}

fn slider_value(track: &RECT, x: i32) -> f32 {
    let w = (track.right - track.left).max(1);
    ((x - track.left) as f32 / w as f32).clamp(0.0, 1.0)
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
    }
    InvalidateRect(st.quick.hwnd, null_mut(), FALSE);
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

pub unsafe fn show(st: &mut AppState, bar_index: usize) {
    if bar_index >= st.bars.len() {
        return;
    }
    refresh_state(st);
    st.quick.bar = bar_index;
    st.quick.hover = HOVER_NONE;
    st.quick.drag = DRAG_NONE;
    st.quick.visible = true;

    let scale = st.bars[bar_index].scale.max(0.5);
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let mut bar_rect: RECT = std::mem::zeroed();
    GetWindowRect(st.bars[bar_index].hwnd, &mut bar_rect);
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
    let mut y = bar_rect.top - height - px(8);
    if y < work.top + px(8) {
        y = work.top + px(8);
    }

    let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, px(8) * 2, px(8) * 2);
    if !region.is_null() {
        SetWindowRgn(st.quick.hwnd, region, TRUE);
    }
    SetWindowPos(st.quick.hwnd, HWND_TOPMOST, x, y, width, height, SWP_SHOWWINDOW);
    ShowWindow(st.quick.hwnd, SW_SHOW);
    SetForegroundWindow(st.quick.hwnd);
    SetFocus(st.quick.hwnd);
    InvalidateRect(st.quick.hwnd, null_mut(), FALSE);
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
    refresh_battery(st);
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
        } else {
            st.quick.battery_percent = sps.BatteryLifePercent as i32;
            st.quick.battery_charging = sps.BatteryFlag & 8 != 0;
        }
    } else {
        st.quick.battery_percent = -1;
        st.quick.battery_charging = false;
    }
    if (old_pct != st.quick.battery_percent || old_ch != st.quick.battery_charging)
        && !st.quick.hwnd.is_null()
    {
        unsafe {
            InvalidateRect(st.quick.hwnd, null_mut(), FALSE);
        }
    }
}

pub unsafe fn on_mouse_move(st: &mut AppState, x: i32, y: i32) {
    let hwnd = st.quick.hwnd;
    let Some((_, _, lay)) = layout_for(hwnd, st) else {
        return;
    };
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
    let Some((_, _, lay)) = layout_for(hwnd, st) else {
        return QuickAction::None;
    };
    let h = hit(&lay, st, x, y);
    match h {
        0 => {
            if st.quick.wifi_available {
                let target = !st.quick.wifi_on;
                if set_wifi(target) {
                    st.quick.wifi_on = target;
                }
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
        }
        1 => {
            if st.quick.audio_ok {
                let mute = !st.quick.muted;
                set_audio_mute(mute);
                st.quick.muted = mute;
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
        }
        2 => {
            st.flyout.dnd = !st.flyout.dnd;
            st.save_settings();
            InvalidateRect(hwnd, null_mut(), FALSE);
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
    let ep = endpoint_volume();
    if ep.is_null() {
        return (0.5, false, false);
    }
    let get_scalar: GetScalarFn = vtable_entry(ep, 9);
    let get_mute: GetMuteFn = vtable_entry(ep, 15);
    let mut v = 0.5f32;
    let mut m = 0i32;
    let hr1 = get_scalar(ep, &mut v);
    let hr2 = get_mute(ep, &mut m);
    release(ep);
    if hr1 != 0 && hr2 != 0 {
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
        let mut rs: WLAN_RADIO_STATE = std::ptr::read(data as *const WLAN_RADIO_STATE);
        WlanFreeMemory(data as *const _);
        let n = (rs.dwNumberOfPhys as usize).min(64);
        let target = if enabled {
            dot11_radio_state_on
        } else {
            dot11_radio_state_off
        };
        for i in 0..n {
            rs.PhyRadioState[i].dot11SoftwareRadioState = target;
        }
        let res = WlanSetInterface(
            handle,
            &guid,
            wlan_intf_opcode_radio_state,
            std::mem::size_of::<WLAN_RADIO_STATE>() as u32,
            &rs as *const WLAN_RADIO_STATE as *const core::ffi::c_void,
            std::ptr::null(),
        );
        WlanCloseHandle(handle, std::ptr::null());
        res == 0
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

unsafe fn fill_ellipse(dc: HDC, rect: &RECT, color: u32) {
    let brush = CreateSolidBrush(color);
    let old_b = SelectObject(dc, brush as HGDIOBJ);
    let old_p = SelectObject(dc, GetStockObject(NULL_PEN) as HGDIOBJ);
    Ellipse(dc, rect.left, rect.top, rect.right, rect.bottom);
    SelectObject(dc, old_p);
    SelectObject(dc, old_b);
    DeleteObject(brush as HGDIOBJ);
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
        ANTIALIASED_QUALITY as u32,
        DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
        face_w.as_ptr(),
    )
}

unsafe fn draw_slider(
    dc: HDC,
    canvas: &mut Canvas,
    pill: &RECT,
    track: &RECT,
    value: f32,
    glyph_id: u8,
    hot: bool,
    accent: u32,
    scale: f64,
) {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let base = if hot {
        mix(rgb(44, 44, 44), COLOR_TEXT, 0.06)
    } else {
        rgb(44, 44, 44)
    };
    fill_round_rect(dc, pill, px(18), base);
    let cy = (pill.top + pill.bottom) / 2;
    glyphs::paint(canvas, glyph_id, pill.left + px(20), cy, px(16), COLOR_TEXT);
    fill_round_rect(dc, track, px(2), rgb(96, 96, 96));
    let knob_x = track.left as f32 + value.clamp(0.0, 1.0) * (track.right - track.left) as f32;
    let fill_rect = RECT {
        left: track.left,
        top: track.top,
        right: (knob_x.round() as i32).max(track.left + px(4)),
        bottom: track.bottom,
    };
    fill_round_rect(dc, &fill_rect, px(2), accent);
    let r = px(8);
    let knob = RECT {
        left: knob_x.round() as i32 - r,
        top: cy - r,
        right: knob_x.round() as i32 + r,
        bottom: cy + r,
    };
    fill_ellipse(dc, &knob, COLOR_TEXT);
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
    let accent = accent_color();

    let font = make_font(9, dpi, 400, "Segoe UI");

    let bg = CreateSolidBrush(COLOR_BG);
    FillRect(dc, &client, bg);
    DeleteObject(bg as HGDIOBJ);

    // Quick tiles: Wi-Fi, Mute, Focus.
    for i in 0..3 {
        let rect = lay.tiles[i];
        let (active, enabled, label, glyph_id) = match i {
            0 => (
                st.quick.wifi_on,
                st.quick.wifi_available,
                if st.quick.wifi_on { "Wi-Fi" } else { "Wi-Fi off" }.to_string(),
                glyphs::WIFI,
            ),
            1 => (
                st.quick.muted,
                st.quick.audio_ok,
                if st.quick.muted { "Muted" } else { "Mute" }.to_string(),
                glyphs::VOLUME,
            ),
            _ => (
                st.flyout.dnd,
                true,
                "Focus".to_string(),
                glyphs::MOON,
            ),
        };
        let hovered = st.quick.hover == i as i32 && enabled;
        let base = if !enabled {
            rgb(40, 40, 40)
        } else if active {
            accent
        } else {
            COLOR_TILE
        };
        let fill = if hovered {
            mix(base, COLOR_TEXT, 0.10)
        } else {
            base
        };
        fill_round_rect(dc, &rect, px(6), fill);
        let fg = if enabled { COLOR_TEXT } else { COLOR_DIM };
        let cy = (rect.top + rect.bottom) / 2;
        let gx = rect.left + px(19);
        glyphs::paint(&mut canvas, glyph_id, gx, cy, px(18), fg);
        let mut lr = RECT {
            left: rect.left + px(32),
            top: rect.top,
            right: rect.right - px(6),
            bottom: rect.bottom,
        };
        draw_text_flags(
            dc,
            &label,
            &mut lr,
            font,
            fg,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
        );
    }

    // Sliders: brightness above volume, as in Windows 11.
    if st.quick.brightness_ok {
        let hot = st.quick.hover == HOVER_BRIGHT || st.quick.drag == DRAG_BRIGHT;
        draw_slider(
            dc,
            &mut canvas,
            &lay.bright,
            &lay.bright_track,
            st.quick.brightness,
            glyphs::SUN,
            hot,
            accent,
            scale,
        );
    }
    if st.quick.audio_ok {
        let hot = st.quick.hover == HOVER_VOLUME || st.quick.drag == DRAG_VOLUME;
        draw_slider(
            dc,
            &mut canvas,
            &lay.volume,
            &lay.volume_track,
            st.quick.volume,
            glyphs::VOLUME,
            hot,
            accent,
            scale,
        );
    }

    // Footer: battery text and the Settings button.
    let battery = if st.quick.battery_percent >= 0 {
        if st.quick.battery_charging {
            format!("Battery {}% - charging", st.quick.battery_percent)
        } else {
            format!("Battery {}%", st.quick.battery_percent)
        }
    } else {
        String::new()
    };
    let mut tr = lay.footer_text;
    draw_text_flags(
        dc,
        &battery,
        &mut tr,
        font,
        COLOR_FOOTER_TEXT,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
    );
    if st.quick.hover == HOVER_SETTINGS {
        let r = RECT {
            left: lay.settings.left + px(2),
            top: lay.settings.top + px(2),
            right: lay.settings.right - px(2),
            bottom: lay.settings.bottom - px(2),
        };
        fill_round_rect(dc, &r, px(5), rgb(50, 50, 50));
    }
    glyphs::paint(
        &mut canvas,
        glyphs::GEAR,
        (lay.settings.left + lay.settings.right) / 2,
        (lay.settings.top + lay.settings.bottom) / 2,
        px(16),
        rgb(230, 230, 230),
    );

    BitBlt(hdc, 0, 0, width, height, dc, 0, 0, SRCCOPY);
    drop(canvas);

    DeleteObject(font as HGDIOBJ);
    EndPaint(hwnd, &ps);
}
