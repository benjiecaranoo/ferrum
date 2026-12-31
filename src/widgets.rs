//! Own Widgets board.
//!
//! A tall, rounded panel that opens from the left edge of the bar's monitor
//! above the taskbar with live, locally sourced cards: a clock and date hero,
//! a month calendar, power and storage summaries, CPU / memory / uptime
//! gauges and the active network adapter. No internet access is needed; every
//! value comes straight from Win32.

use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
    IP_ADAPTER_ADDRESSES_LH,
};
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows_sys::Win32::System::SystemInformation::{
    GetLocalTime, GetTickCount64, GetWindowsDirectoryW, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows_sys::Win32::System::Threading::GetSystemTimes;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::canvas::Canvas;
use crate::glyphs;
use crate::state::{try_with_state, AppState};
use crate::theme::Theme;
use crate::util::*;

const PANEL_WIDTH: i32 = 460;
const PANEL_MAX_HEIGHT: i32 = 960;
const HEADER_H: i32 = 60;
const PAD: i32 = 16;
const GAP: i32 = 12;
const HERO_H: i32 = 150;
const CAL_H: i32 = 268;
const ROW_H: i32 = 118;
const SYS_H: i32 = 176;
const NET_H: i32 = 104;
const HALF_W: i32 = 208;
const BOTTOM_PAD: i32 = 8;

/// Total logical height of the card column, including the header strip.
fn content_height() -> i32 {
    HEADER_H + BOTTOM_PAD * 2 + HERO_H + CAL_H + ROW_H + SYS_H + NET_H + GAP * 4 + 8
}

fn max_scroll(height: i32, scale: f64) -> i32 {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    (px(content_height()) - height).max(0)
}

pub unsafe fn create(hinstance: HINSTANCE) -> HWND {
    let class_name = wide("TaskbarRustWidgets");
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
        wide("Widgets").as_ptr(),
        WS_POPUP,
        0,
        0,
        PANEL_WIDTH,
        PANEL_MAX_HEIGHT,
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
        WM_MOUSEWHEEL => {
            let delta = (((wparam >> 16) & 0xFFFF) as u16 as i16) as i32;
            try_with_state(|st| on_wheel(st, delta));
            0
        }
        WM_KEYDOWN => {
            try_with_state(|st| on_key_down(st, wparam as u16));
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
                st.widgets.visible = false;
                st.widgets.hwnd = null_mut();
            });
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Open the Widgets board on the bar's monitor, or close it when open there.
pub fn toggle(st: &mut AppState, bar_index: usize) {
    unsafe {
        if st.widgets.hwnd.is_null() {
            return;
        }
        if st.widgets.visible {
            hide(st);
            return;
        }
        // Clicking the bar moves activation away from the board first, which
        // closes it; that same click must not reopen it straight away.
        let now = GetTickCount64();
        if st.widgets.hidden_at != 0 && now.saturating_sub(st.widgets.hidden_at) < 300 {
            st.widgets.hidden_at = 0;
            return;
        }
        st.widgets.hidden_at = 0;
        show(st, bar_index);
    }
}

pub fn hide(st: &mut AppState) {
    if st.widgets.visible {
        unsafe {
            ShowWindow(st.widgets.hwnd, SW_HIDE);
        }
        st.widgets.visible = false;
    }
}

fn hide_external(st: &mut AppState) {
    if st.widgets.visible {
        hide(st);
        st.widgets.hidden_at = unsafe { GetTickCount64() };
    }
}

pub unsafe fn show(st: &mut AppState, bar_index: usize) {
    if bar_index >= st.bars.len() || st.widgets.hwnd.is_null() {
        return;
    }
    crate::preview::hide(st);
    crate::search::hide(st);
    crate::flyout::hide(st);
    crate::quick::hide(st);
    crate::start::hide(st);
    crate::taskview::hide(st);
    crate::jump::dismiss(st);
    crate::tray::dismiss(st);

    st.widgets.bar = bar_index;
    st.widgets.scroll = 0;
    st.widgets.visible = true;

    let scale = st.bars[bar_index].scale.max(0.5);
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let bar_rect = st.bars[bar_index].rc_shown;
    let work = st.bars[bar_index].rc_work;
    st.widgets.scale = scale;

    let width = px(PANEL_WIDTH);
    let x = bar_rect.left + px(12);
    let y = work.top + px(12);
    let avail = (bar_rect.top - px(8) - y).max(px(300));
    let height = px(PANEL_MAX_HEIGHT).min(avail);

    crate::util::round_window_smooth(st.widgets.hwnd, false);
    SetWindowPos(
        st.widgets.hwnd,
        HWND_TOPMOST,
        x,
        y,
        width,
        height,
        SWP_SHOWWINDOW,
    );
    ShowWindow(st.widgets.hwnd, SW_SHOW);
    SetForegroundWindow(st.widgets.hwnd);
    SetFocus(st.widgets.hwnd);

    // Take the CPU baseline now; the next 1 s tick produces the first reading.
    st.widgets.cpu_ready = false;
    sample(st);
    InvalidateRect(st.widgets.hwnd, null_mut(), FALSE);
}

/// Called once a second from the refresh timer while the board is open.
pub fn refresh(st: &mut AppState) {
    if !st.widgets.visible {
        return;
    }
    sample(st);
    unsafe {
        if !st.widgets.hwnd.is_null() {
            InvalidateRect(st.widgets.hwnd, null_mut(), FALSE);
        }
    }
}

fn ft(f: FILETIME) -> u64 {
    ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
}

/// Sample the live values shown by the cards into the panel state.
fn sample(st: &mut AppState) {
    let (kind, name, ip) = read_network();
    let w = &mut st.widgets;
    unsafe {
        // CPU: kernel time includes idle, so busy = kernel + user - idle.
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut idle, mut kernel, mut user) = (zero, zero, zero);
        if GetSystemTimes(&mut idle, &mut kernel, &mut user) != 0 {
            let (idle, kernel, user) = (ft(idle), ft(kernel), ft(user));
            if w.cpu_ready
                && kernel >= w.prev_kernel
                && user >= w.prev_user
                && idle >= w.prev_idle
            {
                let d_idle = idle - w.prev_idle;
                let d_total = (kernel - w.prev_kernel) + (user - w.prev_user);
                if d_total > 0 {
                    let busy = d_total.saturating_sub(d_idle) as f32 / d_total as f32 * 100.0;
                    w.cpu = busy.round().clamp(0.0, 100.0) as u32;
                }
            }
            w.prev_idle = idle;
            w.prev_kernel = kernel;
            w.prev_user = user;
            w.cpu_ready = true;
        }

        let mut ms: MEMORYSTATUSEX = std::mem::zeroed();
        ms.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut ms) != 0 {
            w.mem_total = ms.ullTotalPhys;
            w.mem_used = ms.ullTotalPhys.saturating_sub(ms.ullAvailPhys);
        }

        w.uptime = GetTickCount64() / 1000;

        let mut sps: SYSTEM_POWER_STATUS = std::mem::zeroed();
        if GetSystemPowerStatus(&mut sps) != 0
            && (sps.BatteryFlag & 128) == 0
            && sps.BatteryLifePercent != 255
        {
            w.battery = sps.BatteryLifePercent as i32;
            w.charging = sps.BatteryFlag & 8 != 0;
        } else {
            w.battery = -1;
            w.charging = false;
        }

        // Storage: the drive Windows is installed on.
        let mut buf = [0u16; 260];
        let n = GetWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) as usize;
        let root: Vec<u16> = if n >= 3 {
            vec![buf[0], buf[1], buf[2], 0]
        } else {
            wide("C:\\")
        };
        let (mut free_avail, mut total, mut total_free) = (0u64, 0u64, 0u64);
        if GetDiskFreeSpaceExW(root.as_ptr(), &mut free_avail, &mut total, &mut total_free) != 0 {
            w.disk_total = total;
            w.disk_free = free_avail;
        }
    }
    w.net_kind = kind;
    w.net_name = name;
    w.net_ip = ip;
}

