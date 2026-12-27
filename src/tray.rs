//! Hidden-icons flyout backed by the shell's real tray.
//!
//! Windows 11 keeps third-party notification icons inside the shell's XAML
//! overflow window ("TopLevelWindowForOverflowXamlIsland"). We surface those
//! live icons in our own dark flyout: the shell's overflow is opened offscreen
//! so nothing flashes on screen, its buttons are enumerated through UI
//! Automation, the rendered flyout is captured with PrintWindow and the tiles
//! are cropped into real icons. Clicking a tile invokes the matching shell
//! button through UI Automation, so the owning app receives its real click.
//!
//! Promoted inline icons (Settings > Personalization > Taskbar > Other system
//! tray icons) are read from the shell's own tray buttons in `Shell_TrayWnd`,
//! which stay live while the shell is hidden: the bar draws them beside the
//! chevron and forwards clicks through the same UI Automation invoke.

use std::ptr::null_mut;
use std::rc::Rc;

use windows_sys::core::{GUID, HRESULT};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::Storage::Xps::PrintWindow;
use windows_sys::Win32::System::Threading::Sleep;
use windows_sys::Win32::UI::Accessibility::CUIAutomation;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::canvas::Canvas;
use crate::icons::AppIcon;
use crate::state::{try_with_state, with_state, AppState, TrayItem};
use crate::util::*;

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_TRAY_DISMISS: u32 = WM_APP + 0x52;

const PANEL_PAD: i32 = 8;
const TILE: i32 = 40;
const ICON_SIZE: i32 = 16;
const FOOTER_H: i32 = 28;
const MAX_ROWS: usize = 5;

const HOVER_NONE: i32 = -1;

const OFFSCREEN: i32 = -4000;

// Shell flyout geometry in physical pixels at 100% DPI: the panel has a
// 17 px margin around a grid of 40 px tiles, and each 16 px icon sits in the
// centre of its tile.
const SHELL_MARGIN: i32 = 17;
const SHELL_TILE: i32 = 40;
const SHELL_TILES_FIXED: i32 = 34;

type ComObj = *mut core::ffi::c_void;

const IID_IUI_AUTOMATION: GUID = GUID {
    data1: 0x30cbe57d,
    data2: 0xd9d0,
    data3: 0x452a,
    data4: [0xab, 0x13, 0x7a, 0xc5, 0xac, 0x48, 0x25, 0xee],
};
const IID_UIA_INVOKE: GUID = GUID {
    data1: 0xfb377fbe,
    data2: 0x8ea6,
    data3: 0x46d5,
    data4: [0x9c, 0x73, 0x64, 0x99, 0x64, 0x2d, 0x30, 0x59],
};
const UIA_INVOKE_PATTERN: i32 = 10000;

struct Layout {
    tiles: Vec<RECT>,
    footer: RECT,
    height: i32,
}

struct Capture {
    width: i32,
    height: i32,
    pixels: Vec<u8>,
}

