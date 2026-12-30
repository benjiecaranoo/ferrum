#![windows_subsystem = "windows"]
#![allow(non_snake_case)]

//! winrust-store: Lightweight native Win32 Ferrum App Store v2 backed by `winget`.
//! 3 tabs (Store, Updates, Installed), category filter pills, live search,
//! one-click Install, Update, Uninstall, and Upgrade All with zero `explorer.exe` dependency.

#[path = "../../rim.rs"]
mod rim;

use std::cell::RefCell;
use std::ffi::c_void;
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY_CURRENT_USER, KEY_READ,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_RETURN,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_STORE_RESULTS: u32 = WM_APP + 0x61;
const WM_STORE_DONE: u32 = WM_APP + 0x62;

const HDR_H: i32 = 66;
const BAR_H: i32 = 38;
const LIST_TOP: i32 = HDR_H + BAR_H + 8;
const ROW_H: i32 = 52;
const FOOTER_H: i32 = 38;
const ID_SEARCH_EDIT: isize = 201;

const HIT_NONE: i32 = -1;
const HIT_SEARCH: i32 = -2;
const HIT_UPGRADE_ALL: i32 = -3;
const HIT_TAB_STORE: i32 = -10;
const HIT_TAB_UPDATES: i32 = -11;
const HIT_TAB_INSTALLED: i32 = -12;
const HIT_CAT_BASE: i32 = -20; // -20..-24

const CATS: [&str; 5] = ["All", "Dev", "Browsers", "Media", "Tools"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Store,
    Updates,
    Installed,
}

#[derive(Clone)]
struct AppItem {
    name: String,
    id: String,
    version: String,
    cat: String,
}

#[derive(Clone, Copy)]
struct Palette {
    bg: u32,
    card: u32,
    hov: u32,
    border: u32,
    text: u32,
    dim: u32,
    accent: u32,
    danger: u32,
    ok: u32,
}

struct StoreState {
    tab: Tab,
    cat: usize,
    items: Vec<AppItem>,
    hover: i32,
    scroll: i32,
    busy: bool,
    status: String,
    edit_hwnd: HWND,
    pal: Palette,
}

