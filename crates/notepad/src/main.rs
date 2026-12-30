#![windows_subsystem = "windows"]
#![allow(non_snake_case)]

//! winrust-notepad: Ferrum Notepad — fast native dark Fluent 2 text editor.
//! Features:
//! - Eye-comfort dark slate theme (#18191D canvas, #EEF0F5 text, Cascadia Mono)
//! - Flat Fluent toolbar (New, Open, Save, Save As, Zoom -, Zoom +)
//! - Ctrl+N, Ctrl+O, Ctrl+S, Drag & Drop, CLI file arg, live status bar

#[path = "../../rim.rs"]
mod rim;

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, OFN_FILEMUSTEXIST, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST,
    OPENFILENAMEW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, ExtractIconExW, HDROP};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const TOOLBAR_H: i32 = 42;
const FIND_BAR_H: i32 = 38;
const REPLACE_BAR_H: i32 = 36;
const STATUS_H: i32 = 28;
const WM_MOUSELEAVE: u32 = 0x02A3;
const EN_CHANGE: u32 = 0x0300;
const EM_GETSEL: u32 = 0x00B0;
const EM_SETSEL: u32 = 0x00B1;
const EM_SCROLLCARET: u32 = 0x00B7;
const EM_SETMARGINS: u32 = 0x00D3;
const EC_LEFTMARGIN: usize = 1;
const EC_RIGHTMARGIN: usize = 2;

const HIT_NONE: i32 = 0;
const HIT_NEW: i32 = 1;
const HIT_OPEN: i32 = 2;
const HIT_SAVE: i32 = 3;
const HIT_SAVEAS: i32 = 4;
const HIT_ZOUT: i32 = 5;
const HIT_ZIN: i32 = 6;
const HIT_WRAP: i32 = 7;
const HIT_STAMP: i32 = 8;
const HIT_FIND: i32 = 9;
const HIT_FIND_NEXT: i32 = 10;
const HIT_FIND_CLOSE: i32 = 11;
const HIT_REPLACE_TOGGLE: i32 = 12;
const HIT_REPLACE_ONE: i32 = 13;
const HIT_REPLACE_ALL: i32 = 14;
const HIT_RECENT: i32 = 15;
const EM_REPLACESEL: u32 = 0x00C2;

fn recent_file_path() -> Option<PathBuf> {
    std::env::var("APPDATA")
        .ok()
        .map(|d| PathBuf::from(d).join("winrust-taskbar").join("notepad-recent.txt"))
}

fn load_recent() -> Vec<PathBuf> {
    let Some(p) = recent_file_path() else { return Vec::new(); };
    std::fs::read_to_string(p)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(PathBuf::from)
        .filter(|fp| fp.exists())
        .take(8)
        .collect()
}

fn push_recent(path: &PathBuf) {
    let Some(store) = recent_file_path() else { return; };
    if let Some(parent) = store.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut list = load_recent();
    list.retain(|p| p != path);
    list.insert(0, path.clone());
    list.truncate(8);
    let txt = list
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let _ = std::fs::write(store, txt);
}

#[link(name = "uxtheme")]
extern "system" {
    fn SetWindowTheme(hwnd: HWND, psz_sub_app_name: *const u16, psz_sub_id_list: *const u16) -> i32;
}

unsafe fn apply_dark_scrollbar(hwnd: HWND) {
    let _ = SetWindowTheme(hwnd, wide("DarkMode_Explorer").as_ptr(), null_mut());
}