pub unsafe fn create(hinstance: HINSTANCE) -> HWND {
    let class_name = wide("TaskbarRustTrayOverflow");
    let wnd_class = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: null_mut(),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        hbrBackground: null_mut(),
        lpszMenuName: null_mut(),
        lpszClassName: class_name.as_ptr(),
        hIconSm: null_mut(),
    };
    RegisterClassExW(&wnd_class);

    CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        class_name.as_ptr(),
        wide("Hidden icons").as_ptr(),
        WS_POPUP,
        0,
        0,
        160,
        120,
        null_mut(),
        null_mut(),
        hinstance,
        null_mut(),
    )
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            try_with_state(|st| paint(hwnd, st));
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEMOVE => {
            let (x, y) = point(lparam);
            try_with_state(|st| on_mouse_move(st, x, y));
            let mut tme: TRACKMOUSEEVENT = std::mem::zeroed();
            tme.cbSize = std::mem::size_of::<TRACKMOUSEEVENT>() as u32;
            tme.dwFlags = TME_LEAVE;
            tme.hwndTrack = hwnd;
            TrackMouseEvent(&mut tme);
            0
        }
        WM_MOUSELEAVE => {
            try_with_state(|st| {
                if st.tray.hover != HOVER_NONE {
                    st.tray.hover = HOVER_NONE;
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
            });
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = point(lparam);
            let action = try_with_state(|st| on_left_down(st, x, y)).flatten();
            if let Some((name, index)) = action {
                invoke_tray_icon(&name, index);
            }
            0
        }
        WM_SETCURSOR => {
            let hand = try_with_state(|st| st.tray.hover >= 0).unwrap_or(false);
            if hand {
                SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                1
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_KEYDOWN => {
            let action = try_with_state(|st| on_key_down(st, wparam as u16)).flatten();
            if let Some((name, index)) = action {
                invoke_tray_icon(&name, index);
            }
            0
        }
        WM_ACTIVATE => {
            let active = (wparam as u32 & 0xFFFF) != 0;
            if !active {
                // A click on our own bar keeps the flyout up until the bar's
                // mouse handler decides: its chevron toggles us closed and
                // every other target dismisses us there. Hiding here instead
                // would race that handler and reopen the flyout. Any other
                // window taking focus dismisses us, deferred so the click
                // that activated it is not swallowed.
                let fg = GetForegroundWindow();
                let on_bar = try_with_state(|st| st.bars.iter().any(|b| b.hwnd == fg))
                    .unwrap_or(false);
                if !on_bar {
                    PostMessageW(hwnd, WM_TRAY_DISMISS, 0, 0);
                }
            }
            0
        }
        WM_TRAY_DISMISS => {
            try_with_state(|st| {
                if GetForegroundWindow() != st.tray.hwnd {
                    hide(st);
                }
            });
            0
        }
        WM_CLOSE => {
            try_with_state(|st| hide(st));
            0
        }
        WM_DESTROY => {
            try_with_state(|st| {
                st.tray.visible = false;
                st.tray.hwnd = null_mut();
            });
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn point(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam as u32 & 0xFFFF) as i32 as i16 as i32;
    let y = ((lparam as u32 >> 16) & 0xFFFF) as i32 as i16 as i32;
    (x, y)
}

fn point_in(rect: &RECT, x: i32, y: i32) -> bool {
    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
}

fn scale_of(st: &AppState) -> f64 {
    st.bars
        .get(st.tray.bar)
        .map(|b| b.scale)
        .unwrap_or(1.0)
        .max(0.5)
}

fn grid_for(n: usize) -> (usize, usize) {
    if n == 0 {
        return (0, 0);
    }
    let rows = n.min(MAX_ROWS);
    let cols = (n + rows - 1) / rows;
    (cols, rows)
}

fn compute_layout(width: i32, scale: f64, n: usize, _cols: usize, rows: usize) -> Layout {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let pad = px(PANEL_PAD);
    let tile = px(TILE);
    let footer_h = px(FOOTER_H);

    let mut tiles = Vec::with_capacity(n);
    for i in 0..n {
        let col = if rows > 0 { i / rows } else { 0 };
        let row = if rows > 0 { i % rows } else { 0 };
        let left = pad + col as i32 * tile;
        let top = pad + row as i32 * tile;
        tiles.push(RECT {
            left,
            top,
            right: left + tile,
            bottom: top + tile,
        });
    }

    let grid_h = rows as i32 * tile;
    let footer = RECT {
        left: pad,
        top: pad + grid_h,
        right: width - pad,
        bottom: pad + grid_h + footer_h,
    };
    Layout {
        tiles,
        footer,
        height: pad * 2 + grid_h + footer_h,
    }
}

fn hide(st: &mut AppState) {
    if st.tray.visible {
        unsafe {
            ShowWindow(st.tray.hwnd, SW_HIDE);
        }
        st.tray.visible = false;
    }
    st.tray.hover = HOVER_NONE;
}

/// Close the flyout when another surface (the bar, a jump list) takes over.
pub fn dismiss(st: &mut AppState) {
    if st.tray.visible {
        hide(st);
    }
}

/// Open the hidden-icons flyout for a bar. The shell queries run outside any
/// state borrow because they talk to explorer through UI Automation.
pub unsafe fn toggle(bar_index: usize) {
    let items: Vec<TrayItem> = harvest_overflow()
        .into_iter()
        .map(|(name, icon)| TrayItem { name, icon })
        .collect();
    with_state(|st| show(st, bar_index, items));
}

unsafe fn show(st: &mut AppState, bar_index: usize, items: Vec<TrayItem>) {
    if st.tray.hwnd.is_null() || bar_index >= st.bars.len() {
        return;
    }
    crate::preview::hide(st);
    crate::jump::dismiss(st);
    crate::widgets::hide(st);
    crate::search::hide(st);

    let n = items.len();
    let (cols, rows) = grid_for(n);
    st.tray.bar = bar_index;
    st.tray.items = items;
    st.tray.cols = cols;
    st.tray.rows = rows;
    st.tray.hover = HOVER_NONE;
    st.tray.visible = true;

    let scale = st.bars[bar_index].scale.max(0.5);
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let width = if cols > 0 {
        px(PANEL_PAD) * 2 + cols as i32 * px(TILE)
    } else {
        px(160)
    };
    let height = compute_layout(width, scale, n, cols, rows).height;

    let bar_rect = st.bars[bar_index].rc_shown;
    let work = st.bars[bar_index].rc_work;
    let chevron = st.bars[bar_index].chevron_rect;
    let center = bar_rect.left + (chevron.left + chevron.right) / 2;
    let mut x = center - width / 2;
    let min_x = work.left + px(8);
    let max_x = work.right - width - px(8);
    if max_x >= min_x {
        x = x.clamp(min_x, max_x);
    }
    let mut y = bar_rect.top - height - px(8);
    if y < work.top + px(8) {
        y = work.top + px(8);
    }

    let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, px(8) * 2, px(8) * 2);
    if !region.is_null() {
        SetWindowRgn(st.tray.hwnd, region, TRUE);
    }
    SetWindowPos(
        st.tray.hwnd,
        HWND_TOPMOST,
        x,
        y,
        width,
        height,
        SWP_SHOWWINDOW,
    );
    ShowWindow(st.tray.hwnd, SW_SHOW);
    SetForegroundWindow(st.tray.hwnd);
    SetFocus(st.tray.hwnd);
    InvalidateRect(st.tray.hwnd, null_mut(), FALSE);
}

unsafe fn on_mouse_move(st: &mut AppState, x: i32, y: i32) {
    let hwnd = st.tray.hwnd;
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut client);
    let width = client.right - client.left;
    if width <= 0 {
        return;
    }
    let lay = compute_layout(
        width,
        scale_of(st),
        st.tray.items.len(),
        st.tray.cols,
        st.tray.rows,
    );
    let mut hover = HOVER_NONE;
    for (i, r) in lay.tiles.iter().enumerate() {
        if point_in(r, x, y) {
            hover = i as i32;
            break;
        }
    }
    if hover != st.tray.hover {
        st.tray.hover = hover;
        InvalidateRect(hwnd, null_mut(), FALSE);
    }
}

unsafe fn on_left_down(st: &mut AppState, x: i32, y: i32) -> Option<(String, usize)> {
    let hwnd = st.tray.hwnd;
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut client);
    let width = client.right - client.left;
    if width <= 0 {
        return None;
    }
    let lay = compute_layout(
        width,
        scale_of(st),
        st.tray.items.len(),
        st.tray.cols,
        st.tray.rows,
    );
    for (i, r) in lay.tiles.iter().enumerate() {
        if point_in(r, x, y) {
            let name = st.tray.items.get(i).map(|it| it.name.clone()).unwrap_or_default();
            hide(st);
            return Some((name, i));
        }
    }
    None
}