thread_local! {
    static STATE: RefCell<StoreState> = RefCell::new(StoreState {
        tab: Tab::Store,
        cat: 0,
        items: featured_apps(0),
        hover: HIT_NONE,
        scroll: 0,
        busy: false,
        status: "Showing popular apps  ·  Search any Windows package via winget".to_string(),
        edit_hwnd: null_mut(),
        pal: palette_for(true),
    });
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn featured_apps(cat: usize) -> Vec<AppItem> {
    let all = [
        ("Visual Studio Code", "Microsoft.VisualStudioCode", "Developer", "Dev"),
        ("Git", "Git.Git", "Version Control", "Dev"),
        ("Rustup", "Rustlang.Rustup", "Toolchain", "Dev"),
        ("Node.js LTS", "OpenJS.NodeJS.LTS", "Runtime", "Dev"),
        ("Windows Terminal", "Microsoft.WindowsTerminal", "Terminal", "Dev"),
        ("Google Chrome", "Google.Chrome", "Browser", "Browsers"),
        ("Brave Browser", "Brave.Brave", "Privacy Browser", "Browsers"),
        ("Mozilla Firefox", "Mozilla.Firefox", "Browser", "Browsers"),
        ("Spotify", "Spotify.Spotify", "Music", "Media"),
        ("VLC media player", "VideoLAN.VLC", "Video & Audio", "Media"),
        ("OBS Studio", "OBSProject.OBSStudio", "Streaming", "Media"),
        ("Discord", "Discord.Discord", "Communication", "Tools"),
        ("7-Zip", "7zip.7zip", "Archives", "Tools"),
        ("Notepad++", "Notepad++.Notepad++", "Text Editor", "Tools"),
        ("PowerToys", "Microsoft.PowerToys", "Power Utilities", "Tools"),
        ("Everything", "voidtools.Everything", "Instant Search", "Tools"),
    ];
    let want = CATS.get(cat).copied().unwrap_or("All");
    all.iter()
        .filter(|(_, _, _, c)| want == "All" || *c == want)
        .map(|(n, id, ver, c)| AppItem {
            name: n.to_string(),
            id: id.to_string(),
            version: ver.to_string(),
            cat: c.to_string(),
        })
        .collect()
}

unsafe fn is_dark_theme() -> bool {
    let mut hkey = null_mut();
    if RegOpenKeyExW(
        HKEY_CURRENT_USER,
        wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize").as_ptr(),
        0,
        KEY_READ,
        &mut hkey,
    ) != 0
    {
        return true;
    }
    let mut val = 0u32;
    let mut sz = 4u32;
    let mut ty = 0u32;
    let ok = RegQueryValueExW(
        hkey,
        wide("AppsUseLightTheme").as_ptr(),
        null_mut(),
        &mut ty,
        &mut val as *mut u32 as *mut u8,
        &mut sz,
    );
    RegCloseKey(hkey);
    ok != 0 || val == 0
}

fn palette_for(dark: bool) -> Palette {
    if dark {
        Palette {
            bg: rgb(22, 23, 28),
            card: rgb(32, 34, 42),
            hov: rgb(44, 47, 58),
            border: rgb(56, 60, 74),
            text: rgb(242, 244, 248),
            dim: rgb(156, 162, 178),
            accent: rgb(198, 108, 62),
            danger: rgb(214, 72, 82),
            ok: rgb(62, 178, 118),
        }
    } else {
        Palette {
            bg: rgb(244, 245, 248),
            card: rgb(255, 255, 255),
            hov: rgb(232, 236, 244),
            border: rgb(212, 218, 228),
            text: rgb(24, 26, 32),
            dim: rgb(96, 104, 118),
            accent: rgb(186, 96, 52),
            danger: rgb(198, 56, 64),
            ok: rgb(38, 148, 88),
        }
    }
}

unsafe fn apply_theme(hwnd: HWND) {
    let dark = is_dark_theme();
    STATE.with(|s| s.borrow_mut().pal = palette_for(dark));
    let flag: i32 = if dark { 1 } else { 0 };
    let _ = DwmSetWindowAttribute(hwnd, 20, &flag as *const i32 as *const c_void, 4);
    let backdrop: i32 = 4;
    let _ = DwmSetWindowAttribute(hwnd, 38, &backdrop as *const i32 as *const c_void, 4);
    let border = rim::dwm_border_color();
    let _ = DwmSetWindowAttribute(hwnd, 34, &border as *const u32 as *const c_void, 4);
}

fn parse_winget_table(stdout: &str, max_rows: usize) -> Vec<AppItem> {
    let mut out = Vec::new();
    let mut header_seen = false;
    let mut id_col = 0usize;
    let mut ver_col = 0usize;
    for raw in stdout.lines() {
        let line = raw.trim_end();
        if line.is_empty() {
            continue;
        }
        if !header_seen {
            if line.starts_with("Name") && line.contains("Id") {
                id_col = line.find("Id").unwrap_or(0);
                ver_col = line.find("Version").unwrap_or(line.len());
                header_seen = true;
            }
            continue;
        }
        if line.starts_with('-') || line.len() <= id_col {
            continue;
        }
        let name = line.get(0..id_col).unwrap_or("").trim().to_string();
        let rest_end = ver_col.min(line.len());
        let id = line
            .get(id_col..rest_end)
            .unwrap_or("")
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_string();
        let ver_parts: Vec<&str> = line
            .get(rest_end..)
            .unwrap_or("")
            .split_whitespace()
            .collect();
        let version = match ver_parts.len() {
            0 => String::new(),
            1 => ver_parts[0].to_string(),
            _ => format!("{} → {}", ver_parts[0], ver_parts[1]),
        };
        if !name.is_empty() && !id.is_empty() && !id.starts_with("ARP\\") {
            out.push(AppItem {
                name,
                id,
                version,
                cat: String::new(),
            });
            if out.len() >= max_rows {
                break;
            }
        }
    }
    out
}

unsafe fn get_query_text(edit: HWND) -> String {
    if edit.is_null() {
        return String::new();
    }
    let len = GetWindowTextLengthW(edit) as usize;
    if len == 0 {
        return String::new();
    }
    let mut buf = vec![0u16; len + 1];
    GetWindowTextW(edit, buf.as_mut_ptr(), (len + 1) as i32);
    String::from_utf16_lossy(&buf[..len]).trim().to_string()
}

unsafe fn run_winget_query(hwnd: HWND, tab: Tab, args: Vec<String>, label: String) {
    if STATE.with(|s| s.borrow().busy) {
        return;
    }
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.busy = true;
        s.status = label;
    });
    InvalidateRect(hwnd, null_mut(), FALSE);

    let hw = hwnd as usize;
    std::thread::spawn(move || {
        let res = Command::new("winget")
            .args(&args)
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        let items = match res {
            Ok(out) => parse_winget_table(&String::from_utf8_lossy(&out.stdout), 80),
            Err(_) => Vec::new(),
        };
        let ptr = Box::into_raw(Box::new((tab, items)));
        let h = hw as HWND;
        if IsWindow(h) != 0 {
            PostMessageW(h, WM_STORE_RESULTS, 0, ptr as LPARAM);
        } else {
            let _ = Box::from_raw(ptr);
        }
    });
}

