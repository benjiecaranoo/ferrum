#![windows_subsystem = "windows"]
#![allow(non_snake_case)]

//! winrust-cleaner: tiny pure-Rust temp & cache analyzer/cleaner.
//! Scans %TEMP%, Windows\Temp, and Chromium/Edge caches safely.

use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const ID_LIST: usize = 301;
const ID_SCAN: usize = 302;
const ID_CLEAN: usize = 303;

const LB_ADDSTRING: u32 = 0x0180;
const LB_RESETCONTENT: u32 = 0x0184;
const LBS_NOTIFY: u32 = 0x0001;
const LBS_NOINTEGRALHEIGHT: u32 = 0x0100;

static mut STATUS_HWND: HWND = null_mut();
static mut LIST_HWND: HWND = null_mut();
static mut FONT_UI: HFONT = null_mut();
static mut FONT_MONO: HFONT = null_mut();
static mut BG_BRUSH: HBRUSH = null_mut();

struct Target {
    label: String,
    path: PathBuf,
    bytes: u64,
    files: usize,
}

thread_local! {
    static TARGETS: std::cell::RefCell<Vec<Target>> = std::cell::RefCell::new(Vec::new());
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn fmt_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{} B", bytes)
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

fn dir_size(dir: &Path, depth: usize) -> (u64, usize) {
    if depth > 6 {
        return (0, 0);
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return (0, 0);
    };
    let mut bytes = 0u64;
    let mut files = 0usize;
    for ent in rd.flatten() {
        if let Ok(md) = ent.metadata() {
            if md.is_dir() {
                let (b, f) = dir_size(&ent.path(), depth + 1);
                bytes += b;
                files += f;
            } else {
                bytes += md.len();
                files += 1;
            }
        }
    }
    (bytes, files)
}

fn remove_contents(dir: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut freed = 0u64;
    for ent in rd.flatten() {
        let p = ent.path();
        if let Ok(md) = ent.metadata() {
            if md.is_dir() {
                let (b, _) = dir_size(&p, 0);
                if std::fs::remove_dir_all(&p).is_ok() {
                    freed += b;
                }
            } else {
                let sz = md.len();
                if std::fs::remove_file(&p).is_ok() {
                    freed += sz;
                }
            }
        }
    }
    freed
}

fn candidate_dirs() -> Vec<(&'static str, PathBuf)> {
    let mut out = Vec::new();
    if let Ok(tmp) = std::env::var("TEMP") {
        out.push(("User Temp (%TEMP%)", PathBuf::from(tmp)));
    }
    out.push(("Windows Temp", PathBuf::from("C:\\Windows\\Temp")));
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let l = PathBuf::from(local);
        out.push((
            "Chrome Cache",
            l.join("Google\\Chrome\\User Data\\Default\\Cache"),
        ));
        out.push((
            "Edge Cache",
            l.join("Microsoft\\Edge\\User Data\\Default\\Cache"),
        ));
    }
    out
}

unsafe fn scan() {
    let mut list = Vec::new();
    let mut total_bytes = 0u64;
    let mut total_files = 0usize;
    for (label, path) in candidate_dirs() {
        if !path.exists() {
            continue;
        }
        let (bytes, files) = dir_size(&path, 0);
        total_bytes += bytes;
        total_files += files;
        list.push(Target {
            label: label.to_string(),
            path,
            bytes,
            files,
        });
    }
    SendMessageW(LIST_HWND, WM_SETREDRAW, 0, 0);
    SendMessageW(LIST_HWND, LB_RESETCONTENT, 0, 0);
    for t in &list {
        let line = format!("{:<24}  {:>10}   ({} files)", t.label, fmt_size(t.bytes), t.files);
        SendMessageW(LIST_HWND, LB_ADDSTRING, 0, wide(&line).as_ptr() as LPARAM);
    }
    SendMessageW(LIST_HWND, WM_SETREDRAW, 1, 0);
    InvalidateRect(LIST_HWND, null_mut(), TRUE);
    SetWindowTextW(
        STATUS_HWND,
        wide(&format!("Reclaimable: {} ({} files)", fmt_size(total_bytes), total_files)).as_ptr(),
    );
    TARGETS.with(|g| *g.borrow_mut() = list);
}

unsafe fn clean() {
    let paths: Vec<PathBuf> = TARGETS.with(|g| g.borrow().iter().map(|t| t.path.clone()).collect());
    let mut freed = 0u64;
    for p in paths {
        freed += remove_contents(&p);
    }
    scan();
    SetWindowTextW(
        STATUS_HWND,
        wide(&format!("Cleaned {} safely!", fmt_size(freed))).as_ptr(),
    );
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

            STATUS_HWND = CreateWindowExW(0, wide("STATIC").as_ptr(), wide("Ready to scan").as_ptr(), WS_CHILD | WS_VISIBLE, 12, 12, 500, 22, hwnd, null_mut(), hinst, null_mut());
            SendMessageW(STATUS_HWND, WM_SETFONT, FONT_UI as WPARAM, 1);

            LIST_HWND = CreateWindowExW(WS_EX_CLIENTEDGE, wide("LISTBOX").as_ptr(), wide("").as_ptr(), WS_CHILD | WS_VISIBLE | WS_VSCROLL | LBS_NOTIFY | LBS_NOINTEGRALHEIGHT, 12, 42, 520, 210, hwnd, ID_LIST as HMENU, hinst, null_mut());
            SendMessageW(LIST_HWND, WM_SETFONT, FONT_MONO as WPARAM, 1);

            let b1 = CreateWindowExW(0, wide("BUTTON").as_ptr(), wide("Scan").as_ptr(), WS_CHILD | WS_VISIBLE, 12, 262, 96, 30, hwnd, ID_SCAN as HMENU, hinst, null_mut());
            SendMessageW(b1, WM_SETFONT, FONT_UI as WPARAM, 1);

            let b2 = CreateWindowExW(0, wide("BUTTON").as_ptr(), wide("Clean All").as_ptr(), WS_CHILD | WS_VISIBLE, 118, 262, 110, 30, hwnd, ID_CLEAN as HMENU, hinst, null_mut());
            SendMessageW(b2, WM_SETFONT, FONT_UI as WPARAM, 1);

            scan();
            0
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORLISTBOX => {
            let hdc = wparam as HDC;
            SetTextColor(hdc, 0x00F2F2F2);
            SetBkColor(hdc, 0x00202020);
            BG_BRUSH as LRESULT
        }
        WM_COMMAND => {
            match (wparam & 0xFFFF) as usize {
                ID_SCAN => scan(),
                ID_CLEAN => clean(),
                _ => {}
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
    unsafe {
        let hinst = GetModuleHandleW(null_mut());
        let cls = wide("WinRustCleaner");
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
            wide("WinRust Disk Cleaner").as_ptr(),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_VISIBLE,
            CW_USEDEFAULT, CW_USEDEFAULT, 560, 345,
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