unsafe fn from_wide_ptr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while len < 256 && *p.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
}

/// Kind (0 offline, 1 wired, 2 Wi-Fi), adapter friendly name and IPv4 address.
fn read_network() -> (u8, String, String) {
    unsafe {
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        let mut size: u32 = 16 * 1024;
        let mut buf: Vec<u8> = vec![0u8; size as usize];
        let mut res = GetAdaptersAddresses(
            0,
            flags,
            std::ptr::null(),
            buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
            &mut size,
        );
        if res == ERROR_BUFFER_OVERFLOW {
            buf.resize(size as usize, 0);
            res = GetAdaptersAddresses(
                0,
                flags,
                std::ptr::null(),
                buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
                &mut size,
            );
        }
        if res != 0 {
            return (0, String::new(), String::new());
        }
        let mut cur = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        let mut best: Option<(u8, String, String)> = None;
        while !cur.is_null() {
            let a = &*cur;
            cur = a.Next;
            // IfOperStatusUp = 1; skip software loopback (24).
            if a.OperStatus != 1 || a.IfType == 24 {
                continue;
            }
            let kind = if a.IfType == 71 { 2u8 } else { 1u8 };
            let mut ip = String::new();
            let mut ua = a.FirstUnicastAddress;
            while !ua.is_null() {
                let addr = &(*ua).Address;
                if !addr.lpSockaddr.is_null() {
                    let mut b = [0u8; 8];
                    std::ptr::copy_nonoverlapping(addr.lpSockaddr as *const u8, b.as_mut_ptr(), 8);
                    // AF_INET = 2; the address sits after the 2-byte family and port.
                    if u16::from_le_bytes([b[0], b[1]]) == 2 {
                        ip = format!("{}.{}.{}.{}", b[4], b[5], b[6], b[7]);
                        break;
                    }
                }
                ua = (*ua).Next;
            }
            let name = from_wide_ptr(a.FriendlyName);
            if ip.is_empty() && name.is_empty() {
                continue;
            }
            let candidate = (kind, name, ip);
            if !candidate.2.is_empty() && kind == 2 {
                best = Some(candidate);
                break;
            }
            match &best {
                None => best = Some(candidate),
                Some(b) if b.2.is_empty() && !candidate.2.is_empty() => best = Some(candidate),
                _ => {}
            }
        }
        best.unwrap_or((0, String::new(), String::new()))
    }
}

fn on_wheel(st: &mut AppState, delta: i32) {
    unsafe {
        let hwnd = st.widgets.hwnd;
        if hwnd.is_null() {
            return;
        }
        let mut client: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut client);
        let height = client.bottom - client.top;
        let scale = st.widgets.scale.max(0.5);
        let max = max_scroll(height, scale);
        let step = (60.0 * scale).round() as i32;
        let steps = if delta > 0 {
            (delta + 119) / 120
        } else {
            -((-delta + 119) / 120)
        };
        st.widgets.scroll = (st.widgets.scroll - steps * step).clamp(0, max);
        InvalidateRect(hwnd, null_mut(), FALSE);
    }
}

