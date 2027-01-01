//! Lumina 11 Visual Clipboard (`Win+V`) & Emoji Picker (`Win+.`).
//!
//! Solid obsidian `#181E2C` drawer with `8px` DWM-aligned corners, live search
//! filtering, smart rich cards (auto-detected `#RRGGBB` hex color swatches,
//! syntax/code snippet blocks in `Cascadia Mono`, URL link cards, and plain
//! text), pin/delete controls, and `Up`/`Down` + `Enter` instant paste.

use std::cell::RefCell;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::canvas::Canvas;
use crate::util::wide;

const CLIP_W: i32 = 384;
const CLIP_H: i32 = 560;
const HDR_H: i32 = 48;
const SEARCH_H: i32 = 36;
const LIST_TOP: i32 = HDR_H + SEARCH_H + 14;
const FOOT_H: i32 = 32;
const CARD_GAP: i32 = 10;
const CF_BITMAP: u32 = 2;
const CF_UNICODETEXT: u32 = 13;
const WM_MOUSELEAVE: u32 = 0x02A3;

static VISIBLE: AtomicBool = AtomicBool::new(false);
static IGNORING_SELF: AtomicBool = AtomicBool::new(false);

enum ClipContent {
    Text(String),
    Image { bmp: HBITMAP, w: i32, h: i32 },
}

struct ClipEntry {
    content: ClipContent,
    pinned: bool,
    captured_at: Instant,
}

