//! Own jump list popup for taskbar buttons.
//!
//! Right-clicking an app on the bar opens a dark, rounded Windows 11-style
//! panel anchored above the button: the app header, recent documents tracked
//! by the shell for the app's AppUserModelID, the app's open windows, and
//! tasks such as opening a new window, pinning, opening the file location or
//! closing its windows.

use std::ptr::null_mut;
use std::rc::Rc;

use windows_sys::core::{GUID, HRESULT};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::PropertiesSystem::SHGetPropertyStoreForWindow;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::canvas::Canvas;
use crate::icons::AppIcon;
use crate::state::{try_with_state, with_state, AppState, JumpKind, JumpRow};
use crate::util::*;

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_JUMP_DISMISS: u32 = WM_APP + 0x51;

const PANEL_WIDTH: i32 = 360;
const MAX_RECENT: usize = 6;
const MAX_WINDOWS: usize = 5;

const HOVER_NONE: i32 = -1;

const SECTION_RECENT: u8 = 0;
const SECTION_WINDOWS: u8 = 1;
const SECTION_TASKS: u8 = 2;

pub enum JumpAction {
    None,
    /// Open a file or executable.
    Launch(String),
    /// Open Explorer with the file selected.
    Explore(String),
    /// Bring an existing window to the foreground.
    Activate(HWND),
}

struct JumpInfo {
    bar: usize,
    slot: usize,
    title: String,
    icon: Option<Rc<AppIcon>>,
    exe: String,
    hwnds: Vec<HWND>,
    titles: Vec<String>,
    pin_index: Option<usize>,
    pin_task: Option<usize>,
}

struct Layout {
    header: RECT,
    #[allow(dead_code)]
    headings: Vec<(u8, RECT)>,
    rows: Vec<RECT>,
    dividers: Vec<RECT>,
    height: i32,
}