unsafe fn on_key_down(st: &mut AppState, vk: u16) -> Option<(String, usize)> {
    let n = st.tray.items.len() as i32;
    match vk {
        VK_ESCAPE => {
            hide(st);
            None
        }
        VK_LEFT | VK_UP => {
            if n > 0 {
                st.tray.hover = if st.tray.hover <= 0 {
                    n - 1
                } else {
                    st.tray.hover - 1
                };
                InvalidateRect(st.tray.hwnd, null_mut(), FALSE);
            }
            None
        }
        VK_RIGHT | VK_DOWN => {
            if n > 0 {
                st.tray.hover = if st.tray.hover < 0 || st.tray.hover + 1 >= n {
                    0
                } else {
                    st.tray.hover + 1
                };
                InvalidateRect(st.tray.hwnd, null_mut(), FALSE);
            }
            None
        }
        VK_RETURN => {
            let h = st.tray.hover;
            if h >= 0 && (h as usize) < st.tray.items.len() {
                let name = st.tray.items[h as usize].name.clone();
                hide(st);
                Some((name, h as usize))
            } else {
                None
            }
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Painting.
// ---------------------------------------------------------------------------

unsafe fn draw_text_flags(
    dc: HDC,
    text: &str,
    rect: &mut RECT,
    font: HFONT,
    color: u32,
    flags: u32,
) {
    let buf = wide(text);
    let old_font = SelectObject(dc, font as HGDIOBJ);
    let old_color = SetTextColor(dc, color);
    SetBkMode(dc, TRANSPARENT as i32);
    DrawTextW(
        dc,
        buf.as_ptr(),
        buf.len() as i32 - 1,
        rect,
        flags | DT_NOPREFIX,
    );
    SelectObject(dc, old_font);
    SetTextColor(dc, old_color);
}

unsafe fn make_font(pt: i32, dpi: i32, weight: i32, face: &str) -> HFONT {
    let face_w = wide(face);
    CreateFontW(
        -(pt * dpi / 72),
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
        ANTIALIASED_QUALITY as u32,
        DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
        face_w.as_ptr(),
    )
}

unsafe fn paint(hwnd: HWND, st: &mut AppState) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() {
        return;
    }
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut client);
    let width = client.right - client.left;
    let height = client.bottom - client.top;
    if width <= 0 || height <= 0 {
        EndPaint(hwnd, &ps);
        return;
    }

    let scale = scale_of(st);
    let dpi = (96.0 * scale).round().max(48.0) as i32;
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let n = st.tray.items.len();
    let lay = compute_layout(width, scale, n, st.tray.cols, st.tray.rows);

    let Some(mut canvas) = Canvas::new(width, height) else {
        EndPaint(hwnd, &ps);
        return;
    };
    let dc = canvas.dc;
    let th = crate::theme::current();

    let font = make_font(9, dpi, 400, "Segoe UI");

    let bg = CreateSolidBrush(th.panel_bg);
    FillRect(dc, &client, bg);
    DeleteObject(bg as HGDIOBJ);

    for (i, item) in st.tray.items.iter().enumerate() {
        let Some(tile) = lay.tiles.get(i).copied() else {
            continue;
        };
        let cx = (tile.left + tile.right) / 2;
        let cy = (tile.top + tile.bottom) / 2;
        if st.tray.hover == i as i32 {
            let inset = RECT {
                left: tile.left + px(2),
                top: tile.top + px(2),
                right: tile.right - px(2),
                bottom: tile.bottom - px(2),
            };
            fill_round_rect(dc, &inset, px(5), th.panel_hover);
        }
        let size = px(ICON_SIZE);
        if let Some(icon) = &item.icon {
            let pixels = icon.bitmap(size);
            canvas.blend_icon(&pixels, size, cx - size / 2, cy - size / 2);
        } else {
            let mut tr = RECT {
                left: tile.left,
                top: tile.top,
                right: tile.right,
                bottom: tile.bottom,
            };
            let label: String = item
                .name
                .chars()
                .next()
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_else(|| "?".to_string());
            draw_text_flags(
                dc,
                &label,
                &mut tr,
                font,
                th.text,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
        }
    }

    // Footer: the hovered icon's tooltip, or a hint when there is nothing to
    // show.
    let label: String = if st.tray.hover >= 0 {
        st.tray
            .items
            .get(st.tray.hover as usize)
            .map(|it| it.name.clone())
            .unwrap_or_default()
    } else if n == 0 {
        "No hidden icons".to_string()
    } else {
        String::new()
    };
    if !label.is_empty() {
        let mut fr = lay.footer;
        draw_text_flags(
            dc,
            &label,
            &mut fr,
            font,
            th.text,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_END_ELLIPSIS,
        );
    }

    BitBlt(hdc, 0, 0, width, height, dc, 0, 0, SRCCOPY);
    drop(canvas);

    DeleteObject(font as HGDIOBJ);
    EndPaint(hwnd, &ps);
}

// ---------------------------------------------------------------------------
// Shell integration: UI Automation over the shell's XAML tray.
// ---------------------------------------------------------------------------

pub(crate) unsafe fn vtable_entry<T: Copy>(obj: ComObj, index: usize) -> T {
    let table = *(obj as *const *const *const core::ffi::c_void);
    let slot = *table.add(index);
    std::mem::transmute_copy::<*const core::ffi::c_void, T>(&slot)
}

pub(crate) unsafe fn release(obj: ComObj) {
    if obj.is_null() {
        return;
    }
    let releaser: extern "system" fn(ComObj) -> u32 = vtable_entry(obj, 2);
    releaser(obj);
}

pub(crate) unsafe fn uia_new() -> Option<ComObj> {
    let _ = CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED as u32);
    let mut uia: ComObj = null_mut();
    let hr = CoCreateInstance(
        &CUIAutomation,
        null_mut(),
        CLSCTX_INPROC_SERVER,
        &IID_IUI_AUTOMATION,
        &mut uia,
    );
    if hr < 0 || uia.is_null() {
        None
    } else {
        Some(uia)
    }
}

pub(crate) unsafe fn element_from_handle(uia: ComObj, hwnd: HWND) -> Option<ComObj> {
    let f: extern "system" fn(ComObj, HWND, *mut ComObj) -> HRESULT = vtable_entry(uia, 6);
    let mut elem: ComObj = null_mut();
    if f(uia, hwnd, &mut elem) >= 0 && !elem.is_null() {
        Some(elem)
    } else {
        None
    }
}

unsafe fn bstr_to_string(b: *mut u16) -> String {
    if b.is_null() {
        return String::new();
    }
    let byte_len = *((b as *const u8).sub(4) as *const u32);
    let len = byte_len as usize / 2;
    let text = String::from_utf16_lossy(std::slice::from_raw_parts(b, len));
    SysFreeString(b as _);
    text
}

unsafe fn elem_str(elem: ComObj, index: usize) -> String {
    let f: extern "system" fn(ComObj, *mut *mut u16) -> HRESULT = vtable_entry(elem, index);
    let mut b: *mut u16 = null_mut();
    if f(elem, &mut b) >= 0 {
        bstr_to_string(b)
    } else {
        String::new()
    }
}

pub(crate) unsafe fn elem_automation_id(elem: ComObj) -> String {
    elem_str(elem, 29)
}

pub(crate) unsafe fn elem_name(elem: ComObj) -> String {
    elem_str(elem, 23)
}

pub(crate) unsafe fn elem_class_name(elem: ComObj) -> String {
    elem_str(elem, 30)
}

unsafe fn collect_children(walker: ComObj, parent: ComObj, depth: usize, out: &mut Vec<ComObj>) {
    if depth > 16 {
        return;
    }
    let first: extern "system" fn(ComObj, ComObj, *mut ComObj) -> HRESULT = vtable_entry(walker, 4);
    let next: extern "system" fn(ComObj, ComObj, *mut ComObj) -> HRESULT = vtable_entry(walker, 6);
    let mut child: ComObj = null_mut();
    let hr_f = first(walker, parent, &mut child);
    if hr_f < 0 || child.is_null() {
        return;
    }
    while !child.is_null() {
        out.push(child);
        collect_children(walker, child, depth + 1, out);
        let mut sibling: ComObj = null_mut();
        if next(walker, child, &mut sibling) < 0 {
            break;
        }
        child = sibling;
    }
}

pub(crate) unsafe fn descendants(uia: ComObj, root: ComObj) -> Vec<ComObj> {
    let mut out = Vec::new();
    let get_walker: extern "system" fn(ComObj, *mut ComObj) -> HRESULT = vtable_entry(uia, 16);
    let mut walker: ComObj = null_mut();
    let hr_w = get_walker(uia, &mut walker);
    if hr_w < 0 || walker.is_null() {
        return out;
    }
    collect_children(walker, root, 0, &mut out);
    release(walker);
    out
}

pub(crate) unsafe fn invoke_element(elem: ComObj) -> bool {
    let get_pattern: extern "system" fn(ComObj, i32, *const GUID, *mut ComObj) -> HRESULT =
        vtable_entry(elem, 14);
    let mut pat: ComObj = null_mut();
    let hr_p = get_pattern(elem, UIA_INVOKE_PATTERN, &IID_UIA_INVOKE, &mut pat);
    if hr_p < 0 || pat.is_null() {
        return false;
    }
    let invoke: extern "system" fn(ComObj) -> HRESULT = vtable_entry(pat, 3);
    let hr = invoke(pat);
    release(pat);
    hr >= 0
}

unsafe fn overflow_window() -> HWND {
    FindWindowW(
        wide("TopLevelWindowForOverflowXamlIsland").as_ptr(),
        null_mut(),
    )
}

/// The shell's "Show Hidden Icons" button in the taskbar tray.
unsafe fn find_shell_chevron(uia: ComObj) -> Option<ComObj> {
    let shell = FindWindowW(wide("Shell_TrayWnd").as_ptr(), null_mut());
    if shell.is_null() {
        return None;
    }
    let root = element_from_handle(uia, shell)?;
    let elems = descendants(uia, root);
    release(root);
    let mut found: Option<ComObj> = None;
    for e in elems {
        if found.is_none()
            && elem_automation_id(e) == "SystemTrayIcon"
            && elem_class_name(e) == "SystemTray.NormalButton"
        {
            found = Some(e);
        } else {
            release(e);
        }
    }
    found
}

/// Open the shell's tray overflow offscreen so its XAML tree exists without
/// ever appearing on the user's screen.
unsafe fn show_overflow_offscreen() -> Option<HWND> {
    // If the shell's overflow is already on screen, just slide it out of the
    // way; the XAML tree is alive as soon as it is visible.
    let existing = overflow_window();
    if !existing.is_null() && IsWindowVisible(existing) != 0 {
        SetWindowPos(
            existing,
            null_mut(),
            OFFSCREEN,
            OFFSCREEN,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        return Some(existing);
    }
    let uia = uia_new()?;
    let btn = match find_shell_chevron(uia) {
        Some(b) => b,
        None => {
            release(uia);
            return None;
        }
    };
    let ok = invoke_element(btn);
    release(btn);
    release(uia);
    if !ok {
        return None;
    }
    // The overflow window is created lazily on its first open, so it only
    // appears after the chevron has been invoked.
    let mut ov = null_mut();
    for _ in 0..20 {
        ov = overflow_window();
        if !ov.is_null() && IsWindowVisible(ov) != 0 {
            break;
        }
        Sleep(15);
    }
    if ov.is_null() {
        return None;
    }
    SetWindowPos(
        ov,
        null_mut(),
        OFFSCREEN,
        OFFSCREEN,
        0,
        0,
        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
    );
    Some(ov)
}

unsafe fn overflow_elements(ov: HWND, uia: ComObj) -> Vec<(String, ComObj)> {
    let Some(root) = element_from_handle(uia, ov) else {
        return Vec::new();
    };
    let elems = descendants(uia, root);
    release(root);
    let mut items = Vec::new();
    for e in elems {
        if elem_automation_id(e) == "NotifyItemIcon" {
            let name = elem_name(e);
            if name.trim().is_empty() {
                release(e);
            } else {
                items.push((name.trim().to_string(), e));
            }
        } else {
            release(e);
        }
    }
    items
}

unsafe fn capture_window(hwnd: HWND) -> Option<Capture> {
    let mut rect: RECT = std::mem::zeroed();
    if GetWindowRect(hwnd, &mut rect) == 0 {
        return None;
    }
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    if w <= 0 || h <= 0 || w > 2048 || h > 2048 {
        return None;
    }
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = w;
    bmi.bmiHeader.biHeight = -h;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;

    let screen = GetDC(null_mut());
    let mem = CreateCompatibleDC(screen);
    let mut bits: *mut core::ffi::c_void = null_mut();
    let bmp = CreateDIBSection(mem, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if bmp.is_null() || bits.is_null() {
        DeleteDC(mem);
        ReleaseDC(null_mut(), screen);
        return None;
    }
    let old = SelectObject(mem, bmp as HGDIOBJ);
    let ok = PrintWindow(hwnd, mem, PW_RENDERFULLCONTENT);
    let pixels = if ok != 0 {
        std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize).to_vec()
    } else {
        Vec::new()
    };
    SelectObject(mem, old);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem);
    ReleaseDC(null_mut(), screen);
    if pixels.is_empty() {
        return None;
    }
    // A freshly shown composition surface can still print as an all-black
    // frame; wait until it has actually painted.
    let lit = pixels
        .chunks_exact(4)
        .filter(|p| p[0] > 12 || p[1] > 12 || p[2] > 12)
        .count();
    if lit < 500 {
        return None;
    }
    Some(Capture {
        width: w,
        height: h,
        pixels,
    })
}

/// Crop the centre 20x20 of one shell tile and turn the flat dark background
/// into alpha, so the icon blends cleanly when drawn on our own panel.
fn extract_icon(cap: &Capture, x0: i32, y0: i32, w: i32, h: i32) -> Option<Vec<u8>> {
    if x0 < 0 || y0 < 0 || x0 + w > cap.width || y0 + h > cap.height {
        return None;
    }
    let mut bg = [0i32; 3];
    let mut count = 0i32;
    let corners = [
        (x0, y0),
        (x0 + w - 2, y0),
        (x0, y0 + h - 2),
        (x0 + w - 2, y0 + h - 2),
    ];
    for (cx, cy) in corners {
        for dy in 0..2 {
            for dx in 0..2 {
                let idx = (((cy + dy) * cap.width + (cx + dx)) * 4) as usize;
                bg[0] += cap.pixels[idx] as i32;
                bg[1] += cap.pixels[idx + 1] as i32;
                bg[2] += cap.pixels[idx + 2] as i32;
                count += 1;
            }
        }
    }
    if count == 0 {
        return None;
    }
    for c in &mut bg {
        *c /= count;
    }
    let mut out = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let si = (((y0 + y) * cap.width + (x0 + x)) * 4) as usize;
            let b = cap.pixels[si] as i32;
            let g = cap.pixels[si + 1] as i32;
            let r = cap.pixels[si + 2] as i32;
            let d = (r - bg[2]).abs().max((g - bg[1]).abs()).max((b - bg[0]).abs());
            let a = ((d - 3) as f32 / 22.0).clamp(0.0, 1.0);
            if a <= 0.0 {
                continue;
            }
            let inv = 1.0 - a;
            let oi = (((y * w) + x) * 4) as usize;
            out[oi] = (b as f32 - inv * bg[0] as f32).clamp(0.0, 255.0) as u8;
            out[oi + 1] = (g as f32 - inv * bg[1] as f32).clamp(0.0, 255.0) as u8;
            out[oi + 2] = (r as f32 - inv * bg[2] as f32).clamp(0.0, 255.0) as u8;
            out[oi + 3] = (a * 255.0).round() as u8;
        }
    }
    Some(out)
}

