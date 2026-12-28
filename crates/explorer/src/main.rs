#![windows_subsystem = "windows"]
#![allow(non_snake_case)]

//! winrust-explorer: ultra-fast native Win32 File Explorer in Rust.
//! Dark-mode UI, Quick Access sidebar buttons, address bar, Up/Go/Refresh/New Folder.

use std::path::PathBuf;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const ID_PATH: usize = 201;
const ID_UP: usize = 202;
const ID_GO: usize = 203;
const ID_LIST: usize = 204;
const ID_DESKTOP: usize = 205;
const ID_DOCS: usize = 206;
const ID_DOWN: usize = 207;
const ID_ROOT: usize = 208;
const ID_NEWDIR: usize = 209;
const CMD_OPEN: usize = 1;
const CMD_COPY: usize = 2;
const CMD_TERMINAL: usize = 3;
const CMD_DELETE: usize = 4;

const LB_ADDSTRING: u32 = 0x0180;
const LB_RESETCONTENT: u32 = 0x0184;
const LB_GETCURSEL: u32 = 0x0188;
const LBS_NOTIFY: u32 = 0x0001;
const LBS_NOINTEGRALHEIGHT: u32 = 0x0100;
const LBN_DBLCLK: usize = 2;
const ES_AUTOHSCROLL: u32 = 0x0080;

static mut PATH_HWND: HWND = null_mut();
static mut LIST_HWND: HWND = null_mut();
static mut FONT_UI: HFONT = null_mut();
static mut FONT_MONO: HFONT = null_mut();
static mut BG_BRUSH: HBRUSH = null_mut();

struct ExData {
    current: Option<PathBuf>,
    items: Vec<(bool, PathBuf)>,
}

thread_local! {
    static DATA: std::cell::RefCell<ExData> = std::cell::RefCell::new(ExData {
        current: None,
        items: Vec::new(),
    });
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

unsafe fn navigate(dir: PathBuf) {
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return;
    };
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for ent in rd.flatten() {
        let p = ent.path();
        let name = ent.file_name().to_string_lossy().to_string();
        if let Ok(md) = ent.metadata() {
            if md.is_dir() {
                dirs.push((name, p));
            } else {
                files.push((name, p, md.len()));
            }
        }
    }
    dirs.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    files.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));

    SetWindowTextW(PATH_HWND, wide(&dir.to_string_lossy()).as_ptr());
    SendMessageW(LIST_HWND, WM_SETREDRAW, 0, 0);
    SendMessageW(LIST_HWND, LB_RESETCONTENT, 0, 0);
    let mut items = Vec::with_capacity(dirs.len() + files.len());
    for (name, p) in dirs {
        let line = format!("[DIR]  {}", name);
        SendMessageW(LIST_HWND, LB_ADDSTRING, 0, wide(&line).as_ptr() as LPARAM);
        items.push((true, p));
    }
    for (name, p, sz) in files {
        let line = format!("       {:<46} {:>10}", name, fmt_size(sz));
        SendMessageW(LIST_HWND, LB_ADDSTRING, 0, wide(&line).as_ptr() as LPARAM);
        items.push((false, p));
    }
    SendMessageW(LIST_HWND, WM_SETREDRAW, 1, 0);
    InvalidateRect(LIST_HWND, null_mut(), TRUE);
    DATA.with(|d| {
        let mut d = d.borrow_mut();
        d.items = items;
        d.current = Some(dir);
    });
}

unsafe fn open_selected() {
    let sel = SendMessageW(LIST_HWND, LB_GETCURSEL, 0, 0) as i32;
    if sel < 0 {
        return;
    }
    let pick = DATA.with(|d| d.borrow().items.get(sel as usize).cloned());
    if let Some((is_dir, path)) = pick {
        if is_dir {
            navigate(path);
        } else {
            ShellExecuteW(
                null_mut(),
                wide("open").as_ptr(),
                wide(&path.to_string_lossy()).as_ptr(),
                null_mut(),
                null_mut(),
                SW_SHOWNORMAL,
            );
        }
    }
}

fn user_sub(sub: &str) -> PathBuf {
    std::env::var("USERPROFILE")
        .map(|p| PathBuf::from(p).join(sub))
        .unwrap_or_else(|_| PathBuf::from("C:\\"))
}

unsafe fn copy_to_clipboard(text: &str) {
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    let w = wide(text);
    if OpenClipboard(null_mut()) == 0 {
        return;
    }
    EmptyClipboard();
    let hmem = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2);
    if !hmem.is_null() {
        let dst = GlobalLock(hmem) as *mut u16;
        if !dst.is_null() {
            std::ptr::copy_nonoverlapping(w.as_ptr(), dst, w.len());
            GlobalUnlock(hmem);
            SetClipboardData(13, hmem as _);
        }
    }
    CloseClipboard();
}

