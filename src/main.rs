#![windows_subsystem = "windows"]
#![allow(non_snake_case)]

//! A real Windows taskbar replacement, written from scratch against the Win32 API.
//!
//!  * Always-on-top, tool-window style bar pinned to the bottom of the screen.
//!  * Live list of running top-level windows with their real application icons.
//!  * Click a task to focus it, click the focused task to minimise it.
//!  * Start button (Windows key), Show Desktop button, live clock + date.

use std::collections::HashMap;
use std::mem::zeroed;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::ExtractIconExW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::BOOL;

const START_BUTTON: i32 = 48;
const CLOCK_WIDTH: i32 = 92;
const SHOW_DESKTOP: i32 = 12;
const TASK_MIN_WIDTH: i32 = 60;
const TASK_MAX_WIDTH: i32 = 200;

const COLOR_BAR: u32 = rgb(24, 24, 28);
const COLOR_BUTTON: u32 = rgb(44, 44, 50);
const COLOR_HOVER: u32 = rgb(72, 72, 82);
const COLOR_ACTIVE: u32 = rgb(58, 58, 66);
const COLOR_TEXT: u32 = rgb(236, 236, 240);
const COLOR_DIM: u32 = rgb(160, 160, 170);

const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

#[derive(Clone)]
struct TaskItem {
    hwnd: HWND,
    title: String,
    icon: HICON,
    rect: RECT,
}

#[derive(Clone)]
struct App {
    tasks: Vec<TaskItem>,
    start_rect: RECT,
    desktop_rect: RECT,
    clock_rect: RECT,
    clock_text: String,
    date_text: String,
    hover: Option<usize>,
    hover_start: bool,
    hover_desktop: bool,
    dpi: u32,
    scale: f64,
}

impl App {
    fn new() -> Self {
        Self {
            tasks: Vec::new(),
            start_rect: RECT { left: 0, top: 0, right: 0, bottom: 0 },
            desktop_rect: RECT { left: 0, top: 0, right: 0, bottom: 0 },
            clock_rect: RECT { left: 0, top: 0, right: 0, bottom: 0 },
            clock_text: String::new(),
            date_text: String::new(),
            hover: None,
            hover_start: false,
            hover_desktop: false,
            dpi: 96,
            scale: 1.0,
        }
    }
}

