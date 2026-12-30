#![windows_subsystem = "windows"]
#![allow(non_snake_case)]

//! winrust-cleaner: sleek pure-Rust disk cleaner with theme-aware double-buffered
//! Windows 11 UI, non-blocking background scan, Recycle Bin support, extra browser
//! & dev cache detection, dry-run preview, and safe confirmation prompt.

#[path = "../../rim.rs"]
mod rim;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY_CURRENT_USER, KEY_READ,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::Shell::{
    SHEmptyRecycleBinW, SHQueryRecycleBinW, SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI,
    SHERB_NOSOUND, SHQUERYRBINFO,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_SCAN_DONE: u32 = WM_APP + 1;
const HDR_H: i32 = 116;
const ROW_H: i32 = 43;
const FOOTER_H: i32 = 54;

const HIT_NONE: i32 = -1;
const HIT_SCAN: i32 = -2;
const HIT_TOGGLE_ALL: i32 = -3;
const HIT_PREVIEW: i32 = -4;
const HIT_CLEAN: i32 = -5;

#[derive(Clone, Copy)]
struct Palette {
    bg: u32,
    card: u32,
    row_hov: u32,
    row_sel: u32,
    border: u32,
    text: u32,
    dim: u32,
    accent: u32,
    danger: u32,
    bar_bg: u32,
    ok: u32,
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

unsafe fn is_dark_theme() -> bool {
    let mut hkey = null_mut();
    let sub = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
        return true;
    }
    let mut data: u32 = 0;
    let mut size: u32 = 4;
    let mut ty: u32 = 0;
    let ok = RegQueryValueExW(hkey, wide("AppsUseLightTheme").as_ptr(), null_mut(), &mut ty, &mut data as *mut u32 as *mut u8, &mut size);
    RegCloseKey(hkey);
    if ok == 0 { data == 0 } else { true }
}

fn palette_for(dark: bool) -> Palette {
    if dark {
        Palette {
            bg: rgb(24, 25, 29), card: rgb(33, 35, 41), row_hov: rgb(43, 46, 54),
            row_sel: rgb(35, 52, 74), border: rgb(46, 49, 58), text: rgb(238, 240, 245),
            dim: rgb(148, 154, 166), accent: rgb(86, 168, 250), danger: rgb(236, 98, 102),
            bar_bg: rgb(46, 49, 58), ok: rgb(86, 208, 148),
        }
    } else {
        Palette {
            bg: rgb(243, 243, 243), card: rgb(252, 252, 252), row_hov: rgb(235, 238, 243),
            row_sel: rgb(220, 234, 250), border: rgb(218, 222, 228), text: rgb(28, 28, 28),
            dim: rgb(100, 104, 112), accent: rgb(0, 103, 192), danger: rgb(196, 43, 28),
            bar_bg: rgb(226, 228, 232), ok: rgb(16, 148, 86),
        }
    }
}

#[derive(Clone)]
struct Target {
    label: String,
    desc: String,
    path: Option<PathBuf>, // None = Recycle Bin
    bytes: u64,
    files: usize,
    checked: bool,
}

struct CleanState {
    pal: Palette,
    targets: Vec<Target>,
    status: String,
    progress: f32,
    hover: i32,
    selected: Option<usize>,
    preview_mode: bool,
    scanning: bool,
}

thread_local! {
    static STATE: RefCell<CleanState> = RefCell::new(CleanState {
        pal: palette_for(true),
        targets: Vec::new(),
        status: "Scanning…".to_string(),
        progress: 0.0,
        hover: HIT_NONE,
        selected: None,
        preview_mode: false,
        scanning: false,
    });
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn fmt_size(bytes: u64) -> String {
    if bytes < 1024 { format!("{} B", bytes) }
    else if bytes < 1024 * 1024 { format!("{:.1} KB", bytes as f64 / 1024.0) }
    else if bytes < 1024 * 1024 * 1024 { format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0)) }
    else { format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0)) }
}