pub unsafe fn create(hinstance: HINSTANCE) -> HWND {
    let class_name = wide("TaskbarRustJump");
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
        wide("Jump list").as_ptr(),
        WS_POPUP,
        0,
        0,
        PANEL_WIDTH,
        200,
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
                if st.jump.hover != HOVER_NONE {
                    st.jump.hover = HOVER_NONE;
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
            });
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = point(lparam);
            let action = try_with_state(|st| on_left_down(st, x, y));
            run_action(action);
            0
        }
        WM_SETCURSOR => {
            let hand = try_with_state(|st| st.jump.hover >= 0).unwrap_or(false);
            if hand {
                SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                1
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_KEYDOWN => {
            let action = try_with_state(|st| on_key_down(st, wparam as u16));
            run_action(action);
            0
        }
        WM_ACTIVATE => {
            let active = (wparam as u32 & 0xFFFF) != 0;
            if !active {
                // Defer the hide: hiding the foreground popup inside
                // WM_ACTIVATE interrupts the activation of the window that
                // was clicked, and its button-down is never delivered.
                PostMessageW(hwnd, WM_JUMP_DISMISS, 0, 0);
            }
            0
        }
        WM_JUMP_DISMISS => {
            try_with_state(|st| {
                if GetForegroundWindow() != st.jump.hwnd {
                    hide_external(st);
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
                st.jump.visible = false;
                st.jump.hwnd = null_mut();
            });
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn run_action(action: Option<JumpAction>) {
    match action {
        Some(JumpAction::Launch(path)) => launch(&path),
        Some(JumpAction::Explore(path)) => explore_select(&path),
        Some(JumpAction::Activate(hwnd)) => activate_window(hwnd),
        Some(JumpAction::None) | None => {}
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
        .get(st.jump.bar)
        .map(|b| b.scale)
        .unwrap_or(1.0)
        .max(0.5)
}

fn compute_layout(width: i32, scale: f64, rows: &[JumpRow]) -> Layout {
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let pad = px(8);
    let header_h = px(56);
    let row_h = px(36);
    let divider_h = px(9);

    let mut y = pad;
    let header = RECT {
        left: 0,
        top: y,
        right: width,
        bottom: y + header_h,
    };
    y += header_h;

    let headings: Vec<(u8, RECT)> = Vec::new();
    let mut row_rects = Vec::new();
    let mut dividers = Vec::new();
    let mut last: Option<u8> = None;
    for (i, row) in rows.iter().enumerate() {
        if Some(row.section) != last {
            // Windows 11's jump list has no "Recent" or "Windows" captions:
            // the groups are separated by a thin divider line instead.
            if i > 0 {
                let top = y + px(4);
                dividers.push(RECT {
                    left: px(16),
                    top,
                    right: width - px(16),
                    bottom: top + 1,
                });
                y += divider_h;
            }
            last = Some(row.section);
        }
        row_rects.push(RECT {
            left: 0,
            top: y,
            right: width,
            bottom: y + row_h,
        });
        y += row_h;
    }
    y += pad;

    Layout {
        header,
        headings,
        rows: row_rects,
        dividers,
        height: y,
    }
}

unsafe fn layout_for(hwnd: HWND, st: &AppState) -> Option<(i32, i32, Layout)> {
    let mut client: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut client);
    let width = client.right - client.left;
    let height = client.bottom - client.top;
    if width <= 0 || height <= 0 {
        return None;
    }
    Some((width, height, compute_layout(width, scale_of(st), &st.jump.rows)))
}

fn hide(st: &mut AppState) {
    if st.jump.visible {
        unsafe {
            ShowWindow(st.jump.hwnd, SW_HIDE);
        }
        st.jump.visible = false;
    }
    st.jump.hover = HOVER_NONE;
}

pub(crate) fn hide_external(st: &mut AppState) {
    if !st.jump.visible {
        return;
    }
    hide(st);
}

/// Close the panel when the bar handles a left click elsewhere.
pub fn dismiss(st: &mut AppState) {
    if st.jump.visible {
        hide(st);
    }
}

fn exe_name(exe: &str) -> String {
    std::path::Path::new(exe)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// Snapshot everything the popup needs from the shared state.
fn snapshot(st: &AppState, bar_index: usize, slot: usize) -> Option<JumpInfo> {
    let bar = st.bars.get(bar_index)?;
    let entry = bar.entries.get(slot)?;
    let pin_index = entry.pin;
    let (pin_label, pin_path) = match pin_index.and_then(|i| st.pins.get(i)) {
        Some(p) => (Some(p.label.clone()), Some(p.path.clone())),
        None => (None, None),
    };
    let mut hwnds = Vec::new();
    let mut titles = Vec::new();
    for &task_index in &entry.tasks {
        if let Some(task) = st.tasks.get(task_index) {
            hwnds.push(task.hwnd);
            titles.push(task.title.clone());
        }
    }
    let first_path = entry
        .tasks
        .first()
        .and_then(|&t| st.tasks.get(t))
        .map(|t| t.path.clone())
        .unwrap_or_default();
    let exe = match pin_path {
        Some(p) if !p.is_empty() => p,
        _ => first_path,
    };
    let title = pin_label
        .filter(|s| !s.is_empty())
        .or_else(|| titles.first().cloned().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| exe_name(&exe));
    let pin_task = if pin_index.is_none() {
        entry.tasks.first().copied()
    } else {
        None
    };
    if title.is_empty() && hwnds.is_empty() && exe.is_empty() {
        return None;
    }
    Some(JumpInfo {
        bar: bar_index,
        slot,
        title,
        icon: entry.icon.clone(),
        exe,
        hwnds,
        titles,
        pin_index,
        pin_task,
    })
}

/// Open the jump list for an app button. Called from the bar's right-click
/// handler, outside any state borrow, because the shell queries below can
/// take a moment and the popup itself pumps messages when shown.
pub unsafe fn open(bar_index: usize, slot: usize) {
    let Some(info) = with_state(|st| snapshot(st, bar_index, slot)) else {
        return;
    };
    let first_hwnd = info.hwnds.first().copied().unwrap_or(null_mut());
    let app_id = resolve_aumid(first_hwnd, &info.exe);
    let recent = recent_docs(&app_id, &info.exe, MAX_RECENT);
    let recent: Vec<(String, String, Option<Rc<AppIcon>>)> = recent
        .into_iter()
        .map(|path| {
            let label = std::path::Path::new(&path)
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| path.clone());
            let icon = AppIcon::for_shell_path(&path);
            (label, path, icon)
        })
        .collect();
    with_state(|st| show(st, info, recent));
}

unsafe fn show(
    st: &mut AppState,
    info: JumpInfo,
    recent: Vec<(String, String, Option<Rc<AppIcon>>)>,
) {
    if st.jump.hwnd.is_null() || info.bar >= st.bars.len() {
        return;
    }
    // A hover thumbnail would otherwise cover the panel.
    crate::preview::hide(st);
    crate::tray::dismiss(st);
    crate::widgets::hide(st);
    crate::search::hide(st);

    let mut rows: Vec<JumpRow> = Vec::new();
    for (label, path, icon) in recent {
        rows.push(JumpRow {
            section: SECTION_RECENT,
            label,
            icon,
            kind: JumpKind::Recent(path),
        });
    }
    if info.hwnds.len() > 1 {
        for (i, (hwnd, title)) in info.hwnds.iter().zip(info.titles.iter()).enumerate() {
            if i >= MAX_WINDOWS {
                break;
            }
            rows.push(JumpRow {
                section: SECTION_WINDOWS,
                label: title.clone(),
                icon: info.icon.clone(),
                kind: JumpKind::Window(*hwnd),
            });
        }
    }
    if !info.exe.is_empty() {
        rows.push(JumpRow {
            section: SECTION_TASKS,
            label: "Open new window".to_string(),
            icon: None,
            kind: JumpKind::NewWindow,
        });
        rows.push(JumpRow {
            section: SECTION_TASKS,
            label: "Open file location".to_string(),
            icon: None,
            kind: JumpKind::Explore,
        });
    }
    if info.pin_index.is_some() {
        rows.push(JumpRow {
            section: SECTION_TASKS,
            label: "Unpin from taskbar".to_string(),
            icon: None,
            kind: JumpKind::PinToggle,
        });
    } else if info.pin_task.is_some() {
        rows.push(JumpRow {
            section: SECTION_TASKS,
            label: "Pin to taskbar".to_string(),
            icon: None,
            kind: JumpKind::PinToggle,
        });
    }
    if info.hwnds.len() == 1 {
        rows.push(JumpRow {
            section: SECTION_TASKS,
            label: "Close window".to_string(),
            icon: None,
            kind: JumpKind::CloseOne(0),
        });
    } else if info.hwnds.len() > 1 {
        rows.push(JumpRow {
            section: SECTION_TASKS,
            label: "Close all windows".to_string(),
            icon: None,
            kind: JumpKind::CloseAll,
        });
    }
    if rows.is_empty() {
        return;
    }

    st.jump.bar = info.bar;
    st.jump.title = info.title;
    st.jump.icon = info.icon;
    st.jump.exe = info.exe;
    st.jump.pin_index = info.pin_index;
    st.jump.pin_task = info.pin_task;
    st.jump.hwnds = info.hwnds;
    st.jump.rows = rows;
    st.jump.hover = HOVER_NONE;
    st.jump.visible = true;
    let scale = st.bars[info.bar].scale.max(0.5);
    let px = |v: i32| -> i32 { (v as f64 * scale).round() as i32 };
    let width = px(PANEL_WIDTH);
    let height = compute_layout(width, scale, &st.jump.rows).height;

    let bar_rect = st.bars[info.bar].rc_shown;
    let work = st.bars[info.bar].rc_work;
    let entry = st.bars[info.bar]
        .entry_rects
        .get(info.slot)
        .copied()
        .unwrap_or(RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        });
    let center = bar_rect.left + (entry.left + entry.right) / 2;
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

    let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, px(12) * 2, px(12) * 2);
    if !region.is_null() {
        SetWindowRgn(st.jump.hwnd, region, TRUE);
    }
    SetWindowPos(
        st.jump.hwnd,
        HWND_TOPMOST,
        x,
        y,
        width,
        height,
        SWP_SHOWWINDOW,
    );
    ShowWindow(st.jump.hwnd, SW_SHOW);
    SetForegroundWindow(st.jump.hwnd);
    SetFocus(st.jump.hwnd);
    InvalidateRect(st.jump.hwnd, null_mut(), FALSE);
}

unsafe fn on_mouse_move(st: &mut AppState, x: i32, y: i32) {
    let hwnd = st.jump.hwnd;
    let Some((_, _, lay)) = layout_for(hwnd, st) else {
        return;
    };
    let mut hover = HOVER_NONE;
    for (i, r) in lay.rows.iter().enumerate() {
        if point_in(r, x, y) {
            hover = i as i32;
            break;
        }
    }
    if hover != st.jump.hover {
        st.jump.hover = hover;
        InvalidateRect(hwnd, null_mut(), FALSE);
    }
}

fn toggle_pin(st: &mut AppState) {
    if let Some(idx) = st.jump.pin_index {
        if idx < st.pins.len() {
            st.pins.remove(idx);
            st.save_pins();
        }
    } else if let Some(task_index) = st.jump.pin_task {
        st.toggle_pin(task_index);
    }
    st.rebuild_entries();
}

unsafe fn activate_row(st: &mut AppState, idx: usize) -> JumpAction {
    let Some(row) = st.jump.rows.get(idx) else {
        return JumpAction::None;
    };
    let kind = row.kind.clone();
    match kind {
        JumpKind::Recent(path) => {
            hide(st);
            JumpAction::Launch(path)
        }
        JumpKind::Window(hwnd) => {
            hide(st);
            JumpAction::Activate(hwnd)
        }
        JumpKind::NewWindow => {
            let exe = st.jump.exe.clone();
            hide(st);
            if exe.is_empty() {
                JumpAction::None
            } else {
                JumpAction::Launch(exe)
            }
        }
        JumpKind::PinToggle => {
            toggle_pin(st);
            hide(st);
            JumpAction::None
        }
        JumpKind::Explore => {
            let exe = st.jump.exe.clone();
            hide(st);
            if exe.is_empty() {
                JumpAction::None
            } else {
                JumpAction::Explore(exe)
            }
        }
        JumpKind::CloseOne(i) => {
            if let Some(&hwnd) = st.jump.hwnds.get(i) {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
            hide(st);
            JumpAction::None
        }
        JumpKind::CloseAll => {
            for &hwnd in &st.jump.hwnds {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
            hide(st);
            JumpAction::None
        }
    }
}

unsafe fn on_left_down(st: &mut AppState, x: i32, y: i32) -> JumpAction {
    let hwnd = st.jump.hwnd;
    let Some((_, _, lay)) = layout_for(hwnd, st) else {
        return JumpAction::None;
    };
    for (i, r) in lay.rows.iter().enumerate() {
        if point_in(r, x, y) {
            return activate_row(st, i);
        }
    }
    JumpAction::None
}

unsafe fn on_key_down(st: &mut AppState, vk: u16) -> JumpAction {
    match vk {
        VK_ESCAPE => {
            hide(st);
            JumpAction::None
        }
        VK_UP => {
            let n = st.jump.rows.len() as i32;
            if n > 0 {
                st.jump.hover = if st.jump.hover <= 0 {
                    n - 1
                } else {
                    st.jump.hover - 1
                };
                InvalidateRect(st.jump.hwnd, null_mut(), FALSE);
            }
            JumpAction::None
        }
        VK_DOWN => {
            let n = st.jump.rows.len() as i32;
            if n > 0 {
                st.jump.hover = if st.jump.hover < 0 || st.jump.hover + 1 >= n {
                    0
                } else {
                    st.jump.hover + 1
                };
                InvalidateRect(st.jump.hwnd, null_mut(), FALSE);
            }
            JumpAction::None
        }
        VK_RETURN => {
            let h = st.jump.hover;
            if h >= 0 {
                activate_row(st, h as usize)
            } else {
                JumpAction::None
            }
        }
        _ => JumpAction::None,
    }
}

// ---------------------------------------------------------------------------
// Shell integration: the window's AppUserModelID and recent documents.
// ---------------------------------------------------------------------------

const CLSID_APP_DOCUMENT_LISTS: GUID = GUID {
    data1: 0x86bec222,
    data2: 0x30f2,
    data3: 0x47e0,
    data4: [0x9f, 0x25, 0x60, 0xd1, 0x1c, 0xd7, 0x5c, 0x28],
};
const IID_APPLICATION_DOCUMENT_LISTS: GUID = GUID {
    data1: 0x3c594f9f,
    data2: 0x9f30,
    data3: 0x47a1,
    data4: [0x97, 0x9a, 0xc9, 0xe8, 0x3d, 0x3d, 0x0a, 0x06],
};
const IID_OBJECT_ARRAY: GUID = GUID {
    data1: 0x92ca9dcd,
    data2: 0x5622,
    data3: 0x4bba,
    data4: [0xa8, 0x05, 0x5e, 0x9f, 0x54, 0x1b, 0xd8, 0xc9],
};
const IID_SHELL_ITEM: GUID = GUID {
    data1: 0x43826d1e,
    data2: 0xe718,
    data3: 0x42ee,
    data4: [0xbc, 0x55, 0xa1, 0xe2, 0x61, 0xc3, 0x7b, 0xfe],
};
const IID_PROPERTY_STORE: GUID = GUID {
    data1: 0x886d8eeb,
    data2: 0x8cf2,
    data3: 0x4446,
    data4: [0x8d, 0x02, 0xcd, 0xba, 0x1d, 0xbd, 0xcf, 0x99],
};
const PKEY_APPUSERMODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID {
        data1: 0x9f4c2855,
        data2: 0x9f79,
        data3: 0x4b39,
        data4: [0xa8, 0xd0, 0xe1, 0xd4, 0x2d, 0xe1, 0xd5, 0xf3],
    },
    pid: 5,
};
const SIGDN_FILESYSPATH: i32 = 0x80058000u32 as i32;
const VT_LPWSTR: u16 = 31;

/// `PROPVARIANT` on x64: a 8-byte header followed by a 16-byte union. Only the
/// string member (offset 8) is read for `PKEY_AppUserModel_ID`.
#[repr(C)]
struct PropVariant {
    vt: u16,
    r1: u16,
    r2: u16,
    r3: u16,
    lo: usize,
    hi: usize,
}

unsafe fn vtable_entry<T: Copy>(obj: *mut core::ffi::c_void, index: usize) -> T {
    let table = *(obj as *const *const *const core::ffi::c_void);
    let slot = *table.add(index);
    std::mem::transmute_copy::<*const core::ffi::c_void, T>(&slot)
}

unsafe fn release(obj: *mut core::ffi::c_void) {
    let releaser: extern "system" fn(*mut core::ffi::c_void) -> u32 = vtable_entry(obj, 2);
    releaser(obj);
}

unsafe fn pwstr_to_string(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *ptr.add(len) != 0 && len < 32768 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
}

/// Explicit AppUserModelID of the window, or the executable path (the shell's
/// implicit id) when the app does not declare one.
unsafe fn resolve_aumid(hwnd: HWND, exe: &str) -> String {
    if !hwnd.is_null() {
        let _ = CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED as u32);
        let mut store: *mut core::ffi::c_void = null_mut();
        if SHGetPropertyStoreForWindow(hwnd, &IID_PROPERTY_STORE, &mut store) >= 0
            && !store.is_null()
        {
            let get_value: extern "system" fn(
                *mut core::ffi::c_void,
                *const PROPERTYKEY,
                *mut PropVariant,
            ) -> HRESULT = vtable_entry(store, 5);
            let mut pv = PropVariant {
                vt: 0,
                r1: 0,
                r2: 0,
                r3: 0,
                lo: 0,
                hi: 0,
            };
            let mut out = String::new();
            if get_value(store, &PKEY_APPUSERMODEL_ID, &mut pv) >= 0 && pv.vt == VT_LPWSTR {
                let text = pwstr_to_string(pv.lo as *const u16);
                if pv.lo != 0 {
                    CoTaskMemFree(pv.lo as *const core::ffi::c_void);
                }
                out = text;
            }
            release(store);
            if !out.is_empty() {
                return out;
            }
        }

        // Packaged apps derive their AppUserModelID from the package rather
        // than storing it on the window, so ask the process instead.
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid != 0 {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if !process.is_null() {
                let mut len = 0u32;
                let _ = GetApplicationUserModelId(process, &mut len, null_mut());
                if len > 0 {
                    let mut buf = vec![0u16; len as usize];
                    let err = GetApplicationUserModelId(process, &mut len, buf.as_mut_ptr());
                    let text = if err == 0 {
                        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                        String::from_utf16_lossy(&buf[..n])
                    } else {
                        String::new()
                    };
                    if !text.is_empty() {
                        CloseHandle(process);
                        return text;
                    }
                }
                CloseHandle(process);
            }
        }
    }
    exe.to_string()
}

unsafe fn query_recent(app_id: &str) -> Vec<String> {
    if app_id.is_empty() {
        return Vec::new();
    }
    let _ = CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED as u32);
    let mut lists: *mut core::ffi::c_void = null_mut();
    let hr_cc = CoCreateInstance(
        &CLSID_APP_DOCUMENT_LISTS,
        null_mut(),
        CLSCTX_INPROC_SERVER,
        &IID_APPLICATION_DOCUMENT_LISTS,
        &mut lists,
    );
    if hr_cc < 0
        || lists.is_null()
    {
        return Vec::new();
    }

    let set_appid: extern "system" fn(*mut core::ffi::c_void, *const u16) -> HRESULT =
        vtable_entry(lists, 3);
    let app_w = wide(app_id);
    let mut out = Vec::new();
    let hr_set = set_appid(lists, app_w.as_ptr());
    if hr_set >= 0 {
        let get_list: extern "system" fn(
            *mut core::ffi::c_void,
            u32,
            u32,
            *const GUID,
            *mut *mut core::ffi::c_void,
        ) -> HRESULT = vtable_entry(lists, 4);
        let mut arr: *mut core::ffi::c_void = null_mut();
        // ADLT_RECENT = 0
        let hr_list = get_list(lists, 0, 8, &IID_OBJECT_ARRAY, &mut arr);
        if hr_list >= 0 && !arr.is_null() {
            let get_count: extern "system" fn(*mut core::ffi::c_void, *mut u32) -> HRESULT =
                vtable_entry(arr, 3);
            let get_at: extern "system" fn(
                *mut core::ffi::c_void,
                u32,
                *const GUID,
                *mut *mut core::ffi::c_void,
            ) -> HRESULT = vtable_entry(arr, 4);
            let mut count = 0u32;
            let hr_count = get_count(arr, &mut count);
            if hr_count >= 0 {
                for i in 0..count {
                    let mut item: *mut core::ffi::c_void = null_mut();
                    if get_at(arr, i, &IID_SHELL_ITEM, &mut item) >= 0 && !item.is_null() {
                        let get_display: extern "system" fn(
                            *mut core::ffi::c_void,
                            i32,
                            *mut *mut u16,
                        ) -> HRESULT = vtable_entry(item, 5);
                        let mut name: *mut u16 = null_mut();
                        if get_display(item, SIGDN_FILESYSPATH, &mut name) >= 0 && !name.is_null()
                        {
                            let path = pwstr_to_string(name);
                            CoTaskMemFree(name as *const core::ffi::c_void);
                            if !path.is_empty() && std::path::Path::new(&path).exists() {
                                out.push(path);
                            }
                        }
                        release(item);
                    }
                }
            }
            release(arr);
        }
    }
    release(lists);
    out
}

/// Recent documents for the app: first by its explicit AppUserModelID, then by
/// the executable path when the app uses the shell's implicit id.
unsafe fn recent_docs(app_id: &str, exe: &str, max: usize) -> Vec<String> {
    let mut out = query_recent(app_id);
    if out.is_empty() && !exe.is_empty() && !exe.eq_ignore_ascii_case(app_id) {
        out = query_recent(exe);
    }
    out.truncate(max);
    out
}

// ---------------------------------------------------------------------------
// Deferred actions, run after the state borrow ends.
// ---------------------------------------------------------------------------

unsafe fn explore_select(path: &str) {
    if let Some(dir) = std::path::Path::new(path).parent() {
        if let Some(exe) = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("winrust-explorer.exe")))
            .filter(|p| p.exists())
        {
            let _ = std::process::Command::new(exe).arg(dir).spawn();
            return;
        }
    }
    let args = format!("/select,\"{}\"", path);
    ShellExecuteW(
        null_mut(),
        wide("open").as_ptr(),
        wide("explorer.exe").as_ptr(),
        wide(&args).as_ptr(),
        null_mut(),
        SW_SHOWNORMAL,
    );
}