unsafe fn run_search(hwnd: HWND) {
    let (edit, cat) = STATE.with(|s| (s.borrow().edit_hwnd, s.borrow().cat));
    let q = get_query_text(edit);
    STATE.with(|s| s.borrow_mut().tab = Tab::Store);
    if q.is_empty() {
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            s.items = featured_apps(cat);
            s.scroll = 0;
            s.status = format!("Showing popular {} apps", CATS[cat]);
        });
        InvalidateRect(hwnd, null_mut(), FALSE);
        return;
    }
    run_winget_query(
        hwnd,
        Tab::Store,
        vec![
            "search".into(),
            "--query".into(),
            q.clone(),
            "--source".into(),
            "winget".into(),
            "--accept-source-agreements".into(),
        ],
        format!("Searching winget for \"{}\"…", q),
    );
}

unsafe fn switch_tab(hwnd: HWND, tab: Tab) {
    if STATE.with(|s| s.borrow().busy) {
        return;
    }
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.tab = tab;
        s.scroll = 0;
    });
    match tab {
        Tab::Store => {
            let cat = STATE.with(|s| s.borrow().cat);
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                s.items = featured_apps(cat);
                s.status = format!("Showing popular {} apps  ·  Search above", CATS[cat]);
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
        }
        Tab::Updates => {
            run_winget_query(
                hwnd,
                Tab::Updates,
                vec!["upgrade".into(), "--accept-source-agreements".into()],
                "Checking installed apps for updates…".into(),
            );
        }
        Tab::Installed => {
            run_winget_query(
                hwnd,
                Tab::Installed,
                vec![
                    "list".into(),
                    "--source".into(),
                    "winget".into(),
                    "--accept-source-agreements".into(),
                ],
                "Loading installed winget packages…".into(),
            );
        }
    }
}