fn dir_size(dir: &Path, depth: usize) -> (u64, usize) {
    if depth > 6 { return (0, 0); }
    let Ok(rd) = std::fs::read_dir(dir) else { return (0, 0); };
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
    let Ok(rd) = std::fs::read_dir(dir) else { return 0; };
    let mut freed = 0u64;
    for ent in rd.flatten() {
        let p = ent.path();
        if let Ok(md) = ent.metadata() {
            if md.is_dir() {
                let (b, _) = dir_size(&p, 0);
                if std::fs::remove_dir_all(&p).is_ok() { freed += b; }
            } else {
                let sz = md.len();
                if std::fs::remove_file(&p).is_ok() { freed += sz; }
            }
        }
    }
    freed
}

fn query_recycle_bin() -> (u64, usize) {
    unsafe {
        let mut info: SHQUERYRBINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHQUERYRBINFO>() as u32;
        if SHQueryRecycleBinW(null_mut(), &mut info) == 0 {
            (info.i64Size.max(0) as u64, info.i64NumItems.max(0) as usize)
        } else {
            (0, 0)
        }
    }
}

fn candidate_dirs() -> Vec<(&'static str, &'static str, PathBuf)> {
    let mut out = Vec::new();
    if let Ok(tmp) = std::env::var("TEMP") {
        out.push(("User Temp", "%TEMP% temporary app files", PathBuf::from(tmp)));
    }
    out.push(("Windows Temp", "System temporary files", PathBuf::from("C:\\Windows\\Temp")));
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let l = PathBuf::from(local);
        out.push(("Chrome Cache", "Google Chrome web cache", l.join("Google\\Chrome\\User Data\\Default\\Cache")));
        out.push(("Edge Cache", "Microsoft Edge web cache", l.join("Microsoft\\Edge\\User Data\\Default\\Cache")));
        let brave = l.join("BraveSoftware\\Brave-Browser\\User Data\\Default\\Cache");
        if brave.exists() { out.push(("Brave Cache", "Brave Browser web cache", brave)); }
        out.push(("Shader Cache", "DirectX D3DSCache shaders", l.join("D3DSCache")));
        let chrome_cc = l.join("Google\\Chrome\\User Data\\Default\\Code Cache");
        if chrome_cc.exists() { out.push(("Chrome Code Cache", "Compiled JS/Wasm cache", chrome_cc)); }
        out.push(("Crash Dumps", "Local application crash dumps", l.join("CrashDumps")));
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        let a = PathBuf::from(appdata);
        let vscode = a.join("Code\\Cache");
        if vscode.exists() { out.push(("VS Code Cache", "Visual Studio Code cache", vscode)); }
        let discord = a.join("discord\\Cache\\Cache_Data");
        if discord.exists() { out.push(("Discord Cache", "Discord media & web cache", discord)); }
        let npm = a.join("npm-cache");
        if npm.exists() { out.push(("npm Cache", "Node.js npm package cache", npm)); }
    }
    let wer = PathBuf::from("C:\\ProgramData\\Microsoft\\Windows\\WER\\ReportArchive");
    if wer.exists() { out.push(("Error Reports", "Windows WER crash archives", wer)); }
    out.push(("Windows Update Cache", "Downloaded update packages", PathBuf::from("C:\\Windows\\SoftwareDistribution\\Download")));
    out
}

fn run_scan_worker() -> Vec<Target> {
    let mut list = Vec::new();
    let (rb_b, rb_f) = query_recycle_bin();
    list.push(Target {
        label: "Recycle Bin".to_string(),
        desc: "Deleted items awaiting permanent removal".to_string(),
        path: None,
        bytes: rb_b,
        files: rb_f,
        checked: false, // opt-in for safety
    });
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let dl = PathBuf::from(profile).join("Downloads");
        let mut big_bytes = 0u64;
        let mut big_files = 0usize;
        if let Ok(rd) = std::fs::read_dir(&dl) {
            for ent in rd.flatten() {
                if let Ok(meta) = ent.metadata() {
                    if meta.is_file() && meta.len() >= 100 * 1024 * 1024 {
                        big_bytes += meta.len();
                        big_files += 1;
                    }
                }
            }
        }
        if big_files > 0 {
            list.push(Target {
                label: "Large Downloads (>100 MB)".to_string(),
                desc: "Info only — open Downloads to review large files".to_string(),
                path: None,
                bytes: big_bytes,
                files: big_files,
                checked: false,
            });
        }
    }
    for (label, desc, path) in candidate_dirs() {
        let (bytes, files) = if path.exists() { dir_size(&path, 0) } else { (0, 0) };
        list.push(Target {
            label: label.to_string(),
            desc: desc.to_string(),
            path: Some(path),
            bytes,
            files,
            checked: bytes > 0,
        });
    }
    list
}

