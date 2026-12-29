//! Native Windows 11 style Fluent Run dialog (`Win+R`) and Power User menu (`Win+X`).

use std::cell::RefCell;
use std::path::PathBuf;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::wide;

const RUN_W: i32 = 448;
const RUN_H: i32 = 186;
const WM_MOUSELEAVE: u32 = 0x02A3;

const HIT_NONE: i32 = 0;
const HIT_RUN: i32 = 1;
const HIT_ADMIN: i32 = 2;
const HIT_CANCEL: i32 = 3;

static VISIBLE: AtomicBool = AtomicBool::new(false);

struct RunState {
    hwnd: HWND,
    input: String,
    history: Vec<String>,
    hist_idx: Option<usize>,
    hover: i32,
}

thread_local! {
    static RUN: RefCell<RunState> = RefCell::new(RunState {
        hwnd: null_mut(),
        input: String::new(),
        history: Vec::new(),
        hist_idx: None,
        hover: HIT_NONE,
    });
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

fn history_path() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(base).join("winrust-taskbar").join("run_history.txt")
}

fn load_history() -> Vec<String> {
    std::fs::read_to_string(history_path())
        .map(|s| {
            s.lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .take(30)
                .collect()
        })
        .unwrap_or_default()
}

fn save_history(hist: &[String]) {
    let p = history_path();
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let body = hist.iter().take(30).cloned().collect::<Vec<_>>().join("\n");
    let _ = std::fs::write(p, body);
}

fn btn_rects() -> (RECT, RECT, RECT) {
    let y1 = RUN_H - 46;
    let y2 = RUN_H - 14;
    let r_cancel = RECT { left: RUN_W - 96, top: y1, right: RUN_W - 18, bottom: y2 };
    let r_admin = RECT { left: RUN_W - 216, top: y1, right: RUN_W - 104, bottom: y2 };
    let r_run = RECT { left: RUN_W - 302, top: y1, right: RUN_W - 224, bottom: y2 };
    (r_run, r_admin, r_cancel)
}

fn pt_in(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

unsafe fn round_fill(dc: HDC, r: &RECT, rad: i32, fill: u32, border: Option<u32>) {
    let br = CreateSolidBrush(fill);
    let pen = match border {
        Some(bc) => CreatePen(PS_SOLID, 1, bc),
        None => GetStockObject(NULL_PEN) as HPEN,
    };
    let ob = SelectObject(dc, br as HGDIOBJ);
    let op = SelectObject(dc, pen as HGDIOBJ);
    RoundRect(dc, r.left, r.top, r.right, r.bottom, rad * 2, rad * 2);
    SelectObject(dc, op);
    SelectObject(dc, ob);
    DeleteObject(br as HGDIOBJ);
    if border.is_some() {
        DeleteObject(pen as HGDIOBJ);
    }
}

unsafe fn draw_text(dc: HDC, text: &str, r: &RECT, font: HFONT, color: u32, flags: u32) {
    let mut rc = *r;
    let buf = wide(text);
    let of = SelectObject(dc, font as HGDIOBJ);
    let oc = SetTextColor(dc, color);
    SetBkMode(dc, TRANSPARENT as i32);
    DrawTextW(dc, buf.as_ptr(), buf.len() as i32 - 1, &mut rc, flags | DT_NOPREFIX);
    SelectObject(dc, of);
    SetTextColor(dc, oc);
}

unsafe fn make_font(px: i32, weight: i32, face: &str) -> HFONT {
    CreateFontW(
        -px,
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
        CLEARTYPE_QUALITY as u32,
        DEFAULT_PITCH as u32,
        wide(face).as_ptr(),
    )
}

unsafe fn ensure_window() -> HWND {
    let existing = RUN.with(|r| r.borrow().hwnd);
    if !existing.is_null() {
        return existing;
    }
    let hinst = GetModuleHandleW(null_mut());
    let cls = wide("FerrumRunDialog");
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: null_mut(),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        hbrBackground: null_mut(),
        lpszMenuName: null_mut(),
        lpszClassName: cls.as_ptr(),
        hIconSm: null_mut(),
    };
    RegisterClassExW(&wc);
    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        cls.as_ptr(),
        wide("Run").as_ptr(),
        WS_POPUP,
        0,
        0,
        RUN_W,
        RUN_H,
        null_mut(),
        null_mut(),
        hinst,
        null_mut(),
    );
    if !hwnd.is_null() {
        let corner: i32 = 2; // DWMWCP_ROUND
        let _ = DwmSetWindowAttribute(
            hwnd,
            33,
            &corner as *const i32 as *const core::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        );
        RUN.with(|r| r.borrow_mut().hwnd = hwnd);
    }
    hwnd
}

