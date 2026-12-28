#![windows_subsystem = "windows"]
#![allow(non_snake_case)]

//! winrust-taskmgr: ultra-fast native Win32 Task Manager in Rust.
//! Dark-mode UI, live CPU% + RAM sorting, filter box, Refresh, End task.

use std::collections::HashMap;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_TERMINATE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const ID_FILTER: usize = 100;
const ID_LIST: usize = 101;
const ID_REFRESH: usize = 102;
const ID_END: usize = 103;
const ID_SORT: usize = 104;
const TIMER_TICK: usize = 1;

const LB_ADDSTRING: u32 = 0x0180;
const LB_RESETCONTENT: u32 = 0x0184;
const LB_GETCURSEL: u32 = 0x0188;
const LB_SETCURSEL: u32 = 0x0186;
const LBS_NOTIFY: u32 = 0x0001;
const LBS_NOINTEGRALHEIGHT: u32 = 0x0100;
const EN_CHANGE: usize = 0x0300;
const ES_AUTOHSCROLL: u32 = 0x0080;

static mut FILTER_HWND: HWND = null_mut();
static mut LIST_HWND: HWND = null_mut();
static mut STATUS_HWND: HWND = null_mut();
static mut FONT_UI: HFONT = null_mut();
static mut FONT_MONO: HFONT = null_mut();
static mut BG_BRUSH: HBRUSH = null_mut();

struct AppData {
    procs: Vec<ProcRow>,
    prev_times: HashMap<u32, u64>,
    prev_wall: u64,
    sort_by_cpu: bool,
}

thread_local! {
    static DATA: std::cell::RefCell<AppData> = std::cell::RefCell::new(AppData {
        procs: Vec::new(),
        prev_times: HashMap::new(),
        prev_wall: 0,
        sort_by_cpu: false,
    });
}

struct ProcRow {
    pid: u32,
    name: String,
    ram_mb: f64,
    cpu_pct: f64,
    threads: u32,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn filetime_u64(ft: &FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64
}

unsafe fn proc_stats(pid: u32) -> (f64, u64) {
    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
    if h.is_null() {
        return (0.0, 0);
    }
    let mut pmc: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
    pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let ram = if K32GetProcessMemoryInfo(h, &mut pmc, pmc.cb) != 0 {
        pmc.WorkingSetSize as f64 / (1024.0 * 1024.0)
    } else {
        0.0
    };
    let (mut c, mut e, mut k, mut u) = (
        std::mem::zeroed(),
        std::mem::zeroed(),
        std::mem::zeroed(),
        std::mem::zeroed(),
    );
    let cpu = if GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) != 0 {
        filetime_u64(&k) + filetime_u64(&u)
    } else {
        0
    };
    CloseHandle(h);
    (ram, cpu)
}

unsafe fn get_filter() -> String {
    let mut buf = [0u16; 128];
    let n = GetWindowTextW(FILTER_HWND, buf.as_mut_ptr(), buf.len() as i32);
    if n > 0 {
        String::from_utf16_lossy(&buf[..n as usize]).trim().to_lowercase()
    } else {
        String::new()
    }
}