thread_local! {
    static APP: std::cell::RefCell<App> = std::cell::RefCell::new(App::new());
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn window_title(hwnd: HWND) -> String {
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

/// Fallback: pull the icon straight out of the window's executable.
/// Modern apps (Electron, UWP, ...) usually answer WM_GETICON with nothing,
/// so this is what actually makes the task buttons look right.
unsafe fn exe_icon(hwnd: HWND) -> HICON {
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == 0 {
        return null_mut();
    }

    let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
    if process.is_null() {
        return null_mut();
    }
    let mut size = 260u32;
    let mut buf = vec![0u16; 260];
    let ok = QueryFullProcessImageNameW(process, 0, buf.as_mut_ptr(), &mut size);
    CloseHandle(process);
    if ok == 0 {
        return null_mut();
    }
    let path = String::from_utf16_lossy(&buf[..size as usize]);

    let mut large: HICON = null_mut();
    let mut small: HICON = null_mut();
    ExtractIconExW(wide(&path).as_ptr(), 0, &mut large, &mut small, 1);

    let icon = if !small.is_null() { small } else { large };
    if !large.is_null() {
        DestroyIcon(large);
    }
    icon
}

/// Ask a window for its icon and take our own copy of the handle.
unsafe fn window_icon(hwnd: HWND) -> HICON {
    let mut icon = SendMessageW(hwnd, WM_GETICON, ICON_SMALL2 as WPARAM, 0 as LPARAM) as HICON;
    if icon.is_null() {
        icon = SendMessageW(hwnd, WM_GETICON, ICON_BIG as WPARAM, 0 as LPARAM) as HICON;
    }
    if icon.is_null() {
        icon = GetClassLongW(hwnd, GCLP_HICONSM) as usize as HICON;
    }
    if icon.is_null() {
        // Last resort: read it out of the owning executable.
        let owned = exe_icon(hwnd);
        if owned.is_null() {
            return null_mut();
        }
        let copy = CopyIcon(owned);
        DestroyIcon(owned);
        return copy;
    }
    CopyIcon(icon)
}

unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if lparam != 0 {
        let vec = lparam as *mut Vec<HWND>;
        if !vec.is_null() {
            (*vec).push(hwnd);
        }
    }
    1
}

/// Collect the windows that should appear as task buttons.
unsafe fn collect_windows(me: HWND, shell_taskbar: HWND) -> Vec<HWND> {
    let mut raw: Vec<HWND> = Vec::new();
    EnumWindows(Some(enum_proc), &mut raw as *mut Vec<HWND> as LPARAM);

    let mut out = Vec::new();
    for hwnd in raw {
        if hwnd == me || hwnd == shell_taskbar {
            continue;
        }
        if IsWindowVisible(hwnd) == 0 {
            continue;
        }
        // Only top-level app windows: no owner, not a tool window.
        if !GetWindow(hwnd, GW_OWNER).is_null() {
            continue;
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TOOLWINDOW != 0 {
            continue;
        }
        if window_title(hwnd).trim().is_empty() {
            continue;
        }
        out.push(hwnd);
    }
    out
}

unsafe fn refresh_tasks(me: HWND, shell_taskbar: HWND) {
    let wanted = collect_windows(me, shell_taskbar);

    APP.with(|cell| {
        let mut app = cell.borrow_mut();
        let alive: HashMap<HWND, ()> = wanted.iter().map(|&h| (h, ())).collect();

        // Drop tasks whose window disappeared (and free our icon copies).
        let mut dead: Vec<usize> = Vec::new();
        for (i, task) in app.tasks.iter().enumerate() {
            if !alive.contains_key(&task.hwnd) {
                dead.push(i);
            }
        }
        for i in dead.into_iter().rev() {
            let task = app.tasks.remove(i);
            if !task.icon.is_null() {
                DestroyIcon(task.icon);
            }
        }

        // Update titles, add new tasks.
        for h in wanted {
            let title = window_title(h);
            match app.tasks.iter_mut().find(|t| t.hwnd == h) {
                Some(task) => {
                    if task.title != title {
                        task.title = title;
                    }
                }
                None => {
                    app.tasks.push(TaskItem {
                        hwnd: h,
                        title,
                        icon: window_icon(h),
                        rect: zeroed(),
                    });
                }
            }
        }
    });
}

unsafe fn update_clock(app: &mut App) {
    let mut st: SYSTEMTIME = zeroed();
    GetLocalTime(&mut st);
    app.clock_text = format!("{:02}:{:02}", st.wHour, st.wMinute);
    app.date_text = format!("{:02}/{:02}/{:04}", st.wDay, st.wMonth, st.wYear);
}

unsafe fn draw_text(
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

unsafe fn on_paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() {
        return;
    }

    let mut client: RECT = zeroed();
    GetClientRect(hwnd, &mut client);
    let w = client.right - client.left;
    let h = client.bottom - client.top;
    if w <= 0 || h <= 0 {
        EndPaint(hwnd, &ps);
        return;
    }

    let mem_dc = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, w, h);
    let old_bmp = SelectObject(mem_dc, bmp as HGDIOBJ);

    APP.with(|cell| {
        let mut app = cell.borrow_mut();
        update_clock(&mut app);
    });
    let font = APP.with(|cell| {
        let app = cell.borrow();
        let height = -(9 * app.dpi as i32 / 72);
        CreateFontW(
            height,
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
        )
    });
    let mut app = APP.with(|cell| cell.borrow().clone());

    let scale = app.scale;
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let bar_h = h;

    // Background.
    let bg = CreateSolidBrush(COLOR_BAR);
    let mut full = client;
    FillRect(mem_dc, &mut full, bg);
    DeleteObject(bg as HGDIOBJ);

    // Layout.
    app.start_rect = RECT { left: 0, top: 0, right: px(START_BUTTON), bottom: bar_h };
    app.desktop_rect = RECT { left: w - px(SHOW_DESKTOP), top: 0, right: w, bottom: bar_h };
    app.clock_rect = RECT {
        left: w - px(SHOW_DESKTOP + CLOCK_WIDTH),
        top: 0,
        right: w - px(SHOW_DESKTOP),
        bottom: bar_h,
    };

    // Start button.
    if app.hover_start {
        let hb = CreateSolidBrush(COLOR_HOVER);
        let mut r = app.start_rect;
        FillRect(mem_dc, &mut r, hb);
        DeleteObject(hb as HGDIOBJ);
    }
    {
        let s = px(20);
        let x = px(14);
        let y = (bar_h - s) / 2;
        let pen = CreatePen(PS_SOLID, 1, COLOR_TEXT);
        let old_pen = SelectObject(mem_dc, pen as HGDIOBJ);
        let brush = CreateSolidBrush(COLOR_TEXT);
        let old_brush = SelectObject(mem_dc, brush as HGDIOBJ);
        let g = s / 4;
        for (ox, oy) in [(0, 0), (g + 1, 0), (0, g + 1), (g + 1, g + 1)] {
            Rectangle(
                mem_dc,
                x + ox,
                y + oy,
                x + ox + g,
                y + oy + g,
            );
        }
        SelectObject(mem_dc, old_pen);
        SelectObject(mem_dc, old_brush);
        DeleteObject(pen as HGDIOBJ);
        DeleteObject(brush as HGDIOBJ);
    }

    // Task buttons.
    let task_left = px(START_BUTTON);
    let task_right = app.clock_rect.left;
    let avail = task_right - task_left;
    let count = app.tasks.len() as i32;
    let btn_w = if count > 0 {
        let mut w_each = avail / count;
        if w_each > px(TASK_MAX_WIDTH) {
            w_each = px(TASK_MAX_WIDTH);
        }
        if w_each < px(TASK_MIN_WIDTH) {
            w_each = px(TASK_MIN_WIDTH);
        }
        w_each
    } else {
        0
    };

    for i in 0..count {
        let task = &mut app.tasks[i as usize];
        let x = task_left + btn_w * i;
        task.rect = RECT { left: x, top: 0, right: x + btn_w, bottom: bar_h };

        let focused = GetForegroundWindow() == task.hwnd;
        let bg_color = if app.hover == Some(i as usize) {
            COLOR_HOVER
        } else if focused {
            COLOR_ACTIVE
        } else {
            COLOR_BUTTON
        };
        let brush = CreateSolidBrush(bg_color);
        let mut r = task.rect;
        FillRect(mem_dc, &mut r, brush);
        DeleteObject(brush as HGDIOBJ);

        if !task.icon.is_null() {
            let s = px(20);
            let iy = (bar_h - s) / 2;
            DrawIconEx(mem_dc, x + px(6), iy, task.icon, s, s, 0, null_mut(), DI_NORMAL);
        }

        let mut tr = RECT {
            left: x + px(30),
            top: 0,
            right: x + btn_w - px(6),
            bottom: bar_h,
        };
        let color = if focused { COLOR_TEXT } else { COLOR_DIM };
        draw_text(mem_dc, &task.title, &mut tr, font, color, false);
    }

    // Clock + date.
    {
        let half = bar_h / 2;
        let mut r1 = app.clock_rect;
        r1.bottom = half;
        draw_text(mem_dc, &app.clock_text, &mut r1, font, COLOR_TEXT, true);
        let mut r2 = app.clock_rect;
        r2.top = half;
        draw_text(mem_dc, &app.date_text, &mut r2, font, COLOR_DIM, true);
    }

    // Show desktop button.
    if app.hover_desktop {
        let hb = CreateSolidBrush(COLOR_HOVER);
        let mut r = app.desktop_rect;
        FillRect(mem_dc, &mut r, hb);
        DeleteObject(hb as HGDIOBJ);
    }
    {
        let pen = CreatePen(PS_SOLID, 1, COLOR_DIM);
        let old_pen = SelectObject(mem_dc, pen as HGDIOBJ);
        Rectangle(
            mem_dc,
            w - px(SHOW_DESKTOP) + px(4),
            px(6),
            w - px(3),
            bar_h - px(6),
        );
        SelectObject(mem_dc, old_pen);
        DeleteObject(pen as HGDIOBJ);
    }

    BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bmp);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem_dc);
    DeleteObject(font as HGDIOBJ);

    APP.with(|cell| {
        *cell.borrow_mut() = app;
    });

    EndPaint(hwnd, &ps);
}