pub unsafe fn hide() {
    if !VISIBLE.swap(false, Ordering::SeqCst) {
        return;
    }
    let hwnd = RUN.with(|r| r.borrow().hwnd);
    if !hwnd.is_null() {
        ShowWindow(hwnd, SW_HIDE);
    }
}

pub unsafe fn toggle() {
    if VISIBLE.load(Ordering::SeqCst) {
        hide();
        return;
    }
    let hwnd = ensure_window();
    if hwnd.is_null() {
        return;
    }
    let hist = load_history();
    let initial = hist.first().cloned().unwrap_or_default();
    RUN.with(|r| {
        let mut r = r.borrow_mut();
        r.history = hist;
        r.input = initial;
        r.hist_idx = if r.input.is_empty() { None } else { Some(0) };
        r.hover = HIT_NONE;
    });

    // Position bottom-left above the taskbar on primary monitor
    let mut wa: RECT = std::mem::zeroed();
    SystemParametersInfoW(
        SPI_GETWORKAREA,
        0,
        &mut wa as *mut RECT as *mut core::ffi::c_void,
        0,
    );
    let x = wa.left + 18;
    let y = wa.bottom - RUN_H - 18;
    VISIBLE.store(true, Ordering::SeqCst);
    SetWindowPos(hwnd, HWND_TOPMOST, x, y, RUN_W, RUN_H, SWP_SHOWWINDOW);
    SetForegroundWindow(hwnd);
    SetFocus(hwnd);
    InvalidateRect(hwnd, null_mut(), FALSE);
}