/// The shell's XAML surface can print mid-render right after it opens (only
/// part of the panel painted), so insist that every tile's backdrop pixel is
/// real panel colour before trusting the frame.
fn capture_complete(cap: &Capture, cols: usize, rows: usize) -> bool {
    for c in 0..cols {
        for r in 0..rows {
            let tx = SHELL_MARGIN + c as i32 * SHELL_TILE + 2;
            let ty = SHELL_MARGIN + r as i32 * SHELL_TILE + 2;
            if tx >= cap.width || ty >= cap.height {
                return false;
            }
            let idx = ((ty * cap.width + tx) * 4) as usize;
            if cap.pixels[idx] < 24 || cap.pixels[idx + 1] < 24 || cap.pixels[idx + 2] < 24 {
                return false;
            }
        }
    }
    true
}

fn crop_icons(cap: &Capture, n: usize) -> Option<Vec<Option<Rc<AppIcon>>>> {
    let cols = ((cap.width - SHELL_TILES_FIXED) / SHELL_TILE).clamp(1, 8) as usize;
    let rows = ((cap.height - SHELL_TILES_FIXED) / SHELL_TILE).clamp(1, 10) as usize;
    if !capture_complete(cap, cols, rows) {
        return None;
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let col = i / rows;
        let row = i % rows;
        if col >= cols {
            out.push(None);
            continue;
        }
        let tx = SHELL_MARGIN + col as i32 * SHELL_TILE;
        let ty = SHELL_MARGIN + row as i32 * SHELL_TILE;
        // The shell focus ring hugs the tile border; the centre 20x20 holds
        // the 16 px icon plus a 2 px margin.
        let icon = extract_icon(cap, tx + 10, ty + 10, 20, 20)
            .map(|pixels| AppIcon::from_premultiplied(20, 20, pixels));
        out.push(icon);
    }
    Some(out)
}