unsafe fn show_context_menu(hwnd: HWND) {
    let sel = SendMessageW(LIST_HWND, LB_GETCURSEL, 0, 0) as i32;
    if sel < 0 {
        return;
    }
    let Some((is_dir, path)) = DATA.with(|d| d.borrow().items.get(sel as usize).cloned()) else {
        return;
    };
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    AppendMenuW(menu, MF_STRING, CMD_OPEN, wide("Open").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_COPY, wide("Copy path").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_TERMINAL, wide("Open terminal here").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(menu, MF_STRING, CMD_DELETE, wide("Delete").as_ptr());
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, null_mut()) as usize;
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);
    match cmd {
        CMD_OPEN => {
            if is_dir {
                navigate(path);
            } else {
                ShellExecuteW(null_mut(), wide("open").as_ptr(), wide(&path.to_string_lossy()).as_ptr(), null_mut(), null_mut(), SW_SHOWNORMAL);
            }
        }
        CMD_COPY => copy_to_clipboard(&path.to_string_lossy()),
        CMD_TERMINAL => {
            let dir = if is_dir {
                path.clone()
            } else {
                path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("C:\\"))
            };
            ShellExecuteW(null_mut(), wide("open").as_ptr(), wide("cmd.exe").as_ptr(), null_mut(), wide(&dir.to_string_lossy()).as_ptr(), SW_SHOWNORMAL);
        }
        CMD_DELETE => {
            let ok = if is_dir {
                std::fs::remove_dir_all(&path).is_ok()
            } else {
                std::fs::remove_file(&path).is_ok()
            };
            if ok {
                if let Some(cur) = DATA.with(|d| d.borrow().current.clone()) {
                    navigate(cur);
                }
            }
        }
        _ => {}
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

            let btn_up = CreateWindowExW(0, wide("BUTTON").as_ptr(), wide("Up").as_ptr(), WS_CHILD | WS_VISIBLE, 10, 10, 48, 28, hwnd, ID_UP as HMENU, hinst, null_mut());
            SendMessageW(btn_up, WM_SETFONT, FONT_UI as WPARAM, 1);

            PATH_HWND = CreateWindowExW(WS_EX_CLIENTEDGE, wide("EDIT").as_ptr(), wide("").as_ptr(), WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL, 66, 10, 560, 28, hwnd, ID_PATH as HMENU, hinst, null_mut());
            SendMessageW(PATH_HWND, WM_SETFONT, FONT_UI as WPARAM, 1);

            let btn_go = CreateWindowExW(0, wide("BUTTON").as_ptr(), wide("Go").as_ptr(), WS_CHILD | WS_VISIBLE, 634, 10, 52, 28, hwnd, ID_GO as HMENU, hinst, null_mut());
            SendMessageW(btn_go, WM_SETFONT, FONT_UI as WPARAM, 1);

            // Quick Access sidebar buttons
            for (id, label, y) in [
                (ID_DESKTOP, "Desktop", 48),
                (ID_DOCS, "Documents", 82),
                (ID_DOWN, "Downloads", 116),
                (ID_ROOT, "C:\\ Drive", 150),
                (ID_NEWDIR, "+ New Folder", 198),
            ] {
                let b = CreateWindowExW(0, wide("BUTTON").as_ptr(), wide(label).as_ptr(), WS_CHILD | WS_VISIBLE, 10, y, 108, 28, hwnd, id as HMENU, hinst, null_mut());
                SendMessageW(b, WM_SETFONT, FONT_UI as WPARAM, 1);
            }

            LIST_HWND = CreateWindowExW(
                WS_EX_CLIENTEDGE,
                wide("LISTBOX").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_VSCROLL | LBS_NOTIFY | LBS_NOINTEGRALHEIGHT,
                128, 48, 560, 420,
                hwnd, ID_LIST as HMENU, hinst, null_mut(),
            );
            SendMessageW(LIST_HWND, WM_SETFONT, FONT_MONO as WPARAM, 1);

            let start = std::env::args().nth(1).map(PathBuf::from)
                .or_else(|| std::env::var("USERPROFILE").ok().map(PathBuf::from))
                .unwrap_or_else(|| PathBuf::from("C:\\"));
            navigate(start);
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
            MoveWindow(PATH_HWND, 66, 10, (w - 134).max(100), 28, TRUE);
            MoveWindow(GetDlgItem(hwnd, ID_GO as i32), w - 62, 10, 52, 28, TRUE);
            MoveWindow(LIST_HWND, 128, 48, (w - 138).max(100), (h - 58).max(80), TRUE);
            0
        }
        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as usize;
            let code = (wparam >> 16) as usize;
            match id {
                ID_UP => {
                    let parent = DATA.with(|d| d.borrow().current.as_ref().and_then(|p| p.parent().map(|pp| pp.to_path_buf())));
                    if let Some(p) = parent {
                        navigate(p);
                    }
                }
                ID_GO => {
                    let mut buf = [0u16; 1024];
                    let n = GetWindowTextW(PATH_HWND, buf.as_mut_ptr(), buf.len() as i32);
                    if n > 0 {
                        let s = String::from_utf16_lossy(&buf[..n as usize]);
                        navigate(PathBuf::from(s));
                    }
                }
                ID_DESKTOP => navigate(user_sub("Desktop")),
                ID_DOCS => navigate(user_sub("Documents")),
                ID_DOWN => navigate(user_sub("Downloads")),
                ID_ROOT => navigate(PathBuf::from("C:\\")),
                ID_NEWDIR => {
                    let cur = DATA.with(|d| d.borrow().current.clone());
                    if let Some(dir) = cur {
                        let mut name = "New folder".to_string();
                        let mut idx = 2;
                        while dir.join(&name).exists() {
                            name = format!("New folder ({})", idx);
                            idx += 1;
                        }
                        let _ = std::fs::create_dir(dir.join(&name));
                        navigate(dir);
                    }
                }
                ID_LIST if code == LBN_DBLCLK => open_selected(),
                _ => {}
            }
            0
        }
        WM_CONTEXTMENU => {
            if wparam as HWND == LIST_HWND {
                show_context_menu(hwnd);
                return 0;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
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
        let cls = wide("WinRustExplorer");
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
            wide("WinRust Explorer").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT, CW_USEDEFAULT, 720, 520,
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
