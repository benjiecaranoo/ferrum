use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Globalization::{GetDateFormatEx, GetTimeFormatEx, DATE_SHORTDATE, TIME_NOSECONDS};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
    IP_ADAPTER_ADDRESSES_LH,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY_CURRENT_USER, KEY_QUERY_VALUE, REG_DWORD,
};
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

/// Blend two colours, `t` in 0..=1.
pub fn mix(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let lerp = |x: u32, y: u32| -> u32 {
        let v = (x as f32) + ((y as f32) - (x as f32)) * t;
        v.clamp(0.0, 255.0) as u32
    };
    rgb(
        lerp(a & 0xFF, b & 0xFF) as u8,
        lerp((a >> 8) & 0xFF, (b >> 8) & 0xFF) as u8,
        lerp((a >> 16) & 0xFF, (b >> 16) & 0xFF) as u8,
    )
}

pub unsafe fn draw_text(
    hdc: HDC,
    text: &str,
    rect: &mut RECT,
    font: HFONT,
    color: u32,
    align_right: bool,
) {
    let buf = wide(text);
    let old_font = SelectObject(hdc, font as HGDIOBJ);
    let old_color = SetTextColor(hdc, color);
    SetBkMode(hdc, TRANSPARENT as i32);
    let mut flags = DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX;
    if align_right {
        flags |= DT_RIGHT;
    } else {
        flags |= DT_LEFT;
    }
    DrawTextW(hdc, buf.as_ptr(), buf.len() as i32 - 1, rect, flags);
    SelectObject(hdc, old_font);
    SetTextColor(hdc, old_color);
}

pub unsafe fn fill_round_rect(hdc: HDC, rect: &RECT, radius: i32, color: u32) {
    let brush = CreateSolidBrush(color);
    let old = SelectObject(hdc, brush as HGDIOBJ);
    let old_pen = SelectObject(hdc, GetStockObject(NULL_PEN) as HGDIOBJ);
    RoundRect(
        hdc,
        rect.left,
        rect.top,
        rect.right,
        rect.bottom,
        radius * 2,
        radius * 2,
    );
    SelectObject(hdc, old_pen);
    SelectObject(hdc, old);
    DeleteObject(brush as HGDIOBJ);
}

#[allow(dead_code)]
pub unsafe fn stroke_round_rect(hdc: HDC, rect: &RECT, radius: i32, color: u32) {
    let pen = CreatePen(PS_SOLID, 1, color);
    let old = SelectObject(hdc, pen as HGDIOBJ);
    let brush = CreateSolidBrush(color);
    let old_b = SelectObject(hdc, brush as HGDIOBJ);
    RoundRect(
        hdc,
        rect.left,
        rect.top,
        rect.right,
        rect.bottom,
        radius * 2,
        radius * 2,
    );
    SelectObject(hdc, old);
    SelectObject(hdc, old_b);
    DeleteObject(pen as HGDIOBJ);
    DeleteObject(brush as HGDIOBJ);
}

/// Vertical gradient, one solid brush per row.
pub unsafe fn fill_gradient(hdc: HDC, rect: &RECT, top: u32, bottom: u32) {
    let height = rect.bottom - rect.top;
    if height <= 0 {
        return;
    }
    for y in 0..height {
        let t = y as f32 / height as f32;
        let brush = CreateSolidBrush(mix(top, bottom, t));
        let old = SelectObject(hdc, brush as HGDIOBJ);
        FillRect(
            hdc,
            &mut RECT {
                left: rect.left,
                top: rect.top + y,
                right: rect.right,
                bottom: rect.top + y + 1,
            },
            brush,
        );
        SelectObject(hdc, old);
        DeleteObject(brush as HGDIOBJ);
    }
}

pub unsafe fn window_title(hwnd: HWND) -> String {
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; len as usize + 1];
    let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize])
}

unsafe fn exe_path_of_pid(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if process.is_null() {
        return String::new();
    }
    let mut size = 260u32;
    let mut buf = vec![0u16; 260];
    let ok = QueryFullProcessImageNameW(process, 0, buf.as_mut_ptr(), &mut size);
    CloseHandle(process);
    if ok == 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..size as usize])
}