/// Live hidden tray icons: tooltip names plus captured icons.
unsafe fn harvest_overflow() -> Vec<(String, Option<Rc<AppIcon>>)> {
    let Some(ov) = show_overflow_offscreen() else {
        return Vec::new();
    };
    let Some(uia) = uia_new() else {
        if IsWindowVisible(ov) != 0 {
            ShowWindow(ov, SW_HIDE);
        }
        return Vec::new();
    };
    let mut found: Vec<(String, ComObj)> = Vec::new();
    for _ in 0..25 {
        Sleep(40);
        found = overflow_elements(ov, uia);
        if !found.is_empty() {
            break;
        }
    }
    let names: Vec<String> = found.iter().map(|(n, _)| n.clone()).collect();
    for (_, e) in found {
        release(e);
    }
    release(uia);

    let mut icons: Vec<Option<Rc<AppIcon>>> = Vec::new();
    if !names.is_empty() {
        Sleep(220);
        for _ in 0..16 {
            if let Some(cap) = capture_window(ov) {
                if let Some(cropped) = crop_icons(&cap, names.len()) {
                    icons = cropped;
                    break;
                }
            }
            Sleep(50);
        }
    }
    if IsWindowVisible(ov) != 0 {
        ShowWindow(ov, SW_HIDE);
    }
    let mut out = Vec::with_capacity(names.len());
    for (i, name) in names.into_iter().enumerate() {
        let icon = icons.get(i).cloned().flatten();
        out.push((name, icon));
    }
    out
}

