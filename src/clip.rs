//! Native Windows 11 style Clipboard History (`Win+V`).
//!
//! Listens for `WM_CLIPBOARDUPDATE` on the controller window, keeps up to 25
//! recent Unicode text entries (supporting Pin, Delete, Clear All), and
//! pastes any clicked entry directly back into the previously active window.

use std::cell::RefCell;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::wide;

const CLIP_W: i32 = 368;
const CLIP_H: i32 = 448;
const HDR_H: i32 = 46;
const CARD_H: i32 = 64;
const CARD_GAP: i32 = 8;
const CF_UNICODETEXT: u32 = 13;
const WM_MOUSELEAVE: u32 = 0x02A3;

static VISIBLE: AtomicBool = AtomicBool::new(false);
static IGNORING_SELF: AtomicBool = AtomicBool::new(false);

#[derive(Clone)]
struct ClipEntry {
    text: String,
    pinned: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PanelTab {
    Clipboard,
    Emoji,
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
    scroll: i32,
    hover_card: i32,
    hover_clear: bool,
    hover_tab: Option<PanelTab>,
}

thread_local! {
    static CLIP: RefCell<ClipState> = RefCell::new(ClipState {
        hwnd: null_mut(),
        prev_fg: null_mut(),
        tab: PanelTab::Clipboard,
        entries: Vec::new(),
        scroll: 0,
        hover_card: -1,
        hover_clear: false,
        hover_tab: None,
    });
}

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

unsafe fn read_clipboard_text() -> Option<String> {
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
                    out = Some(s);
                }
            }
            GlobalUnlock(h as _);
        }
    }
    CloseClipboard();
    out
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
    let Some(text) = read_clipboard_text() else {
        return;
    };
    CLIP.with(|c| {
        let mut c = c.borrow_mut();
        let was_pinned = c
            .entries
            .iter()
            .find(|e| e.text == text)
            .map(|e| e.pinned)
            .unwrap_or(false);
        c.entries.retain(|e| e.text != text);
        c.entries.insert(0, ClipEntry { text, pinned: was_pinned });
        // Keep pinned items + up to 25 total
        let mut kept = 0usize;
        c.entries.retain(|e| {
            if e.pinned {
                true
            } else {
                kept += 1;
                kept <= 25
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

fn tab_rects() -> (RECT, RECT) {
    (
        RECT { left: 12, top: 8, right: 124, bottom: 38 },
        RECT { left: 130, top: 8, right: 214, bottom: 38 },
    )
}

fn emoji_rect(idx: usize) -> RECT {
    let cols = 8;
    let cell = 42;
    let r = (idx / cols) as i32;
    let c = (idx % cols) as i32;
    let left = 16 + c * cell;
    let top = HDR_H + 12 + r * cell;
    RECT { left, top, right: left + cell - 4, bottom: top + cell - 4 }
}

fn card_rect(idx: usize, scroll: i32) -> RECT {
    let top = HDR_H + 8 + idx as i32 * (CARD_H + CARD_GAP) - scroll;
    RECT {
        left: 14,
        top,
        right: CLIP_W - 14,
        bottom: top + CARD_H,
    }
}

fn clear_btn_rect() -> RECT {
    RECT {
        left: CLIP_W - 86,
        top: 11,
        right: CLIP_W - 14,
        bottom: 35,
    }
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
        wide("Clipboard").as_ptr(),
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
        let corner: i32 = 2; // DWMWCP_ROUND
        let _ = DwmSetWindowAttribute(
            hwnd,
            33,
            &corner as *const i32 as *const core::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        );
        let bcol = crate::theme::rim_colors().dwm_border;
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
        c.scroll = 0;
        c.hover_card = -1;
        c.hover_clear = false;
    });

    let mut pt: POINT = std::mem::zeroed();
    GetCursorPos(&mut pt);
    let mut wa: RECT = std::mem::zeroed();
    SystemParametersInfoW(
        SPI_GETWORKAREA,
        0,
        &mut wa as *mut RECT as *mut core::ffi::c_void,
        0,
    );
    let x = (pt.x - CLIP_W / 2).clamp(wa.left + 12, (wa.right - CLIP_W - 12).max(wa.left + 12));
    let y = (pt.y - 40).clamp(wa.top + 12, (wa.bottom - CLIP_H - 12).max(wa.top + 12));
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

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() {
        return;
    }
    let mem = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, CLIP_W, CLIP_H);
    let old = SelectObject(mem, bmp as HGDIOBJ);

    let bg = rgb(24, 25, 29);
    let card = rgb(33, 35, 41);
    let card_hov = rgb(44, 47, 56);
    let border = rgb(52, 56, 66);
    let text = rgb(238, 240, 245);
    let dim = rgb(148, 154, 166);
    let accent = rgb(86, 168, 250);

    let f_hdr = make_font(13, 600, "Segoe UI Variable Text");
    let f_ui = make_font(13, 400, "Segoe UI Variable Text");
    let f_sm = make_font(12, 400, "Segoe UI Variable Text");
    let f_ic = make_font(13, 400, "Segoe Fluent Icons");
    let f_emoji = make_font(20, 400, "Segoe UI Emoji");

    round_fill(mem, &RECT { left: 0, top: 0, right: CLIP_W, bottom: CLIP_H }, 10, bg, Some(border));

    CLIP.with(|c| {
        let c = c.borrow();
        let (t_clip, t_emoji) = tab_rects();
        for (r, t, icon, lbl) in [
            (t_clip, PanelTab::Clipboard, "\u{E77F}", "Clipboard"),
            (t_emoji, PanelTab::Emoji, "\u{E76E}", "Emoji"),
        ] {
            let act = c.tab == t;
            if act {
                round_fill(mem, &r, 6, card_hov, None);
            } else if c.hover_tab == Some(t) {
                round_fill(mem, &r, 6, card, None);
            }
            draw_text(mem, icon, &RECT { left: r.left + 8, top: r.top, right: r.left + 26, bottom: r.bottom }, f_ic, if act { accent } else { dim }, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            draw_text(mem, lbl, &RECT { left: r.left + 28, top: r.top, right: r.right - 6, bottom: r.bottom }, f_hdr, if act { text } else { dim }, DT_SINGLELINE | DT_VCENTER | DT_LEFT);
        }

        if c.tab == PanelTab::Clipboard {
            let clr = clear_btn_rect();
            round_fill(mem, &clr, 6, if c.hover_clear { card_hov } else { card }, None);
            draw_text(mem, "Clear all", &clr, f_sm, dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
        }

        let saved = SaveDC(mem);
        IntersectClipRect(mem, 8, HDR_H + 2, CLIP_W - 8, CLIP_H - 10);

        if c.tab == PanelTab::Emoji {
            for (i, &em) in EMOJIS.iter().enumerate() {
                let er = emoji_rect(i);
                if c.hover_card == i as i32 {
                    round_fill(mem, &er, 6, card_hov, None);
                }
                draw_text(mem, em, &er, f_emoji, text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            }
        } else if c.entries.is_empty() {
            draw_text(
                mem,
                "Nothing copied yet.\nCopy any text to see it here.",
                &RECT { left: 24, top: 140, right: CLIP_W - 24, bottom: 260 },
                f_ui,
                dim,
                DT_CENTER | DT_WORDBREAK,
            );
        } else {
            for (i, e) in c.entries.iter().enumerate() {
                let cr = card_rect(i, c.scroll);
                if cr.bottom < HDR_H || cr.top > CLIP_H {
                    continue;
                }
                let hov = c.hover_card == i as i32;
                round_fill(mem, &cr, 8, if hov { card_hov } else { card }, None);
                let preview: String = e
                    .text
                    .lines()
                    .take(3)
                    .map(|l| l.trim())
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
                    .join("  ");
                draw_text(
                    mem,
                    &preview,
                    &RECT { left: cr.left + 12, top: cr.top + 8, right: cr.right - 56, bottom: cr.bottom - 8 },
                    f_ui,
                    text,
                    DT_WORDBREAK | DT_END_ELLIPSIS,
                );
                // Pin icon
                let pin_r = RECT { left: cr.right - 52, top: cr.top + 10, right: cr.right - 30, bottom: cr.top + 32 };
                draw_text(
                    mem,
                    "\u{E718}",
                    &pin_r,
                    f_ic,
                    if e.pinned { accent } else { dim },
                    DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                );
                // Delete icon
                let del_r = RECT { left: cr.right - 28, top: cr.top + 10, right: cr.right - 6, bottom: cr.top + 32 };
                draw_text(mem, "\u{E711}", &del_r, f_ic, dim, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
            }
        }
        RestoreDC(mem, saved);
    });

    BitBlt(hdc, 0, 0, CLIP_W, CLIP_H, mem, 0, 0, SRCCOPY);
    for f in [f_hdr, f_ui, f_sm, f_ic, f_emoji] {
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
        WM_KEYDOWN => {
            if wparam as u16 == VK_ESCAPE {
                hide();
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) & 0xFFFF) as u16 as i16 as i32;
            CLIP.with(|c| {
                let mut c = c.borrow_mut();
                let total_h = c.entries.len() as i32 * (CARD_H + CARD_GAP);
                let view_h = CLIP_H - HDR_H - 18;
                let max_sc = (total_h - view_h).max(0);
                c.scroll = (c.scroll + if delta > 0 { -44 } else { 44 }).clamp(0, max_sc);
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let changed = CLIP.with(|c| {
                let mut c = c.borrow_mut();
                let (t_clip, t_emoji) = tab_rects();
                let ht = if pt_in(&t_clip, x, y) {
                    Some(PanelTab::Clipboard)
                } else if pt_in(&t_emoji, x, y) {
                    Some(PanelTab::Emoji)
                } else {
                    None
                };
                let hc = c.tab == PanelTab::Clipboard && pt_in(&clear_btn_rect(), x, y);
                let mut hi = -1;
                if y > HDR_H {
                    if c.tab == PanelTab::Emoji {
                        for i in 0..EMOJIS.len() {
                            if pt_in(&emoji_rect(i), x, y) {
                                hi = i as i32;
                                break;
                            }
                        }
                    } else {
                        for i in 0..c.entries.len() {
                            if pt_in(&card_rect(i, c.scroll), x, y) {
                                hi = i as i32;
                                break;
                            }
                        }
                    }
                }
                if c.hover_clear != hc || c.hover_card != hi || c.hover_tab != ht {
                    c.hover_clear = hc;
                    c.hover_card = hi;
                    c.hover_tab = ht;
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
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let (t_clip, t_emoji) = tab_rects();
            if pt_in(&t_clip, x, y) {
                CLIP.with(|c| {
                    let mut c = c.borrow_mut();
                    c.tab = PanelTab::Clipboard;
                    c.scroll = 0;
                    c.hover_card = -1;
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            if pt_in(&t_emoji, x, y) {
                CLIP.with(|c| {
                    let mut c = c.borrow_mut();
                    c.tab = PanelTab::Emoji;
                    c.scroll = 0;
                    c.hover_card = -1;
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
            if pt_in(&clear_btn_rect(), x, y) {
                CLIP.with(|c| c.borrow_mut().entries.retain(|e| e.pinned));
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            if y > HDR_H {
                let hit = CLIP.with(|c| {
                    let c = c.borrow();
                    for i in 0..c.entries.len() {
                        let cr = card_rect(i, c.scroll);
                        if pt_in(&cr, x, y) {
                            let pin_r = RECT { left: cr.right - 52, top: cr.top + 10, right: cr.right - 30, bottom: cr.top + 32 };
                            let del_r = RECT { left: cr.right - 28, top: cr.top + 10, right: cr.right - 6, bottom: cr.top + 32 };
                            if pt_in(&pin_r, x, y) {
                                return Some((i, 1u8));
                            } else if pt_in(&del_r, x, y) {
                                return Some((i, 2u8));
                            } else {
                                return Some((i, 0u8));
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
                            let txt = CLIP.with(|c| c.borrow().entries.get(idx).map(|e| e.text.clone()));
                            if let Some(t) = txt {
                                paste_entry(t);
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