unsafe fn activate_window(hwnd: HWND) {
    if IsWindow(hwnd) == 0 {
        return;
    }
    if IsIconic(hwnd) != 0 {
        ShowWindow(hwnd, SW_RESTORE);
    } else {
        ShowWindow(hwnd, SW_SHOW);
    }
    press_keys(&[VK_MENU]);
    SetForegroundWindow(hwnd);
}

// ---------------------------------------------------------------------------
// Painting.
// ---------------------------------------------------------------------------

unsafe fn fill_ellipse(dc: HDC, rect: &RECT, color: u32) {
    let brush = CreateSolidBrush(color);
    let old_b = SelectObject(dc, brush as HGDIOBJ);
    let old_p = SelectObject(dc, GetStockObject(NULL_PEN) as HGDIOBJ);
    Ellipse(dc, rect.left, rect.top, rect.right, rect.bottom);
    SelectObject(dc, old_p);
    SelectObject(dc, old_b);
    DeleteObject(brush as HGDIOBJ);
}

#[allow(dead_code)]
unsafe fn draw_dot(dc: HDC, cx: i32, cy: i32, r: i32, color: u32) {
    let rect = RECT {
        left: cx - r,
        top: cy - r,
        right: cx + r,
        bottom: cy + r,
    };
    fill_ellipse(dc, &rect, color);
}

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
        6, // CLEARTYPE_NATURAL_QUALITY for crisp, non-blurry text
        DEFAULT_PITCH as u32 | FF_DONTCARE as u32,
        face_w.as_ptr(),
    )
}