/// Forward a click to the live tray icon: reopen the shell overflow offscreen
/// and invoke the shell button with the same tooltip (or grid slot).
unsafe fn invoke_tray_icon(name: &str, index: usize) {
    let Some(ov) = show_overflow_offscreen() else {
        return;
    };
    let Some(uia) = uia_new() else {
        if IsWindowVisible(ov) != 0 {
            ShowWindow(ov, SW_HIDE);
        }
        return;
    };
    let mut elems: Vec<(String, ComObj)> = Vec::new();
    for _ in 0..25 {
        Sleep(40);
        elems = overflow_elements(ov, uia);
        if !elems.is_empty() {
            break;
        }
    }
    if !elems.is_empty() {
        let mut pick: Option<usize> = None;
        for (i, (n, _)) in elems.iter().enumerate() {
            if n == name {
                pick = Some(i);
                break;
            }
        }
        if pick.is_none() && index < elems.len() {
            pick = Some(index);
        }
        if let Some(i) = pick {
            invoke_element(elems[i].1);
        }
    }
    for (_, e) in elems {
        release(e);
    }
    release(uia);
    Sleep(30);
    if IsWindowVisible(ov) != 0 {
        ShowWindow(ov, SW_HIDE);
    }
}

// ---------------------------------------------------------------------------
// Inline (promoted) tray icons shown on the bar.
// ---------------------------------------------------------------------------