unsafe fn start_scan(hwnd: HWND) {
    let busy = STATE.with(|s| {
        let mut s = s.borrow_mut();
        if s.scanning { return true; }
        s.scanning = true;
        s.status = "Scanning…".to_string();
        s.progress = 0.0;
        false
    });
    if busy { return; }
    InvalidateRect(hwnd, null_mut(), FALSE);
    let hwnd_raw = hwnd as usize;
    std::thread::spawn(move || {
        let list = run_scan_worker();
        let boxed = Box::new(list);
        PostMessageW(hwnd_raw as HWND, WM_SCAN_DONE, 0, Box::into_raw(boxed) as LPARAM);
    });
}

unsafe fn apply_theme(hwnd: HWND) {
    let dark = is_dark_theme();
    STATE.with(|s| s.borrow_mut().pal = palette_for(dark));
    let flag: i32 = if dark { 1 } else { 0 };
    let _ = DwmSetWindowAttribute(hwnd, 20, &flag as *const i32 as *const core::ffi::c_void, std::mem::size_of::<i32>() as u32);
    let backdrop: i32 = 4; // DWMSBT_TABBEDWINDOW (Mica Alt)
    let _ = DwmSetWindowAttribute(hwnd, 38, &backdrop as *const i32 as *const core::ffi::c_void, std::mem::size_of::<i32>() as u32);
    let rust_border: u32 = rim::dwm_border_color(); // synced Ferrum rim
    let _ = DwmSetWindowAttribute(hwnd, 34, &rust_border as *const u32 as *const core::ffi::c_void, 4);
}

fn target_glyph_and_color(label: &str, pal: Palette) -> (&'static str, u32) {
    if label.contains("Recycle") {
        ("\u{E74D}", pal.ok)
    } else if label.contains("Temp") {
        ("\u{E8B7}", pal.accent)
    } else if label.contains("Chrome") || label.contains("Edge") || label.contains("Brave") {
        ("\u{E774}", rgb(240, 176, 76))
    } else if label.contains("Shader") {
        ("\u{E7F4}", rgb(168, 138, 246))
    } else if label.contains("Crash") {
        ("\u{E7BA}", pal.danger)
    } else {
        ("\u{E895}", rgb(168, 138, 246))
    }
}

unsafe fn clean_selected(hwnd: HWND) {
    let selected: Vec<(String, Option<PathBuf>, u64)> = STATE.with(|s| {
        s.borrow().targets.iter()
            .filter(|t| t.checked && (t.bytes > 0 || t.files > 0))
            .map(|t| (t.label.clone(), t.path.clone(), t.bytes))
            .collect()
    });
    if selected.is_empty() {
        STATE.with(|s| s.borrow_mut().status = "Nothing selected to clean.".to_string());
        InvalidateRect(hwnd, null_mut(), FALSE);
        return;
    }
    let total_est: u64 = selected.iter().map(|(_, _, b)| *b).sum();
    let msg = format!("Permanently clean {} across {} selected categories?", fmt_size(total_est), selected.len());
    let ans = MessageBoxW(hwnd, wide(&msg).as_ptr(), wide("Confirm Clean").as_ptr(), MB_YESNO | MB_ICONQUESTION);
    if ans != IDYES { return; }

    let mut freed = 0u64;
    let total = selected.len() as f32;
    for (step, (label, path, est)) in selected.iter().enumerate() {
        match path {
            Some(p) => freed += remove_contents(p),
            None if label == "Recycle Bin" => {
                if SHEmptyRecycleBinW(hwnd, null_mut(), SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND) == 0 {
                    freed += *est;
                }
            }
            None => {
                // Info-only target (e.g. Large Downloads): never auto-delete.
            }
        }
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            s.progress = (step + 1) as f32 / total;
            s.status = format!("Cleaning… freed {}", fmt_size(freed));
        });
        paint(hwnd);
    }
    start_scan(hwnd);
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.progress = 1.0;
        s.status = format!("Cleaned {} safely!", fmt_size(freed));
    });
    InvalidateRect(hwnd, null_mut(), FALSE);
}