impl Drop for ClipEntry {
    fn drop(&mut self) {
        if let ClipContent::Image { bmp, .. } = self.content {
            if !bmp.is_null() {
                unsafe { DeleteObject(bmp as HGDIOBJ); }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PanelTab {
    Clipboard,
    Emoji,
}

enum CardKind {
    Colors(Vec<(u8, u8, u8, String)>),
    Code,
    Link,
    Text,
}

const EMOJIS: [&str; 64] = [
    "😀", "😂", "😊", "😍", "😎", "🤔", "😢", "🔥",
    "👍", "👎", "👏", "🙏", "🙌", "🤝", "✌️", "👌",
    "❤️", "💙", "💚", "💛", "💜", "🖤", "✨", "⭐",
    "🎉", "🚀", "💡", "⚡", "🎯", "📌", "🔔", "💬",
    "✅", "❌", "⚠️", "ℹ️", "🔒", "🔑", "⚙️", "🛠️",
    "📁", "📄", "📋", "🔍", "💻", "🖥️", "📱", "🌐",
    "☀️", "🌙", "☁️", "🌧️", "🌈", "🎵", "🎮", "☕",
    "→", "←", "↑", "↓", "•", "·", "—", "™",
];

struct ClipState {
    hwnd: HWND,
    prev_fg: HWND,
    tab: PanelTab,
    entries: Vec<ClipEntry>,
    query: String,
    selected: usize,
    scroll: i32,
    hover_card: i32,
    hover_clear: bool,
    hover_emoji_btn: bool,
}

thread_local! {
    static CLIP: RefCell<ClipState> = RefCell::new(ClipState {
        hwnd: null_mut(),
        prev_fg: null_mut(),
        tab: PanelTab::Clipboard,
        entries: Vec::new(),
        query: String::new(),
        selected: 0,
        scroll: 0,
        hover_card: -1,
        hover_clear: false,
        hover_emoji_btn: false,
    });
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

fn parse_hex_colors(text: &str) -> Vec<(u8, u8, u8, String)> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 7 <= bytes.len() {
        if bytes[i] == b'#' {
            let hex = &text[i + 1..i + 7];
            if hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                let boundary_ok = i + 7 == bytes.len()
                    || !bytes[i + 7].is_ascii_alphanumeric();
                if boundary_ok {
                    if let (Ok(r), Ok(g), Ok(b)) = (
                        u8::from_str_radix(&hex[0..2], 16),
                        u8::from_str_radix(&hex[2..4], 16),
                        u8::from_str_radix(&hex[4..6], 16),
                    ) {
                        let code = format!("#{}", hex.to_ascii_uppercase());
                        if !out.iter().any(|(_, _, _, c)| c == &code) {
                            out.push((r, g, b, code));
                            if out.len() >= 3 {
                                break;
                            }
                        }
                    }
                    i += 7;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

fn classify_entry(text: &str) -> CardKind {
    let trimmed = text.trim();
    let colors = parse_hex_colors(trimmed);
    if !colors.is_empty() && trimmed.len() <= 120 {
        return CardKind::Colors(colors);
    }
    if (trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("github.com/")
        || trimmed.starts_with("www."))
        && !trimmed.contains('\n')
    {
        return CardKind::Link;
    }
    let looks_code = trimmed.contains("fn ")
        || trimmed.contains("let ")
        || trimmed.contains("pub ")
        || trimmed.contains("struct ")
        || trimmed.contains("impl ")
        || trimmed.contains("const ")
        || trimmed.contains("function ")
        || trimmed.contains("import ")
        || trimmed.contains("=>")
        || (trimmed.contains('{') && trimmed.contains('}') && trimmed.contains('\n'));
    if looks_code {
        return CardKind::Code;
    }
    CardKind::Text
}

fn card_height_for(entry: &ClipEntry) -> i32 {
    match &entry.content {
        ClipContent::Image { .. } => 176,
        ClipContent::Text(text) => match classify_entry(text) {
            CardKind::Colors(cols) => 34 + cols.len() as i32 * 34 + 10,
            CardKind::Code => 118,
            CardKind::Link => 56,
            CardKind::Text => 78,
        },
    }
}

fn fmt_ago(at: Instant) -> String {
    let secs = at.elapsed().as_secs();
    if secs < 60 {
        "just now".to_string()
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else {
        format!("{}h ago", secs / 3600)
    }
}

fn color_label(r: u8, g: u8, b: u8) -> &'static str {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    if max < 42 {
        "Obsidian"
    } else if min > 215 {
        "Snow White"
    } else if max - min < 22 {
        "Slate Gray"
    } else if b >= r && b >= g {
        if r > 130 { "Lavender" } else if g > 140 { "Sky Blue" } else { "Cobalt" }
    } else if g >= r && g >= b {
        if b > 140 { "Teal" } else { "Emerald" }
    } else if g > 130 {
        "Amber"
    } else {
        "Crimson"
    }
}

unsafe fn clone_hbitmap(src: HBITMAP) -> Option<(HBITMAP, i32, i32)> {
    if src.is_null() {
        return None;
    }
    let mut bm: BITMAP = std::mem::zeroed();
    if GetObjectW(
        src as HGDIOBJ,
        std::mem::size_of::<BITMAP>() as i32,
        &mut bm as *mut BITMAP as *mut core::ffi::c_void,
    ) == 0
    {
        return None;
    }
    let w = bm.bmWidth;
    let h = bm.bmHeight;
    if w <= 0 || h <= 0 {
        return None;
    }
    let screen = GetDC(null_mut());
    let sdc = CreateCompatibleDC(screen);
    let ddc = CreateCompatibleDC(screen);
    let dst = CreateCompatibleBitmap(screen, w, h);
    ReleaseDC(null_mut(), screen);
    if dst.is_null() {
        DeleteDC(sdc);
        DeleteDC(ddc);
        return None;
    }
    let os = SelectObject(sdc, src as HGDIOBJ);
    let od = SelectObject(ddc, dst as HGDIOBJ);
    BitBlt(ddc, 0, 0, w, h, sdc, 0, 0, SRCCOPY);
    SelectObject(sdc, os);
    SelectObject(ddc, od);
    DeleteDC(sdc);
    DeleteDC(ddc);
    Some((dst, w, h))
}

unsafe fn read_clipboard_content() -> Option<ClipContent> {
    if OpenClipboard(null_mut()) == 0 {
        return None;
    }
    let mut out = None;
    let h = GetClipboardData(CF_UNICODETEXT);
    if !h.is_null() {
        let ptr = GlobalLock(h as _) as *const u16;
        if !ptr.is_null() {
            let mut len = 0usize;
            while len < 16384 && *ptr.add(len) != 0 {
                len += 1;
            }
            if len > 0 {
                let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
                if !s.trim().is_empty() {
                    out = Some(ClipContent::Text(s));
                }
            }
            GlobalUnlock(h as _);
        }
    }
    if out.is_none() {
        let hbm = GetClipboardData(CF_BITMAP) as HBITMAP;
        if !hbm.is_null() {
            if let Some((cloned, w, h)) = clone_hbitmap(hbm) {
                out = Some(ClipContent::Image { bmp: cloned, w, h });
            }
        }
    }
    CloseClipboard();
    out
}

unsafe fn write_clipboard_bitmap(src: HBITMAP) {
    let Some((cloned, _, _)) = clone_hbitmap(src) else {
        return;
    };
    IGNORING_SELF.store(true, Ordering::SeqCst);
    if OpenClipboard(null_mut()) != 0 {
        EmptyClipboard();
        if SetClipboardData(CF_BITMAP, cloned as _).is_null() {
            DeleteObject(cloned as HGDIOBJ);
        }
        CloseClipboard();
    } else {
        DeleteObject(cloned as HGDIOBJ);
    }
    IGNORING_SELF.store(false, Ordering::SeqCst);
}

unsafe fn write_clipboard_text(text: &str) {
    IGNORING_SELF.store(true, Ordering::SeqCst);
    let w = wide(text);
    if OpenClipboard(null_mut()) != 0 {
        EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2);
        if !hmem.is_null() {
            let dst = GlobalLock(hmem) as *mut u16;
            if !dst.is_null() {
                std::ptr::copy_nonoverlapping(w.as_ptr(), dst, w.len());
                GlobalUnlock(hmem);
                SetClipboardData(CF_UNICODETEXT, hmem as _);
            }
        }
        CloseClipboard();
    }
    IGNORING_SELF.store(false, Ordering::SeqCst);
}

/// Called by the controller when `WM_CLIPBOARDUPDATE` fires.
pub unsafe fn on_clipboard_update() {
    if IGNORING_SELF.load(Ordering::SeqCst) {
        return;
    }
    let Some(content) = read_clipboard_content() else {
        return;
    };
    CLIP.with(|c| {
        let mut c = c.borrow_mut();
        let was_pinned = match &content {
            ClipContent::Text(text) => {
                let wp = c
                    .entries
                    .iter()
                    .find(|e| matches!(&e.content, ClipContent::Text(t) if t == text))
                    .map(|e| e.pinned)
                    .unwrap_or(false);
                c.entries.retain(|e| !matches!(&e.content, ClipContent::Text(t) if t == text));
                wp
            }
            ClipContent::Image { .. } => false,
        };
        c.entries.insert(
            0,
            ClipEntry {
                content,
                pinned: was_pinned,
                captured_at: Instant::now(),
            },
        );
        let mut kept = 0usize;
        c.entries.retain(|e| {
            if e.pinned {
                true
            } else {
                kept += 1;
                kept <= 30
            }
        });
    });
    if VISIBLE.load(Ordering::SeqCst) {
        let hwnd = CLIP.with(|c| c.borrow().hwnd);
        if !hwnd.is_null() {
            InvalidateRect(hwnd, null_mut(), FALSE);
        }
    }
}

fn clear_btn_rect() -> RECT {
    RECT {
        left: CLIP_W - 84,
        top: 12,
        right: CLIP_W - 14,
        bottom: 36,
    }
}

fn emoji_toggle_rect() -> RECT {
    RECT {
        left: CLIP_W - 150,
        top: 12,
        right: CLIP_W - 90,
        bottom: 36,
    }
}

fn search_box_rect() -> RECT {
    RECT {
        left: 14,
        top: HDR_H + 4,
        right: CLIP_W - 14,
        bottom: HDR_H + 4 + SEARCH_H,
    }
}

fn emoji_rect(idx: usize) -> RECT {
    let cols = 8;
    let cell = 44;
    let r = (idx / cols) as i32;
    let c = (idx % cols) as i32;
    let left = 16 + c * cell;
    let top = HDR_H + 14 + r * cell;
    RECT { left, top, right: left + cell - 4, bottom: top + cell - 4 }
}

fn filtered_indices(c: &ClipState) -> Vec<usize> {
    let q = c.query.trim().to_ascii_lowercase();
    c.entries
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            if q.is_empty() {
                return true;
            }
            match &e.content {
                ClipContent::Text(t) => t.to_ascii_lowercase().contains(&q),
                ClipContent::Image { w, h, .. } => {
                    "screenshot image png".contains(&q) || format!("{}x{}", w, h).contains(&q)
                }
            }
        })
        .map(|(i, _)| i)
        .collect()
}

fn compute_card_rects(c: &ClipState, indices: &[usize]) -> Vec<(usize, RECT)> {
    let mut out = Vec::with_capacity(indices.len());
    let mut y = LIST_TOP - c.scroll;
    for &idx in indices {
        let h = card_height_for(&c.entries[idx]);
        out.push((
            idx,
            RECT {
                left: 14,
                top: y,
                right: CLIP_W - 14,
                bottom: y + h,
            },
        ));
        y += h + CARD_GAP;
    }
    out
}

fn pt_in(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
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
    let existing = CLIP.with(|c| c.borrow().hwnd);
    if !existing.is_null() {
        return existing;
    }
    let hinst = GetModuleHandleW(null_mut());
    let cls = wide("FerrumClipHistory");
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
        wide("Visual Clipboard").as_ptr(),
        WS_POPUP,
        0,
        0,
        CLIP_W,
        CLIP_H,
        null_mut(),
        null_mut(),
        hinst,
        null_mut(),
    );
    if !hwnd.is_null() {
        let corner: i32 = 2; // DWMWCP_ROUND (8px)
        let _ = DwmSetWindowAttribute(
            hwnd,
            33,
            &corner as *const i32 as *const core::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        );
        let bcol: u32 = 0xFFFF_FFFE; // DWMWA_COLOR_NONE — canvas draws crisp 1px rim
        let _ = DwmSetWindowAttribute(
            hwnd,
            34,
            &bcol as *const u32 as *const core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );
        CLIP.with(|c| c.borrow_mut().hwnd = hwnd);
    }
    hwnd
}

pub unsafe fn hide() {
    if !VISIBLE.swap(false, Ordering::SeqCst) {
        return;
    }
    let hwnd = CLIP.with(|c| c.borrow().hwnd);
    if !hwnd.is_null() {
        ShowWindow(hwnd, SW_HIDE);
    }
}

pub unsafe fn toggle() {
    toggle_tab(PanelTab::Clipboard);
}

pub unsafe fn toggle_emoji() {
    toggle_tab(PanelTab::Emoji);
}

unsafe fn toggle_tab(tab: PanelTab) {
    if VISIBLE.load(Ordering::SeqCst) {
        let same = CLIP.with(|c| c.borrow().tab == tab);
        if same {
            hide();
            return;
        }
        CLIP.with(|c| {
            let mut c = c.borrow_mut();
            c.tab = tab;
            c.scroll = 0;
            c.selected = 0;
            c.hover_card = -1;
        });
        let hwnd = CLIP.with(|c| c.borrow().hwnd);
        if !hwnd.is_null() {
            InvalidateRect(hwnd, null_mut(), FALSE);
        }
        return;
    }
    let prev = GetForegroundWindow();
    if tab == PanelTab::Clipboard && CLIP.with(|c| c.borrow().entries.is_empty()) {
        on_clipboard_update();
    }
    let hwnd = ensure_window();
    if hwnd.is_null() {
        return;
    }
    CLIP.with(|c| {
        let mut c = c.borrow_mut();
        c.prev_fg = prev;
        c.tab = tab;
        c.query.clear();
        c.selected = 0;
        c.scroll = 0;
        c.hover_card = -1;
        c.hover_clear = false;
        c.hover_emoji_btn = false;
    });

    let mut wa: RECT = std::mem::zeroed();
    SystemParametersInfoW(
        SPI_GETWORKAREA,
        0,
        &mut wa as *mut RECT as *mut core::ffi::c_void,
        0,
    );
    // Anchor on the right edge like Lumina 11 Visual Clipboard drawer
    let x = (wa.right - CLIP_W - 16).max(wa.left + 12);
    let y = (wa.bottom - CLIP_H - 16).max(wa.top + 16);
    VISIBLE.store(true, Ordering::SeqCst);
    SetWindowPos(hwnd, HWND_TOPMOST, x, y, CLIP_W, CLIP_H, SWP_SHOWWINDOW);
    SetForegroundWindow(hwnd);
    InvalidateRect(hwnd, null_mut(), FALSE);
}

unsafe fn paste_entry(text: String) {
    let prev = CLIP.with(|c| c.borrow().prev_fg);
    hide();
    write_clipboard_text(&text);
    if !prev.is_null() && IsWindow(prev) != 0 {
        SetForegroundWindow(prev);
        std::thread::sleep(std::time::Duration::from_millis(45));
        keybd_event(VK_CONTROL as u8, 0, 0, 0);
        keybd_event(b'V', 0, 0, 0);
        keybd_event(b'V', 0, KEYEVENTF_KEYUP, 0);
        keybd_event(VK_CONTROL as u8, 0, KEYEVENTF_KEYUP, 0);
    }
}

unsafe fn paste_image(bmp: HBITMAP) {
    let prev = CLIP.with(|c| c.borrow().prev_fg);
    write_clipboard_bitmap(bmp);
    hide();
    if !prev.is_null() && IsWindow(prev) != 0 {
        SetForegroundWindow(prev);
        std::thread::sleep(std::time::Duration::from_millis(45));
        keybd_event(VK_CONTROL as u8, 0, 0, 0);
        keybd_event(b'V', 0, 0, 0);
        keybd_event(b'V', 0, KEYEVENTF_KEYUP, 0);
        keybd_event(VK_CONTROL as u8, 0, KEYEVENTF_KEYUP, 0);
    }
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() {
        return;
    }
    let Some(mut canvas) = Canvas::new(CLIP_W, CLIP_H) else {
        EndPaint(hwnd, &ps);
        return;
    };
    let dc = canvas.dc;
    let full = RECT { left: 0, top: 0, right: CLIP_W, bottom: CLIP_H };

    // Solid obsidian #181E2C surface (matches user solid UI preference)
    let bg = rgb(24, 30, 44);
    let card_bg = rgb(31, 39, 56);
    let card_hov = rgb(39, 49, 70);
    let code_bg = rgb(16, 21, 32);
    let input_bg = rgb(19, 24, 36);
    let text_pri = rgb(248, 250, 252);
    let text_sec = rgb(164, 178, 202);
    let text_dim = rgb(120, 134, 158);
    let accent = rgb(96, 165, 250);
    let border_col = rgb(148, 172, 208);

    canvas.blend_round_rect(&full, 8, bg, 1.0);

    let f_title = make_font(12, 700, "Segoe UI Variable Display");
    let f_semi = make_font(12, 600, "Segoe UI Variable Text");
    let f_ui = make_font(12, 400, "Segoe UI Variable Text");
    let f_sm = make_font(11, 400, "Segoe UI Variable Small");
    let f_mono = make_font(11, 400, "Cascadia Mono");
    let f_ic = make_font(13, 400, "Segoe Fluent Icons");
    let f_emoji = make_font(20, 400, "Segoe UI Emoji");

    CLIP.with(|c| {
        let c = c.borrow();

        // Header: icon + VISUAL CLIPBOARD + Emoji toggle + Clear all
        draw_text(
            dc,
            "\u{E77F}",
            &RECT { left: 14, top: 12, right: 34, bottom: 36 },
            f_ic,
            accent,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
        let hdr_lbl = if c.tab == PanelTab::Clipboard {
            "VISUAL CLIPBOARD"
        } else {
            "EMOJI PICKER"
        };
        draw_text(
            dc,
            hdr_lbl,
            &RECT { left: 38, top: 12, right: 215, bottom: 36 },
            f_title,
            text_pri,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT,
        );

        // Win + V / Emoji toggle pill
        let er = emoji_toggle_rect();
        canvas.blend_round_rect(
            &er,
            6,
            if c.tab == PanelTab::Emoji || c.hover_emoji_btn { card_hov } else { card_bg },
            1.0,
        );
        canvas.stroke_round_rect_aa(&er, 6, border_col, 0.24);
        draw_text(
            dc,
            if c.tab == PanelTab::Clipboard { "Emoji" } else { "Win + V" },
            &er,
            f_sm,
            if c.tab == PanelTab::Emoji { accent } else { text_sec },
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );

        // Clear all pill
        let clr = clear_btn_rect();
        canvas.blend_round_rect(
            &clr,
            6,
            if c.hover_clear { card_hov } else { card_bg },
            1.0,
        );
        canvas.stroke_round_rect_aa(&clr, 6, border_col, 0.24);
        draw_text(
            dc,
            "Clear all",
            &clr,
            f_sm,
            text_sec,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );

        // Live search bar (Clipboard tab)
        if c.tab == PanelTab::Clipboard {
            let sr = search_box_rect();
            canvas.blend_round_rect(&sr, 7, input_bg, 1.0);
            canvas.stroke_round_rect_aa(&sr, 7, border_col, 0.24);
            draw_text(
                dc,
                "\u{E721}",
                &RECT { left: sr.left + 8, top: sr.top, right: sr.left + 28, bottom: sr.bottom },
                f_ic,
                text_dim,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
            let qtxt = if c.query.is_empty() {
                "Search clipboard..."
            } else {
                &c.query
            };
            draw_text(
                dc,
                qtxt,
                &RECT { left: sr.left + 32, top: sr.top, right: sr.right - 10, bottom: sr.bottom },
                f_ui,
                if c.query.is_empty() { text_dim } else { text_pri },
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
            );
        }

        let list_top = if c.tab == PanelTab::Clipboard { LIST_TOP } else { HDR_H + 6 };
        let list_bot = CLIP_H - FOOT_H - 4;
        let saved = SaveDC(dc);
        IntersectClipRect(dc, 8, list_top, CLIP_W - 8, list_bot);

        if c.tab == PanelTab::Emoji {
            for (i, &em) in EMOJIS.iter().enumerate() {
                let er = emoji_rect(i);
                if c.hover_card == i as i32 {
                    canvas.blend_round_rect(&er, 6, card_hov, 1.0);
                }
                draw_text(dc, em, &er, f_emoji, text_pri, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            }
        } else {
            let indices = filtered_indices(&c);
            if indices.is_empty() {
                let msg = if c.entries.is_empty() {
                    "Nothing copied yet.\nCopy code, #hex colors, links, or text."
                } else {
                    "No clipboard items match your search."
                };
                draw_text(
                    dc,
                    msg,
                    &RECT { left: 24, top: 180, right: CLIP_W - 24, bottom: 260 },
                    f_ui,
                    text_dim,
                    DT_CENTER | DT_WORDBREAK,
                );
            } else {
                let rects = compute_card_rects(&c, &indices);
                for (vis_idx, (entry_idx, cr)) in rects.iter().enumerate() {
                    if cr.bottom < list_top || cr.top > list_bot {
                        continue;
                    }
                    let e = &c.entries[*entry_idx];
                    let sel = vis_idx == c.selected;
                    let hov = c.hover_card == vis_idx as i32;
                    canvas.blend_round_rect(cr, 8, if hov || sel { card_hov } else { card_bg }, 1.0);
                    canvas.stroke_round_rect_aa(
                        cr,
                        8,
                        if sel { accent } else { border_col },
                        if sel { 0.72 } else { 0.22 },
                    );

                    let ago = fmt_ago(e.captured_at);
                    let (badge_ic, badge_lbl) = match &e.content {
                        ClipContent::Image { .. } => ("\u{EB9F}", format!("Screenshot Captured  ·  {}", ago)),
                        ClipContent::Text(text) => match classify_entry(text) {
                            CardKind::Colors(_) => ("\u{E790}", format!("Color Swatches  ·  {}", ago)),
                            CardKind::Code => ("\u{E943}", format!("Code Snippet  ·  {}", ago)),
                            CardKind::Link => ("\u{E71B}", format!("Link  ·  {}", ago)),
                            CardKind::Text => ("\u{E8A5}", format!("Text  ·  {}", ago)),
                        },
                    };

                    // Card header strip
                    draw_text(
                        dc,
                        badge_ic,
                        &RECT { left: cr.left + 10, top: cr.top + 8, right: cr.left + 26, bottom: cr.top + 26 },
                        f_ic,
                        accent,
                        DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                    );
                    draw_text(
                        dc,
                        &badge_lbl,
                        &RECT { left: cr.left + 30, top: cr.top + 8, right: cr.right - 56, bottom: cr.top + 26 },
                        f_sm,
                        text_sec,
                        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
                    );

                    // Pin & Delete buttons
                    let pin_r = RECT { left: cr.right - 50, top: cr.top + 6, right: cr.right - 28, bottom: cr.top + 26 };
                    draw_text(
                        dc,
                        "\u{E718}",
                        &pin_r,
                        f_ic,
                        if e.pinned { accent } else { text_dim },
                        DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                    );
                    let del_r = RECT { left: cr.right - 26, top: cr.top + 6, right: cr.right - 6, bottom: cr.top + 26 };
                    draw_text(dc, "\u{E711}", &del_r, f_ic, text_dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);

                    // Smart card body
                    match &e.content {
                        ClipContent::Image { bmp, w, h } => {
                            let well = RECT {
                                left: cr.left + 10,
                                top: cr.top + 30,
                                right: cr.right - 10,
                                bottom: cr.bottom - 10,
                            };
                            canvas.blend_round_rect(&well, 6, code_bg, 1.0);
                            if !bmp.is_null() && *w > 0 && *h > 0 {
                                let max_w = (well.right - well.left - 4).max(1);
                                let max_h = (well.bottom - well.top - 4).max(1);
                                let sc = (max_w as f32 / *w as f32).min(max_h as f32 / *h as f32);
                                let dw = (*w as f32 * sc).round().max(1.0) as i32;
                                let dh = (*h as f32 * sc).round().max(1.0) as i32;
                                let dx = well.left + (well.right - well.left - dw) / 2;
                                let dy = well.top + (well.bottom - well.top - dh) / 2;
                                let sdc = CreateCompatibleDC(dc);
                                let os = SelectObject(sdc, *bmp as HGDIOBJ);
                                SetStretchBltMode(dc, HALFTONE as i32);
                                StretchBlt(dc, dx, dy, dw, dh, sdc, 0, 0, *w, *h, SRCCOPY);
                                SelectObject(sdc, os);
                                DeleteDC(sdc);
                            }
                            let dim_lbl = format!("{}×{}  ·  PNG", w, h);
                            let br = RECT {
                                left: well.right - 114,
                                top: well.bottom - 22,
                                right: well.right - 6,
                                bottom: well.bottom - 4,
                            };
                            canvas.blend_round_rect(&br, 4, rgb(14, 18, 28), 0.88);
                            draw_text(dc, &dim_lbl, &br, f_sm, text_sec, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                        }
                        ClipContent::Text(text) => match classify_entry(text) {
                            CardKind::Colors(cols) => {
                                let mut sy = cr.top + 32;
                                for (r, g, b, code) in cols {
                                    let row_r = RECT {
                                        left: cr.left + 10,
                                        top: sy,
                                        right: cr.right - 10,
                                        bottom: sy + 28,
                                    };
                                    let sw_r = RECT {
                                        left: row_r.left,
                                        top: row_r.top,
                                        right: row_r.right - 82,
                                        bottom: row_r.bottom,
                                    };
                                    canvas.blend_round_rect(&row_r, 6, code_bg, 1.0);
                                    canvas.blend_round_rect(&sw_r, 6, rgb(r, g, b), 1.0);
                                    let luma = (r as u32 * 299 + g as u32 * 587 + b as u32 * 114) / 1000;
                                    let fg = if luma > 145 { rgb(18, 22, 32) } else { rgb(248, 250, 252) };
                                    draw_text(
                                        dc,
                                        &code,
                                        &RECT { left: sw_r.left + 10, top: sw_r.top, right: sw_r.right - 6, bottom: sw_r.bottom },
                                        f_mono,
                                        fg,
                                        DT_SINGLELINE | DT_VCENTER | DT_LEFT,
                                    );
                                    draw_text(
                                        dc,
                                        color_label(r, g, b),
                                        &RECT { left: sw_r.right + 6, top: row_r.top, right: row_r.right - 6, bottom: row_r.bottom },
                                        f_sm,
                                        text_sec,
                                        DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                                    );
                                    sy += 34;
                                }
                            }
                            CardKind::Code => {
                                let well = RECT {
                                    left: cr.left + 10,
                                    top: cr.top + 30,
                                    right: cr.right - 10,
                                    bottom: cr.bottom - 10,
                                };
                                canvas.blend_round_rect(&well, 6, code_bg, 1.0);
                                let lines: String = text
                                    .lines()
                                    .take(5)
                                    .collect::<Vec<_>>()
                                    .join("\r\n");
                                draw_text(
                                    dc,
                                    &lines,
                                    &RECT { left: well.left + 10, top: well.top + 6, right: well.right - 8, bottom: well.bottom - 6 },
                                    f_mono,
                                    rgb(165, 214, 255),
                                    DT_LEFT | DT_END_ELLIPSIS,
                                );
                            }
                            CardKind::Link => {
                                draw_text(
                                    dc,
                                    text.trim(),
                                    &RECT { left: cr.left + 12, top: cr.top + 28, right: cr.right - 12, bottom: cr.bottom - 6 },
                                    f_semi,
                                    accent,
                                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
                                );
                            }
                            CardKind::Text => {
                                let preview: String = text
                                    .lines()
                                    .take(2)
                                    .map(|l| l.trim())
                                    .filter(|l| !l.is_empty())
                                    .collect::<Vec<_>>()
                                    .join("  ");
                                draw_text(
                                    dc,
                                    &preview,
                                    &RECT { left: cr.left + 12, top: cr.top + 30, right: cr.right - 12, bottom: cr.bottom - 8 },
                                    f_ui,
                                    text_pri,
                                    DT_WORDBREAK | DT_END_ELLIPSIS,
                                );
                            }
                        },
                    }
                }
            }
        }
        RestoreDC(dc, saved);

        // Footer bar
        let foot_y = CLIP_H - FOOT_H;
        canvas.blend_hline(14, CLIP_W - 14, foot_y, border_col, 0.18);
        draw_text(
            dc,
            "Press Enter to paste  ·  Esc to dismiss",
            &RECT { left: 12, top: foot_y + 2, right: CLIP_W - 12, bottom: CLIP_H - 2 },
            f_sm,
            text_dim,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
    });

    // Single crisp 1px outer rim aligned to DWM 8px corners
    canvas.stroke_round_rect_aa(&full, 8, border_col, 0.34);

    BitBlt(hdc, 0, 0, CLIP_W, CLIP_H, dc, 0, 0, SRCCOPY);
    for f in [f_title, f_semi, f_ui, f_sm, f_mono, f_ic, f_emoji] {
        DeleteObject(f as HGDIOBJ);
    }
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
        WM_CHAR => {
            let ch = wparam as u32;
            if ch >= 0x20 && ch != 0x7F {
                if let Some(c_char) = char::from_u32(ch) {
                    CLIP.with(|c| {
                        let mut c = c.borrow_mut();
                        if c.tab == PanelTab::Clipboard {
                            c.query.push(c_char);
                            c.selected = 0;
                            c.scroll = 0;
                        }
                    });
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
            }
            0
        }
        WM_KEYDOWN => {
            let vk = wparam as u16;
            if vk == VK_ESCAPE {
                hide();
            } else if vk == VK_BACK {
                CLIP.with(|c| {
                    let mut c = c.borrow_mut();
                    c.query.pop();
                    c.selected = 0;
                    c.scroll = 0;
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
            } else if vk == VK_DOWN {
                CLIP.with(|c| {
                    let mut c = c.borrow_mut();
                    let n = filtered_indices(&c).len();
                    if n > 0 {
                        c.selected = (c.selected + 1).min(n - 1);
                    }
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
            } else if vk == VK_UP {
                CLIP.with(|c| {
                    let mut c = c.borrow_mut();
                    if c.selected > 0 {
                        c.selected -= 1;
                    }
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
            } else if vk == VK_RETURN {
                let chosen = CLIP.with(|c| {
                    let c = c.borrow();
                    if c.tab != PanelTab::Clipboard {
                        return None;
                    }
                    let idxs = filtered_indices(&c);
                    idxs.get(c.selected)
                        .and_then(|&i| c.entries.get(i))
                        .map(|e| match &e.content {
                            ClipContent::Text(t) => (Some(t.clone()), null_mut()),
                            ClipContent::Image { bmp, .. } => (None, *bmp),
                        })
                });
                if let Some((txt, bmp)) = chosen {
                    if let Some(t) = txt {
                        paste_entry(t);
                    } else if !bmp.is_null() {
                        paste_image(bmp);
                    }
                }
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) & 0xFFFF) as u16 as i16 as i32;
            CLIP.with(|c| {
                let mut c = c.borrow_mut();
                let idxs = filtered_indices(&c);
                let total_h: i32 = idxs
                    .iter()
                    .map(|&i| card_height_for(&c.entries[i]) + CARD_GAP)
                    .sum();
                let view_h = CLIP_H - LIST_TOP - FOOT_H - 8;
                let max_sc = (total_h - view_h).max(0);
                c.scroll = (c.scroll + if delta > 0 { -48 } else { 48 }).clamp(0, max_sc);
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let changed = CLIP.with(|c| {
                let mut c = c.borrow_mut();
                let he = pt_in(&emoji_toggle_rect(), x, y);
                let hc = pt_in(&clear_btn_rect(), x, y);
                let mut hi = -1;
                if c.tab == PanelTab::Emoji {
                    if y > HDR_H {
                        for i in 0..EMOJIS.len() {
                            if pt_in(&emoji_rect(i), x, y) {
                                hi = i as i32;
                                break;
                            }
                        }
                    }
                } else if y > LIST_TOP && y < CLIP_H - FOOT_H {
                    let idxs = filtered_indices(&c);
                    let rects = compute_card_rects(&c, &idxs);
                    for (vis_idx, (_, cr)) in rects.iter().enumerate() {
                        if pt_in(cr, x, y) {
                            hi = vis_idx as i32;
                            break;
                        }
                    }
                }
                if c.hover_clear != hc || c.hover_card != hi || c.hover_emoji_btn != he {
                    c.hover_clear = hc;
                    c.hover_card = hi;
                    c.hover_emoji_btn = he;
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
            CLIP.with(|c| {
                let mut c = c.borrow_mut();
                c.hover_card = -1;
                c.hover_clear = false;
                c.hover_emoji_btn = false;
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            if pt_in(&emoji_toggle_rect(), x, y) {
                CLIP.with(|c| {
                    let mut c = c.borrow_mut();
                    c.tab = if c.tab == PanelTab::Clipboard {
                        PanelTab::Emoji
                    } else {
                        PanelTab::Clipboard
                    };
                    c.scroll = 0;
                    c.hover_card = -1;
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            if pt_in(&clear_btn_rect(), x, y) {
                CLIP.with(|c| {
                    let mut c = c.borrow_mut();
                    c.entries.retain(|e| e.pinned);
                    c.selected = 0;
                    c.scroll = 0;
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            let cur_tab = CLIP.with(|c| c.borrow().tab);
            if cur_tab == PanelTab::Emoji {
                if y > HDR_H {
                    for (i, &em) in EMOJIS.iter().enumerate() {
                        if pt_in(&emoji_rect(i), x, y) {
                            paste_entry(em.to_string());
                            break;
                        }
                    }
                }
                return 0;
            }
            if y > LIST_TOP && y < CLIP_H - FOOT_H {
                let hit = CLIP.with(|c| {
                    let c = c.borrow();
                    let idxs = filtered_indices(&c);
                    let rects = compute_card_rects(&c, &idxs);
                    for (_, (entry_idx, cr)) in rects.iter().enumerate() {
                        if pt_in(cr, x, y) {
                            let pin_r = RECT { left: cr.right - 50, top: cr.top + 6, right: cr.right - 28, bottom: cr.top + 26 };
                            let del_r = RECT { left: cr.right - 26, top: cr.top + 6, right: cr.right - 6, bottom: cr.top + 26 };
                            if pt_in(&pin_r, x, y) {
                                return Some((*entry_idx, 1u8));
                            } else if pt_in(&del_r, x, y) {
                                return Some((*entry_idx, 2u8));
                            } else {
                                return Some((*entry_idx, 0u8));
                            }
                        }
                    }
                    None
                });
                if let Some((idx, kind)) = hit {
                    match kind {
                        1 => {
                            CLIP.with(|c| {
                                if let Some(e) = c.borrow_mut().entries.get_mut(idx) {
                                    e.pinned = !e.pinned;
                                }
                            });
                            InvalidateRect(hwnd, null_mut(), FALSE);
                        }
                        2 => {
                            CLIP.with(|c| {
                                let mut c = c.borrow_mut();
                                if idx < c.entries.len() {
                                    c.entries.remove(idx);
                                }
                            });
                            InvalidateRect(hwnd, null_mut(), FALSE);
                        }
                        _ => {
                            let chosen = CLIP.with(|c| {
                                c.borrow().entries.get(idx).map(|e| match &e.content {
                                    ClipContent::Text(t) => (Some(t.clone()), null_mut()),
                                    ClipContent::Image { bmp, .. } => (None, *bmp),
                                })
                            });
                            if let Some((txt, bmp)) = chosen {
                                if let Some(t) = txt {
                                    paste_entry(t);
                                } else if !bmp.is_null() {
                                    paste_image(bmp);
                                }
                            }
                        }
                    }
                }
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