unsafe fn confirm_discard(hwnd: HWND) -> bool {
    let dirty = STATE.with(|s| s.borrow().dirty);
    if !dirty {
        return true;
    }
    let ans = MessageBoxW(
        hwnd,
        wide("Do you want to save changes to this document?").as_ptr(),
        wide("Ferrum Notepad").as_ptr(),
        MB_YESNOCANCEL | MB_ICONWARNING,
    );
    match ans {
        IDYES => {
            save_file(hwnd, false);
            !STATE.with(|s| s.borrow().dirty)
        }
        IDNO => true,
        _ => false,
    }
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct NoteState {
    edit: HWND,
    find_edit: HWND,
    replace_edit: HWND,
    find_open: bool,
    replace_open: bool,
    edit_font: HFONT,
    edit_bg_brush: HBRUSH,
    find_bg_brush: HBRUSH,
    font_px: i32,
    path: Option<PathBuf>,
    dirty: bool,
    word_wrap: bool,
    hover: i32,
    status_note: String,
    lines: usize,
    words: usize,
    chars: usize,
}

thread_local! {
    static STATE: RefCell<NoteState> = RefCell::new(NoteState {
        edit: null_mut(),
        find_edit: null_mut(),
        replace_edit: null_mut(),
        find_open: false,
        replace_open: false,
        edit_font: null_mut(),
        edit_bg_brush: null_mut(),
        find_bg_brush: null_mut(),
        font_px: 15,
        path: None,
        dirty: false,
        word_wrap: true,
        hover: HIT_NONE,
        status_note: String::new(),
        lines: 1,
        words: 0,
        chars: 0,
    });
}

fn toolbar_btns(word_wrap: bool, find_open: bool) -> [(RECT, &'static str, &'static str, i32); 10] {
    let mut x = 12;
    let t = 6;
    let b = TOOLBAR_H - 6;
    let defs = [
        (68, "\u{E710}", "New", HIT_NEW),
        (74, "\u{E8E5}", "Open", HIT_OPEN),
        (82, "\u{E81C}", "Recent", HIT_RECENT),
        (72, "\u{E74E}", "Save", HIT_SAVE),
        (86, "\u{E792}", "Save As", HIT_SAVEAS),
        (34, "\u{E71F}", "", HIT_ZOUT),
        (34, "\u{E8A3}", "", HIT_ZIN),
        (92, "\u{E8FD}", if word_wrap { "Wrap: On" } else { "Wrap: Off" }, HIT_WRAP),
        (84, "\u{E823}", "Time (F5)", HIT_STAMP),
        (72, "\u{E721}", if find_open { "Find *" } else { "Find" }, HIT_FIND),
    ];
    let mut out = [(RECT { left: 0, top: 0, right: 0, bottom: 0 }, "", "", 0); 10];
    for (i, (w, g, lbl, id)) in defs.into_iter().enumerate() {
        out[i] = (RECT { left: x, top: t, right: x + w, bottom: b }, g, lbl, id);
        x += w + 6;
    }
    out
}

fn find_bar_rects(w: i32) -> (RECT, RECT, RECT, RECT) {
    let top = TOOLBAR_H + 6;
    let bot = TOOLBAR_H + FIND_BAR_H - 6;
    let r_tog = RECT { left: 12, top, right: 38, bottom: bot };
    let r_close = RECT { left: w - 42, top, right: w - 12, bottom: bot };
    let r_next = RECT { left: w - 110, top, right: w - 48, bottom: bot };
    let r_inp = RECT { left: 44, top, right: (w - 120).max(160), bottom: bot };
    (r_tog, r_inp, r_next, r_close)
}

fn replace_bar_rects(w: i32) -> (RECT, RECT, RECT) {
    let top = TOOLBAR_H + FIND_BAR_H + 4;
    let bot = TOOLBAR_H + FIND_BAR_H + REPLACE_BAR_H - 6;
    let r_all = RECT { left: w - 62, top, right: w - 12, bottom: bot };
    let r_one = RECT { left: w - 138, top, right: w - 68, bottom: bot };
    let r_inp = RECT { left: 44, top, right: (w - 146).max(160), bottom: bot };
    (r_inp, r_one, r_all)
}

unsafe fn layout_children(hwnd: HWND) {
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    let (edit, find_edit, replace_edit, find_open, replace_open) = STATE.with(|s| {
        let s = s.borrow();
        (s.edit, s.find_edit, s.replace_edit, s.find_open, s.replace_open)
    });
    let show_rep = find_open && replace_open;
    let edit_top = TOOLBAR_H
        + if find_open { FIND_BAR_H } else { 0 }
        + if show_rep { REPLACE_BAR_H } else { 0 };
    if !find_edit.is_null() {
        if find_open {
            let (_, r_inp, _, _) = find_bar_rects(w);
            MoveWindow(find_edit, r_inp.left, r_inp.top, r_inp.right - r_inp.left, r_inp.bottom - r_inp.top, 1);
            ShowWindow(find_edit, SW_SHOW);
        } else {
            ShowWindow(find_edit, SW_HIDE);
        }
    }
    if !replace_edit.is_null() {
        if show_rep {
            let (r_inp, _, _) = replace_bar_rects(w);
            MoveWindow(replace_edit, r_inp.left, r_inp.top, r_inp.right - r_inp.left, r_inp.bottom - r_inp.top, 1);
            ShowWindow(replace_edit, SW_SHOW);
        } else {
            ShowWindow(replace_edit, SW_HIDE);
        }
    }
    if !edit.is_null() {
        MoveWindow(edit, 0, edit_top, w, (h - edit_top - STATUS_H).max(1), 1);
    }
}

unsafe fn toggle_find(hwnd: HWND, open: bool) {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.find_open = open;
        if !open {
            s.replace_open = false;
        }
    });
    layout_children(hwnd);
    if open {
        let fe = STATE.with(|s| s.borrow().find_edit);
        if !fe.is_null() {
            windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(fe);
            SendMessageW(fe, EM_SETSEL, 0, -1);
        }
    } else {
        let ed = STATE.with(|s| s.borrow().edit);
        if !ed.is_null() {
            windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(ed);
        }
    }
    InvalidateRect(hwnd, null_mut(), FALSE);
}

unsafe fn toggle_replace(hwnd: HWND, open: bool) {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        if open {
            s.find_open = true;
        }
        s.replace_open = open;
    });
    layout_children(hwnd);
    if open {
        let re = STATE.with(|s| s.borrow().replace_edit);
        if !re.is_null() {
            windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(re);
        }
    }
    InvalidateRect(hwnd, null_mut(), FALSE);
}