unsafe fn execute_command(elevated: bool) {
    let cmd = RUN.with(|r| r.borrow().input.trim().to_string());
    hide();
    if cmd.is_empty() {
        return;
    }
    RUN.with(|r| {
        let mut r = r.borrow_mut();
        r.history.retain(|h| !h.eq_ignore_ascii_case(&cmd));
        r.history.insert(0, cmd.clone());
        save_history(&r.history);
    });

    // Split program + args cleanly (respecting quoted executable path)
    let (prog, args) = if let Some(rest) = cmd.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            (rest[..end].to_string(), rest[end + 1..].trim().to_string())
        } else {
            (cmd.clone(), String::new())
        }
    } else if let Some(sp) = cmd.find(' ') {
        (cmd[..sp].to_string(), cmd[sp + 1..].trim().to_string())
    } else {
        (cmd.clone(), String::new())
    };
    let verb = if elevated { "runas" } else { "open" };
    let wargs = if args.is_empty() { None } else { Some(wide(&args)) };
    let _ = ShellExecuteW(
        null_mut(),
        wide(verb).as_ptr(),
        wide(&prog).as_ptr(),
        wargs.as_ref().map(|v| v.as_ptr()).unwrap_or(null_mut()),
        null_mut(),
        SW_SHOWNORMAL,
    );
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() {
        return;
    }
    let mem = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, RUN_W, RUN_H);
    let old = SelectObject(mem, bmp as HGDIOBJ);

    let bg = rgb(24, 25, 29);
    let surface = rgb(33, 35, 41);
    let hov_bg = rgb(44, 47, 56);
    let border = rgb(52, 56, 66);
    let text = rgb(238, 240, 245);
    let dim = rgb(148, 154, 166);
    let accent = rgb(86, 168, 250);

    let f_hdr = make_font(16, 600, "Segoe UI Variable Display");
    let f_ui = make_font(13, 400, "Segoe UI Variable Text");
    let f_semi = make_font(13, 600, "Segoe UI Variable Text");
    let f_sm = make_font(11, 400, "Segoe UI Variable Text");
    let f_ic = make_font(16, 400, "Segoe Fluent Icons");

    let br = CreateSolidBrush(bg);
    FillRect(mem, &RECT { left: 0, top: 0, right: RUN_W, bottom: RUN_H }, br);
    DeleteObject(br as HGDIOBJ);
    // Subtle outer hairline
    round_fill(mem, &RECT { left: 0, top: 0, right: RUN_W, bottom: RUN_H }, 10, bg, Some(border));

    // Title row
    draw_text(mem, "\u{E756}", &RECT { left: 18, top: 14, right: 40, bottom: 38 }, f_ic, accent, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
    draw_text(mem, "Run", &RECT { left: 44, top: 14, right: 160, bottom: 38 }, f_hdr, text, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
    draw_text(mem, "Type a program, folder, or URL  (↑↓ history)", &RECT { left: 18, top: 44, right: RUN_W - 18, bottom: 62 }, f_sm, dim, DT_SINGLELINE | DT_LEFT);

    RUN.with(|r| {
        let r = r.borrow();
        // Input box
        let inp_r = RECT { left: 18, top: 72, right: RUN_W - 18, bottom: 108 };
        round_fill(mem, &inp_r, 6, surface, Some(accent));
        let disp = format!("{}|", r.input);
        draw_text(
            mem,
            &disp,
            &RECT { left: inp_r.left + 12, top: inp_r.top, right: inp_r.right - 12, bottom: inp_r.bottom },
            f_ui,
            text,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
        );

        draw_text(
            mem,
            "Enter: Run   ·   Ctrl+Shift+Enter: Admin   ·   Esc: Close",
            &RECT { left: 18, top: 114, right: RUN_W - 18, bottom: 130 },
            f_sm,
            dim,
            DT_SINGLELINE | DT_LEFT,
        );

        let (r_run, r_admin, r_cancel) = btn_rects();
        round_fill(mem, &r_run, 6, accent, None);
        draw_text(mem, "Run", &r_run, f_semi, rgb(255, 255, 255), DT_SINGLELINE | DT_VCENTER | DT_CENTER);

        round_fill(mem, &r_admin, 6, if r.hover == HIT_ADMIN { hov_bg } else { surface }, None);
        draw_text(mem, "Run as Admin", &r_admin, f_semi, text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

        round_fill(mem, &r_cancel, 6, if r.hover == HIT_CANCEL { hov_bg } else { surface }, None);
        draw_text(mem, "Cancel", &r_cancel, f_ui, dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
    });

    BitBlt(hdc, 0, 0, RUN_W, RUN_H, mem, 0, 0, SRCCOPY);
    for f in [f_hdr, f_ui, f_semi, f_sm, f_ic] {
        DeleteObject(f as HGDIOBJ);
    }
    SelectObject(mem, old);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem);
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ACTIVATE => {
            if (wparam & 0xFFFF) == WA_INACTIVE as usize {
                hide();
            }
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let (r_run, r_admin, r_cancel) = btn_rects();
            let h = if pt_in(&r_run, x, y) {
                HIT_RUN
            } else if pt_in(&r_admin, x, y) {
                HIT_ADMIN
            } else if pt_in(&r_cancel, x, y) {
                HIT_CANCEL
            } else {
                HIT_NONE
            };
            let changed = RUN.with(|r| {
                let mut r = r.borrow_mut();
                if r.hover != h {
                    r.hover = h;
                    true
                } else {
                    false
                }
            });
            if changed {
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            let mut tme: TRACKMOUSEEVENT = std::mem::zeroed();
            tme.cbSize = std::mem::size_of::<TRACKMOUSEEVENT>() as u32;
            tme.dwFlags = TME_LEAVE;
            tme.hwndTrack = hwnd;
            TrackMouseEvent(&mut tme);
            0
        }
        WM_MOUSELEAVE => {
            RUN.with(|r| r.borrow_mut().hover = HIT_NONE);
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let (r_run, r_admin, r_cancel) = btn_rects();
            if pt_in(&r_run, x, y) {
                execute_command(false);
            } else if pt_in(&r_admin, x, y) {
                execute_command(true);
            } else if pt_in(&r_cancel, x, y) {
                hide();
            }
            0
        }
        WM_KEYDOWN => {
            let vk = wparam as u16;
            if vk == VK_ESCAPE {
                hide();
            } else if vk == VK_RETURN {
                let ctrl = (GetKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0;
                let shift = (GetKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0;
                execute_command(ctrl && shift);
            } else if vk == VK_UP {
                RUN.with(|r| {
                    let mut r = r.borrow_mut();
                    if !r.history.is_empty() {
                        let next = match r.hist_idx {
                            None => 0,
                            Some(i) => (i + 1).min(r.history.len() - 1),
                        };
                        r.hist_idx = Some(next);
                        r.input = r.history[next].clone();
                    }
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
            } else if vk == VK_DOWN {
                RUN.with(|r| {
                    let mut r = r.borrow_mut();
                    if let Some(i) = r.hist_idx {
                        if i == 0 {
                            r.hist_idx = None;
                            r.input.clear();
                        } else {
                            r.hist_idx = Some(i - 1);
                            r.input = r.history[i - 1].clone();
                        }
                    }
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            0
        }
        WM_CHAR => {
            let ch = wparam as u32;
            if ch == 8 {
                RUN.with(|r| {
                    r.borrow_mut().input.pop();
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
            } else if ch >= 32 && ch != 127 {
                if let Some(c) = char::from_u32(ch) {
                    RUN.with(|r| r.borrow_mut().input.push(c));
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Windows 11 Power User menu (`Win+X`).
pub unsafe fn show_winx_menu(owner: HWND) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    const ID_APPS: usize = 101;
    const ID_POWER: usize = 102;
    const ID_EVENT: usize = 103;
    const ID_SYSTEM: usize = 104;
    const ID_DEVMGR: usize = 105;
    const ID_NET: usize = 106;
    const ID_DISK: usize = 107;
    const ID_TERM: usize = 108;
    const ID_TERM_ADMIN: usize = 109;
    const ID_TASKMGR: usize = 110;
    const ID_SETTINGS: usize = 111;
    const ID_EXPLORER: usize = 112;
    const ID_RUN: usize = 113;
    const ID_SLEEP: usize = 114;
    const ID_RESTART: usize = 115;
    const ID_SHUTDOWN: usize = 116;

    AppendMenuW(menu, MF_STRING, ID_APPS, wide("Installed apps").as_ptr());
    AppendMenuW(menu, MF_STRING, ID_POWER, wide("Power options").as_ptr());
    AppendMenuW(menu, MF_STRING, ID_EVENT, wide("Event Viewer").as_ptr());
    AppendMenuW(menu, MF_STRING, ID_SYSTEM, wide("System").as_ptr());
    AppendMenuW(menu, MF_STRING, ID_DEVMGR, wide("Device Manager").as_ptr());
    AppendMenuW(menu, MF_STRING, ID_NET, wide("Network Connections").as_ptr());
    AppendMenuW(menu, MF_STRING, ID_DISK, wide("Disk Management").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(menu, MF_STRING, ID_TERM, wide("Terminal").as_ptr());
    AppendMenuW(menu, MF_STRING, ID_TERM_ADMIN, wide("Terminal (Admin)").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(menu, MF_STRING, ID_TASKMGR, wide("Task Manager").as_ptr());
    AppendMenuW(menu, MF_STRING, ID_SETTINGS, wide("Settings").as_ptr());
    AppendMenuW(menu, MF_STRING, ID_EXPLORER, wide("File Explorer").as_ptr());
    AppendMenuW(menu, MF_STRING, ID_RUN, wide("Run").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(menu, MF_STRING, ID_SLEEP, wide("Sleep").as_ptr());
    AppendMenuW(menu, MF_STRING, ID_RESTART, wide("Restart").as_ptr());
    AppendMenuW(menu, MF_STRING, ID_SHUTDOWN, wide("Shut down").as_ptr());

    let mut wa: RECT = std::mem::zeroed();
    SystemParametersInfoW(
        SPI_GETWORKAREA,
        0,
        &mut wa as *mut RECT as *mut core::ffi::c_void,
        0,
    );
    SetForegroundWindow(owner);
    let cmd = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_LEFTALIGN | TPM_BOTTOMALIGN,
        wa.left + 12,
        wa.bottom - 6,
        0,
        owner,
        null_mut(),
    ) as usize;
    DestroyMenu(menu);

    let sh = |verb: &str, exe: &str, args: &str| {
        let wa = if args.is_empty() { None } else { Some(wide(args)) };
        let _ = ShellExecuteW(
            null_mut(),
            wide(verb).as_ptr(),
            wide(exe).as_ptr(),
            wa.as_ref().map(|v| v.as_ptr()).unwrap_or(null_mut()),
            null_mut(),
            SW_SHOWNORMAL,
        );
    };

    match cmd {
        ID_APPS => crate::util::open_settings(Some("apps")),
        ID_POWER => crate::util::open_settings(Some("system")),
        ID_EVENT => sh("open", "eventvwr.msc", ""),
        ID_SYSTEM => crate::util::open_settings(Some("about")),
        ID_DEVMGR => sh("open", "devmgmt.msc", ""),
        ID_NET => sh("open", "ncpa.cpl", ""),
        ID_DISK => sh("open", "diskmgmt.msc", ""),
        ID_TERM => sh("open", "wt.exe", ""),
        ID_TERM_ADMIN => sh("runas", "wt.exe", ""),
        ID_TASKMGR => {
            let p = std::env::var("LOCALAPPDATA").unwrap_or_default() + "\\Programs\\winrust-taskbar\\winrust-taskmgr.exe";
            sh("open", &p, "");
        }
        ID_SETTINGS => crate::util::open_settings(None),
        ID_EXPLORER => {
            let p = std::env::var("LOCALAPPDATA").unwrap_or_default() + "\\Programs\\winrust-taskbar\\winrust-explorer.exe";
            sh("open", &p, "");
        }
        ID_RUN => toggle(),
        ID_SLEEP => sh("open", "rundll32.exe", "powrprof.dll,SetSuspendState 0,1,0"),
        ID_RESTART => sh("open", "shutdown.exe", "/r /t 0"),
        ID_SHUTDOWN => sh("open", "shutdown.exe", "/s /t 0"),
        _ => {}
    }
}