unsafe fn elem_rect(elem: ComObj) -> RECT {
    let f: extern "system" fn(ComObj, *mut RECT) -> HRESULT = vtable_entry(elem, 43);
    let mut r: RECT = std::mem::zeroed();
    if f(elem, &mut r) < 0 {
        std::mem::zeroed()
    } else {
        r
    }
}

/// The shell's own promoted tray buttons in `Shell_TrayWnd`, in tray order:
/// tooltip name, screen bounds and the element used to invoke them.
unsafe fn inline_elements(uia: ComObj) -> Vec<(String, RECT, ComObj)> {
    let shell = FindWindowW(wide("Shell_TrayWnd").as_ptr(), null_mut());
    if shell.is_null() {
        return Vec::new();
    }
    let Some(root) = element_from_handle(uia, shell) else {
        return Vec::new();
    };
    let elems = descendants(uia, root);
    release(root);
    let mut items = Vec::new();
    for e in elems {
        if elem_automation_id(e) == "NotifyItemIcon"
            && elem_class_name(e) == "SystemTray.NormalButton"
        {
            let name = elem_name(e).trim().to_string();
            if name.is_empty() {
                release(e);
            } else {
                let rect = elem_rect(e);
                items.push((name, rect, e));
            }
        } else {
            release(e);
        }
    }
    items
}