unsafe fn replace_one_match(hwnd: HWND) {
    let (edit, find_edit, replace_edit) = STATE.with(|s| {
        let s = s.borrow();
        (s.edit, s.find_edit, s.replace_edit)
    });
    let query = get_edit_text(find_edit);
    let repl = get_edit_text(replace_edit);
    if query.is_empty() {
        return;
    }
    let len = GetWindowTextLengthW(edit);
    if len <= 0 {
        return;
    }
    let mut buf = vec![0u16; len as usize + 1];
    GetWindowTextW(edit, buf.as_mut_ptr(), buf.len() as i32);
    let mut sel_start: u32 = 0;
    let mut sel_end: u32 = 0;
    SendMessageW(edit, EM_GETSEL, &mut sel_start as *mut u32 as WPARAM, &mut sel_end as *mut u32 as LPARAM);
    let ss = (sel_start as usize).min(len as usize);
    let se = (sel_end as usize).min(len as usize);
    let selected = String::from_utf16_lossy(&buf[ss..se]);
    if selected.to_lowercase() == query.to_lowercase() {
        let ws = wide(&repl);
        SendMessageW(edit, EM_REPLACESEL, 1, ws.as_ptr() as LPARAM);
        update_counts_and_title(hwnd);
        STATE.with(|s| s.borrow_mut().status_note = "Replaced 1 match".to_string());
    }
    find_next_match(hwnd);
}

unsafe fn replace_all_matches(hwnd: HWND) {
    let (edit, find_edit, replace_edit) = STATE.with(|s| {
        let s = s.borrow();
        (s.edit, s.find_edit, s.replace_edit)
    });
    let query = get_edit_text(find_edit);
    let repl = get_edit_text(replace_edit);
    if query.is_empty() {
        return;
    }
    let hay = get_edit_text(edit);
    let hay_l = hay.to_lowercase();
    let q_l = query.to_lowercase();
    let mut out = String::with_capacity(hay.len());
    let mut idx = 0usize;
    let mut count = 0usize;
    while let Some(pos) = hay_l[idx..].find(&q_l) {
        out.push_str(&hay[idx..idx + pos]);
        out.push_str(&repl);
        idx += pos + q_l.len();
        count += 1;
    }
    out.push_str(&hay[idx..]);
    if count > 0 {
        let crlf = out.replace('\n', "\r\n");
        SetWindowTextW(edit, wide(&crlf).as_ptr());
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            s.dirty = true;
            s.status_note = format!("Replaced {} occurrence(s)", count);
        });
        update_counts_and_title(hwnd);
    } else {
        STATE.with(|s| s.borrow_mut().status_note = format!("Not found: '{}'", query));
        InvalidateRect(hwnd, null_mut(), FALSE);
    }
}

unsafe fn find_next_match(hwnd: HWND) {
    let (edit, find_edit) = STATE.with(|s| (s.borrow().edit, s.borrow().find_edit));
    if edit.is_null() || find_edit.is_null() {
        return;
    }
    let query = get_edit_text(find_edit);
    if query.is_empty() {
        STATE.with(|s| s.borrow_mut().status_note = "Type text to find".to_string());
        InvalidateRect(hwnd, null_mut(), FALSE);
        return;
    }
    // Use CRLF text so EM_SETSEL character indices match the Win32 EDIT buffer.
    let len = GetWindowTextLengthW(edit);
    if len <= 0 {
        return;
    }
    let mut buf = vec![0u16; len as usize + 1];
    GetWindowTextW(edit, buf.as_mut_ptr(), buf.len() as i32);
    let hay = String::from_utf16_lossy(&buf[..len as usize]);
    let hay_l = hay.to_lowercase();
    let q_l = query.to_lowercase();

    let mut sel_start: u32 = 0;
    let mut sel_end: u32 = 0;
    SendMessageW(edit, EM_GETSEL, &mut sel_start as *mut u32 as WPARAM, &mut sel_end as *mut u32 as LPARAM);
    let byte_start = hay_l
        .char_indices()
        .nth(sel_end as usize)
        .map(|(b, _)| b)
        .unwrap_or(0);

    let found = hay_l[byte_start..]
        .find(&q_l)
        .map(|off| byte_start + off)
        .or_else(|| hay_l.find(&q_l));

    if let Some(pos_b) = found {
        let start_u16 = hay_l[..pos_b].encode_utf16().count();
        let end_u16 = start_u16 + q_l.encode_utf16().count();
        SendMessageW(edit, EM_SETSEL, start_u16, end_u16 as LPARAM);
        SendMessageW(edit, EM_SCROLLCARET, 0, 0);
        windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(edit);
        STATE.with(|s| s.borrow_mut().status_note = format!("Found '{}'", query));
    } else {
        STATE.with(|s| s.borrow_mut().status_note = format!("Not found: '{}'", query));
    }
    InvalidateRect(hwnd, null_mut(), FALSE);
}

