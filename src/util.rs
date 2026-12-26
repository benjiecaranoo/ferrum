use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::{ExtractIconExW, ShellExecuteW};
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

/// Icon of an executable on disk.
pub unsafe fn exe_icon_from_path(path: &str) -> HICON {
    let mut large: HICON = std::ptr::null_mut();
    let mut small: HICON = std::ptr::null_mut();
    ExtractIconExW(wide(path).as_ptr(), 0, &mut large, &mut small, 1);
    // Keep the small icon when we got one, but never free the handle we return.
    if !large.is_null() && !small.is_null() {
        DestroyIcon(large);
    }
    let icon = if !small.is_null() { small } else { large };
    icon
}

/// Icon of the executable that owns `hwnd`.
pub unsafe fn exe_icon(hwnd: HWND) -> HICON {
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == 0 {
        return std::ptr::null_mut();
    }
    let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if process.is_null() {
        return std::ptr::null_mut();
    }
    let mut size = 260u32;
    let mut buf = vec![0u16; 260];
    let ok = QueryFullProcessImageNameW(process, 0, buf.as_mut_ptr(), &mut size);
    CloseHandle(process);
    if ok == 0 {
        return std::ptr::null_mut();
    }
    let path = String::from_utf16_lossy(&buf[..size as usize]);
    exe_icon_from_path(&path)
}

/// Icon for a task, copied so we own the handle.
pub unsafe fn window_icon(hwnd: HWND) -> HICON {
    let mut icon = SendMessageW(hwnd, WM_GETICON, ICON_SMALL2 as WPARAM, 0 as LPARAM) as HICON;
    if icon.is_null() {
        icon = SendMessageW(hwnd, WM_GETICON, ICON_BIG as WPARAM, 0 as LPARAM) as HICON;
    }
    if icon.is_null() {
        icon = GetClassLongW(hwnd, GCLP_HICONSM) as usize as HICON;
    }
    if icon.is_null() {
        let owned = exe_icon(hwnd);
        if owned.is_null() {
            return std::ptr::null_mut();
        }
        let copy = CopyIcon(owned);
        DestroyIcon(owned);
        return copy;
    }
    CopyIcon(icon)
}

/// Full path of the executable that owns `hwnd`.
pub unsafe fn exe_path(hwnd: HWND) -> String {
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, &mut pid);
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
