#![windows_subsystem = "windows"]
#![allow(non_snake_case)]

//! winrust-taskmgr: ultra-fast native Win32 Task Manager in Rust.
//! Shows live processes sorted by RAM, system memory summary, End task, and Refresh.

use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const ID_LIST: usize = 101;
const ID_REFRESH: usize = 102;
const ID_END: usize = 103;
const TIMER_TICK: usize = 1;

const LB_ADDSTRING: u32 = 0x0180;
const LB_RESETCONTENT: u32 = 0x0184;
const LB_GETCURSEL: u32 = 0x0188;
const LB_SETCURSEL: u32 = 0x0186;
const LBS_NOTIFY: u32 = 0x0001;
const LBS_NOINTEGRALHEIGHT: u32 = 0x0100;

static mut LIST_HWND: HWND = null_mut();
static mut STATUS_HWND: HWND = null_mut();
static mut PROCS: Vec<ProcRow> = Vec::new();
static mut FONT_UI: HFONT = null_mut();
static mut FONT_MONO: HFONT = null_mut();

struct ProcRow {
    pid: u32,
    name: String,
    ram_mb: f64,
    threads: u32,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn process_ram_mb(pid: u32) -> f64 {
    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
    if h.is_null() {
        return 0.0;
    }
    let mut pmc: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
    pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let ok = K32GetProcessMemoryInfo(h, &mut pmc, pmc.cb);
    CloseHandle(h);
    if ok != 0 {
        pmc.WorkingSetSize as f64 / (1024.0 * 1024.0)
    } else {
        0.0
    }
}

unsafe fn refresh_list() {
    let sel = SendMessageW(LIST_HWND, LB_GETCURSEL, 0, 0) as i32;
    let mut rows = Vec::with_capacity(256);
    let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if snap != INVALID_HANDLE_VALUE {
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut pe) != 0 {
            loop {
                let len = pe.szExeFile.iter().position(|&c| c == 0).unwrap_or(pe.szExeFile.len());
                let name = String::from_utf16_lossy(&pe.szExeFile[..len]);
                let ram_mb = process_ram_mb(pe.th32ProcessID);
                rows.push(ProcRow {
                    pid: pe.th32ProcessID,
                    name,
                    ram_mb,
                    threads: pe.cntThreads,
                });
                if Process32NextW(snap, &mut pe) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    rows.sort_by(|a, b| b.ram_mb.partial_cmp(&a.ram_mb).unwrap_or(std::cmp::Ordering::Equal));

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
        let line = format!("{:<36}  PID {:>6}   {:>7.1} MB   {:>3} thr", r.name, r.pid, r.ram_mb, r.threads);
        SendMessageW(LIST_HWND, LB_ADDSTRING, 0, wide(&line).as_ptr() as LPARAM);
    }
    if sel >= 0 && (sel as usize) < rows.len() {
        SendMessageW(LIST_HWND, LB_SETCURSEL, sel as WPARAM, 0);
    }
    SendMessageW(LIST_HWND, WM_SETREDRAW, 1, 0);
    InvalidateRect(LIST_HWND, null_mut(), TRUE);
    PROCS = rows;
}

unsafe fn end_selected() {
    let sel = SendMessageW(LIST_HWND, LB_GETCURSEL, 0, 0) as i32;
    if sel < 0 {
        return;
    }
    let idx = sel as usize;
    if idx >= PROCS.len() {
        return;
    }
    let pid = PROCS[idx].pid;
    let h = OpenProcess(PROCESS_TERMINATE, FALSE, pid);
    if !h.is_null() {
        TerminateProcess(h, 1);
        CloseHandle(h);
        refresh_list();
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            let hinst = GetModuleHandleW(null_mut());
            FONT_UI = CreateFontW(-14, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, CLEARTYPE_QUALITY as u32, DEFAULT_PITCH as u32, wide("Segoe UI").as_ptr());
            FONT_MONO = CreateFontW(-13, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, CLEARTYPE_QUALITY as u32, FIXED_PITCH as u32, wide("Consolas").as_ptr());

            STATUS_HWND = CreateWindowExW(0, wide("STATIC").as_ptr(), wide("Loading...").as_ptr(), WS_CHILD | WS_VISIBLE, 12, 10, 620, 22, hwnd, null_mut(), hinst, null_mut());
            SendMessageW(STATUS_HWND, WM_SETFONT, FONT_UI as WPARAM, 1);

            LIST_HWND = CreateWindowExW(
                WS_EX_CLIENTEDGE,
                wide("LISTBOX").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_VSCROLL | LBS_NOTIFY | LBS_NOINTEGRALHEIGHT,
                12, 38, 660, 400,
                hwnd, ID_LIST as HMENU, hinst, null_mut(),
            );
            SendMessageW(LIST_HWND, WM_SETFONT, FONT_MONO as WPARAM, 1);

            let btn_ref = CreateWindowExW(0, wide("BUTTON").as_ptr(), wide("Refresh").as_ptr(), WS_CHILD | WS_VISIBLE, 12, 448, 96, 30, hwnd, ID_REFRESH as HMENU, hinst, null_mut());
            SendMessageW(btn_ref, WM_SETFONT, FONT_UI as WPARAM, 1);

            let btn_end = CreateWindowExW(0, wide("BUTTON").as_ptr(), wide("End task").as_ptr(), WS_CHILD | WS_VISIBLE, 118, 448, 96, 30, hwnd, ID_END as HMENU, hinst, null_mut());
            SendMessageW(btn_end, WM_SETFONT, FONT_UI as WPARAM, 1);

            refresh_list();
            SetTimer(hwnd, TIMER_TICK, 2500, None);
            0
        }
        WM_SIZE => {
            let w = (lparam & 0xFFFF) as i32;
            let h = ((lparam >> 16) & 0xFFFF) as i32;
            MoveWindow(STATUS_HWND, 12, 10, (w - 24).max(100), 22, TRUE);
            MoveWindow(LIST_HWND, 12, 38, (w - 24).max(100), (h - 90).max(80), TRUE);
            MoveWindow(GetDlgItem(hwnd, ID_REFRESH as i32), 12, h - 42, 96, 30, TRUE);
            MoveWindow(GetDlgItem(hwnd, ID_END as i32), 118, h - 42, 96, 30, TRUE);
            0
        }
        WM_TIMER => {
            if wparam == TIMER_TICK {
                refresh_list();
            }
            0
        }
        WM_COMMAND => {
            match (wparam & 0xFFFF) as usize {
                ID_REFRESH => refresh_list(),
                ID_END => end_selected(),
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
            hbrBackground: (COLOR_WINDOW + 1) as HBRUSH,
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
            CW_USEDEFAULT, CW_USEDEFAULT, 700, 520,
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