unsafe fn point_in(rect: &RECT, x: i32, y: i32) -> bool {
    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
}

/// Windows only lets a foreground-capable process steal focus; the Alt trick
/// unlocks SetForegroundWindow for taskbar clicks.
unsafe fn focus_or_minimise(hwnd: HWND) {
    if IsIconic(hwnd) != 0 {
        ShowWindow(hwnd, SW_RESTORE);
        keybd_event(VK_MENU as u8, 0, 0, 0);
        keybd_event(VK_MENU as u8, 0, KEYEVENTF_KEYUP, 0);
        SetForegroundWindow(hwnd);
    } else if GetForegroundWindow() == hwnd {
        ShowWindow(hwnd, SW_MINIMIZE);
    } else {
        keybd_event(VK_MENU as u8, 0, 0, 0);
        keybd_event(VK_MENU as u8, 0, KEYEVENTF_KEYUP, 0);
        SetForegroundWindow(hwnd);
    }
}

unsafe fn show_desktop() {
    APP.with(|cell| {
        let app = cell.borrow();
        for task in &app.tasks {
            ShowWindow(task.hwnd, SW_MINIMIZE);
        }
    });
}

unsafe fn open_start_menu() {
    keybd_event(VK_LWIN as u8, 0, 0, 0);
    keybd_event(VK_LWIN as u8, 0, KEYEVENTF_KEYUP, 0);
}