fn pt_in(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

unsafe fn make_font(px: i32, weight: i32, face: &str) -> HFONT {
    CreateFontW(
        -px, 0, 0, 0, weight, 0, 0, 0,
        DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32, 6,
        DEFAULT_PITCH as u32, wide(face).as_ptr(),
    )
}

unsafe fn round_fill(dc: HDC, r: &RECT, rad: i32, fill: u32) {
    let br = CreateSolidBrush(fill);
    let ob = SelectObject(dc, br as HGDIOBJ);
    let op = SelectObject(dc, GetStockObject(NULL_PEN));
    RoundRect(dc, r.left, r.top, r.right, r.bottom, rad * 2, rad * 2);
    SelectObject(dc, op);
    SelectObject(dc, ob);
    DeleteObject(br as HGDIOBJ);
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

unsafe fn get_edit_text(edit: HWND) -> String {
    let len = GetWindowTextLengthW(edit);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; len as usize + 1];
    GetWindowTextW(edit, buf.as_mut_ptr(), buf.len() as i32);
    String::from_utf16_lossy(&buf[..len as usize]).replace("\r\n", "\n")
}

unsafe fn update_counts_and_title(hwnd: HWND) {
    let edit = STATE.with(|s| s.borrow().edit);
    if edit.is_null() {
        return;
    }
    let txt = get_edit_text(edit);
    let chars = txt.chars().count();
    let words = txt.split_whitespace().count();
    let lines = txt.lines().count().max(1);
    let title = STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.chars = chars;
        s.words = words;
        s.lines = lines;
        let name = s
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "Untitled.txt".to_string());
        format!("{}{} — Ferrum Notepad", if s.dirty { "• " } else { "" }, name)
    });
    SetWindowTextW(hwnd, wide(&title).as_ptr());
    InvalidateRect(hwnd, null_mut(), FALSE);
}

unsafe fn load_file(hwnd: HWND, path: PathBuf) {
    if let Ok(content) = std::fs::read_to_string(&path) {
        let crlf = content.replace("\r\n", "\n").replace('\n', "\r\n");
        let edit = STATE.with(|s| s.borrow().edit);
        if !edit.is_null() {
            SetWindowTextW(edit, wide(&crlf).as_ptr());
        }
        push_recent(&path);
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            s.path = Some(path);
            s.dirty = false;
            s.status_note = "Opened".to_string();
        });
        update_counts_and_title(hwnd);
    }
}

unsafe fn save_file(hwnd: HWND, save_as: bool) {
    let cur = STATE.with(|s| s.borrow().path.clone());
    let target = if !save_as && cur.is_some() {
        cur
    } else {
        let mut file_buf = [0u16; 512];
        let filter = wide("Text Files (*.txt)\0*.txt\0All Files (*.*)\0*.*\0\0");
        let mut ofn: OPENFILENAMEW = std::mem::zeroed();
        ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        ofn.hwndOwner = hwnd;
        ofn.lpstrFilter = filter.as_ptr();
        ofn.lpstrFile = file_buf.as_mut_ptr();
        ofn.nMaxFile = file_buf.len() as u32;
        ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST;
        if GetSaveFileNameW(&mut ofn) != 0 {
            let len = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
            Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..len])))
        } else {
            None
        }
    };
    if let Some(p) = target {
        let edit = STATE.with(|s| s.borrow().edit);
        let txt = get_edit_text(edit);
        if std::fs::write(&p, txt).is_ok() {
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                s.path = Some(p);
                s.dirty = false;
                s.status_note = "Saved".to_string();
            });
            update_counts_and_title(hwnd);
        }
    }
}

unsafe fn open_dialog(hwnd: HWND) {
    let mut file_buf = [0u16; 512];
    let filter = wide("Text & Code\0*.txt;*.md;*.rs;*.json;*.toml;*.ps1;*.py;*.js;*.ts;*.log\0All Files\0*.*\0\0");
    let mut ofn: OPENFILENAMEW = std::mem::zeroed();
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = hwnd;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = file_buf.as_mut_ptr();
    ofn.nMaxFile = file_buf.len() as u32;
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST;
    if GetOpenFileNameW(&mut ofn) != 0 {
        let len = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
        load_file(hwnd, PathBuf::from(String::from_utf16_lossy(&file_buf[..len])));
    }
}

