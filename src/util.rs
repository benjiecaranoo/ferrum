use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Globalization::{GetDateFormatEx, GetTimeFormatEx, DATE_SHORTDATE, TIME_NOSECONDS};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
    IP_ADAPTER_ADDRESSES_LH,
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

/// Windows 11 style caption/interactive close red.
pub const CLOSE_RED: u32 = rgb(196, 43, 28);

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

/// Panel surface: the flat panel colour with a faint lighter sheen along the
/// top edge, so popups read as raised surfaces instead of flat slabs.
pub unsafe fn fill_panel(hdc: HDC, rect: &RECT, color: u32) {
    let top = mix(color, rgb(255, 255, 255), 0.045);
    fill_gradient(hdc, rect, top, color);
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
    let lower = path.trim().to_ascii_lowercase();
    if lower.ends_with("\\winstore.app.exe") || lower == "winstore.app.exe" {
        open_uri("ms-windows-store:");
        return;
    }
    let is_explorer = lower == "explorer.exe"
        || lower == "explorer"
        || lower.ends_with("\\explorer.exe")
        || lower.ends_with("\\file explorer.lnk");
    if is_explorer {
        if let Some(p) = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("winrust-explorer.exe")))
            .filter(|p| p.exists())
        {
            let target = p.to_string_lossy();
            ShellExecuteW(
                std::ptr::null_mut(),
                wide("open").as_ptr(),
                wide(&target).as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            );
            return;
        }
    }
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
    // When Ferrum replaces explorer.exe, UWP `ms-settings:` URIs fail with
    // "File system error (-2147219200)" or "The app didn't start in the required time".
    // Route directly to Ferrum Settings pages or native Control Panel tools instead.
    let explorer_shell_alive = !FindWindowW(wide("Progman").as_ptr(), std::ptr::null()).is_null();
    if uri.starts_with("ms-windows-store:") && !explorer_shell_alive {
        // Without explorer.exe, native WinStore.App stalls with no ApplicationFrameHost.
        // Prefer our native zero-dependency Ferrum Store (winget UI), falling back to web.
        let sibling = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("winrust-store.exe")));
        if let Some(exe) = sibling.filter(|p| p.exists()) {
            let _ = std::process::Command::new(exe).spawn();
            return;
        }
        let edge = "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe";
        let chrome = "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe";
        let app_arg = "--app=https://apps.microsoft.com";
        if std::path::Path::new(edge).exists() {
            let _ = std::process::Command::new(edge).arg(app_arg).spawn();
        } else if std::path::Path::new(chrome).exists() {
            let _ = std::process::Command::new(chrome).arg(app_arg).spawn();
        } else {
            ShellExecuteW(
                std::ptr::null_mut(),
                wide("open").as_ptr(),
                wide("https://apps.microsoft.com").as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            );
        }
        return;
    }
    if uri.starts_with("ms-settings:") {
        let ferrum_page = if uri.starts_with("ms-settings:display")
            || uri.starts_with("ms-settings:nightlight")
        {
            Some("display")
        } else if uri.starts_with("ms-settings:personalization") {
            Some("personalization")
        } else if uri.starts_with("ms-settings:network") {
            Some("network")
        } else if uri.starts_with("ms-settings:bluetooth") || uri.starts_with("ms-settings:devices") {
            Some("bluetooth")
        } else if uri.starts_with("ms-settings:sound") || uri.starts_with("ms-settings:powersleep") {
            Some("system")
        } else if uri.starts_with("ms-settings:apps") || uri.starts_with("ms-settings:startup") {
            Some("apps")
        } else if uri.starts_with("ms-settings:dateandtime") || uri.starts_with("ms-settings:region") {
            Some("time")
        } else if uri.starts_with("ms-settings:easeofaccess") {
            Some("accessibility")
        } else if uri.starts_with("ms-settings:gaming") {
            Some("gaming")
        } else if uri.starts_with("ms-settings:windowsupdate") || uri.starts_with("ms-settings:privacy") {
            Some("security")
        } else if uri.starts_with("ms-settings:about") {
            Some("about")
        } else {
            Some("personalization")
        };
        open_settings(ferrum_page);
        return;
    }

    ShellExecuteW(
        std::ptr::null_mut(),
        wide("open").as_ptr(),
        wide(uri).as_ptr(),
        std::ptr::null(),
        std::ptr::null(),
        SW_SHOWNORMAL,
    );
}

/// Launch Ferrum Settings (`winrust-settings.exe`) optionally deep-linked to a
/// page (`"system"`, `"personalization"`, `"ferrum"`, `"network"`, `"apps"`,
/// `"time"`, `"security"`, `"about"`), falling back to `ms-settings:`.
pub unsafe fn open_settings(page: Option<&str>) {
    let exe = std::env::var("LOCALAPPDATA")
        .map(|p| {
            std::path::PathBuf::from(p)
                .join("Programs")
                .join("winrust-taskbar")
                .join("winrust-settings.exe")
        })
        .ok()
        .filter(|p| p.exists());
    if let Some(path) = exe {
        let params = page.map(wide);
        ShellExecuteW(
            std::ptr::null_mut(),
            wide("open").as_ptr(),
            wide(&path.to_string_lossy()).as_ptr(),
            params.as_ref().map(|v| v.as_ptr()).unwrap_or(std::ptr::null()),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
    } else {
        open_uri("ms-settings:");
    }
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

/// Apply Windows 11 hardware-accelerated anti-aliased rounded corners
/// (replaces jagged 1-bit `CreateRoundRectRgn` / `SetWindowRgn` masks).
pub unsafe fn round_window_smooth(hwnd: HWND, small: bool) {
    if hwnd.is_null() {
        return;
    }
    windows_sys::Win32::Graphics::Gdi::SetWindowRgn(hwnd, std::ptr::null_mut(), TRUE);
    let pref: u32 = if small { 3 } else { 2 }; // DWMWCP_ROUNDSMALL=3, DWMWCP_ROUND=2
    let _ = windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
        hwnd,
        33, // DWMWA_WINDOW_CORNER_PREFERENCE
        &pref as *const u32 as *const _,
        std::mem::size_of::<u32>() as u32,
    );
    // Dynamic Ferrum edge border color.
    let rim_border: u32 = crate::theme::rim_colors().dwm_border;
    let _ = windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
        hwnd,
        34, // DWMWA_BORDER_COLOR
        &rim_border as *const u32 as *const _,
        std::mem::size_of::<u32>() as u32,
    );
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