fn fluent_glyph_for(kind: &JumpKind, label: &str) -> Option<&'static str> {
    match kind {
        JumpKind::NewWindow => Some("\u{E737}"),
        JumpKind::PinToggle => {
            if label.to_ascii_lowercase().starts_with("unpin") {
                Some("\u{E77A}")
            } else {
                Some("\u{E718}")
            }
        }
        JumpKind::Explore => Some("\u{E8B7}"),
        JumpKind::CloseOne(_) | JumpKind::CloseAll => Some("\u{E711}"),
        _ => None,
    }
}

pub unsafe fn paint(hwnd: HWND, st: &mut AppState) {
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
    let lay = compute_layout(width, scale, &st.jump.rows);

    let Some(mut canvas) = Canvas::new(width, height) else {
        EndPaint(hwnd, &ps);
        return;
    };
    let dc = canvas.dc;
    let th = crate::theme::current();
    let ice = rgb(242, 246, 255);

    let font = make_font(9, dpi, 400, "Segoe UI Variable Text");
    let font_header = make_font(10, dpi, 600, "Segoe UI Variable Display");
    let font_icon = make_font(10, dpi, 400, "Segoe Fluent Icons");

    canvas.paint_mica_panel(&client, px(12));

    // Header: app icon inside a soft glass tile + crisp title + hairline divider.
    let hdr = lay.header;
    let tile_sz = px(36);
    let tile_x = px(14);
    let tile_y = hdr.top + (hdr.bottom - hdr.top - tile_sz) / 2;
    let tile_r = RECT {
        left: tile_x,
        top: tile_y,
        right: tile_x + tile_sz,
        bottom: tile_y + tile_sz,
    };
    canvas.blend_round_rect(&tile_r, px(9), ice, if th.light { 0.45 } else { 0.08 });
    canvas.stroke_round_rect_aa(&tile_r, px(9), ice, if th.light { 0.35 } else { 0.16 });
    if let Some(icon) = &st.jump.icon {
        let size = px(24);
        let pixels = icon.bitmap(size);
        canvas.blend_icon(
            &pixels,
            size,
            tile_x + (tile_sz - size) / 2,
            tile_y + (tile_sz - size) / 2,
        );
    }
    let mut tr = RECT {
        left: tile_x + tile_sz + px(12),
        top: hdr.top,
        right: width - px(16),
        bottom: hdr.bottom,
    };
    draw_text_flags(
        dc,
        &st.jump.title,
        &mut tr,
        font_header,
        th.text,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
    );
    canvas.blend_hline(
        px(14),
        width - px(14),
        hdr.bottom - 1,
        ice,
        if th.light { 0.36 } else { 0.12 },
    );

    // Optical hairline group dividers.
    for d in &lay.dividers {
        canvas.blend_hline(
            d.left,
            d.right,
            d.top,
            ice,
            if th.light { 0.32 } else { 0.10 },
        );
    }

    // Rows.
    for (i, row) in st.jump.rows.iter().enumerate() {
        let Some(rr) = lay.rows.get(i).copied() else {
            continue;
        };
        let cy = (rr.top + rr.bottom) / 2;
        let hovered = st.jump.hover == i as i32;
        let is_close = matches!(row.kind, JumpKind::CloseOne(_) | JumpKind::CloseAll);
        if hovered {
            let inset = RECT {
                left: rr.left + px(8),
                top: rr.top + px(2),
                right: rr.right - px(8),
                bottom: rr.bottom - px(2),
            };
            let hov_fill = if is_close {
                rgb(232, 72, 85)
            } else if th.light {
                rgb(255, 255, 255)
            } else {
                ice
            };
            let hov_a = if is_close {
                0.22
            } else if th.light {
                0.55
            } else {
                0.12
            };
            let rim_col = if is_close { rgb(255, 110, 120) } else { ice };
            canvas.blend_round_rect(&inset, px(7), hov_fill, hov_a);
            canvas.stroke_round_rect_aa(&inset, px(7), rim_col, if is_close { 0.38 } else { 0.22 });
        }
        if let Some(icon) = &row.icon {
            let size = px(16);
            let pixels = icon.bitmap(size);
            canvas.blend_icon(&pixels, size, px(18), cy - size / 2);
        } else if let Some(g) = fluent_glyph_for(&row.kind, &row.label) {
            let mut gr = RECT {
                left: px(14),
                top: rr.top,
                right: px(38),
                bottom: rr.bottom,
            };
            let ic_col = if is_close && hovered {
                rgb(255, 140, 148)
            } else if hovered {
                th.text
            } else {
                th.heading
            };
            draw_text_flags(
                dc,
                g,
                &mut gr,
                font_icon,
                ic_col,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
        }
        let mut lr = RECT {
            left: px(44),
            top: rr.top,
            right: rr.right - px(14),
            bottom: rr.bottom,
        };
        let txt_col = if is_close && hovered && !th.light {
            rgb(255, 224, 226)
        } else {
            th.text
        };
        draw_text_flags(
            dc,
            &row.label,
            &mut lr,
            font,
            txt_col,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
        );
    }

    BitBlt(hdc, 0, 0, width, height, dc, 0, 0, SRCCOPY);
    drop(canvas);

    DeleteObject(font as HGDIOBJ);
    DeleteObject(font_header as HGDIOBJ);
    DeleteObject(font_icon as HGDIOBJ);
    EndPaint(hwnd, &ps);
}