/// Full path of the executable that owns `hwnd`. UWP apps run inside a frame
/// owned by ApplicationFrameHost.exe; resolve those frames to the hosted app's
/// executable so they group with, and take the icon of, the real app.
pub unsafe fn exe_path(hwnd: HWND) -> String {
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == 0 {
        return String::new();
    }
    let mut path = exe_path_of_pid(pid);
    if path.to_lowercase().ends_with("\\applicationframehost.exe") {
        if let Some(hosted_pid) = hosted_app_pid(hwnd, pid) {
            let hosted = exe_path_of_pid(hosted_pid);
            if !hosted.is_empty() {
                path = hosted;
            }
        }
    }
    path
}

/// PID of the first child window that belongs to a different process than the
/// frame host — for an ApplicationFrameWindow that is the hosted UWP app.
unsafe fn hosted_app_pid(frame: HWND, host_pid: u32) -> Option<u32> {
    let mut ctx: [u32; 2] = [host_pid, 0];
    EnumChildWindows(
        frame,
        Some(child_app_proc),
        &mut ctx as *mut [u32; 2] as isize,
    );
    if ctx[1] != 0 {
        Some(ctx[1])
    } else {
        None
    }
}

unsafe extern "system" fn child_app_proc(hwnd: HWND, lparam: isize) -> windows_sys::core::BOOL {
    if lparam != 0 {
        let ctx = lparam as *mut u32;
        if *ctx.add(1) == 0 {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid != 0 && pid != *ctx {
                *ctx.add(1) = pid;
                return 0;
            }
        }
    }
    1
}

pub unsafe fn launch(path: &str) {
    ShellExecuteW(
        std::ptr::null_mut(),
        wide("open").as_ptr(),
        wide(path).as_ptr(),
        std::ptr::null(),
        std::ptr::null(),
        SW_SHOWNORMAL,
    );
}

pub unsafe fn open_uri(uri: &str) {
    ShellExecuteW(
        std::ptr::null_mut(),
        wide("open").as_ptr(),
        wide(uri).as_ptr(),
        std::ptr::null(),
        std::ptr::null(),
        SW_SHOWNORMAL,
    );
}

pub unsafe fn press_keys(keys: &[u16]) {
    for &k in keys {
        keybd_event(k as u8, 0, 0, 0);
    }
    for &k in keys.iter().rev() {
        keybd_event(k as u8, 0, KEYEVENTF_KEYUP, 0);
    }
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm).
pub fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as i64;
    let mp = ((m + 9) % 12) as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era as i64 * 146097 + doe - 719468
}

/// 0 = Sunday .. 6 = Saturday
pub fn weekday(y: i32, m: u32, d: u32) -> u32 {
    (days_from_civil(y, m, d) + 4).rem_euclid(7) as u32
}

pub fn days_in_month(y: i32, m: u32) -> u32 {
    let next = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    let span = days_from_civil(next.0, next.1, 1) - days_from_civil(y, m, 1);
    span as u32
}


/// Format the current time using the user's locale settings, exactly as the
/// Windows 11 tray clock does (12- or 24-hour as configured, no seconds).
pub unsafe fn format_local_time(now: &SYSTEMTIME) -> String {
    let mut buf = [0u16; 64];
    let n = GetTimeFormatEx(
        std::ptr::null(),
        TIME_NOSECONDS,
        now,
        std::ptr::null(),
        buf.as_mut_ptr(),
        buf.len() as i32,
    );
    if n > 0 {
        String::from_utf16_lossy(&buf[..(n as usize).saturating_sub(1)])
    } else {
        format!("{:02}:{:02}", now.wHour, now.wMinute)
    }
}

/// Format the current date using the user's short-date pattern.
pub unsafe fn format_local_date(now: &SYSTEMTIME) -> String {
    let mut buf = [0u16; 64];
    let n = GetDateFormatEx(
        std::ptr::null(),
        DATE_SHORTDATE,
        now,
        std::ptr::null(),
        buf.as_mut_ptr(),
        buf.len() as i32,
        std::ptr::null(),
    );
    if n > 0 {
        String::from_utf16_lossy(&buf[..(n as usize).saturating_sub(1)])
    } else {
        format!("{:02}/{:02}/{:04}", now.wMonth, now.wDay, now.wYear)
    }
}