unsafe fn refresh_list() {
    let sel = SendMessageW(LIST_HWND, LB_GETCURSEL, 0, 0) as i32;
    let filter = get_filter();
    let now_wall = windows_sys::Win32::System::SystemInformation::GetTickCount64() * 10_000;
    let mut rows = Vec::with_capacity(256);
    let mut new_times = HashMap::with_capacity(256);

    let (prev_times, prev_wall) = DATA.with(|d| {
        let d = d.borrow();
        (d.prev_times.clone(), d.prev_wall)
    });
    let wall_delta = if prev_wall > 0 && now_wall > prev_wall {
        (now_wall - prev_wall) as f64
    } else {
        0.0
    };
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get() as f64)
        .unwrap_or(1.0);

    let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if snap != INVALID_HANDLE_VALUE {
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut pe) != 0 {
            loop {
                let len = pe.szExeFile.iter().position(|&c| c == 0).unwrap_or(pe.szExeFile.len());
                let name = String::from_utf16_lossy(&pe.szExeFile[..len]);
                let (ram_mb, cpu_time) = proc_stats(pe.th32ProcessID);
                new_times.insert(pe.th32ProcessID, cpu_time);
                let cpu_pct = if wall_delta > 0.0 {
                    if let Some(&old) = prev_times.get(&pe.th32ProcessID) {
                        if cpu_time >= old {
                            ((cpu_time - old) as f64 / (wall_delta * cpus) * 100.0).clamp(0.0, 100.0)
                        } else {
                            0.0
                        }
                    } else {
                        0.0
                    }
                } else {
                    0.0
                };
                if filter.is_empty() || name.to_lowercase().contains(&filter) {
                    rows.push(ProcRow {
                        pid: pe.th32ProcessID,
                        name,
                        ram_mb,
                        cpu_pct,
                        threads: pe.cntThreads,
                    });
                }
                if Process32NextW(snap, &mut pe) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    let sort_by_cpu = DATA.with(|d| d.borrow().sort_by_cpu);
    if sort_by_cpu {
        rows.sort_by(|a, b| {
            b.cpu_pct
                .partial_cmp(&a.cpu_pct)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(
                    b.ram_mb
                        .partial_cmp(&a.ram_mb)
                        .unwrap_or(std::cmp::Ordering::Equal),
                )
        });
    } else {
        rows.sort_by(|a, b| b.ram_mb.partial_cmp(&a.ram_mb).unwrap_or(std::cmp::Ordering::Equal));
    }

    let mut ms: MEMORYSTATUSEX = std::mem::zeroed();
    ms.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    let _ = GlobalMemoryStatusEx(&mut ms);
    let total_gb = ms.ullTotalPhys as f64 / (1024.0 * 1024.0 * 1024.0);
    let used_gb = (ms.ullTotalPhys.saturating_sub(ms.ullAvailPhys)) as f64 / (1024.0 * 1024.0 * 1024.0);
    let status = format!(
        "Processes: {}   |   RAM: {:.1} / {:.1} GB ({}%)",
        rows.len(),
        used_gb,
        total_gb,
        ms.dwMemoryLoad
    );
    SetWindowTextW(STATUS_HWND, wide(&status).as_ptr());

    SendMessageW(LIST_HWND, WM_SETREDRAW, 0, 0);
    SendMessageW(LIST_HWND, LB_RESETCONTENT, 0, 0);
    for r in &rows {
        let line = format!(
            "{:<32}  PID {:>6}   {:>5.1}% CPU   {:>7.1} MB   {:>3} thr",
            r.name, r.pid, r.cpu_pct, r.ram_mb, r.threads
        );
        SendMessageW(LIST_HWND, LB_ADDSTRING, 0, wide(&line).as_ptr() as LPARAM);
    }
    if sel >= 0 && (sel as usize) < rows.len() {
        SendMessageW(LIST_HWND, LB_SETCURSEL, sel as WPARAM, 0);
    }
    SendMessageW(LIST_HWND, WM_SETREDRAW, 1, 0);
    InvalidateRect(LIST_HWND, null_mut(), TRUE);

    DATA.with(|d| {
        let mut d = d.borrow_mut();
        d.procs = rows;
        d.prev_times = new_times;
        d.prev_wall = now_wall;
    });
}

unsafe fn end_selected() {
    let sel = SendMessageW(LIST_HWND, LB_GETCURSEL, 0, 0) as i32;
    if sel < 0 {
        return;
    }
    let pid = DATA.with(|d| d.borrow().procs.get(sel as usize).map(|r| r.pid));
    if let Some(pid) = pid {
        let h = OpenProcess(PROCESS_TERMINATE, FALSE, pid);
        if !h.is_null() {
            TerminateProcess(h, 1);
            CloseHandle(h);
            refresh_list();
        }
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            let dark: i32 = 1;
            let _ = windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                hwnd,
                20,
                &dark as *const i32 as *const core::ffi::c_void,
                std::mem::size_of::<i32>() as u32,
            );
            let hinst = GetModuleHandleW(null_mut());
            BG_BRUSH = CreateSolidBrush(0x00202020);
            FONT_UI = CreateFontW(-14, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, CLEARTYPE_QUALITY as u32, DEFAULT_PITCH as u32, wide("Segoe UI").as_ptr());
            FONT_MONO = CreateFontW(-13, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, CLEARTYPE_QUALITY as u32, FIXED_PITCH as u32, wide("Consolas").as_ptr());

            STATUS_HWND = CreateWindowExW(0, wide("STATIC").as_ptr(), wide("Loading...").as_ptr(), WS_CHILD | WS_VISIBLE, 12, 12, 460, 22, hwnd, null_mut(), hinst, null_mut());
            SendMessageW(STATUS_HWND, WM_SETFONT, FONT_UI as WPARAM, 1);

            FILTER_HWND = CreateWindowExW(WS_EX_CLIENTEDGE, wide("EDIT").as_ptr(), wide("").as_ptr(), WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL, 500, 8, 220, 26, hwnd, ID_FILTER as HMENU, hinst, null_mut());
            SendMessageW(FILTER_HWND, WM_SETFONT, FONT_UI as WPARAM, 1);

            LIST_HWND = CreateWindowExW(
                WS_EX_CLIENTEDGE,
                wide("LISTBOX").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_VSCROLL | LBS_NOTIFY | LBS_NOINTEGRALHEIGHT,
                12, 42, 708, 410,
                hwnd, ID_LIST as HMENU, hinst, null_mut(),
            );
            SendMessageW(LIST_HWND, WM_SETFONT, FONT_MONO as WPARAM, 1);

            let btn_ref = CreateWindowExW(0, wide("BUTTON").as_ptr(), wide("Refresh").as_ptr(), WS_CHILD | WS_VISIBLE, 12, 460, 96, 30, hwnd, ID_REFRESH as HMENU, hinst, null_mut());
            SendMessageW(btn_ref, WM_SETFONT, FONT_UI as WPARAM, 1);

            let btn_end = CreateWindowExW(0, wide("BUTTON").as_ptr(), wide("End task").as_ptr(), WS_CHILD | WS_VISIBLE, 118, 460, 96, 30, hwnd, ID_END as HMENU, hinst, null_mut());
            SendMessageW(btn_end, WM_SETFONT, FONT_UI as WPARAM, 1);

            let btn_sort = CreateWindowExW(0, wide("BUTTON").as_ptr(), wide("Sort: RAM").as_ptr(), WS_CHILD | WS_VISIBLE, 224, 460, 108, 30, hwnd, ID_SORT as HMENU, hinst, null_mut());
            SendMessageW(btn_sort, WM_SETFONT, FONT_UI as WPARAM, 1);

            refresh_list();
            SetTimer(hwnd, TIMER_TICK, 2000, None);
            0
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORLISTBOX | WM_CTLCOLOREDIT => {
            let hdc = wparam as HDC;
            SetTextColor(hdc, 0x00F2F2F2);
            SetBkColor(hdc, 0x00202020);
            BG_BRUSH as LRESULT
        }
        WM_SIZE => {
            let w = (lparam & 0xFFFF) as i32;
            let h = ((lparam >> 16) & 0xFFFF) as i32;
            MoveWindow(STATUS_HWND, 12, 12, (w - 260).max(160), 22, TRUE);
            MoveWindow(FILTER_HWND, (w - 232).max(200), 8, 220, 26, TRUE);
            MoveWindow(LIST_HWND, 12, 42, (w - 24).max(100), (h - 94).max(80), TRUE);
            MoveWindow(GetDlgItem(hwnd, ID_REFRESH as i32), 12, h - 42, 96, 30, TRUE);
            MoveWindow(GetDlgItem(hwnd, ID_END as i32), 118, h - 42, 96, 30, TRUE);
            MoveWindow(GetDlgItem(hwnd, ID_SORT as i32), 224, h - 42, 108, 30, TRUE);
            0
        }
        WM_TIMER => {
            if wparam == TIMER_TICK {
                refresh_list();
            }
            0
        }
        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as usize;
            let code = (wparam >> 16) as usize;
            match id {
                ID_REFRESH => refresh_list(),
                ID_END => end_selected(),
                ID_SORT => {
                    let cpu = DATA.with(|d| {
                        let mut d = d.borrow_mut();
                        d.sort_by_cpu = !d.sort_by_cpu;
                        d.sort_by_cpu
                    });
                    SetWindowTextW(
                        GetDlgItem(hwnd, ID_SORT as i32),
                        wide(if cpu { "Sort: CPU" } else { "Sort: RAM" }).as_ptr(),
                    );
                    refresh_list();
                }
                ID_FILTER if code == EN_CHANGE => refresh_list(),
                _ => {}
            }
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, TIMER_TICK);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn main() {
    unsafe {
        let hinst = GetModuleHandleW(null_mut());
        let cls = wide("WinRustTaskMgr");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: CreateSolidBrush(0x00181818),
            lpszMenuName: null_mut(),
            lpszClassName: cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            0,
            cls.as_ptr(),
            wide("WinRust Task Manager").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT, CW_USEDEFAULT, 750, 540,
            null_mut(), null_mut(), hinst, null_mut(),
        );
        if hwnd.is_null() {
            return;
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