fn pt_in(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn footer_rects(w: i32, h: i32) -> (RECT, RECT, RECT, RECT) {
    let top = h - FOOTER_H + 10;
    let bot = h - 12;
    (
        RECT { left: 16, top, right: 106, bottom: bot },
        RECT { left: 116, top, right: 222, bottom: bot },
        RECT { left: 232, top, right: 326, bottom: bot },
        RECT { left: w - 156, top, right: w - 16, bottom: bot },
    )
}

fn row_rect(w: i32, idx: usize) -> RECT {
    let top = HDR_H + 10 + idx as i32 * ROW_H;
    RECT { left: 20, top, right: w - 20, bottom: top + ROW_H - 4 }
}

fn hit_test(w: i32, h: i32, x: i32, y: i32) -> i32 {
    let (r_scan, r_all, r_prev, r_clean) = footer_rects(w, h);
    if pt_in(&r_scan, x, y) { return HIT_SCAN; }
    if pt_in(&r_all, x, y) { return HIT_TOGGLE_ALL; }
    if pt_in(&r_prev, x, y) { return HIT_PREVIEW; }
    if pt_in(&r_clean, x, y) { return HIT_CLEAN; }
    let count = STATE.with(|s| s.borrow().targets.len());
    for i in 0..count {
        if pt_in(&row_rect(w, i), x, y) { return i as i32; }
    }
    HIT_NONE
}

unsafe fn round_rect_fill(dc: HDC, r: &RECT, rad: i32, fill: u32, border: Option<u32>) {
    let br = CreateSolidBrush(fill);
    let pen = match border { Some(bc) => CreatePen(PS_SOLID, 1, bc), None => GetStockObject(NULL_PEN) as HPEN };
    let ob = SelectObject(dc, br as HGDIOBJ);
    let op = SelectObject(dc, pen as HGDIOBJ);
    if rad > 0 {
        RoundRect(dc, r.left, r.top, r.right, r.bottom, rad * 2, rad * 2);
    } else {
        Rectangle(dc, r.left, r.top, r.right, r.bottom);
    }
    SelectObject(dc, op);
    SelectObject(dc, ob);
    DeleteObject(br as HGDIOBJ);
    if border.is_some() { DeleteObject(pen as HGDIOBJ); }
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
    CreateFontW(-px, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, 6, DEFAULT_PITCH as u32, wide(face).as_ptr())
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() { return; }
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    if w <= 0 || h <= 0 { EndPaint(hwnd, &ps); return; }

    let mem = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, w, h);
    let old_bmp = SelectObject(mem, bmp as HGDIOBJ);

    let f_big = make_font(24, 600, "Segoe UI Variable Display");
    let f_semi = make_font(13, 600, "Segoe UI Variable Text");
    let f_ui = make_font(13, 400, "Segoe UI Variable Text");
    let f_small = make_font(11, 400, "Segoe UI Variable Text");
    let f_mono = make_font(12, 400, "Cascadia Mono");
    let f_chk = make_font(11, 600, "Segoe Fluent Icons");
    let f_cat = make_font(15, 400, "Segoe Fluent Icons");

    STATE.with(|s| {
        let s = s.borrow();
        let pal = s.pal;
        let bg = CreateSolidBrush(pal.bg);
        FillRect(mem, &rc, bg);
        DeleteObject(bg as HGDIOBJ);

        let hdr = RECT { left: 16, top: 12, right: w - 16, bottom: HDR_H - 4 };
        round_rect_fill(mem, &hdr, 10, pal.card, None);

        let sel_bytes: u64 = s.targets.iter().filter(|t| t.checked).map(|t| t.bytes).sum();
        let sel_files: usize = s.targets.iter().filter(|t| t.checked).map(|t| t.files).sum();
        draw_text(mem, "Reclaimable space", &RECT { left: 30, top: 20, right: w - 200, bottom: 36 }, f_small, pal.dim, DT_SINGLELINE | DT_LEFT);
        draw_text(mem, &fmt_size(sel_bytes), &RECT { left: 30, top: 35, right: 260, bottom: 67 }, f_big, pal.accent, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
        draw_text(mem, &s.status, &RECT { left: 190, top: 38, right: w - 30, bottom: 66 }, f_ui, if s.progress >= 1.0 { pal.ok } else { pal.dim }, DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_END_ELLIPSIS);

        let track = RECT { left: 30, top: hdr.bottom - 38, right: w - 30, bottom: hdr.bottom - 30 };
        round_rect_fill(mem, &track, 4, pal.bar_bg, None);
        let tw = (track.right - track.left).max(1) as f32;
        let b_temp: u64 = s.targets.iter().filter(|t| t.checked && t.label.contains("Temp")).map(|t| t.bytes).sum();
        let b_brow: u64 = s.targets.iter().filter(|t| t.checked && (t.label.contains("Chrome") || t.label.contains("Edge") || t.label.contains("Brave"))).map(|t| t.bytes).sum();
        let b_sys: u64 = s.targets.iter().filter(|t| t.checked && (t.label.contains("Shader") || t.label.contains("Crash") || t.label.contains("Update"))).map(|t| t.bytes).sum();
        let b_bin: u64 = s.targets.iter().filter(|t| t.checked && t.label.contains("Recycle")).map(|t| t.bytes).sum();
        if s.progress > 0.0 {
            let fw = (tw * s.progress.clamp(0.0, 1.0)).round() as i32;
            if fw > 0 { round_rect_fill(mem, &RECT { right: (track.left + fw).min(track.right), ..track }, 4, if s.progress >= 1.0 { pal.ok } else { pal.accent }, None); }
        } else {
            let max_b: u64 = s.targets.iter().map(|t| t.bytes).sum();
            if max_b > 0 {
                let mut cur_x = track.left;
                let buckets = [
                    (pal.accent, b_temp),
                    (rgb(240, 176, 76), b_brow),
                    (rgb(168, 138, 246), b_sys),
                    (pal.ok, b_bin),
                ];
                for (col, bytes) in buckets {
                    if bytes == 0 { continue; }
                    let seg_w = ((bytes as f32 / max_b as f32) * tw).round().max(5.0) as i32;
                    let right = (cur_x + seg_w).min(track.right);
                    if right > cur_x {
                        round_rect_fill(mem, &RECT { left: cur_x, top: track.top, right, bottom: track.bottom }, 4, col, None);
                        cur_x = (right + 3).min(track.right);
                    }
                }
            }
        }
        // Color-coded category breakdown legend below the bar
        let leg_y = hdr.bottom - 22;
        let legend = [
            (pal.accent, format!("Temp {}", fmt_size(b_temp))),
            (rgb(240, 176, 76), format!("Browsers {}", fmt_size(b_brow))),
            (rgb(168, 138, 246), format!("System {}", fmt_size(b_sys))),
            (pal.ok, format!("Recycle {}", fmt_size(b_bin))),
        ];
        let mut lx = 30;
        for (col, txt) in legend {
            round_rect_fill(mem, &RECT { left: lx, top: leg_y + 4, right: lx + 8, bottom: leg_y + 12 }, 4, col, None);
            draw_text(mem, &txt, &RECT { left: lx + 12, top: leg_y, right: lx + 148, bottom: leg_y + 16 }, f_small, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
            lx += 152;
        }

        let panel = RECT { left: 16, top: HDR_H + 4, right: w - 16, bottom: h - FOOTER_H - 2 };
        round_rect_fill(mem, &panel, 10, pal.card, None);

        if s.targets.is_empty() && s.scanning {
            draw_text(mem, "Scanning caches and Recycle Bin…", &panel, f_ui, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
        }

        for (i, t) in s.targets.iter().enumerate() {
            let r = row_rect(w, i);
            if r.bottom > panel.bottom { break; }
            if s.selected == Some(i) { round_rect_fill(mem, &r, 6, pal.row_sel, None); }
            else if s.hover == i as i32 { round_rect_fill(mem, &r, 6, pal.row_hov, None); }

            let cy = (r.top + r.bottom) / 2;
            let cb = RECT { left: r.left + 12, top: cy - 9, right: r.left + 30, bottom: cy + 9 };
            round_rect_fill(mem, &cb, 4, if t.checked { pal.accent } else { pal.bg }, Some(if t.checked { pal.accent } else { pal.border }));
            if t.checked { draw_text(mem, "\u{E73E}", &cb, f_chk, rgb(255, 255, 255), DT_SINGLELINE | DT_VCENTER | DT_CENTER); }

            let (cat_glyph, cat_col) = target_glyph_and_color(&t.label, pal);
            let ic_r = RECT { left: cb.right + 10, top: r.top, right: cb.right + 30, bottom: r.bottom };
            draw_text(mem, cat_glyph, &ic_r, f_cat, if t.checked { cat_col } else { pal.dim }, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

            draw_text(mem, &t.label, &RECT { left: ic_r.right + 8, top: r.top + 3, right: w - 160, bottom: cy + 1 }, f_semi, pal.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
            let sub_line = if s.preview_mode {
                t.path.as_ref().map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|| "Windows Recycle Bin (all drives)".to_string())
            } else {
                format!("{}  ·  {} items", t.desc, t.files)
            };
            draw_text(mem, &sub_line, &RECT { left: ic_r.right + 8, top: cy + 1, right: w - 160, bottom: r.bottom - 3 }, f_small, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
            draw_text(mem, &fmt_size(t.bytes), &RECT { left: w - 150, top: r.top, right: r.right - 14, bottom: r.bottom }, f_mono, if t.bytes > 0 { pal.text } else { pal.dim }, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
        }

        let (r_scan, r_all, r_prev, r_clean) = footer_rects(w, h);
        round_rect_fill(mem, &r_scan, 6, if s.hover == HIT_SCAN { pal.row_hov } else { pal.card }, None);
        draw_text(mem, if s.scanning { "Scanning…" } else { "Scan" }, &r_scan, f_semi, pal.text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

        let all_checked = !s.targets.is_empty() && s.targets.iter().all(|t| t.checked);
        round_rect_fill(mem, &r_all, 6, if s.hover == HIT_TOGGLE_ALL { pal.row_hov } else { pal.card }, None);
        draw_text(mem, if all_checked { "Select none" } else { "Select all" }, &r_all, f_semi, pal.text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

        round_rect_fill(mem, &r_prev, 6, if s.preview_mode { pal.row_sel } else if s.hover == HIT_PREVIEW { pal.row_hov } else { pal.card }, if s.preview_mode { Some(pal.accent) } else { None });
        draw_text(mem, if s.preview_mode { "Hide paths" } else { "Preview" }, &r_prev, f_semi, pal.text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

        let can_clean = (sel_files > 0 || sel_bytes > 0) && !s.scanning;
        let c_bg = if can_clean && s.hover == HIT_CLEAN { pal.danger } else if can_clean { pal.accent } else { pal.card };
        let c_fg = if can_clean { rgb(255, 255, 255) } else { pal.dim };
        round_rect_fill(mem, &r_clean, 6, c_bg, None);
        draw_text(mem, "Clean Selected", &r_clean, f_semi, c_fg, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
    });

    BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
    for f in [f_big, f_semi, f_ui, f_small, f_mono, f_chk, f_cat] { DeleteObject(f as HGDIOBJ); }
    SelectObject(mem, old_bmp);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem);
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => { apply_theme(hwnd); start_scan(hwnd); 0 }
        WM_SCAN_DONE => {
            if lparam != 0 {
                let list = *Box::from_raw(lparam as *mut Vec<Target>);
                let total_b: u64 = list.iter().filter(|t| t.checked).map(|t| t.bytes).sum();
                let total_f: usize = list.iter().filter(|t| t.checked).map(|t| t.files).sum();
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.targets = list;
                    s.scanning = false;
                    s.status = format!("Ready · {} reclaimable across {} items", fmt_size(total_b), total_f);
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            0
        }
        WM_SETTINGCHANGE => { apply_theme(hwnd); InvalidateRect(hwnd, null_mut(), FALSE); 0 }
        WM_ERASEBKGND => 1,
        WM_PAINT => { paint(hwnd); 0 }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let h = hit_test(rc.right, rc.bottom, x, y);
            let changed = STATE.with(|s| { let mut s = s.borrow_mut(); if s.hover != h { s.hover = h; true } else { false } });
            if changed { InvalidateRect(hwnd, null_mut(), FALSE); }
            let mut tme: TRACKMOUSEEVENT = std::mem::zeroed();
            tme.cbSize = std::mem::size_of::<TRACKMOUSEEVENT>() as u32;
            tme.dwFlags = TME_LEAVE;
            tme.hwndTrack = hwnd;
            TrackMouseEvent(&mut tme);
            0
        }
        WM_MOUSELEAVE => { STATE.with(|s| s.borrow_mut().hover = HIT_NONE); InvalidateRect(hwnd, null_mut(), FALSE); 0 }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            match hit_test(rc.right, rc.bottom, x, y) {
                HIT_SCAN => start_scan(hwnd),
                HIT_TOGGLE_ALL => {
                    STATE.with(|s| {
                        let mut s = s.borrow_mut();
                        let next = !s.targets.iter().all(|t| t.checked);
                        for t in &mut s.targets { t.checked = next; }
                    });
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                HIT_PREVIEW => { STATE.with(|s| { let mut s = s.borrow_mut(); s.preview_mode = !s.preview_mode; }); InvalidateRect(hwnd, null_mut(), FALSE); }
                HIT_CLEAN => clean_selected(hwnd),
                idx if idx >= 0 => {
                    let open_downloads = STATE.with(|s| {
                        let mut s = s.borrow_mut();
                        let i = idx as usize;
                        s.selected = Some(i);
                        if let Some(t) = s.targets.get_mut(i) {
                            if t.label.starts_with("Large Downloads") {
                                return true;
                            }
                            t.checked = !t.checked;
                        }
                        false
                    });
                    if open_downloads {
                        if let Ok(profile) = std::env::var("USERPROFILE") {
                            let dl = PathBuf::from(profile).join("Downloads");
                            let ferrum_exp = std::env::current_exe()
                                .ok()
                                .and_then(|p| p.parent().map(|d| d.join("winrust-explorer.exe")));
                            if let Some(exe) = ferrum_exp.filter(|p| p.exists()) {
                                let _ = std::process::Command::new(exe).arg(&dl).spawn();
                            } else {
                                let _ = std::process::Command::new("explorer.exe").arg(&dl).spawn();
                            }
                        }
                    }
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                _ => {}
            }
            0
        }
        WM_DESTROY => { PostQuitMessage(0); 0 }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn main() {
    unsafe {
        let hinst = GetModuleHandleW(null_mut());
        let cls = wide("WinRustCleaner");
        let mut h_lg: HICON = null_mut();
        let mut h_sm: HICON = null_mut();
        let _ = windows_sys::Win32::UI::Shell::ExtractIconExW(
            wide("C:\\Windows\\System32\\cleanmgr.exe").as_ptr(),
            0,
            &mut h_lg,
            &mut h_sm,
            1,
        );
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0, cbWndExtra: 0, hInstance: hinst,
            hIcon: h_lg, hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(), lpszMenuName: null_mut(),
            lpszClassName: cls.as_ptr(), hIconSm: h_sm,
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            0, cls.as_ptr(), wide("Ferrum Cleaner").as_ptr(),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_VISIBLE,
            CW_USEDEFAULT, CW_USEDEFAULT, 680, 612,
            null_mut(), null_mut(), hinst, null_mut(),
        );
        if hwnd.is_null() { return; }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