unsafe fn apply_edit_font() {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        if !s.edit_font.is_null() {
            DeleteObject(s.edit_font as HGDIOBJ);
        }
        s.edit_font = make_font(s.font_px, 400, "Cascadia Mono");
        if !s.edit.is_null() {
            SendMessageW(s.edit, WM_SETFONT, s.edit_font as WPARAM, 1);
        }
    });
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() {
        return;
    }
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w <= 0 || h <= 0 {
        EndPaint(hwnd, &ps);
        return;
    }

    let bar = rgb(19, 20, 24);
    let card = rgb(33, 35, 41);
    let hov = rgb(43, 46, 54);
    let text = rgb(238, 240, 245);
    let dim = rgb(148, 154, 166);
    let accent = rgb(86, 168, 250);

    let f_ui = make_font(13, 400, "Segoe UI Variable Text");
    let f_sm = make_font(12, 400, "Segoe UI Variable Text");
    let f_ic = make_font(13, 400, "Segoe Fluent Icons");

    let br_bar = CreateSolidBrush(bar);
    FillRect(hdc, &RECT { left: 0, top: 0, right: w, bottom: TOOLBAR_H }, br_bar);
    FillRect(hdc, &RECT { left: 0, top: h - STATUS_H, right: w, bottom: h }, br_bar);
    let (fo, ro) = STATE.with(|s| (s.borrow().find_open, s.borrow().replace_open));
    if fo {
        let fb_h = FIND_BAR_H + if ro { REPLACE_BAR_H } else { 0 };
        let fb_br = CreateSolidBrush(rgb(29, 31, 37));
        FillRect(hdc, &RECT { left: 0, top: TOOLBAR_H, right: w, bottom: TOOLBAR_H + fb_h }, fb_br);
        DeleteObject(fb_br as HGDIOBJ);
    }
    DeleteObject(br_bar as HGDIOBJ);

    STATE.with(|s| {
        let s = s.borrow();
        for (r, glyph, lbl, id) in toolbar_btns(s.word_wrap, s.find_open) {
            if s.hover == id {
                round_fill(hdc, &r, 6, hov);
            } else if (id == HIT_SAVE && s.dirty) || (id == HIT_WRAP && s.word_wrap) || (id == HIT_FIND && s.find_open) {
                round_fill(hdc, &r, 6, card);
            }
            let fg = if (id == HIT_SAVE && s.dirty) || (id == HIT_WRAP && s.word_wrap) || (id == HIT_FIND && s.find_open) {
                accent
            } else {
                text
            };
            if lbl.is_empty() {
                draw_text(hdc, glyph, &r, f_ic, fg, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            } else {
                draw_text(hdc, glyph, &RECT { left: r.left + 8, top: r.top, right: r.left + 24, bottom: r.bottom }, f_ic, fg, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                draw_text(hdc, lbl, &RECT { left: r.left + 25, top: r.top, right: r.right - 6, bottom: r.bottom }, f_ui, fg, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
            }
        }
        if s.find_open {
            let (r_tog, _, r_next, r_close) = find_bar_rects(w);
            round_fill(hdc, &r_tog, 5, if s.hover == HIT_REPLACE_TOGGLE { hov } else { card });
            draw_text(
                hdc,
                if s.replace_open { "\u{E70D}" } else { "\u{E76C}" },
                &r_tog,
                f_ic,
                text,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
            round_fill(hdc, &r_next, 5, if s.hover == HIT_FIND_NEXT { hov } else { accent });
            draw_text(hdc, "Next", &r_next, f_ui, rgb(18, 20, 24), DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            round_fill(hdc, &r_close, 5, if s.hover == HIT_FIND_CLOSE { hov } else { card });
            draw_text(hdc, "\u{E711}", &r_close, f_ic, text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            if s.replace_open {
                let (_, r_one, r_all) = replace_bar_rects(w);
                round_fill(hdc, &r_one, 5, if s.hover == HIT_REPLACE_ONE { hov } else { card });
                draw_text(hdc, "Replace", &r_one, f_ui, text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                round_fill(hdc, &r_all, 5, if s.hover == HIT_REPLACE_ALL { hov } else { card });
                draw_text(hdc, "All", &r_all, f_ui, text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            }
        }
        let fname = s
            .path
            .as_ref()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| "Untitled.txt".to_string());
        let st = format!(
            "{}   ·   {} words   ·   {} lines   ·   {} chars   ·   UTF-8   ·   {}px{}",
            fname,
            s.words,
            s.lines,
            s.chars,
            s.font_px,
            if s.status_note.is_empty() { String::new() } else { format!("   ·   {}", s.status_note) }
        );
        draw_text(
            hdc,
            &st,
            &RECT { left: 14, top: h - STATUS_H, right: w - 14, bottom: h },
            f_sm,
            dim,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
        );
    });

    for f in [f_ui, f_sm, f_ic] {
        DeleteObject(f as HGDIOBJ);
    }
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            let dark: i32 = 1;
            let _ = DwmSetWindowAttribute(hwnd, 20, &dark as *const i32 as *const c_void, 4);
            let backdrop: i32 = 4;
            let _ = DwmSetWindowAttribute(hwnd, 38, &backdrop as *const i32 as *const c_void, 4);
            let rust_border: u32 = rim::dwm_border_color(); // synced Ferrum rim
            let _ = DwmSetWindowAttribute(hwnd, 34, &rust_border as *const u32 as *const c_void, 4);
            DragAcceptFiles(hwnd, 1);

            let hinst = GetModuleHandleW(null_mut());
            let edit = CreateWindowExW(
                0,
                wide("EDIT").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_VSCROLL | ES_MULTILINE as u32 | ES_AUTOVSCROLL as u32 | ES_WANTRETURN as u32,
                0,
                TOOLBAR_H,
                800,
                500,
                hwnd,
                1001 as HMENU,
                hinst,
                null_mut(),
            );
            let bg_br = CreateSolidBrush(rgb(24, 25, 29));
            let find_br = CreateSolidBrush(rgb(38, 41, 48));
            let find_edit = CreateWindowExW(
                0,
                wide("EDIT").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | ES_AUTOHSCROLL as u32,
                16,
                TOOLBAR_H + 6,
                400,
                26,
                hwnd,
                1002 as HMENU,
                hinst,
                null_mut(),
            );
            let replace_edit = CreateWindowExW(
                0,
                wide("EDIT").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | ES_AUTOHSCROLL as u32,
                44,
                TOOLBAR_H + FIND_BAR_H + 4,
                400,
                26,
                hwnd,
                1003 as HMENU,
                hinst,
                null_mut(),
            );
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                s.edit = edit;
                s.find_edit = find_edit;
                s.replace_edit = replace_edit;
                s.edit_bg_brush = bg_br;
                s.find_bg_brush = find_br;
            });
            apply_edit_font();
            apply_dark_scrollbar(edit);
            let ui_f = make_font(13, 400, "Segoe UI Variable Text");
            SendMessageW(find_edit, WM_SETFONT, ui_f as WPARAM, 1);
            SendMessageW(find_edit, EM_SETMARGINS, EC_LEFTMARGIN | EC_RIGHTMARGIN, (8 << 16) | 8);
            SendMessageW(replace_edit, WM_SETFONT, ui_f as WPARAM, 1);
            SendMessageW(replace_edit, EM_SETMARGINS, EC_LEFTMARGIN | EC_RIGHTMARGIN, (8 << 16) | 8);
            SendMessageW(edit, EM_SETMARGINS, EC_LEFTMARGIN | EC_RIGHTMARGIN, (16 << 16) | 16);

            if let Some(arg) = std::env::args().nth(1) {
                let p = PathBuf::from(arg);
                if p.exists() {
                    load_file(hwnd, p);
                }
            }
            update_counts_and_title(hwnd);
            0
        }
        WM_SIZE => {
            layout_children(hwnd);
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_CTLCOLOREDIT => {
            let hdc = wparam as HDC;
            let ctrl = lparam as HWND;
            let (is_find, e_br, f_br) = STATE.with(|s| {
                let s = s.borrow();
                (ctrl == s.find_edit || ctrl == s.replace_edit, s.edit_bg_brush, s.find_bg_brush)
            });
            SetTextColor(hdc, rgb(238, 240, 245));
            if is_find {
                SetBkColor(hdc, rgb(38, 41, 48));
                f_br as LRESULT
            } else {
                SetBkColor(hdc, rgb(24, 25, 29));
                e_br as LRESULT
            }
        }
        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as usize;
            let code = ((wparam >> 16) & 0xFFFF) as u32;
            if id == 1001 && code == EN_CHANGE {
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.dirty = true;
                    s.status_note.clear();
                });
                update_counts_and_title(hwnd);
            }
            0
        }
        WM_DROPFILES => {
            let hdrop = wparam as HDROP;
            let mut buf = [0u16; 512];
            let n = DragQueryFileW(hdrop, 0, buf.as_mut_ptr(), buf.len() as u32);
            DragFinish(hdrop);
            if n > 0 {
                load_file(hwnd, PathBuf::from(String::from_utf16_lossy(&buf[..n as usize])));
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut h = HIT_NONE;
            let (wrap, find_open, rep_open) = STATE.with(|s| {
                let s = s.borrow();
                (s.word_wrap, s.find_open, s.replace_open)
            });
            let fb_bot = TOOLBAR_H + if find_open { FIND_BAR_H } else { 0 } + if find_open && rep_open { REPLACE_BAR_H } else { 0 };
            if y < TOOLBAR_H {
                for (r, _, _, id) in toolbar_btns(wrap, find_open) {
                    if pt_in(&r, x, y) {
                        h = id;
                        break;
                    }
                }
            } else if find_open && y < fb_bot {
                let mut rc: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut rc);
                let w = rc.right - rc.left;
                let (r_tog, _, r_next, r_close) = find_bar_rects(w);
                if pt_in(&r_tog, x, y) {
                    h = HIT_REPLACE_TOGGLE;
                } else if pt_in(&r_next, x, y) {
                    h = HIT_FIND_NEXT;
                } else if pt_in(&r_close, x, y) {
                    h = HIT_FIND_CLOSE;
                } else if rep_open {
                    let (_, r_one, r_all) = replace_bar_rects(w);
                    if pt_in(&r_one, x, y) {
                        h = HIT_REPLACE_ONE;
                    } else if pt_in(&r_all, x, y) {
                        h = HIT_REPLACE_ALL;
                    }
                }
            }
            let changed = STATE.with(|s| {
                let mut s = s.borrow_mut();
                if s.hover != h {
                    s.hover = h;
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
            STATE.with(|s| s.borrow_mut().hover = HIT_NONE);
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            if y < TOOLBAR_H {
                let (wrap, find_open) = STATE.with(|s| (s.borrow().word_wrap, s.borrow().find_open));
                for (r, _, _, id) in toolbar_btns(wrap, find_open) {
                    if pt_in(&r, x, y) {
                        match id {
                            HIT_NEW => {
                                if !confirm_discard(hwnd) {
                                    return 0;
                                }
                                let edit = STATE.with(|s| s.borrow().edit);
                                SetWindowTextW(edit, wide("").as_ptr());
                                STATE.with(|s| {
                                    let mut s = s.borrow_mut();
                                    s.path = None;
                                    s.dirty = false;
                                    s.status_note = "New document".to_string();
                                });
                                update_counts_and_title(hwnd);
                            }
                            HIT_RECENT => {
                                if !confirm_discard(hwnd) {
                                    return 0;
                                }
                                let rec = load_recent();
                                let menu = CreatePopupMenu();
                                if !menu.is_null() {
                                    if rec.is_empty() {
                                        AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, wide("No recent files").as_ptr());
                                    } else {
                                        for (i, p) in rec.iter().enumerate() {
                                            let lbl = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| p.to_string_lossy().to_string());
                                            AppendMenuW(menu, MF_STRING, i + 1, wide(&lbl).as_ptr());
                                        }
                                    }
                                    let mut pt = POINT { x: r.left, y: r.bottom + 2 };
                                    ClientToScreen(hwnd, &mut pt);
                                    SetForegroundWindow(hwnd);
                                    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_LEFTALIGN | TPM_TOPALIGN, pt.x, pt.y, 0, hwnd, null_mut()) as usize;
                                    PostMessageW(hwnd, WM_NULL, 0, 0);
                                    DestroyMenu(menu);
                                    if cmd > 0 && cmd <= rec.len() {
                                        load_file(hwnd, rec[cmd - 1].clone());
                                    }
                                }
                            }
                            HIT_OPEN => {
                                if !confirm_discard(hwnd) {
                                    return 0;
                                }
                                open_dialog(hwnd);
                            }
                            HIT_SAVE => save_file(hwnd, false),
                            HIT_SAVEAS => save_file(hwnd, true),
                            HIT_ZOUT => {
                                STATE.with(|s| {
                                    let mut s = s.borrow_mut();
                                    s.font_px = (s.font_px - 2).clamp(10, 36);
                                });
                                apply_edit_font();
                                InvalidateRect(hwnd, null_mut(), FALSE);
                            }
                            HIT_ZIN => {
                                STATE.with(|s| {
                                    let mut s = s.borrow_mut();
                                    s.font_px = (s.font_px + 2).clamp(10, 36);
                                });
                                apply_edit_font();
                                InvalidateRect(hwnd, null_mut(), FALSE);
                            }
                            HIT_WRAP => {
                                let (old_edit, next_wrap, dirty) = STATE.with(|s| {
                                    let mut s = s.borrow_mut();
                                    s.word_wrap = !s.word_wrap;
                                    (s.edit, s.word_wrap, s.dirty)
                                });
                                let txt = get_edit_text(old_edit).replace('\n', "\r\n");
                                let mut rc: RECT = std::mem::zeroed();
                                GetClientRect(hwnd, &mut rc);
                                DestroyWindow(old_edit);
                                let style = WS_CHILD | WS_VISIBLE | WS_VSCROLL
                                    | ES_MULTILINE as u32 | ES_AUTOVSCROLL as u32 | ES_WANTRETURN as u32
                                    | if next_wrap { 0 } else { WS_HSCROLL | ES_AUTOHSCROLL as u32 };
                                let new_edit = CreateWindowExW(
                                    0,
                                    wide("EDIT").as_ptr(),
                                    wide(&txt).as_ptr(),
                                    style,
                                    0,
                                    TOOLBAR_H,
                                    rc.right - rc.left,
                                    (rc.bottom - rc.top - TOOLBAR_H - STATUS_H).max(1),
                                    hwnd,
                                    1001 as HMENU,
                                    GetModuleHandleW(null_mut()),
                                    null_mut(),
                                );
                                STATE.with(|s| {
                                    let mut s = s.borrow_mut();
                                    s.edit = new_edit;
                                    s.dirty = dirty;
                                    s.status_note = if next_wrap { "Word wrap on" } else { "Word wrap off" }.to_string();
                                });
                                apply_edit_font();
                                apply_dark_scrollbar(new_edit);
                                SendMessageW(new_edit, EM_SETMARGINS, EC_LEFTMARGIN | EC_RIGHTMARGIN, (16 << 16) | 16);
                                layout_children(hwnd);
                                InvalidateRect(hwnd, null_mut(), FALSE);
                            }
                            HIT_FIND => {
                                let open = STATE.with(|s| !s.borrow().find_open);
                                toggle_find(hwnd, open);
                            }
                            HIT_STAMP => {
                                let edit = STATE.with(|s| s.borrow().edit);
                                let mut st: SYSTEMTIME = std::mem::zeroed();
                                windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut st);
                                let stamp = format!(
                                    "{:02}:{:02} {:04}-{:02}-{:02}",
                                    st.wHour, st.wMinute, st.wYear, st.wMonth, st.wDay
                                );
                                let ws = wide(&stamp);
                                SendMessageW(edit, EM_REPLACESEL, 1, ws.as_ptr() as LPARAM);
                                update_counts_and_title(hwnd);
                            }
                            _ => {}
                        }
                        return 0;
                    }
                }
            } else if STATE.with(|s| s.borrow().find_open) {
                let rep_open = STATE.with(|s| s.borrow().replace_open);
                let fb_bot = TOOLBAR_H + FIND_BAR_H + if rep_open { REPLACE_BAR_H } else { 0 };
                if y < fb_bot {
                    let mut rc: RECT = std::mem::zeroed();
                    GetClientRect(hwnd, &mut rc);
                    let w = rc.right - rc.left;
                    let (r_tog, _, r_next, r_close) = find_bar_rects(w);
                    if pt_in(&r_tog, x, y) {
                        toggle_replace(hwnd, !rep_open);
                    } else if pt_in(&r_next, x, y) {
                        find_next_match(hwnd);
                    } else if pt_in(&r_close, x, y) {
                        toggle_find(hwnd, false);
                    } else if rep_open {
                        let (_, r_one, r_all) = replace_bar_rects(w);
                        if pt_in(&r_one, x, y) {
                            replace_one_match(hwnd);
                        } else if pt_in(&r_all, x, y) {
                            replace_all_matches(hwnd);
                        }
                    }
                }
            }
            0
        }
        WM_CLOSE => {
            if confirm_discard(hwnd) {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            STATE.with(|s| {
                let s = s.borrow();
                if !s.edit_font.is_null() {
                    DeleteObject(s.edit_font as HGDIOBJ);
                }
                if !s.edit_bg_brush.is_null() {
                    DeleteObject(s.edit_bg_brush as HGDIOBJ);
                }
                if !s.find_bg_brush.is_null() {
                    DeleteObject(s.find_bg_brush as HGDIOBJ);
                }
            });
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn main() {
    unsafe {
        let hinst = GetModuleHandleW(null_mut());
        let cls = wide("FerrumNotepad");
        let mut h_lg: HICON = null_mut();
        let mut h_sm: HICON = null_mut();
        let _ = ExtractIconExW(
            wide("C:\\Windows\\System32\\notepad.exe").as_ptr(),
            0,
            &mut h_lg,
            &mut h_sm,
            1,
        );
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: h_lg,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null_mut(),
            lpszClassName: cls.as_ptr(),
            hIconSm: h_sm,
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            0,
            cls.as_ptr(),
            wide("Ferrum Notepad").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            920,
            640,
            null_mut(),
            null_mut(),
            hinst,
            null_mut(),
        );
        if !hwnd.is_null() {
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                if msg.message == WM_KEYDOWN {
                    let vk = msg.wParam as u16;
                    if vk == 0x74 {
                        // F5: insert current time/date stamp
                        let edit = STATE.with(|s| s.borrow().edit);
                        let mut st: SYSTEMTIME = std::mem::zeroed();
                        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut st);
                        let stamp = format!(
                            "{:02}:{:02} {:04}-{:02}-{:02}",
                            st.wHour, st.wMinute, st.wYear, st.wMonth, st.wDay
                        );
                        let ws = wide(&stamp);
                        SendMessageW(edit, EM_REPLACESEL, 1, ws.as_ptr() as LPARAM);
                        update_counts_and_title(hwnd);
                        continue;
                    }
                    let ctrl = (GetKeyState(0x11) as u16 & 0x8000) != 0;
                    if vk == 0x1B && STATE.with(|s| s.borrow().find_open) {
                        toggle_find(hwnd, false);
                        continue;
                    }
                    if vk == 0x72 && STATE.with(|s| s.borrow().find_open) {
                        // F3: find next
                        find_next_match(hwnd);
                        continue;
                    }
                    if vk == 0x0D && msg.hwnd == STATE.with(|s| s.borrow().find_edit) {
                        find_next_match(hwnd);
                        continue;
                    }
                    if ctrl {
                        if vk == b'F' as u16 {
                            toggle_find(hwnd, true);
                            continue;
                        }
                        if vk == b'H' as u16 {
                            toggle_replace(hwnd, true);
                            continue;
                        }
                        if vk == b'S' as u16 {
                            save_file(hwnd, false);
                            continue;
                        } else if vk == b'O' as u16 {
                            open_dialog(hwnd);
                            continue;
                        } else if vk == 0xBB /* VK_OEM_PLUS */ || vk == 0x6B /* VK_ADD */ {
                            STATE.with(|s| {
                                let mut s = s.borrow_mut();
                                s.font_px = (s.font_px + 2).clamp(10, 36);
                            });
                            apply_edit_font();
                            InvalidateRect(hwnd, null_mut(), FALSE);
                            continue;
                        } else if vk == 0xBD /* VK_OEM_MINUS */ || vk == 0x6D /* VK_SUBTRACT */ {
                            STATE.with(|s| {
                                let mut s = s.borrow_mut();
                                s.font_px = (s.font_px - 2).clamp(10, 36);
                            });
                            apply_edit_font();
                            InvalidateRect(hwnd, null_mut(), FALSE);
                            continue;
                        } else if vk == b'0' as u16 || vk == 0x60 /* VK_NUMPAD0 */ {
                            STATE.with(|s| s.borrow_mut().font_px = 15);
                            apply_edit_font();
                            InvalidateRect(hwnd, null_mut(), FALSE);
                            continue;
                        } else if vk == b'N' as u16 {
                            let edit = STATE.with(|s| s.borrow().edit);
                            SetWindowTextW(edit, wide("").as_ptr());
                            STATE.with(|s| {
                                let mut s = s.borrow_mut();
                                s.path = None;
                                s.dirty = false;
                            });
                            update_counts_and_title(hwnd);
                            continue;
                        }
                    }
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}