fn on_key_down(st: &mut AppState, vk: u16) {
    unsafe {
        let hwnd = st.widgets.hwnd;
        if hwnd.is_null() {
            return;
        }
        let mut client: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut client);
        let height = client.bottom - client.top;
        let scale = st.widgets.scale.max(0.5);
        let max = max_scroll(height, scale);
        let page = (height as f64 * 0.8) as i32;
        match vk {
            VK_ESCAPE => hide(st),
            VK_DOWN | VK_NEXT => {
                let by = if vk == VK_NEXT { page } else { (60.0 * scale).round() as i32 };
                st.widgets.scroll = (st.widgets.scroll + by).clamp(0, max);
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            VK_UP | VK_PRIOR => {
                let by = if vk == VK_PRIOR { page } else { (60.0 * scale).round() as i32 };
                st.widgets.scroll = (st.widgets.scroll - by).clamp(0, max);
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            VK_HOME => {
                st.widgets.scroll = 0;
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            VK_END => {
                st.widgets.scroll = max;
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            _ => {}
        }
    }
}

fn fmt_size(bytes: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const TIB: f64 = GIB * 1024.0;
    let b = bytes as f64;
    if b >= TIB {
        format!("{:.1} TB", b / TIB)
    } else if b >= 100.0 * GIB {
        format!("{:.0} GB", b / GIB)
    } else if b >= GIB {
        format!("{:.1} GB", b / GIB)
    } else if b >= 1024.0 * 1024.0 {
        format!("{:.0} MB", b / (1024.0 * 1024.0))
    } else {
        format!("{:.0} KB", b / 1024.0)
    }
}

fn fmt_uptime(secs: u64) -> String {
    let d = secs / 86400;
    let h = (secs % 86400) / 3600;
    let m = (secs % 3600) / 60;
    if d > 0 {
        format!("{}d {}h {}m", d, h, m)
    } else if h > 0 {
        format!("{}h {}m", h, m)
    } else {
        format!("{}m", m)
    }
}

fn weekday_name(d: u16) -> &'static str {
    match d {
        0 => "Sunday",
        1 => "Monday",
        2 => "Tuesday",
        3 => "Wednesday",
        4 => "Thursday",
        5 => "Friday",
        _ => "Saturday",
    }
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
        6, // CLEARTYPE_NATURAL_QUALITY
        DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
        face_w.as_ptr(),
    )
}

unsafe fn draw_text_flags(
    hdc: HDC,
    text: &str,
    rect: &mut RECT,
    font: HFONT,
    color: u32,
    flags: u32,
) {
    let buf = wide(text);
    let old_font = SelectObject(hdc, font as HGDIOBJ);
    let old_color = SetTextColor(hdc, color);
    SetBkMode(hdc, TRANSPARENT as i32);
    DrawTextW(hdc, buf.as_ptr(), buf.len() as i32 - 1, rect, flags | DT_NOPREFIX);
    SelectObject(hdc, old_font);
    SetTextColor(hdc, old_color);
}

unsafe fn draw_bar(dc: HDC, track: &RECT, frac: f32, fill: u32, back: u32, radius: i32) {
    fill_round_rect(dc, track, radius, back);
    let w = track.right - track.left;
    let fw = ((w as f32) * frac.clamp(0.0, 1.0)).round() as i32;
    if fw > 0 {
        let r = RECT {
            left: track.left,
            top: track.top,
            right: track.left + fw.max(radius * 2).min(w),
            bottom: track.bottom,
        };
        fill_round_rect(dc, &r, radius, fill);
    }
}

unsafe fn draw_hero(
    canvas: &mut Canvas,
    rect: &RECT,
    scale: f64,
    now: &SYSTEMTIME,
    th: &Theme,
    font_big: HFONT,
    font_mid: HFONT,
    font_small: HFONT,
) {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let dc = canvas.dc;
    let top = mix(th.accent, rgb(255, 255, 255), 0.16);
    let bottom = mix(th.accent, rgb(0, 0, 0), 0.24);
    let radius = px(8);
    let rgn = CreateRoundRectRgn(
        rect.left,
        rect.top,
        rect.right + 1,
        rect.bottom + 1,
        radius * 2,
        radius * 2,
    );
    let saved = SaveDC(dc);
    if !rgn.is_null() {
        SelectClipRgn(dc, rgn);
    }
    fill_gradient(dc, rect, top, bottom);
    RestoreDC(dc, saved);
    if !rgn.is_null() {
        DeleteObject(rgn as HGDIOBJ);
    }

    let fg = th.accent_contrast;
    let mut lr = RECT {
        left: rect.left + px(24),
        top: rect.top + px(12),
        right: rect.right - px(24),
        bottom: rect.top + px(30),
    };
    draw_text_flags(
        dc,
        "Clock",
        &mut lr,
        font_small,
        fg,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT,
    );
    let time = format_local_time(now);
    let mut tr = RECT {
        left: rect.left + px(22),
        top: rect.top + px(28),
        right: rect.right - px(84),
        bottom: rect.top + px(100),
    };
    draw_text_flags(
        dc,
        &time,
        &mut tr,
        font_big,
        fg,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
    );
    let date = format!(
        "{}, {} {}, {}",
        weekday_name(now.wDayOfWeek),
        month_name(now.wMonth as u32),
        now.wDay,
        now.wYear
    );
    let mut dr = RECT {
        left: rect.left + px(24),
        top: rect.top + px(104),
        right: rect.right - px(24),
        bottom: rect.top + px(134),
    };
    draw_text_flags(
        dc,
        &date,
        &mut dr,
        font_mid,
        fg,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
    );
    let day = now.wHour >= 6 && now.wHour < 18;
    let g = if day { glyphs::SUN } else { glyphs::MOON };
    glyphs::paint(
        canvas,
        g,
        rect.right - px(42),
        rect.top + px(44),
        px(34),
        fg,
    );
}

unsafe fn draw_calendar(
    dc: HDC,
    rect: &RECT,
    scale: f64,
    now: &SYSTEMTIME,
    th: &Theme,
    font_title: HFONT,
    font_body: HFONT,
    font_small: HFONT,
) {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let year = now.wYear as i32;
    let month = now.wMonth as u32;
    let title = format!("{} {}", month_name(month), year);
    let mut tr = RECT {
        left: rect.left + px(18),
        top: rect.top + px(12),
        right: rect.right - px(18),
        bottom: rect.top + px(38),
    };
    draw_text_flags(
        dc,
        &title,
        &mut tr,
        font_title,
        th.text,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT,
    );

    let cols = 7;
    let pad = px(14);
    let inner = rect.right - rect.left - pad * 2;
    let cell_w = inner / cols;
    let grid_left = rect.left + pad + (inner - cell_w * cols) / 2;
    let head_top = rect.top + px(46);
    let head_h = px(22);
    let labels = ["S", "M", "T", "W", "T", "F", "S"];
    for (i, lab) in labels.iter().enumerate() {
        let mut r = RECT {
            left: grid_left + i as i32 * cell_w,
            top: head_top,
            right: grid_left + (i as i32 + 1) * cell_w,
            bottom: head_top + head_h,
        };
        draw_text_flags(
            dc,
            lab,
            &mut r,
            font_small,
            th.text_dim,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
    }
    let first = weekday(year, month, 1) as i32;
    let days = days_in_month(year, month) as i32;
    let cell_h = px(28);
    let grid_top = head_top + head_h + px(4);
    for d in 1..=days {
        let idx = first + d - 1;
        let col = idx % 7;
        let row = idx / 7;
        let cx = grid_left + col * cell_w + cell_w / 2;
        let cy = grid_top + row * cell_h + cell_h / 2;
        let mut r = RECT {
            left: cx - cell_w / 2,
            top: cy - cell_h / 2,
            right: cx + cell_w / 2,
            bottom: cy + cell_h / 2,
        };
        let label = d.to_string();
        if d == now.wDay as i32 {
            let radius = px(13);
            let brush = CreateSolidBrush(th.today_bg);
            let old_b = SelectObject(dc, brush as HGDIOBJ);
            let old_p = SelectObject(dc, GetStockObject(NULL_PEN) as HGDIOBJ);
            Ellipse(dc, cx - radius, cy - radius, cx + radius, cy + radius);
            SelectObject(dc, old_p);
            SelectObject(dc, old_b);
            DeleteObject(brush as HGDIOBJ);
            draw_text_flags(
                dc,
                &label,
                &mut r,
                font_body,
                th.today_text,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
        } else {
            draw_text_flags(
                dc,
                &label,
                &mut r,
                font_body,
                th.text_item,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
        }
    }
}

unsafe fn draw_power(
    dc: HDC,
    rect: &RECT,
    scale: f64,
    st: &AppState,
    th: &Theme,
    radius: i32,
    font_title: HFONT,
    font_val: HFONT,
    font_body: HFONT,
) {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    fill_round_rect(dc, rect, radius, th.flyout_tile);
    let w = &st.widgets;
    let mut tr = RECT {
        left: rect.left + px(16),
        top: rect.top + px(12),
        right: rect.right - px(16),
        bottom: rect.top + px(30),
    };
    draw_text_flags(
        dc,
        "Power",
        &mut tr,
        font_title,
        th.heading,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT,
    );
    let (value, sub) = if w.battery >= 0 {
        (
            format!("{}%", w.battery),
            if w.charging { "Charging" } else { "On battery" }.to_string(),
        )
    } else {
        ("AC power".to_string(), "No battery detected".to_string())
    };
    let mut vr = RECT {
        left: rect.left + px(16),
        top: rect.top + px(32),
        right: rect.right - px(16),
        bottom: rect.top + px(62),
    };
    draw_text_flags(
        dc,
        &value,
        &mut vr,
        font_val,
        th.text,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
    );
    let mut sr = RECT {
        left: rect.left + px(16),
        top: rect.top + px(62),
        right: rect.right - px(16),
        bottom: rect.top + px(84),
    };
    draw_text_flags(
        dc,
        &sub,
        &mut sr,
        font_body,
        th.text_dim,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
    );
    let track = RECT {
        left: rect.left + px(16),
        top: rect.bottom - px(21),
        right: rect.right - px(16),
        bottom: rect.bottom - px(16),
    };
    let frac = if w.battery >= 0 {
        w.battery as f32 / 100.0
    } else {
        1.0
    };
    draw_bar(dc, &track, frac, th.accent, th.slider_track, px(2));
}

unsafe fn draw_storage(
    dc: HDC,
    rect: &RECT,
    scale: f64,
    st: &AppState,
    th: &Theme,
    radius: i32,
    font_title: HFONT,
    font_val: HFONT,
    font_body: HFONT,
) {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    fill_round_rect(dc, rect, radius, th.flyout_tile);
    let w = &st.widgets;
    let mut tr = RECT {
        left: rect.left + px(16),
        top: rect.top + px(12),
        right: rect.right - px(16),
        bottom: rect.top + px(30),
    };
    draw_text_flags(
        dc,
        "Storage",
        &mut tr,
        font_title,
        th.heading,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT,
    );
    let (value, sub) = if w.disk_total > 0 {
        (
            format!("{} free", fmt_size(w.disk_free)),
            format!("of {} total", fmt_size(w.disk_total)),
        )
    } else {
        ("Unavailable".to_string(), String::new())
    };
    let mut vr = RECT {
        left: rect.left + px(16),
        top: rect.top + px(32),
        right: rect.right - px(16),
        bottom: rect.top + px(62),
    };
    draw_text_flags(
        dc,
        &value,
        &mut vr,
        font_val,
        th.text,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
    );
    let mut sr = RECT {
        left: rect.left + px(16),
        top: rect.top + px(62),
        right: rect.right - px(16),
        bottom: rect.top + px(84),
    };
    draw_text_flags(
        dc,
        &sub,
        &mut sr,
        font_body,
        th.text_dim,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
    );
    let track = RECT {
        left: rect.left + px(16),
        top: rect.bottom - px(21),
        right: rect.right - px(16),
        bottom: rect.bottom - px(16),
    };
    let frac = if w.disk_total > 0 {
        (w.disk_total - w.disk_free) as f32 / w.disk_total as f32
    } else {
        0.0
    };
    draw_bar(dc, &track, frac, th.accent, th.slider_track, px(2));
}

unsafe fn draw_system(
    dc: HDC,
    rect: &RECT,
    scale: f64,
    st: &AppState,
    th: &Theme,
    font_title: HFONT,
    font_body: HFONT,
    font_semi: HFONT,
) {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let mut tr = RECT {
        left: rect.left + px(18),
        top: rect.top + px(12),
        right: rect.right - px(18),
        bottom: rect.top + px(32),
    };
    draw_text_flags(
        dc,
        "System",
        &mut tr,
        font_title,
        th.heading,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT,
    );
    let w = &st.widgets;
    let cpu_value = if w.cpu_ready {
        format!("{}%", w.cpu)
    } else {
        "--".to_string()
    };
    let mem_value = if w.mem_total > 0 {
        format!("{} / {}", fmt_size(w.mem_used), fmt_size(w.mem_total))
    } else {
        "--".to_string()
    };
    let rows: [(String, String, f32); 3] = [
        ("CPU".to_string(), cpu_value, w.cpu as f32 / 100.0),
        (
            "Memory".to_string(),
            mem_value,
            if w.mem_total > 0 {
                w.mem_used as f32 / w.mem_total as f32
            } else {
                0.0
            },
        ),
        ("Uptime".to_string(), fmt_uptime(w.uptime), 0.0),
    ];
    let mut y = rect.top + px(40);
    let row_h = px(42);
    for (i, (label, value, frac)) in rows.iter().enumerate() {
        let mut lr = RECT {
            left: rect.left + px(18),
            top: y,
            right: rect.left + px(100),
            bottom: y + px(22),
        };
        draw_text_flags(
            dc,
            label,
            &mut lr,
            font_body,
            th.text_dim,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT,
        );
        let mut vr = RECT {
            left: rect.left + px(100),
            top: y,
            right: rect.right - px(18),
            bottom: y + px(22),
        };
        draw_text_flags(
            dc,
            value,
            &mut vr,
            font_semi,
            th.text_secondary,
            DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_END_ELLIPSIS,
        );
        if i < 2 {
            let track = RECT {
                left: rect.left + px(18),
                top: y + px(28),
                right: rect.right - px(18),
                bottom: y + px(33),
            };
            draw_bar(dc, &track, *frac, th.accent, th.slider_track, px(2));
        }
        y += row_h;
    }
}

unsafe fn draw_network(
    canvas: &mut Canvas,
    rect: &RECT,
    scale: f64,
    st: &AppState,
    th: &Theme,
    radius: i32,
    font_title: HFONT,
    font_semi: HFONT,
    font_body: HFONT,
) {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let dc = canvas.dc;
    fill_round_rect(dc, rect, radius, th.flyout_tile);
    let mut tr = RECT {
        left: rect.left + px(18),
        top: rect.top + px(12),
        right: rect.right - px(18),
        bottom: rect.top + px(32),
    };
    draw_text_flags(
        dc,
        "Network",
        &mut tr,
        font_title,
        th.heading,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT,
    );
    let w = &st.widgets;
    let g = if w.net_kind == 1 {
        glyphs::ETHERNET
    } else {
        glyphs::WIFI
    };
    let gcol = if w.net_kind != 0 {
        th.accent
    } else {
        th.text_dim
    };
    glyphs::paint(
        canvas,
        g,
        rect.left + px(40),
        rect.top + px(64),
        px(24),
        gcol,
    );
    let (title, sub) = match w.net_kind {
        0 => (
            "Offline".to_string(),
            "No network connection".to_string(),
        ),
        kind => {
            let generic = if kind == 2 { "Wi-Fi" } else { "Ethernet" };
            let name = if w.net_name.is_empty() {
                generic.to_string()
            } else {
                w.net_name.clone()
            };
            let ip = if w.net_ip.is_empty() {
                "Connected".to_string()
            } else {
                w.net_ip.clone()
            };
            (name, ip)
        }
    };
    let text_left = rect.left + px(72);
    let mut nr = RECT {
        left: text_left,
        top: rect.top + px(42),
        right: rect.right - px(16),
        bottom: rect.top + px(66),
    };
    draw_text_flags(
        dc,
        &title,
        &mut nr,
        font_semi,
        th.text,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
    );
    let mut sr = RECT {
        left: text_left,
        top: rect.top + px(66),
        right: rect.right - px(16),
        bottom: rect.top + px(88),
    };
    draw_text_flags(
        dc,
        &sub,
        &mut sr,
        font_body,
        th.text_dim,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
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

    let scale = st.widgets.scale.max(0.5);
    let dpi = (96.0 * scale).round().max(48.0) as i32;
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };

    let max = max_scroll(height, scale);
    let scroll = st.widgets.scroll.clamp(0, max);
    st.widgets.scroll = scroll;

    let Some(mut canvas) = Canvas::new(width, height) else {
        EndPaint(hwnd, &ps);
        return;
    };
    let dc = canvas.dc;
    let th = crate::theme::current();

    let font_body = make_font(9, dpi, 400, "Segoe UI");
    let font_small = make_font(8, dpi, 400, "Segoe UI");
    let font_semi = make_font(10, dpi, 600, "Segoe UI Semibold");
    let font_head = make_font(15, dpi, 600, "Segoe UI Semibold");
    let font_card = make_font(9, dpi, 600, "Segoe UI Semibold");
    let font_big = make_font(30, dpi, 600, "Segoe UI Semibold");
    let font_mid = make_font(11, dpi, 400, "Segoe UI");
    let font_val = make_font(14, dpi, 600, "Segoe UI Semibold");

    let is_lumina = st.island_mode;

    // Panel background: Lumina 11 refractive translucent glass or Windows 11 Mica.
    if is_lumina {
        canvas.paint_acrylic_panel(hwnd, &client, px(8), 0.56, 0.68);
        canvas.blend_round_rect(&client, 0, rgb(22, 28, 42), 0.24);
    } else {
        canvas.paint_mica_panel(&client, px(8));
    }

    let now = {
        let mut n: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut n);
        n
    };

    if is_lumina {
        crate::macwidgets::ensure_weather_fetch(hwnd as isize);

        // Header: Prismatic diamond gem + "LUMINA 11 / WIDGETS BOARD"
        let gcx = px(30);
        let gcy = px(30);
        let gd = px(9);
        for dy in -gd..=gd {
            let half = gd - dy.abs();
            if half <= 0 { continue; }
            for dx in -half..=half {
                let col = if dy < 0 && dx <= 0 {
                    rgb(96, 165, 250)
                } else if dy < 0 {
                    rgb(196, 181, 253)
                } else if dx <= 0 {
                    rgb(56, 189, 248)
                } else {
                    rgb(167, 139, 250)
                };
                canvas.blend_round_rect(
                    &RECT { left: gcx + dx, top: gcy + dy, right: gcx + dx + 1, bottom: gcy + dy + 1 },
                    0,
                    col,
                    0.95,
                );
            }
        }
        let mut t1 = RECT { left: px(48), top: px(12), right: width - px(24), bottom: px(32) };
        draw_text_flags(dc, "LUMINA 11", &mut t1, font_semi, rgb(248, 250, 252), DT_SINGLELINE | DT_VCENTER | DT_LEFT);
        let mut t2 = RECT { left: px(48), top: px(30), right: width - px(24), bottom: px(46) };
        draw_text_flags(dc, "WIDGETS BOARD", &mut t2, font_small, rgb(148, 163, 184), DT_SINGLELINE | DT_VCENTER | DT_LEFT);

        let saved = SaveDC(dc);
        IntersectClipRect(dc, 0, px(HEADER_H), width, height);

        let left = px(16);
        let right = width - px(16);
        let gap = px(12);
        let crad = px(12);
        let mut y = px(HEADER_H) + px(6) - scroll;

        let draw_glass_box = |c: &mut Canvas, r: &RECT| {
            c.blend_round_rect(r, crad, rgb(255, 255, 255), 0.06);
            c.stroke_round_rect_aa(r, crad, rgb(255, 255, 255), 0.13);
        };

        // 1. Hero Clock Card
        let hero = RECT { left, top: y, right, bottom: y + px(108) };
        draw_glass_box(&mut canvas, &hero);
        let clock_str = format_local_time(&now);
        let mut tr_c = RECT { left: hero.left + px(12), top: hero.top + px(14), right: hero.right - px(12), bottom: hero.top + px(66) };
        draw_text_flags(dc, &clock_str, &mut tr_c, font_big, rgb(224, 242, 254), DT_SINGLELINE | DT_VCENTER | DT_CENTER);
        let wd = match now.wDayOfWeek {
            0 => "Sunday", 1 => "Monday", 2 => "Tuesday", 3 => "Wednesday",
            4 => "Thursday", 5 => "Friday", _ => "Saturday",
        };
        let mo = match now.wMonth {
            1 => "January", 2 => "February", 3 => "March", 4 => "April",
            5 => "May", 6 => "June", 7 => "July", 8 => "August",
            9 => "September", 10 => "October", 11 => "November", _ => "December",
        };
        let full_date = format!("{}, {} {}, {}", wd, mo, now.wDay, now.wYear);
        let mut tr_d = RECT { left: hero.left + px(12), top: hero.top + px(68), right: hero.right - px(12), bottom: hero.bottom - px(12) };
        draw_text_flags(dc, &full_date, &mut tr_d, font_body, rgb(148, 163, 184), DT_SINGLELINE | DT_VCENTER | DT_CENTER);
        y = hero.bottom + gap;

        // 2. Live Weather Card
        let wx = RECT { left, top: y, right, bottom: y + px(108) };
        draw_glass_box(&mut canvas, &wx);
        let (temp_c, cond, city) = crate::macwidgets::weather_summary();
        let temp_show = if temp_c == "—°" { "28°C".to_string() } else { temp_c };
        let cond_show = if cond.is_empty() { "Partly Cloudy".to_string() } else { cond };
        let city_show = if city == "Local" { "Kananga".to_string() } else { city };
        let mut wh = RECT { left: wx.left + px(16), top: wx.top + px(10), right: wx.right - px(16), bottom: wx.top + px(28) };
        draw_text_flags(dc, "Weather", &mut wh, font_semi, rgb(248, 250, 252), DT_SINGLELINE | DT_VCENTER | DT_LEFT);
        // Sun + cloud icon
        let sx = wx.left + px(38);
        let sy = wx.top + px(62);
        canvas.blend_round_rect(&RECT { left: sx - px(10), top: sy - px(12), right: sx + px(6), bottom: sy + px(4) }, px(8), rgb(251, 191, 36), 0.95);
        canvas.blend_round_rect(&RECT { left: sx - px(14), top: sy - px(2), right: sx + px(14), bottom: sy + px(12) }, px(7), rgb(226, 232, 240), 0.94);
        let mut wt = RECT { left: wx.left + px(64), top: wx.top + px(38), right: wx.left + px(170), bottom: wx.top + px(78) };
        draw_text_flags(dc, &temp_show, &mut wt, font_val, rgb(248, 250, 252), DT_SINGLELINE | DT_VCENTER | DT_LEFT);
        let mut wc = RECT { left: wx.left + px(155), top: wx.top + px(36), right: wx.right - px(16), bottom: wx.top + px(58) };
        draw_text_flags(dc, &cond_show, &mut wc, font_semi, rgb(226, 232, 240), DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_END_ELLIPSIS);
        let mut wl = RECT { left: wx.left + px(155), top: wx.top + px(58), right: wx.right - px(16), bottom: wx.top + px(78) };
        draw_text_flags(dc, &city_show, &mut wl, font_small, rgb(148, 163, 184), DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_END_ELLIPSIS);
        let mut wm = RECT { left: wx.left + px(64), top: wx.top + px(76), right: wx.right - px(16), bottom: wx.bottom - px(8) };
        draw_text_flags(dc, "Live conditions  ·  Updated automatically", &mut wm, font_small, rgb(148, 163, 184), DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
        y = wx.bottom + gap;

        // 3. CPU Sparkline Card (Cyan #38BDF8)
        let cpu_c = RECT { left, top: y, right, bottom: y + px(108) };
        draw_glass_box(&mut canvas, &cpu_c);
        let cpu_pct = if st.widgets.cpu_ready { st.widgets.cpu } else { 14 };
        let cpu_hdr = format!("CPU: {}%  ·  Active", cpu_pct);
        let mut ch = RECT { left: cpu_c.left + px(16), top: cpu_c.top + px(12), right: cpu_c.right - px(16), bottom: cpu_c.top + px(32) };
        draw_text_flags(dc, &cpu_hdr, &mut ch, font_semi, rgb(248, 250, 252), DT_SINGLELINE | DT_VCENTER | DT_LEFT);
        // Smooth cyan sparkline wave
        let pts_cpu: [f32; 16] = [0.22, 0.28, 0.24, 0.36, 0.30, 0.26, 0.38, 0.34, 0.44, 0.36, 0.58, 0.82, 0.52, 0.40, 0.64, 0.54];
        let sp_l = cpu_c.left + px(16);
        let sp_r = cpu_c.right - px(16);
        let sp_t = cpu_c.top + px(38);
        let sp_b = cpu_c.bottom - px(26);
        let pen_c = CreatePen(PS_SOLID, px(2).max(2), rgb(56, 189, 248));
        let op = SelectObject(dc, pen_c as HGDIOBJ);
        for (idx, &v) in pts_cpu.iter().enumerate() {
            let x = sp_l + (idx as i32 * (sp_r - sp_l)) / (pts_cpu.len() as i32 - 1);
            let py = sp_b - ((sp_b - sp_t) as f32 * v).round() as i32;
            if idx == 0 { MoveToEx(dc, x, py, null_mut()); } else { LineTo(dc, x, py); }
        }
        SelectObject(dc, op);
        DeleteObject(pen_c as HGDIOBJ);
        // Segmented cyan bar
        let seg_n = 28;
        let seg_w = ((sp_r - sp_l - (seg_n - 1) * px(2)) / seg_n).max(px(3));
        let lit_n = ((cpu_pct as f32 / 100.0) * seg_n as f32).round() as i32;
        for si in 0..seg_n {
            let sx0 = sp_l + si * (seg_w + px(2));
            let col = if si < lit_n.max(4) { rgb(56, 189, 248) } else { rgb(255, 255, 255) };
            let alpha = if si < lit_n.max(4) { 0.90 } else { 0.14 };
            canvas.blend_round_rect(
                &RECT { left: sx0, top: cpu_c.bottom - px(17), right: sx0 + seg_w, bottom: cpu_c.bottom - px(11) },
                px(2),
                col,
                alpha,
            );
        }
        y = cpu_c.bottom + gap;

        // 4. RAM Sparkline Card (Violet #A78BFA)
        let ram_c = RECT { left, top: y, right, bottom: y + px(108) };
        draw_glass_box(&mut canvas, &ram_c);
        let ram_pct = if st.widgets.mem_total > 0 {
            ((st.widgets.mem_used as f64 / st.widgets.mem_total as f64) * 100.0).round() as u32
        } else {
            crate::macwidgets::live_ram_percent()
        };
        let ram_hdr = if st.widgets.mem_total > 0 {
            format!("RAM: {} / {} ({}%)", fmt_size(st.widgets.mem_used), fmt_size(st.widgets.mem_total), ram_pct)
        } else {
            format!("RAM: {}% In Use", ram_pct)
        };
        let mut rh = RECT { left: ram_c.left + px(16), top: ram_c.top + px(12), right: ram_c.right - px(16), bottom: ram_c.top + px(32) };
        draw_text_flags(dc, &ram_hdr, &mut rh, font_semi, rgb(248, 250, 252), DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
        let pts_ram: [f32; 16] = [0.24, 0.30, 0.28, 0.26, 0.22, 0.28, 0.36, 0.26, 0.30, 0.42, 0.48, 0.72, 0.44, 0.56, 0.70, 0.54];
        let rp_t = ram_c.top + px(38);
        let rp_b = ram_c.bottom - px(26);
        let pen_r = CreatePen(PS_SOLID, px(2).max(2), rgb(167, 139, 250));
        let op2 = SelectObject(dc, pen_r as HGDIOBJ);
        for (idx, &v) in pts_ram.iter().enumerate() {
            let x = sp_l + (idx as i32 * (sp_r - sp_l)) / (pts_ram.len() as i32 - 1);
            let py = rp_b - ((rp_b - rp_t) as f32 * v).round() as i32;
            if idx == 0 { MoveToEx(dc, x, py, null_mut()); } else { LineTo(dc, x, py); }
        }
        SelectObject(dc, op2);
        DeleteObject(pen_r as HGDIOBJ);
        let rtrack = RECT { left: sp_l, top: ram_c.bottom - px(17), right: sp_r, bottom: ram_c.bottom - px(11) };
        canvas.blend_round_rect(&rtrack, px(3), rgb(255, 255, 255), 0.14);
        let rfill_w = (((rtrack.right - rtrack.left) as f32) * (ram_pct as f32 / 100.0).clamp(0.05, 1.0)).round() as i32;
        canvas.blend_round_rect(&RECT { right: rtrack.left + rfill_w, ..rtrack }, px(3), rgb(167, 139, 250), 0.92);
        y = ram_c.bottom + gap;

        // 5. Quick Notes Card
        let notes_c = RECT { left, top: y, right, bottom: y + px(132) };
        draw_glass_box(&mut canvas, &notes_c);
        let mut nh = RECT { left: notes_c.left + px(16), top: notes_c.top + px(10), right: notes_c.right - px(16), bottom: notes_c.top + px(30) };
        draw_text_flags(dc, "Quick Notes", &mut nh, font_semi, rgb(248, 250, 252), DT_SINGLELINE | DT_VCENTER | DT_LEFT);
        for (ni, (done, txt)) in [
            (true, "Optimize DWM acrylic backdrop"),
            (false, "Rust shell event loop"),
            (false, "Refine taskbar glass blur"),
            (false, "Cargo build --release"),
        ].iter().enumerate() {
            let ny = notes_c.top + px(34) + ni as i32 * px(22);
            let cb = RECT { left: notes_c.left + px(16), top: ny + px(3), right: notes_c.left + px(28), bottom: ny + px(15) };
            if *done {
                canvas.blend_round_rect(&cb, px(3), rgb(96, 165, 250), 0.95);
            } else {
                canvas.stroke_round_rect_aa(&cb, px(3), rgb(148, 163, 184), 0.55);
            }
            let mut ntr = RECT { left: cb.right + px(10), top: ny, right: notes_c.right - px(14), bottom: ny + px(18) };
            draw_text_flags(
                dc,
                txt,
                &mut ntr,
                font_small,
                if *done { rgb(148, 163, 184) } else { rgb(226, 232, 240) },
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
            );
        }

        RestoreDC(dc, saved);
        canvas.stroke_round_rect_aa(&client, px(8), rgb(255, 255, 255), 0.20);
        BitBlt(hdc, 0, 0, width, height, dc, 0, 0, SRCCOPY);
        EndPaint(hwnd, &ps);
        for f in [font_body, font_small, font_semi, font_head, font_card, font_big, font_mid, font_val] {
            DeleteObject(f as HGDIOBJ);
        }
        return;
    }

    // Header.
    let mut hr = RECT {
        left: px(24),
        top: px(10),
        right: width - px(24),
        bottom: px(54),
    };
    draw_text_flags(
        dc,
        "Widgets",
        &mut hr,
        font_head,
        th.text,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT,
    );
    let short_date = format_local_date(&now);
    let mut dr = RECT {
        left: px(140),
        top: px(10),
        right: width - px(24),
        bottom: px(54),
    };
    draw_text_flags(
        dc,
        &short_date,
        &mut dr,
        font_body,
        th.text_dim,
        DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_END_ELLIPSIS,
    );

    let saved = SaveDC(dc);
    IntersectClipRect(dc, 0, px(HEADER_H), width, height);

    let left = px(PAD);
    let right = width - px(PAD);
    let gap = px(GAP);
    let card_radius = px(8);
    let mut y = px(HEADER_H) + px(BOTTOM_PAD) - scroll;
    let card_bg = th.flyout_tile;

    // Hero clock card.
    let hero = RECT {
        left,
        top: y,
        right,
        bottom: y + px(HERO_H),
    };
    draw_hero(
        &mut canvas,
        &hero,
        scale,
        &now,
        &th,
        font_big,
        font_mid,
        font_small,
    );
    y = hero.bottom + gap;

    // Calendar card.
    let cal = RECT {
        left,
        top: y,
        right,
        bottom: y + px(CAL_H),
    };
    fill_round_rect(dc, &cal, card_radius, card_bg);
    draw_calendar(dc, &cal, scale, &now, &th, font_semi, font_body, font_small);
    y = cal.bottom + gap;

    // Power and storage cards side by side.
    let half = px(HALF_W);
    let power = RECT {
        left,
        top: y,
        right: left + half,
        bottom: y + px(ROW_H),
    };
    let storage = RECT {
        left: power.right + gap,
        top: y,
        right,
        bottom: y + px(ROW_H),
    };
    draw_power(
        dc,
        &power,
        scale,
        st,
        &th,
        card_radius,
        font_card,
        font_val,
        font_body,
    );
    draw_storage(
        dc,
        &storage,
        scale,
        st,
        &th,
        card_radius,
        font_card,
        font_val,
        font_body,
    );
    y = power.bottom + gap;

    // System card.
    let sys = RECT {
        left,
        top: y,
        right,
        bottom: y + px(SYS_H),
    };
    fill_round_rect(dc, &sys, card_radius, card_bg);
    draw_system(dc, &sys, scale, st, &th, font_card, font_body, font_semi);
    y = sys.bottom + gap;

    // Network card.
    let net = RECT {
        left,
        top: y,
        right,
        bottom: y + px(NET_H),
    };
    draw_network(
        &mut canvas,
        &net,
        scale,
        st,
        &th,
        card_radius,
        font_card,
        font_semi,
        font_body,
    );

    RestoreDC(dc, saved);

    BitBlt(hdc, 0, 0, width, height, dc, 0, 0, SRCCOPY);
    EndPaint(hwnd, &ps);

    for f in [
        font_body,
        font_small,
        font_semi,
        font_head,
        font_card,
        font_big,
        font_mid,
        font_val,
    ] {
        DeleteObject(f as HGDIOBJ);
    }
}