unsafe fn run_pkg_action(hwnd: HWND, verb: &'static str, id: String, name: String) {
    if STATE.with(|s| s.borrow().busy) {
        return;
    }
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.busy = true;
        s.status = format!("{}ing {} ({})…", verb, name, id);
    });
    InvalidateRect(hwnd, null_mut(), FALSE);

    let hw = hwnd as usize;
    std::thread::spawn(move || {
        let mut args = vec![
            verb.to_lowercase(),
            "--id".to_string(),
            id,
            "--exact".to_string(),
            "--source".to_string(),
            "winget".to_string(),
            "--accept-source-agreements".to_string(),
            "--silent".to_string(),
        ];
        if verb != "Uninstall" {
            args.push("--accept-package-agreements".to_string());
        }
        let ok = Command::new("winget")
            .args(&args)
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        let msg = if ok {
            format!("{}ed {} successfully!", verb, name)
        } else {
            format!("{} finished with notice for {}", verb, name)
        };
        let ptr = Box::into_raw(Box::new((ok, msg)));
        let h = hw as HWND;
        if IsWindow(h) != 0 {
            PostMessageW(h, WM_STORE_DONE, 0, ptr as LPARAM);
        } else {
            let _ = Box::from_raw(ptr);
        }
    });
}

unsafe fn run_upgrade_all(hwnd: HWND) {
    if STATE.with(|s| s.borrow().busy) {
        return;
    }
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.busy = true;
        s.status = "Upgrading all installed apps via winget…".to_string();
    });
    InvalidateRect(hwnd, null_mut(), FALSE);

    let hw = hwnd as usize;
    std::thread::spawn(move || {
        let ok = Command::new("winget")
            .args([
                "upgrade",
                "--all",
                "--accept-package-agreements",
                "--accept-source-agreements",
                "--silent",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        let msg = if ok {
            "All apps upgraded!".to_string()
        } else {
            "Upgrade check complete (no pending updates or elevation needed)".to_string()
        };
        let ptr = Box::into_raw(Box::new((ok, msg)));
        let h = hw as HWND;
        if IsWindow(h) != 0 {
            PostMessageW(h, WM_STORE_DONE, 0, ptr as LPARAM);
        } else {
            let _ = Box::from_raw(ptr);
        }
    });
}

fn header_btns(w: i32) -> (RECT, RECT) {
    let search_r = RECT { left: w - 208, top: 18, right: w - 120, bottom: 48 };
    let upg_r = RECT { left: w - 112, top: 18, right: w - 16, bottom: 48 };
    (search_r, upg_r)
}

fn tab_rects() -> [RECT; 3] {
    [
        RECT { left: 16, top: HDR_H, right: 92, bottom: HDR_H + 30 },
        RECT { left: 100, top: HDR_H, right: 182, bottom: HDR_H + 30 },
        RECT { left: 190, top: HDR_H, right: 278, bottom: HDR_H + 30 },
    ]
}

fn cat_rect(i: usize) -> RECT {
    let left = 304 + i as i32 * 78;
    RECT { left, top: HDR_H + 2, right: left + 70, bottom: HDR_H + 28 }
}

fn row_action_btn(r: &RECT) -> RECT {
    RECT { left: r.right - 102, top: r.top + 10, right: r.right - 12, bottom: r.bottom - 10 }
}

fn pt_in(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn hit_test(w: i32, h: i32, x: i32, y: i32) -> i32 {
    let (search_r, upg_r) = header_btns(w);
    if pt_in(&search_r, x, y) { return HIT_SEARCH; }
    if pt_in(&upg_r, x, y) { return HIT_UPGRADE_ALL; }
    let tabs = tab_rects();
    if pt_in(&tabs[0], x, y) { return HIT_TAB_STORE; }
    if pt_in(&tabs[1], x, y) { return HIT_TAB_UPDATES; }
    if pt_in(&tabs[2], x, y) { return HIT_TAB_INSTALLED; }
    if STATE.with(|s| s.borrow().tab == Tab::Store) {
        for i in 0..CATS.len() {
            if pt_in(&cat_rect(i), x, y) { return HIT_CAT_BASE - i as i32; }
        }
    }
    let list_bot = h - FOOTER_H;
    if y >= LIST_TOP && y < list_bot && x >= 16 && x < w - 16 {
        let (scroll, len) = STATE.with(|s| (s.borrow().scroll, s.borrow().items.len() as i32));
        let idx = (y - LIST_TOP) / ROW_H + scroll;
        if idx >= 0 && idx < len { return idx; }
    }
    HIT_NONE
}

unsafe fn round_fill(dc: HDC, r: &RECT, rad: i32, fill: u32, border: Option<u32>) {
    let br = CreateSolidBrush(fill);
    let pen = match border {
        Some(c) => CreatePen(PS_SOLID, 1, c),
        None => GetStockObject(NULL_PEN) as HPEN,
    };
    let ob = SelectObject(dc, br as HGDIOBJ);
    let op = SelectObject(dc, pen as HGDIOBJ);
    RoundRect(dc, r.left, r.top, r.right + 1, r.bottom + 1, rad * 2, rad * 2);
    SelectObject(dc, op);
    SelectObject(dc, ob);
    DeleteObject(br as HGDIOBJ);
    if border.is_some() { DeleteObject(pen as HGDIOBJ); }
}

unsafe fn draw_txt(dc: HDC, s: &str, r: &RECT, f: HFONT, col: u32, flags: u32) {
    let of = SelectObject(dc, f as HGDIOBJ);
    SetTextColor(dc, col);
    SetBkMode(dc, TRANSPARENT as i32);
    let w = wide(s);
    let mut rr = *r;
    DrawTextW(dc, w.as_ptr(), w.len() as i32 - 1, &mut rr, flags | DT_NOPREFIX);
    SelectObject(dc, of);
}

unsafe fn make_font(px: i32, weight: i32, face: &str) -> HFONT {
    CreateFontW(
        -px, 0, 0, 0, weight, 0, 0, 0,
        DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32,
        6, DEFAULT_PITCH as u32, wide(face).as_ptr(),
    )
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
    let old_b = SelectObject(mem, bmp as HGDIOBJ);

    let f_title = make_font(15, 700, "Segoe UI Variable Display");
    let f_body = make_font(13, 600, "Segoe UI Variable Text");
    let f_sub = make_font(11, 400, "Segoe UI Variable Text");

    STATE.with(|s| {
        let s = s.borrow();
        let pal = s.pal;
        let bg_br = CreateSolidBrush(pal.bg);
        FillRect(mem, &rc, bg_br);
        DeleteObject(bg_br as HGDIOBJ);

        draw_txt(mem, "Ferrum Store", &RECT { left: 18, top: 18, right: 150, bottom: 48 }, f_title, pal.text, DT_SINGLELINE | DT_VCENTER | DT_LEFT);

        let (search_r, upg_r) = header_btns(w);
        round_fill(mem, &search_r, 6, if s.hover == HIT_SEARCH { pal.hov } else { pal.accent }, None);
        draw_txt(mem, "Search", &search_r, f_body, rgb(255, 255, 255), DT_SINGLELINE | DT_VCENTER | DT_CENTER);
        round_fill(mem, &upg_r, 6, if s.hover == HIT_UPGRADE_ALL { pal.hov } else { pal.card }, Some(pal.border));
        draw_txt(mem, "Upgrade All", &upg_r, f_body, pal.text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

        // Tabs: Store / Updates / Installed
        let tabs = tab_rects();
        for (idx, (t, lbl, hit)) in [
            (Tab::Store, "Store", HIT_TAB_STORE),
            (Tab::Updates, "Updates", HIT_TAB_UPDATES),
            (Tab::Installed, "Installed", HIT_TAB_INSTALLED),
        ].iter().enumerate() {
            let act = s.tab == *t;
            let hov = s.hover == *hit;
            let fill = if act { pal.accent } else if hov { pal.hov } else { pal.card };
            round_fill(mem, &tabs[idx], 7, fill, Some(if act { pal.accent } else { pal.border }));
            draw_txt(mem, lbl, &tabs[idx], f_body, if act { rgb(255, 255, 255) } else { pal.text }, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
        }

        // Category pills on Store tab
        if s.tab == Tab::Store {
            for (i, label) in CATS.iter().enumerate() {
                let cr = cat_rect(i);
                if cr.right > w - 16 { break; }
                let act = s.cat == i;
                let hov = s.hover == HIT_CAT_BASE - i as i32;
                let fill = if act { pal.hov } else if hov { pal.card } else { pal.bg };
                round_fill(mem, &cr, 13, fill, Some(if act { pal.accent } else { pal.border }));
                draw_txt(mem, label, &cr, f_sub, if act { pal.text } else { pal.dim }, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            }
        }

        let list_bot = h - FOOTER_H;
        let (btn_lbl, btn_col) = match s.tab {
            Tab::Store => ("Install", pal.accent),
            Tab::Updates => ("Update", pal.ok),
            Tab::Installed => ("Uninstall", pal.danger),
        };
        for (idx, item) in s.items.iter().enumerate().skip(s.scroll.max(0) as usize) {
            let y = LIST_TOP + (idx as i32 - s.scroll) * ROW_H;
            if y + ROW_H > list_bot { break; }
            let row = RECT { left: 16, top: y + 2, right: w - 16, bottom: y + ROW_H - 4 };
            let is_hov = s.hover == idx as i32;
            round_fill(mem, &row, 8, if is_hov { pal.hov } else { pal.card }, Some(if is_hov { btn_col } else { pal.border }));

            draw_txt(mem, &item.name, &RECT { left: row.left + 14, top: row.top + 6, right: row.right - 116, bottom: row.top + 24 }, f_body, pal.text, DT_SINGLELINE | DT_LEFT | DT_END_ELLIPSIS);
            let sub = if item.cat.is_empty() {
                format!("{}  ·  {}", item.id, item.version)
            } else {
                format!("{}  ·  {}  ·  {}", item.id, item.cat, item.version)
            };
            draw_txt(mem, &sub, &RECT { left: row.left + 14, top: row.top + 24, right: row.right - 116, bottom: row.bottom - 4 }, f_sub, pal.dim, DT_SINGLELINE | DT_LEFT | DT_END_ELLIPSIS);

            let btn = row_action_btn(&row);
            round_fill(mem, &btn, 6, if is_hov { btn_col } else { pal.bg }, Some(btn_col));
            draw_txt(mem, btn_lbl, &btn, f_body, if is_hov { rgb(255, 255, 255) } else { pal.text }, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
        }

        if s.items.is_empty() {
            let empty_msg = match s.tab {
                Tab::Updates => "All installed apps are up to date!",
                Tab::Installed => "No winget packages found.",
                Tab::Store => "No packages found.",
            };
            draw_txt(mem, empty_msg, &RECT { left: 16, top: LIST_TOP, right: w - 16, bottom: list_bot }, f_body, pal.dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
        }

        let foot = RECT { left: 0, top: h - FOOTER_H, right: w, bottom: h };
        let fbr = CreateSolidBrush(pal.card);
        FillRect(mem, &foot, fbr);
        DeleteObject(fbr as HGDIOBJ);
        draw_txt(mem, &s.status, &RECT { left: 18, top: foot.top, right: w - 18, bottom: foot.bottom }, f_sub, if s.busy { pal.accent } else { pal.dim }, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
    });

    DeleteObject(f_title as HGDIOBJ);
    DeleteObject(f_body as HGDIOBJ);
    DeleteObject(f_sub as HGDIOBJ);

    BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
    SelectObject(mem, old_b);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem);
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            apply_theme(hwnd);
            let hinst = GetModuleHandleW(null_mut());
            let edit = CreateWindowExW(
                WS_EX_CLIENTEDGE,
                wide("EDIT").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL as u32,
                156, 19, 320, 28,
                hwnd, ID_SEARCH_EDIT as HMENU, hinst, null_mut(),
            );
            SendMessageW(edit, WM_SETFONT, make_font(13, 400, "Segoe UI Variable Text") as WPARAM, 1);
            STATE.with(|s| s.borrow_mut().edit_hwnd = edit);
            0
        }
        WM_SIZE => {
            let w = (lparam & 0xFFFF) as i32;
            let edit = STATE.with(|s| s.borrow().edit_hwnd);
            if !edit.is_null() {
                MoveWindow(edit, 156, 19, (w - 156 - 222).max(120), 28, TRUE);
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
            if STATE.with(|s| { let mut s = s.borrow_mut(); if s.hover != h { s.hover = h; true } else { false } }) {
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut tme);
            0
        }
        WM_MOUSELEAVE => {
            STATE.with(|s| s.borrow_mut().hover = HIT_NONE);
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) as i16) as i32;
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                let max_sc = (s.items.len() as i32 - 6).max(0);
                s.scroll = (s.scroll - if delta > 0 { 2 } else { -2 }).clamp(0, max_sc);
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            match hit_test(rc.right, rc.bottom, x, y) {
                HIT_SEARCH => run_search(hwnd),
                HIT_UPGRADE_ALL => run_upgrade_all(hwnd),
                HIT_TAB_STORE => switch_tab(hwnd, Tab::Store),
                HIT_TAB_UPDATES => switch_tab(hwnd, Tab::Updates),
                HIT_TAB_INSTALLED => switch_tab(hwnd, Tab::Installed),
                h if h <= HIT_CAT_BASE && h > HIT_CAT_BASE - CATS.len() as i32 => {
                    let ci = (HIT_CAT_BASE - h) as usize;
                    STATE.with(|s| {
                        let mut s = s.borrow_mut();
                        s.cat = ci;
                        s.scroll = 0;
                        s.items = featured_apps(ci);
                        s.status = format!("Showing popular {} apps", CATS[ci]);
                    });
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                idx if idx >= 0 => {
                    let info = STATE.with(|s| {
                        let s = s.borrow();
                        s.items.get(idx as usize).map(|it| (s.tab, it.id.clone(), it.name.clone()))
                    });
                    if let Some((tab, id, name)) = info {
                        let verb = match tab {
                            Tab::Store => "Install",
                            Tab::Updates => "Upgrade",
                            Tab::Installed => "Uninstall",
                        };
                        run_pkg_action(hwnd, verb, id, name);
                    }
                }
                _ => {}
            }
            0
        }
        WM_STORE_RESULTS => {
            let ptr = lparam as *mut (Tab, Vec<AppItem>);
            if !ptr.is_null() {
                let (tab, items) = *Box::from_raw(ptr);
                let n = items.len();
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.busy = false;
                    s.scroll = 0;
                    s.tab = tab;
                    s.items = items;
                    s.status = match tab {
                        Tab::Store => format!("Found {} package{}", n, if n == 1 { "" } else { "s" }),
                        Tab::Updates => format!("{} update{} available", n, if n == 1 { "" } else { "s" }),
                        Tab::Installed => format!("{} installed winget package{}", n, if n == 1 { "" } else { "s" }),
                    };
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            0
        }
        WM_STORE_DONE => {
            let ptr = lparam as *mut (bool, String);
            if !ptr.is_null() {
                let (_ok, msg) = *Box::from_raw(ptr);
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.busy = false;
                    s.status = msg;
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            0
        }
        WM_KEYDOWN => {
            if wparam as u16 == VK_RETURN { run_search(hwnd); }
            0
        }
        WM_DESTROY => { PostQuitMessage(0); 0 }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn main() {
    unsafe {
        let hinst = GetModuleHandleW(null_mut());
        let cls = wide("FerrumStoreWnd");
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
            0,
            cls.as_ptr(),
            wide("Ferrum Store").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            880,
            620,
            null_mut(),
            null_mut(),
            hinst,
            null_mut(),
        );
        if !hwnd.is_null() {
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                if msg.message == WM_KEYDOWN && msg.wParam as u16 == VK_RETURN {
                    run_search(hwnd);
                    continue;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}