unsafe fn on_left_down(x: i32, y: i32) {
    APP.with(|cell| {
        let app = cell.borrow();
        if point_in(&app.start_rect, x, y) {
            open_start_menu();
        } else if point_in(&app.desktop_rect, x, y) {
            show_desktop();
        } else {
            for task in &app.tasks {
                if point_in(&task.rect, x, y) {
                    focus_or_minimise(task.hwnd);
                    break;
                }
            }
        }
    });
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            on_paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_TIMER => {
            let shell = FindWindowW(wide("Shell_TrayWnd").as_ptr(), null_mut());
            refresh_tasks(hwnd, shell);
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam as u32 & 0xFFFF) as i32 as i16 as i32;
            let y = ((lparam as u32 >> 16) & 0xFFFF) as i32 as i16 as i32;
            on_left_down(x, y);
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam as u32 & 0xFFFF) as i32 as i16 as i32;
            let y = ((lparam as u32 >> 16) & 0xFFFF) as i32 as i16 as i32;
            let mut need_redraw = false;
            APP.with(|cell| {
                let mut app = cell.borrow_mut();
                let mut hover = None;
                let mut hs = false;
                let mut hd = false;
                if point_in(&app.start_rect, x, y) {
                    hs = true;
                } else if point_in(&app.desktop_rect, x, y) {
                    hd = true;
                } else {
                    for (i, task) in app.tasks.iter().enumerate() {
                        if point_in(&task.rect, x, y) {
                            hover = Some(i);
                            break;
                        }
                    }
                }
                if app.hover != hover || app.hover_start != hs || app.hover_desktop != hd {
                    app.hover = hover;
                    app.hover_start = hs;
                    app.hover_desktop = hd;
                    need_redraw = true;
                }
            });
            if need_redraw {
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let hide_shell = args.iter().any(|a| a == "--hide-shell");

    unsafe {
        let hinstance = GetModuleHandleW(null_mut());
        let dpi = GetDpiForSystem();
        let dpi = if dpi == 0 { 96 } else { dpi };
        APP.with(|cell| {
            let mut app = cell.borrow_mut();
            app.dpi = dpi;
            app.scale = dpi as f64 / 96.0;
        });

        let class_name = wide("TaskbarRustWindow");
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

        // Work area (excludes the real taskbar / docks).
        let mut work: RECT = zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut RECT as *mut std::ffi::c_void, 0);

        let height = 48;
        let x = work.left;
        let y = work.bottom - height;
        let w = work.right - work.left;

        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class_name.as_ptr(),
            wide("Taskbar").as_ptr(),
            WS_POPUP,
            x,
            y,
            w,
            height,
            null_mut(),
            null_mut(),
            hinstance,
            null_mut(),
        );
        if hwnd.is_null() {
            return;
        }

        if hide_shell {
            let shell = FindWindowW(wide("Shell_TrayWnd").as_ptr(), null_mut());
            if !shell.is_null() {
                ShowWindow(shell, SW_HIDE);
            }
        }

        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            w,
            height,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );

        let shell = FindWindowW(wide("Shell_TrayWnd").as_ptr(), null_mut());
        refresh_tasks(hwnd, shell);
        SetTimer(hwnd, 1, 1000, None);

        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