fn rgb_to_hsv(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d == 0.0 {
        0.0
    } else if max == r {
        60.0 * (((g - b) / d) % 6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let h = if h < 0.0 { h + 360.0 } else { h };
    let s = if max == 0.0 { 0.0 } else { d / max };
    (h, s, max)
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> (f32, f32, f32) {
    let c = v * s;
    let hp = (h.rem_euclid(360.0)) / 60.0;
    let x = c * (1.0 - ((hp % 2.0) - 1.0).abs());
    let (r1, g1, b1) = match hp as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    (r1 + m, g1 + m, b1 + m)
}

/// Light accent shade used for the focused taskbar indicator in dark mode.
/// Windows derives its "accent light" palette from the DWM colourisation
/// colour; warm hues are nudged toward the light highlight and desaturated.
fn highlight_from_accent(r: u8, g: u8, b: u8) -> u32 {
    let (h, s, v) = rgb_to_hsv(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
    let h2 = if h < 40.0 || h > 320.0 {
        (h + 16.0) % 360.0
    } else {
        h
    };
    let (r2, g2, b2) = hsv_to_rgb(h2, s * 0.59, v.max(0.953));
    rgb(
        (r2 * 255.0).round().clamp(0.0, 255.0) as u8,
        (g2 * 255.0).round().clamp(0.0, 255.0) as u8,
        (b2 * 255.0).round().clamp(0.0, 255.0) as u8,
    )
}

unsafe fn read_accent_highlight() -> Option<u32> {
    let mut hkey: windows_sys::Win32::System::Registry::HKEY = std::ptr::null_mut();
    let sub = wide("Software\\Microsoft\\Windows\\DWM");
    if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_QUERY_VALUE, &mut hkey) != 0 {
        return None;
    }
    let name = wide("ColorizationColor");
    let mut ty = 0u32;
    let mut val = 0u32;
    let mut size = 4u32;
    let res = RegQueryValueExW(
        hkey,
        name.as_ptr(),
        std::ptr::null(),
        &mut ty,
        &mut val as *mut u32 as *mut u8,
        &mut size,
    );
    RegCloseKey(hkey);
    if res != 0 || ty != REG_DWORD {
        return None;
    }
    let r = ((val >> 16) & 0xFF) as u8;
    let g = ((val >> 8) & 0xFF) as u8;
    let b = (val & 0xFF) as u8;
    Some(highlight_from_accent(r, g, b))
}

/// Accent highlight colour for the focused app pill, cached for the process.
pub fn accent_highlight() -> u32 {
    use std::sync::OnceLock;
    static CACHE: OnceLock<u32> = OnceLock::new();
    *CACHE.get_or_init(|| unsafe { read_accent_highlight().unwrap_or(rgb(243, 128, 100)) })
}

unsafe fn read_accent_color() -> Option<u32> {
    let mut hkey: windows_sys::Win32::System::Registry::HKEY = std::ptr::null_mut();
    let sub = wide("Software\\Microsoft\\Windows\\DWM");
    if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_QUERY_VALUE, &mut hkey) != 0 {
        return None;
    }
    let name = wide("ColorizationColor");
    let mut ty = 0u32;
    let mut val = 0u32;
    let mut size = 4u32;
    let res = RegQueryValueExW(
        hkey,
        name.as_ptr(),
        std::ptr::null(),
        &mut ty,
        &mut val as *mut u32 as *mut u8,
        &mut size,
    );
    RegCloseKey(hkey);
    if res != 0 || ty != REG_DWORD {
        return None;
    }
    let r = ((val >> 16) & 0xFF) as u8;
    let g = ((val >> 8) & 0xFF) as u8;
    let b = (val & 0xFF) as u8;
    Some(rgb(r, g, b))
}

/// System accent colour used for active Quick Settings tiles and sliders.
pub fn accent_color() -> u32 {
    use std::sync::OnceLock;
    static CACHE: OnceLock<u32> = OnceLock::new();
    *CACHE.get_or_init(|| unsafe { read_accent_color().unwrap_or(rgb(0, 120, 212)) })
}

/// True when an 802.11 adapter is connected, so the tray should show Wi-Fi
/// rather than the wired Ethernet glyph.
pub unsafe fn network_is_wifi() -> bool {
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
        return false;
    }
    let mut cur = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    while !cur.is_null() {
        let adapter = &*cur;
        // IfOperStatusUp = 1, IF_TYPE_IEEE80211 = 71
        if adapter.OperStatus == 1 && adapter.IfType == 71 {
            return true;
        }
        cur = adapter.Next;
    }
    false
}

pub fn month_name(m: u32) -> &'static str {
    match m {
        1 => "January",
        2 => "February",
        3 => "March",
        4 => "April",
        5 => "May",
        6 => "June",
        7 => "July",
        8 => "August",
        9 => "September",
        10 => "October",
        11 => "November",
        _ => "December",
    }
}