/// Live promoted icons with art cropped from the shell's rendered tray. The
/// shell stays paintable through PrintWindow while it is hidden at alpha 0.
unsafe fn harvest_inline() -> Vec<(String, Option<Rc<AppIcon>>)> {
    let Some(uia) = uia_new() else {
        return Vec::new();
    };
    let found = inline_elements(uia);
    release(uia);
    if found.is_empty() {
        return Vec::new();
    }
    let shell = FindWindowW(wide("Shell_TrayWnd").as_ptr(), null_mut());
    let mut win_rect: RECT = std::mem::zeroed();
    let captured = if !shell.is_null() && GetWindowRect(shell, &mut win_rect) != 0 {
        capture_window(shell)
    } else {
        None
    };
    let mut out = Vec::with_capacity(found.len());
    for (name, rect, elem) in found {
        release(elem);
        let icon = captured.as_ref().and_then(|cap| {
            let w = 20;
            let h = 20;
            let rx = rect.left - win_rect.left + ((rect.right - rect.left) - w) / 2;
            let ry = rect.top - win_rect.top + ((rect.bottom - rect.top) - h) / 2;
            extract_icon(cap, rx, ry, w, h)
                .map(|pixels| AppIcon::from_premultiplied(w as usize, h as usize, pixels))
        });
        out.push((name, icon));
    }
    out
}

/// Re-read the promoted tray icons. Keeps the cached art while the names are
/// unchanged and returns true when the bar needs to be redrawn.
pub unsafe fn refresh_inline() -> bool {
    let items: Vec<TrayItem> = harvest_inline()
        .into_iter()
        .map(|(name, icon)| TrayItem { name, icon })
        .collect();
    with_state(|st| {
        let same_names = st.inline_tray.len() == items.len()
            && st
                .inline_tray
                .iter()
                .zip(items.iter())
                .all(|(a, b)| a.name == b.name);
        let have_icons = st.inline_tray.iter().all(|it| it.icon.is_some());
        if same_names && (items.is_empty() || have_icons) {
            false
        } else {
            st.inline_tray = items;
            true
        }
    })
}

/// Forward a click on an inline tray icon to the shell's own tray button with
/// the same tooltip (or the same slot when the tooltip has changed).
pub unsafe fn invoke_inline(name: &str, index: usize) {
    let Some(uia) = uia_new() else {
        return;
    };
    let elems: Vec<(String, ComObj)> = inline_elements(uia)
        .into_iter()
        .map(|(n, _, e)| (n, e))
        .collect();
    let pick = elems
        .iter()
        .position(|(n, _)| n == name)
        .or_else(|| if index < elems.len() { Some(index) } else { None });
    if let Some(i) = pick {
        invoke_element(elems[i].1);
    }
    for (_, e) in elems {
        release(e);
    }
    release(uia);
}
