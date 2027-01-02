//! Ferrum Tray flyout (anchored above the taskbar ^ chevron).
//!
//! Obsidian rounded panel with a 5-column tile grid of running tray apps and
//! open windows (rows collapse to fit content), a row of configurable Quick
//! Tools tiles, and three icon-only shell actions (Explorer, Restart, Exit).

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr::null_mut;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use windows_sys::core::{GUID, HRESULT};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Accessibility::{
    UiaHostProviderFromHwnd, UiaReturnRawElementProvider, UiaRootObjectId,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_DOWN, VK_ESCAPE, VK_LBUTTON, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::canvas::Canvas;
use crate::icons::AppIcon;
use crate::state::with_state;
use crate::util::{rgb, wide, CLOSE_RED};

const MGR_W: i32 = 268;
const PAD: i32 = 16;
const TILE: i32 = 40;
const TILE_GAP: i32 = 9;
const COLS: usize = 5;
const MAX_ROWS: usize = 4;
const GRID_SLOTS: usize = COLS * MAX_ROWS;
const GRID_Y: i32 = 16;
const BTN_H: i32 = 30;
const BTN_GAP: i32 = 10;
const BOTTOM_PAD: i32 = 18;
const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_TICK: usize = 0x4652;
const ANIM_MS: u128 = 110;
const TIP_DELAY_MS: u128 = 460;
const CONFIRM_MS: u128 = 3000;

#[link(name = "oleaut32")]
extern "system" {
    fn SysAllocString(psz: *const u16) -> *mut u16;
    fn SafeArrayCreateVector(vt: u16, l_lbound: i32, c_elements: u32) -> *mut c_void;
    fn SafeArrayPutElement(psa: *mut c_void, rg_indices: *const i32, pv: *const c_void) -> HRESULT;
}

static VISIBLE: AtomicBool = AtomicBool::new(false);
static SUPPRESS_DEACTIVATE: AtomicBool = AtomicBool::new(false);
static WATCH_POPUP: AtomicIsize = AtomicIsize::new(0);
const TIMER_RIGHT_POPUP: usize = 0x4653;

struct ToolDef {
    id: &'static str,
    glyph: &'static str,
    tip: &'static str,
}

const ALL_TOOLS: [ToolDef; 5] = [
    ToolDef { id: "snip", glyph: "\u{E8C6}", tip: "Snip" },
    ToolDef { id: "files", glyph: "\u{E8B7}", tip: "Ferrum Files" },
    ToolDef { id: "tasks", glyph: "\u{E9D9}", tip: "Ferrum Task Manager" },
    ToolDef { id: "cleaner", glyph: "\u{E74D}", tip: "Ferrum Cleaner" },
    ToolDef { id: "settings", glyph: "\u{E713}", tip: "Personalization settings" },
];

#[derive(Clone)]
enum TileAction {
    TrayApp(String),
    Window(HWND),
}

struct TileData {
    icon: Option<Rc<AppIcon>>,
    label: String,
    action: TileAction,
    key: String,
    group_count: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hit {
    None,
    Tile(usize),
    Tool(usize),
    StartExplorer,
    RestartShell,
    ExitShell,
}

#[derive(Clone, Copy)]
struct DragState {
    from: usize,
    target: usize,
}

struct MgrState {
    hwnd: HWND,
    tip_hwnd: HWND,
    tiles: Vec<TileData>,
    tools: Vec<usize>,
    rows: usize,
    height: i32,
    work: RECT,
    hover: Hit,
    focus: Option<Hit>,
    focus_visible: bool,
    confirm: Option<Hit>,
    confirm_since: Option<Instant>,
    press: Option<(Hit, i32, i32)>,
    drag: Option<DragState>,
    tip_since: Option<Instant>,
    tip_shown: bool,
    anim_start: Option<Instant>,
    anim_x: i32,
    anim_to_y: i32,
}

thread_local! {
    static MGR: RefCell<MgrState> = RefCell::new(MgrState {
        hwnd: null_mut(),
        tip_hwnd: null_mut(),
        tiles: Vec::new(),
        tools: vec![0, 1, 2, 3, 4],
        rows: 2,
        height: 240,
        work: RECT { left: 0, top: 0, right: 1920, bottom: 1040 },
        hover: Hit::None,
        focus: None,
        focus_visible: false,
        confirm: None,
        confirm_since: None,
        press: None,
        drag: None,
        tip_since: None,
        tip_shown: false,
        anim_start: None,
        anim_x: 0,
        anim_to_y: 0,
    });
}

struct TipState {
    text: String,
    w: i32,
    h: i32,
}

thread_local! {
    static TIP: RefCell<TipState> = RefCell::new(TipState { text: String::new(), w: 0, h: 0 });
}

// ---------------------------------------------------------------------------
// Config persistence (tray tools + drag order)
// ---------------------------------------------------------------------------

fn config_dir() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(base).join("winrust-taskbar")
}

fn tools_path() -> PathBuf {
    config_dir().join("tray_tools.txt")
}

fn order_path() -> PathBuf {
    config_dir().join("tray_order.txt")
}

fn load_tool_indices() -> Vec<usize> {
    if let Ok(text) = std::fs::read_to_string(tools_path()) {
        let mut out: Vec<usize> = Vec::new();
        for raw in text.trim().split(',') {
            let id = raw.trim().to_ascii_lowercase();
            if let Some(i) = ALL_TOOLS.iter().position(|t| t.id == id) {
                if !out.contains(&i) {
                    out.push(i);
                }
            }
        }
        if !out.is_empty() {
            return out;
        }
    }
    (0..ALL_TOOLS.len()).collect()
}

fn load_order() -> Vec<String> {
    std::fs::read_to_string(order_path())
        .map(|s| {
            s.lines()
                .map(|l| l.trim().to_ascii_lowercase())
                .filter(|l| !l.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn save_order(keys: &[String]) {
    let dir = config_dir();
    let _ = std::fs::create_dir_all(&dir);
    let mut seen: Vec<&str> = Vec::new();
    for k in keys {
        if !k.is_empty() && !seen.contains(&k.as_str()) {
            seen.push(k.as_str());
        }
    }
    let _ = std::fs::write(order_path(), seen.join("\n"));
}

// ---------------------------------------------------------------------------
// Layout
// ---------------------------------------------------------------------------

fn pt_in(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

struct MgrLayout {
    tiles: Vec<RECT>,
    tools: Vec<RECT>,
    explorer_btn: RECT,
    restart_btn: RECT,
    exit_btn: RECT,
    div2_y: i32,
    div3_y: i32,
    has_grid: bool,
}

fn layout_metrics(rows: usize) -> (i32, i32, i32, i32, i32) {
    let grid_bottom = if rows == 0 {
        0
    } else {
        GRID_Y + rows as i32 * TILE + (rows as i32 - 1) * TILE_GAP
    };
    let div2 = grid_bottom + 12;
    let tools_y = if rows == 0 { PAD } else { div2 + 11 };
    let tools_bottom = tools_y + TILE;
    let div3 = tools_bottom + 12;
    let actions_y = div3 + 12;
    let height = actions_y + BTN_H + BOTTOM_PAD;
    (div2, tools_y, div3, actions_y, height)
}

fn compute_layout(tile_count: usize, tool_count: usize, rows: usize) -> MgrLayout {
    let mut tiles = Vec::with_capacity(rows * COLS);
    for row in 0..rows {
        for col in 0..COLS {
            let x = PAD + col as i32 * (TILE + TILE_GAP);
            let y = GRID_Y + row as i32 * (TILE + TILE_GAP);
            tiles.push(RECT {
                left: x,
                top: y,
                right: x + TILE,
                bottom: y + TILE,
            });
        }
    }
    let (div2, tools_y, div3, actions_y, _) = layout_metrics(rows);
    let mut tools = Vec::with_capacity(tool_count);
    for col in 0..tool_count {
        let x = PAD + col as i32 * (TILE + TILE_GAP);
        tools.push(RECT {
            left: x,
            top: tools_y,
            right: x + TILE,
            bottom: tools_y + TILE,
        });
    }
    let _ = tile_count;
    let btn_w = (MGR_W - PAD * 2 - BTN_GAP * 2) / 3;
    let explorer_btn = RECT {
        left: PAD,
        top: actions_y,
        right: PAD + btn_w,
        bottom: actions_y + BTN_H,
    };
    let restart_btn = RECT {
        left: PAD + btn_w + BTN_GAP,
        top: actions_y,
        right: PAD + btn_w * 2 + BTN_GAP,
        bottom: actions_y + BTN_H,
    };
    let exit_btn = RECT {
        left: PAD + (btn_w + BTN_GAP) * 2,
        top: actions_y,
        right: MGR_W - PAD,
        bottom: actions_y + BTN_H,
    };
    MgrLayout {
        tiles,
        tools,
        explorer_btn,
        restart_btn,
        exit_btn,
        div2_y: div2,
        div3_y: div3,
        has_grid: rows > 0,
    }
}

fn state_layout(m: &MgrState) -> MgrLayout {
    compute_layout(m.tiles.len(), m.tools.len(), m.rows)
}

fn hit_rect(m: &MgrState, hit: Hit) -> Option<RECT> {
    let lay = state_layout(m);
    match hit {
        Hit::Tile(i) => lay.tiles.get(i).copied(),
        Hit::Tool(i) => lay.tools.get(i).copied(),
        Hit::StartExplorer => Some(lay.explorer_btn),
        Hit::RestartShell => Some(lay.restart_btn),
        Hit::ExitShell => Some(lay.exit_btn),
        Hit::None => None,
    }
}

fn nav_hits(m: &MgrState) -> Vec<Hit> {
    let mut v = Vec::with_capacity(m.tiles.len() + m.tools.len() + 3);
    for i in 0..m.tiles.len() {
        v.push(Hit::Tile(i));
    }
    for i in 0..m.tools.len() {
        v.push(Hit::Tool(i));
    }
    v.push(Hit::StartExplorer);
    v.push(Hit::RestartShell);
    v.push(Hit::ExitShell);
    v
}

fn tip_for(m: &MgrState, hit: Hit) -> Option<String> {
    match hit {
        Hit::Tile(i) => {
            let it = m.tiles.get(i)?;
            let label = it.label.trim();
            if label.is_empty() {
                None
            } else {
                let total = label.chars().count();
                let mut s: String = label.chars().take(52).collect();
                if total > 52 {
                    s.push('\u{2026}');
                }
                Some(s)
            }
        }
        Hit::Tool(i) => m.tools.get(i).map(|&ti| ALL_TOOLS[ti].tip.to_string()),
        Hit::StartExplorer => Some("Launch Explorer".to_string()),
        Hit::RestartShell => Some(if m.confirm == Some(Hit::RestartShell) {
            "Click again to confirm restart".to_string()
        } else {
            "Restart shell".to_string()
        }),
        Hit::ExitShell => Some(if m.confirm == Some(Hit::ExitShell) {
            "Click again to confirm exit".to_string()
        } else {
            "Exit shell".to_string()
        }),
        Hit::None => None,
    }
}

// ---------------------------------------------------------------------------
// Tooltip window
// ---------------------------------------------------------------------------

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

unsafe fn draw_txt(dc: HDC, txt: &str, r: &RECT, font: HFONT, col: u32, flags: u32) {
    let mut rc = *r;
    let w = wide(txt);
    let of = SelectObject(dc, font as HGDIOBJ);
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, col);
    DrawTextW(dc, w.as_ptr(), w.len() as i32 - 1, &mut rc, flags | DT_NOPREFIX);
    SelectObject(dc, of);
}

unsafe fn text_width_px(text: &str, px: i32, weight: i32, face: &str) -> i32 {
    let f = make_font(px, weight, face);
    let dc = GetDC(null_mut());
    if dc.is_null() {
        DeleteObject(f as HGDIOBJ);
        return 0;
    }
    let of = SelectObject(dc, f as HGDIOBJ);
    let w = wide(text);
    let mut sz: SIZE = std::mem::zeroed();
    GetTextExtentPoint32W(dc, w.as_ptr(), w.len() as i32 - 1, &mut sz);
    SelectObject(dc, of);
    DeleteObject(f as HGDIOBJ);
    ReleaseDC(null_mut(), dc);
    sz.cx
}

unsafe fn paint_tip(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() {
        return;
    }
    let (text, w, h) = TIP.with(|t| {
        let t = t.borrow();
        (t.text.clone(), t.w, t.h)
    });
    if w <= 0 || h <= 0 {
        EndPaint(hwnd, &ps);
        return;
    }
    let Some(mut canvas) = Canvas::new(w, h) else {
        EndPaint(hwnd, &ps);
        return;
    };
    let dc = canvas.dc;
    let full = RECT { left: 0, top: 0, right: w, bottom: h };
    canvas.blend_round_rect(&full, 6, rgb(12, 20, 32), 0.97);
    let f = make_font(12, 400, "Segoe UI");
    draw_txt(dc, &text, &full, f, rgb(232, 240, 250), DT_SINGLELINE | DT_VCENTER | DT_CENTER);
    DeleteObject(f as HGDIOBJ);
    canvas.stroke_round_rect_aa(&full, 6, rgb(150, 174, 196), 0.35);
    BitBlt(hdc, 0, 0, w, h, dc, 0, 0, SRCCOPY);
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn tip_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint_tip(hwnd);
            0
        }
        WM_NCHITTEST => HTTRANSPARENT as LRESULT,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn ensure_tip_hwnd() -> HWND {
    let existing = MGR.with(|m| m.borrow().tip_hwnd);
    if !existing.is_null() {
        return existing;
    }
    let hinst = GetModuleHandleW(null_mut());
    let cls = wide("FerrumTrayTip");
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(tip_wnd_proc),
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
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE,
        cls.as_ptr(),
        wide("Ferrum Tray Tooltip").as_ptr(),
        WS_POPUP,
        0,
        0,
        10,
        10,
        null_mut(),
        null_mut(),
        hinst,
        null_mut(),
    );
    if !hwnd.is_null() {
        MGR.with(|m| m.borrow_mut().tip_hwnd = hwnd);
    }
    hwnd
}

unsafe fn hide_tip_now() {
    let (th, shown) = MGR.with(|m| {
        let mut m = m.borrow_mut();
        let th = m.tip_hwnd;
        let shown = m.tip_shown;
        m.tip_shown = false;
        (th, shown)
    });
    if shown && !th.is_null() {
        ShowWindow(th, SW_HIDE);
    }
}

unsafe fn tip_tick() {
    let (hover, tip_since, tip_shown, dragging) = MGR.with(|m| {
        let m = m.borrow();
        (m.hover, m.tip_since, m.tip_shown, m.drag.is_some())
    });
    let ready = tip_since
        .map(|t| t.elapsed().as_millis() >= TIP_DELAY_MS)
        .unwrap_or(false);
    if hover == Hit::None || dragging || !ready {
        if tip_shown {
            hide_tip_now();
        }
        return;
    }
    if tip_shown {
        return;
    }
    let payload = MGR.with(|m| {
        let mm = m.borrow();
        let txt = tip_for(&mm, hover)?;
        let rect = hit_rect(&mm, hover)?;
        Some((txt, rect, mm.work))
    });
    let Some((txt, local_rect, work)) = payload else {
        return;
    };
    let panel = MGR.with(|m| m.borrow().hwnd);
    let mut wr: RECT = std::mem::zeroed();
    GetWindowRect(panel, &mut wr);
    let rect = RECT {
        left: local_rect.left + wr.left,
        top: local_rect.top + wr.top,
        right: local_rect.right + wr.left,
        bottom: local_rect.bottom + wr.top,
    };
    let tw = (text_width_px(&txt, 12, 400, "Segoe UI") + 18).max(36);
    let th = 24;
    let cx = (rect.left + rect.right) / 2;
    let wx = (cx - tw / 2).clamp(work.left + 8, (work.right - tw - 8).max(work.left + 8));
    let mut wy = rect.bottom + 6;
    if wy + th > work.bottom - 8 {
        wy = rect.top - th - 6;
    }
    let existing = MGR.with(|m| m.borrow().tip_hwnd);
    let tip_hwnd = if existing.is_null() { ensure_tip_hwnd() } else { existing };
    if tip_hwnd.is_null() {
        return;
    }
    TIP.with(|t| {
        let mut t = t.borrow_mut();
        t.text = txt;
        t.w = tw;
        t.h = th;
    });
    SetWindowPos(
        tip_hwnd,
        HWND_TOPMOST,
        wx,
        wy,
        tw,
        th,
        SWP_NOACTIVATE | SWP_SHOWWINDOW,
    );
    InvalidateRect(tip_hwnd, null_mut(), FALSE);
    MGR.with(|m| m.borrow_mut().tip_shown = true);
}

// ---------------------------------------------------------------------------
// Window
// ---------------------------------------------------------------------------

unsafe fn ensure_window() -> HWND {
    let existing = MGR.with(|m| m.borrow().hwnd);
    if !existing.is_null() {
        return existing;
    }
    let hinst = GetModuleHandleW(null_mut());
    let cls = wide("FerrumTrayManager");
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
    let init_h = layout_metrics(2).4;
    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
        cls.as_ptr(),
        wide("Ferrum Tray").as_ptr(),
        WS_POPUP,
        0,
        0,
        MGR_W,
        init_h,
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
        let bcol: u32 = 0xFFFF_FFFE; // DWMWA_COLOR_NONE
        let _ = DwmSetWindowAttribute(
            hwnd,
            34,
            &bcol as *const u32 as *const core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        );
        SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
        MGR.with(|m| m.borrow_mut().hwnd = hwnd);
    }
    hwnd
}

pub unsafe fn is_visible() -> bool {
    VISIBLE.load(Ordering::SeqCst)
}

pub unsafe fn hide() {
    SUPPRESS_DEACTIVATE.store(false, Ordering::SeqCst);
    WATCH_POPUP.store(0, Ordering::SeqCst);
    if !VISIBLE.swap(false, Ordering::SeqCst) {
        return;
    }
    hide_tip_now();
    MGR.with(|m| {
        let mut m = m.borrow_mut();
        m.confirm = None;
        m.confirm_since = None;
        m.press = None;
        m.drag = None;
        m.hover = Hit::None;
        m.tip_since = None;
        m.anim_start = None;
        m.focus_visible = false;
    });
    if let Ok(mut s) = UI_SNAP.lock() {
        s.elems.clear();
        s.focus_idx = None;
    }
    let hwnd = MGR.with(|m| m.borrow().hwnd);
    if !hwnd.is_null() {
        KillTimer(hwnd, TIMER_RIGHT_POPUP);
        KillTimer(hwnd, TIMER_TICK);
        ShowWindow(hwnd, SW_HIDE);
    }
}

fn exe_basename_lower(path: &str) -> String {
    path.rsplit(['\\', '/'])
        .next()
        .unwrap_or(path)
        .trim()
        .to_ascii_lowercase()
}

pub unsafe fn show_at(chevron_cx: i32, anchor_top: i32, work: RECT) {
    let mut items = with_state(|st| {
        let mut items: Vec<TileData> = Vec::with_capacity(GRID_SLOTS);
        let tray_bases: Vec<String> = st
            .tray_apps
            .iter()
            .map(|a| exe_basename_lower(&a.exe))
            .collect();
        for app in &st.tray_apps {
            if items.len() >= GRID_SLOTS {
                break;
            }
            items.push(TileData {
                icon: app.icon.clone(),
                label: app.name.clone(),
                key: exe_basename_lower(&app.exe),
                action: TileAction::TrayApp(app.exe.clone()),
                group_count: 1,
            });
        }
        for t in &st.tasks {
            if items.len() >= GRID_SLOTS {
                break;
            }
            if t.hwnd.is_null() || IsWindow(t.hwnd) == 0 {
                continue;
            }
            let base = exe_basename_lower(&t.path);
            if !base.is_empty() && tray_bases.iter().any(|b| *b == base) {
                continue;
            }
            let title = if t.title.trim().is_empty() {
                std::path::Path::new(&t.path)
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "App".to_string())
            } else {
                t.title.clone()
            };
            let key = if base.is_empty() {
                title.trim().to_ascii_lowercase()
            } else {
                base
            };
            items.push(TileData {
                icon: t.icon.clone(),
                label: title,
                key,
                action: TileAction::Window(t.hwnd),
                group_count: 1,
            });
        }
        items
    });

    // Stable persisted ordering (tiles reordered by drag are remembered).
    let order = load_order();
    if !order.is_empty() {
        items.sort_by_key(|it| order.iter().position(|k| k == &it.key).unwrap_or(usize::MAX));
    }
    // Group counts for multi-window badges.
    for i in 0..items.len() {
        let key = items[i].key.clone();
        if key.is_empty() {
            items[i].group_count = 1;
        } else {
            items[i].group_count = items.iter().filter(|t| t.key == key).count().max(1);
        }
    }

    let tools = load_tool_indices();
    let rows = (items.len() + COLS - 1) / COLS;
    let height = layout_metrics(rows).4;

    let hwnd = ensure_window();
    if hwnd.is_null() {
        return;
    }
    let focus0 = items
        .first()
        .map(|_| Hit::Tile(0))
        .or_else(|| if tools.is_empty() { None } else { Some(Hit::Tool(0)) });

    MGR.with(|m| {
        let mut m = m.borrow_mut();
        m.tiles = items;
        m.tools = tools;
        m.rows = rows;
        m.height = height;
        m.work = work;
        m.hover = Hit::None;
        m.focus = focus0;
        m.focus_visible = false;
        m.confirm = None;
        m.confirm_since = None;
        m.press = None;
        m.drag = None;
        m.tip_since = None;
        m.tip_shown = false;
    });
    hide_tip_now();

    let x = (chevron_cx - MGR_W / 2).clamp(work.left + 8, (work.right - MGR_W - 8).max(work.left + 8));
    let y = (anchor_top - height - 20).max(work.top + 8);
    KillTimer(hwnd, TIMER_RIGHT_POPUP);
    WATCH_POPUP.store(0, Ordering::SeqCst);
    SUPPRESS_DEACTIVATE.store(false, Ordering::SeqCst);
    VISIBLE.store(true, Ordering::SeqCst);
    let start_y = y + 6;
    MGR.with(|m| {
        let mut m = m.borrow_mut();
        m.anim_start = Some(Instant::now());
        m.anim_x = x;
        m.anim_to_y = y;
    });
    SetLayeredWindowAttributes(hwnd, 0, 26, LWA_ALPHA);
    SetWindowPos(hwnd, HWND_TOPMOST, x, start_y, MGR_W, height, SWP_SHOWWINDOW);
    SetForegroundWindow(hwnd);
    SetTimer(hwnd, TIMER_TICK, 16, None);
    InvalidateRect(hwnd, null_mut(), FALSE);
    sync_uia(hwnd);
}

// ---------------------------------------------------------------------------
// Paint
// ---------------------------------------------------------------------------

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() {
        return;
    }
    let height = MGR.with(|m| m.borrow().height);
    let Some(mut canvas) = Canvas::new(MGR_W, height) else {
        EndPaint(hwnd, &ps);
        return;
    };
    let dc = canvas.dc;
    let full = RECT {
        left: 0,
        top: 0,
        right: MGR_W,
        bottom: height,
    };

    let bg = rgb(24, 38, 55);
    let tile_bg = rgb(35, 50, 70);
    let tile_active = rgb(42, 61, 86);
    let tile_hov = rgb(47, 65, 90);
    let text_sec = rgb(184, 198, 216);
    let accent = rgb(56, 189, 248);
    let accent_soft = rgb(125, 211, 252);
    let border_col = rgb(150, 174, 196);
    let danger = rgb(248, 113, 113);

    canvas.blend_round_rect(&full, 8, bg, 1.0);

    let f_title = make_font(14, 700, "Segoe UI Variable Display");
    let f_tool = make_font(15, 400, "Segoe Fluent Icons");
    let f_btn = make_font(13, 400, "Segoe Fluent Icons");
    let f_badge = make_font(9, 700, "Segoe UI");

    MGR.with(|m| {
        let m = m.borrow();
        let lay = state_layout(&m);
        let fg = GetForegroundWindow();

        // ---- Tray apps + running windows
        for (slot, rr) in lay.tiles.iter().enumerate() {
            let Some(item) = m.tiles.get(slot) else {
                continue;
            };
            let hov = m.hover == Hit::Tile(slot);
            let focused = m.focus_visible && m.focus == Some(Hit::Tile(slot));
            let active = match item.action {
                TileAction::Window(h) => h == fg,
                TileAction::TrayApp(_) => false,
            };
            let drag_target = m.drag.map(|d| d.target == slot).unwrap_or(false);
            let fill = if hov || focused {
                tile_hov
            } else if active {
                tile_active
            } else {
                tile_bg
            };
            canvas.blend_round_rect(rr, 8, fill, 1.0);
            if focused {
                canvas.stroke_round_rect_aa(rr, 8, accent_soft, 0.95);
            } else if hov || drag_target {
                canvas.stroke_round_rect_aa(rr, 8, accent, 0.75);
            } else if active {
                canvas.stroke_round_rect_aa(rr, 8, accent, 0.55);
            } else {
                canvas.stroke_round_rect_aa(rr, 8, border_col, 0.32);
            }
            if let Some(icon) = &item.icon {
                let s = 20;
                let pixels = icon.bitmap(s);
                canvas.blend_icon(
                    &pixels,
                    s,
                    rr.left + (TILE - s) / 2,
                    rr.top + (TILE - s) / 2,
                );
            } else {
                let label: String = item
                    .label
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_else(|| "?".to_string());
                draw_txt(
                    dc,
                    &label,
                    rr,
                    f_title,
                    text_sec,
                    DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                );
            }
            if item.group_count > 1 {
                let badge = RECT {
                    left: rr.right - 13,
                    top: rr.top + 2,
                    right: rr.right - 1,
                    bottom: rr.top + 14,
                };
                canvas.blend_round_rect(&badge, 6, accent, 0.95);
                let txt = if item.group_count > 9 {
                    "9+".to_string()
                } else {
                    item.group_count.to_string()
                };
                draw_txt(
                    dc,
                    &txt,
                    &badge,
                    f_badge,
                    rgb(8, 16, 26),
                    DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                );
            }
        }

        if lay.has_grid {
            canvas.blend_hline(PAD, MGR_W - PAD, lay.div2_y, border_col, 0.16);
        }

        // ---- Quick Tools tile row
        for (i, rr) in lay.tools.iter().enumerate() {
            let Some(&ti) = m.tools.get(i) else {
                continue;
            };
            let hov = m.hover == Hit::Tool(i);
            let focused = m.focus_visible && m.focus == Some(Hit::Tool(i));
            canvas.blend_round_rect(rr, 8, if hov || focused { tile_hov } else { tile_bg }, 1.0);
            if focused {
                canvas.stroke_round_rect_aa(rr, 8, accent_soft, 0.95);
            } else if hov {
                canvas.stroke_round_rect_aa(rr, 8, accent, 0.66);
            } else {
                canvas.stroke_round_rect_aa(rr, 8, border_col, 0.32);
            }
            draw_txt(
                dc,
                ALL_TOOLS[ti].glyph,
                rr,
                f_tool,
                if hov || focused { rgb(186, 230, 253) } else { accent_soft },
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
        }

        canvas.blend_hline(PAD, MGR_W - PAD, lay.div3_y, border_col, 0.16);

        // ---- Bottom actions: Explorer pill, Restart, Exit
        let exp_hov = m.hover == Hit::StartExplorer;
        let exp_foc = m.focus_visible && m.focus == Some(Hit::StartExplorer);
        canvas.blend_round_rect(
            &lay.explorer_btn,
            7,
            if exp_hov || exp_foc {
                rgb(40, 84, 130)
            } else {
                rgb(31, 62, 100)
            },
            1.0,
        );
        canvas.blend_round_rect(&lay.explorer_btn, 7, rgb(86, 58, 142), 0.20);
        canvas.stroke_round_rect_aa(
            &lay.explorer_btn,
            7,
            if exp_foc { accent_soft } else { accent },
            if exp_hov || exp_foc { 0.95 } else { 0.78 },
        );
        draw_txt(
            dc,
            "\u{E8B7}",
            &lay.explorer_btn,
            f_btn,
            if exp_hov || exp_foc {
                rgb(224, 242, 254)
            } else {
                rgb(186, 230, 253)
            },
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );

        let rs_armed = m.confirm == Some(Hit::RestartShell);
        let rs_hov = m.hover == Hit::RestartShell;
        let rs_foc = m.focus_visible && m.focus == Some(Hit::RestartShell);
        canvas.blend_round_rect(
            &lay.restart_btn,
            7,
            if rs_armed {
                rgb(120, 66, 32)
            } else if rs_hov || rs_foc {
                tile_hov
            } else {
                tile_bg
            },
            1.0,
        );
        if rs_armed {
            canvas.stroke_round_rect_aa(&lay.restart_btn, 7, rgb(251, 146, 60), 0.95);
        } else {
            canvas.stroke_round_rect_aa(
                &lay.restart_btn,
                7,
                if rs_foc { accent_soft } else if rs_hov { accent } else { border_col },
                if rs_hov || rs_foc { 0.66 } else { 0.32 },
            );
        }
        draw_txt(
            dc,
            "\u{E72C}",
            &lay.restart_btn,
            f_btn,
            if rs_armed {
                rgb(255, 214, 170)
            } else if rs_hov || rs_foc {
                accent_soft
            } else {
                accent
            },
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );

        let ex_armed = m.confirm == Some(Hit::ExitShell);
        let ex_hov = m.hover == Hit::ExitShell;
        let ex_foc = m.focus_visible && m.focus == Some(Hit::ExitShell);
        canvas.blend_round_rect(
            &lay.exit_btn,
            7,
            if ex_armed {
                rgb(150, 42, 50)
            } else if ex_hov || ex_foc {
                rgb(96, 36, 44)
            } else {
                rgb(52, 30, 38)
            },
            1.0,
        );
        canvas.stroke_round_rect_aa(
            &lay.exit_btn,
            7,
            if ex_armed {
                rgb(255, 140, 140)
            } else if ex_foc {
                accent_soft
            } else if ex_hov {
                CLOSE_RED
            } else {
                rgb(180, 70, 70)
            },
            if ex_armed || ex_hov || ex_foc { 0.95 } else { 0.55 },
        );
        draw_txt(
            dc,
            "\u{E7E8}",
            &lay.exit_btn,
            f_btn,
            if ex_armed {
                rgb(255, 220, 220)
            } else {
                danger
            },
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );
    });

    canvas.stroke_round_rect_aa(&full, 8, border_col, 0.38);

    BitBlt(hdc, 0, 0, MGR_W, height, dc, 0, 0, SRCCOPY);
    for f in [f_title, f_tool, f_btn, f_badge] {
        DeleteObject(f as HGDIOBJ);
    }
    sync_uia(hwnd);
    EndPaint(hwnd, &ps);
}

// ---------------------------------------------------------------------------
// Hit testing + interactions
// ---------------------------------------------------------------------------

fn hit_test(m: &MgrState, x: i32, y: i32) -> Hit {
    let lay = state_layout(m);
    for slot in 0..m.tiles.len().min(lay.tiles.len()) {
        if pt_in(&lay.tiles[slot], x, y) {
            return Hit::Tile(slot);
        }
    }
    for (i, rr) in lay.tools.iter().enumerate() {
        if pt_in(rr, x, y) {
            return Hit::Tool(i);
        }
    }
    if pt_in(&lay.explorer_btn, x, y) {
        return Hit::StartExplorer;
    }
    if pt_in(&lay.restart_btn, x, y) {
        return Hit::RestartShell;
    }
    if pt_in(&lay.exit_btn, x, y) {
        return Hit::ExitShell;
    }
    Hit::None
}

unsafe fn update_hover(hwnd: HWND, nh: Hit) {
    let (changed, was_focus_vis) = MGR.with(|m| {
        let mut m = m.borrow_mut();
        let was = m.focus_visible;
        m.focus_visible = false;
        if m.hover != nh {
            m.hover = nh;
            m.tip_since = Some(Instant::now());
            (true, was)
        } else {
            (false, was)
        }
    });
    if changed || was_focus_vis {
        if changed {
            hide_tip_now();
        }
        InvalidateRect(hwnd, null_mut(), FALSE);
    }
}

unsafe fn launch_sibling(name: &str) {
    if let Some(p) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(name)))
        .filter(|p| p.exists())
    {
        let _ = std::process::Command::new(p).spawn();
    }
}

unsafe fn activate_confirmable(hwnd: HWND, hit: Hit) {
    let armed = MGR.with(|m| m.borrow().confirm == Some(hit));
    if !armed {
        MGR.with(|m| {
            let mut m = m.borrow_mut();
            m.confirm = Some(hit);
            m.confirm_since = Some(Instant::now());
            m.tip_shown = false;
            m.tip_since = Some(Instant::now());
        });
        hide_tip_now();
        InvalidateRect(hwnd, null_mut(), FALSE);
        sync_uia(hwnd);
        return;
    }
    MGR.with(|m| {
        let mut m = m.borrow_mut();
        m.confirm = None;
        m.confirm_since = None;
    });
    match hit {
        Hit::RestartShell => {
            crate::diag::log_line("tray_mgr", "Restart Shell clicked");
            hide();
            if let Ok(exe) = std::env::current_exe() {
                let _ = std::process::Command::new(exe).spawn();
            }
            PostQuitMessage(0);
        }
        Hit::ExitShell => {
            crate::diag::log_line("tray_mgr", "Exit Shell clicked");
            hide();
            PostQuitMessage(0);
        }
        _ => {}
    }
}

unsafe fn perform_hit(hwnd: HWND, hit: Hit) {
    match hit {
        Hit::Tile(i) => {
            let action = MGR.with(|m| m.borrow().tiles.get(i).map(|t| t.action.clone()));
            if let Some(TileAction::TrayApp(exe)) = &action {
                crate::tray_apps::grant_foreground(exe);
            }
            hide();
            match action {
                Some(TileAction::TrayApp(exe)) => crate::tray_apps::invoke(&exe, false),
                Some(TileAction::Window(target)) => {
                    if IsWindow(target) != 0 {
                        if IsIconic(target) != 0 {
                            ShowWindow(target, SW_RESTORE);
                        }
                        SetForegroundWindow(target);
                    }
                }
                None => {}
            }
        }
        Hit::Tool(idx) => {
            let id = MGR.with(|m| {
                m.borrow()
                    .tools
                    .get(idx)
                    .map(|&ti| ALL_TOOLS[ti].id)
                    .unwrap_or("")
            });
            hide();
            match id {
                "snip" => {
                    let ctrl = FindWindowW(wide("TaskbarRustController").as_ptr(), null_mut());
                    if !ctrl.is_null() {
                        PostMessageW(ctrl, crate::winkey::WM_WINKEY_SNIP, 0, 0);
                    }
                }
                "files" => crate::launch_winrust_explorer(),
                "tasks" => launch_sibling("winrust-taskmgr.exe"),
                "cleaner" => launch_sibling("winrust-cleaner.exe"),
                "settings" => crate::util::open_uri("ms-settings:personalization"),
                _ => {}
            }
        }
        Hit::StartExplorer => {
            hide();
            let _ = std::process::Command::new("explorer.exe").spawn();
        }
        Hit::RestartShell | Hit::ExitShell => {
            activate_confirmable(hwnd, hit);
        }
        Hit::None => {}
    }
}

// ---------------------------------------------------------------------------
// Timers
// ---------------------------------------------------------------------------

unsafe fn anim_tick(hwnd: HWND) {
    let info = MGR.with(|m| {
        let mut m = m.borrow_mut();
        if let Some(st) = m.anim_start {
            let t = st.elapsed().as_millis() as f32 / ANIM_MS as f32;
            if t >= 1.0 {
                m.anim_start = None;
                Some((None, m.anim_x, m.anim_to_y))
            } else {
                let alpha = (26.0 + 229.0 * t).round().clamp(0.0, 255.0) as u8;
                let y = m.anim_to_y + ((1.0 - t) * 6.0).round() as i32;
                Some((Some(alpha), m.anim_x, y))
            }
        } else {
            None
        }
    });
    if let Some((alpha, x, y)) = info {
        let a = alpha.unwrap_or(255);
        SetLayeredWindowAttributes(hwnd, 0, a, LWA_ALPHA);
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

unsafe fn confirm_tick(hwnd: HWND) {
    let expired = MGR.with(|m| {
        let mut m = m.borrow_mut();
        if let (Some(c), Some(s)) = (m.confirm, m.confirm_since) {
            if s.elapsed().as_millis() > CONFIRM_MS {
                m.confirm = None;
                m.confirm_since = None;
                if m.hover == c {
                    m.tip_shown = false;
                    m.tip_since = Some(Instant::now());
                }
                return true;
            }
        }
        false
    });
    if expired {
        hide_tip_now();
        InvalidateRect(hwnd, null_mut(), FALSE);
    }
}

unsafe fn tick(hwnd: HWND) {
    anim_tick(hwnd);
    confirm_tick(hwnd);
    tip_tick();
}

// ---------------------------------------------------------------------------
// UI Automation provider (accessibility: per-tile / tool / action elements)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct UiElem {
    name: String,
    aid: String,
    rect: [i32; 4], // local rect: left, top, width, height
    focused: bool,
}

struct UiSnap {
    hwnd: isize,
    elems: Vec<UiElem>,
    focus_idx: Option<usize>,
}

static UI_SNAP: Mutex<UiSnap> = Mutex::new(UiSnap {
    hwnd: 0,
    elems: Vec::new(),
    focus_idx: None,
});


unsafe fn sync_uia(hwnd: HWND) {
    let (elems, focus_idx) = MGR.with(|m| -> (Vec<UiElem>, Option<usize>) {
        let m = m.borrow();
        if !VISIBLE.load(Ordering::SeqCst) {
            return (Vec::new(), None);
        }
        let lay = state_layout(&m);
        let mut elems: Vec<UiElem> = Vec::new();
        for i in 0..m.tiles.len().min(lay.tiles.len()) {
            let rr = lay.tiles[i];
            let raw = m.tiles[i].label.trim();
            let name = if raw.is_empty() { "App".to_string() } else { raw.to_string() };
            elems.push(UiElem {
                name,
                aid: format!("tray.tile.{}", i + 1),
                rect: [rr.left, rr.top, rr.right - rr.left, rr.bottom - rr.top],
                focused: false,
            });
        }
        for i in 0..m.tools.len().min(lay.tools.len()) {
            let ti = m.tools[i];
            let rr = lay.tools[i];
            elems.push(UiElem {
                name: ALL_TOOLS[ti].tip.to_string(),
                aid: format!("tray.tool.{}", ALL_TOOLS[ti].id),
                rect: [rr.left, rr.top, rr.right - rr.left, rr.bottom - rr.top],
                focused: false,
            });
        }
        let r1 = lay.explorer_btn;
        elems.push(UiElem {
            name: "Launch Explorer".to_string(),
            aid: "tray.action.explorer".to_string(),
            rect: [r1.left, r1.top, r1.right - r1.left, r1.bottom - r1.top],
            focused: false,
        });
        let r2 = lay.restart_btn;
        elems.push(UiElem {
            name: if m.confirm == Some(Hit::RestartShell) {
                "Click again to confirm restart".to_string()
            } else {
                "Restart shell".to_string()
            },
            aid: "tray.action.restart".to_string(),
            rect: [r2.left, r2.top, r2.right - r2.left, r2.bottom - r2.top],
            focused: false,
        });
        let r3 = lay.exit_btn;
        elems.push(UiElem {
            name: if m.confirm == Some(Hit::ExitShell) {
                "Click again to confirm exit".to_string()
            } else {
                "Exit shell".to_string()
            },
            aid: "tray.action.exit".to_string(),
            rect: [r3.left, r3.top, r3.right - r3.left, r3.bottom - r3.top],
            focused: false,
        });
        let focus_idx = if m.focus_visible {
            m.focus.and_then(|f| nav_hits(&m).iter().position(|&h| h == f))
        } else {
            None
        };
        if let Some(fi) = focus_idx {
            if let Some(e) = elems.get_mut(fi) {
                e.focused = true;
            }
        }
        (elems, focus_idx)
    });
    if let Ok(mut s) = UI_SNAP.lock() {
        s.hwnd = hwnd as isize;
        s.elems = elems;
        s.focus_idx = focus_idx;
    }
}

const UIA_S_OK: HRESULT = 0;
const UIA_E_NOINTERFACE: HRESULT = 0x8000_4002u32 as i32;
const UIA_E_POINTER: HRESULT = 0x8000_4003u32 as i32;
const UIA_E_FAIL: HRESULT = 0x8000_4005u32 as i32;

const IID_IUNKNOWN: GUID = GUID {
    data1: 0,
    data2: 0,
    data3: 0,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};
const IID_SIMPLE: GUID = GUID {
    data1: 0xd6dd_68d1,
    data2: 0x86fd,
    data3: 0x4332,
    data4: [0x86, 0x66, 0x9a, 0xbe, 0xde, 0xa2, 0xd2, 0x4c],
};
const IID_FRAGMENT: GUID = GUID {
    data1: 0xf706_3da8,
    data2: 0x8359,
    data3: 0x439c,
    data4: [0x92, 0x97, 0xbb, 0xc5, 0x29, 0x9a, 0x7d, 0x87],
};
const IID_ROOT: GUID = GUID {
    data1: 0x620c_e2a5,
    data2: 0xab8f,
    data3: 0x40a9,
    data4: [0x86, 0xcb, 0xde, 0x3c, 0x75, 0x59, 0x9b, 0x58],
};

#[repr(C)]
struct ProviderObj {
    vtbl_simple: *const c_void,
    vtbl_fragment: *const c_void,
    vtbl_root: *const c_void,
    refcount: i32,
    index: i32,
}

#[repr(C)]
struct SimpleVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_provider_options: unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT,
    get_pattern_provider: unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> HRESULT,
    get_property_value: unsafe extern "system" fn(*mut c_void, i32, *mut c_void) -> HRESULT,
    get_host_raw_element_provider: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
}

#[repr(C)]
struct FragmentVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    navigate: unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> HRESULT,
    get_runtime_id: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    get_bounding_rectangle: unsafe extern "system" fn(*mut c_void, *mut f64) -> HRESULT,
    get_embedded_fragment_roots: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    set_focus: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    get_fragment_root: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
}

#[repr(C)]
struct RootVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    element_provider_from_point: unsafe extern "system" fn(*mut c_void, f64, f64, *mut *mut c_void) -> HRESULT,
    get_focus: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
}

unsafe fn guid_is(g: &GUID, want: &GUID) -> bool {
    g.data1 == want.data1
        && g.data2 == want.data2
        && g.data3 == want.data3
        && g.data4 == want.data4
}

unsafe fn new_provider(index: i32) -> *mut ProviderObj {
    let obj = Box::new(ProviderObj {
        vtbl_simple: &SIMPLE_VTBL as *const SimpleVtbl as *const c_void,
        vtbl_fragment: &FRAGMENT_VTBL as *const FragmentVtbl as *const c_void,
        vtbl_root: &ROOT_VTBL as *const RootVtbl as *const c_void,
        refcount: if index < 0 { 1000 } else { 1 },
        index,
    });
    Box::into_raw(obj)
}

unsafe fn addref_impl(base: *mut ProviderObj) -> u32 {
    if base.is_null() {
        return 0;
    }
    let o = &mut *base;
    o.refcount = o.refcount.saturating_add(1);
    o.refcount as u32
}

unsafe fn release_impl(base: *mut ProviderObj) -> u32 {
    if base.is_null() {
        return 0;
    }
    let o = &mut *base;
    if o.refcount <= 0 {
        return 0;
    }
    o.refcount -= 1;
    if o.refcount == 0 {
        let ptr = base;
        drop(Box::from_raw(ptr));
        return 0;
    }
    o.refcount as u32
}

unsafe fn qi_impl(base: *mut ProviderObj, iid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return UIA_E_POINTER;
    }
    *ppv = null_mut();
    if base.is_null() || iid.is_null() {
        return UIA_E_POINTER;
    }
    let g = &*iid;
    let o = &*base;
    if guid_is(g, &IID_IUNKNOWN) || guid_is(g, &IID_SIMPLE) {
        *ppv = base as *mut c_void;
        addref_impl(base);
        UIA_S_OK
    } else if guid_is(g, &IID_FRAGMENT) {
        *ppv = (base as *mut u8).add(8) as *mut c_void;
        addref_impl(base);
        UIA_S_OK
    } else if guid_is(g, &IID_ROOT) && o.index < 0 {
        *ppv = (base as *mut u8).add(16) as *mut c_void;
        addref_impl(base);
        UIA_S_OK
    } else {
        UIA_E_NOINTERFACE
    }
}

unsafe fn snap_clone() -> Option<(isize, Vec<UiElem>, Option<usize>)> {
    let s = UI_SNAP.lock().ok()?;
    Some((s.hwnd, s.elems.clone(), s.focus_idx))
}

const VAR_SIZE: usize = if cfg!(target_pointer_width = "64") { 24 } else { 16 };

unsafe fn var_zero(out: *mut c_void) {
    std::ptr::write_bytes(out as *mut u8, 0, VAR_SIZE);
}

unsafe fn var_set_i4(out: *mut c_void, v: i32) {
    var_zero(out);
    *(out as *mut u16) = 3; // VT_I4
    *((out as *mut u8).add(8) as *mut i32) = v;
}

unsafe fn var_set_bool(out: *mut c_void, v: bool) {
    var_zero(out);
    *(out as *mut u16) = 11; // VT_BOOL
    *((out as *mut u8).add(8) as *mut i16) = if v { -1 } else { 0 };
}

unsafe fn var_set_bstr(out: *mut c_void, s: &str) {
    var_zero(out);
    *(out as *mut u16) = 8; // VT_BSTR
    let w = wide(s);
    let b = SysAllocString(w.as_ptr());
    *((out as *mut u8).add(8) as *mut *mut u16) = b;
}

unsafe fn var_set_rect(out: *mut c_void, l: f64, t: f64, w: f64, h: f64) {
    var_zero(out);
    *(out as *mut u16) = 0x2000 | 5; // VT_ARRAY | VT_R8
    let psa = SafeArrayCreateVector(5, 0, 4);
    if psa.is_null() {
        return;
    }
    let vals = [l, t, w, h];
    for i in 0..4usize {
        let idx = i as i32;
        SafeArrayPutElement(psa, &idx, &vals[i] as *const f64 as *const c_void);
    }
    *((out as *mut u8).add(8) as *mut *mut c_void) = psa;
}

unsafe fn get_property_impl(base: *mut ProviderObj, prop: i32, out: *mut c_void) -> HRESULT {
    if out.is_null() || base.is_null() {
        return UIA_E_POINTER;
    }
    var_zero(out);
    let o = &*base;
    let Some((hwnd_i, elems, _fidx)) = snap_clone() else {
        return UIA_E_FAIL;
    };
    let elem = if o.index >= 0 { elems.get(o.index as usize) } else { None };
    match prop {
        30001 => {
            // BoundingRectangle
            let hwnd = hwnd_i as HWND;
            let mut wr: RECT = std::mem::zeroed();
            let ok = !hwnd.is_null() && GetWindowRect(hwnd, &mut wr) != 0;
            if !ok {
                return UIA_S_OK;
            }
            if let Some(e) = elem {
                var_set_rect(
                    out,
                    (wr.left + e.rect[0]) as f64,
                    (wr.top + e.rect[1]) as f64,
                    e.rect[2] as f64,
                    e.rect[3] as f64,
                );
            } else {
                var_set_rect(
                    out,
                    wr.left as f64,
                    wr.top as f64,
                    (wr.right - wr.left) as f64,
                    (wr.bottom - wr.top) as f64,
                );
            }
        }
        30003 => {
            // ControlType: Button for children, Window for panel root
            var_set_i4(out, if o.index < 0 { 50032 } else { 50000 });
        }
        30005 => {
            // Name
            if o.index < 0 {
                var_set_bstr(out, "Ferrum Tray");
            } else if let Some(e) = elem {
                var_set_bstr(out, &e.name);
            }
        }
        30008 => {
            // HasKeyboardFocus
            let f = elem.map(|e| e.focused).unwrap_or(false);
            var_set_bool(out, f);
        }
        30009 => {
            // IsKeyboardFocusable
            var_set_bool(out, o.index >= 0);
        }
        30010 => {
            // IsEnabled
            var_set_bool(out, true);
        }
        30011 => {
            // AutomationId
            if o.index < 0 {
                var_set_bstr(out, "tray.panel");
            } else if let Some(e) = elem {
                var_set_bstr(out, &e.aid);
            }
        }
        30016 | 30017 => {
            // IsControlElement / IsContentElement
            var_set_bool(out, true);
        }
        30022 => {
            // IsOffscreen
            var_set_bool(out, false);
        }
        _ => {}
    }
    UIA_S_OK
}

unsafe fn navigate_impl(base: *mut ProviderObj, dir: i32, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return UIA_E_POINTER;
    }
    *out = null_mut();
    if base.is_null() {
        return UIA_E_POINTER;
    }
    let o = &*base;
    let count = match UI_SNAP.lock() {
        Ok(s) => s.elems.len(),
        Err(_) => return UIA_E_FAIL,
    };
    if o.index < 0 {
        match dir {
            3 => {
                // FirstChild
                if count > 0 {
                    *out = new_provider(0) as *mut c_void;
                }
            }
            4 => {
                // LastChild
                if count > 0 {
                    *out = new_provider((count - 1) as i32) as *mut c_void;
                }
            }
            _ => {}
        }
    } else {
        let i = o.index as usize;
        match dir {
            0 => {
                // Parent
                *out = new_provider(-1) as *mut c_void;
            }
            1 => {
                // NextSibling
                if i + 1 < count {
                    *out = new_provider((i + 1) as i32) as *mut c_void;
                }
            }
            2 => {
                // PreviousSibling
                if i > 0 {
                    *out = new_provider((i - 1) as i32) as *mut c_void;
                }
            }
            _ => {}
        }
    }
    UIA_S_OK
}

unsafe fn bounds_impl(base: *mut ProviderObj, out: *mut f64) -> HRESULT {
    if out.is_null() || base.is_null() {
        return UIA_E_POINTER;
    }
    for i in 0..4usize {
        *out.add(i) = 0.0;
    }
    let o = &*base;
    let Some((hwnd_i, elems, _fidx)) = snap_clone() else {
        return UIA_E_FAIL;
    };
    let hwnd = hwnd_i as HWND;
    let mut wr: RECT = std::mem::zeroed();
    if hwnd.is_null() || GetWindowRect(hwnd, &mut wr) == 0 {
        return UIA_S_OK;
    }
    if o.index < 0 {
        *out = wr.left as f64;
        *out.add(1) = wr.top as f64;
        *out.add(2) = (wr.right - wr.left) as f64;
        *out.add(3) = (wr.bottom - wr.top) as f64;
    } else if let Some(e) = elems.get(o.index as usize) {
        *out = (wr.left + e.rect[0]) as f64;
        *out.add(1) = (wr.top + e.rect[1]) as f64;
        *out.add(2) = e.rect[2] as f64;
        *out.add(3) = e.rect[3] as f64;
    }
    UIA_S_OK
}

unsafe fn runtime_id_impl(base: *mut ProviderObj, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return UIA_E_POINTER;
    }
    *out = null_mut();
    if base.is_null() {
        return UIA_E_POINTER;
    }
    let o = &*base;
    let hwnd = UI_SNAP.lock().ok().map(|s| s.hwnd as i32).unwrap_or(1);
    let ints = [hwnd, if o.index < 0 { 0 } else { o.index + 1 }];
    let psa = SafeArrayCreateVector(3, 0, 2);
    if psa.is_null() {
        return UIA_E_FAIL;
    }
    for i in 0..2usize {
        let idx = i as i32;
        SafeArrayPutElement(psa, &idx, &ints[i] as *const i32 as *const c_void);
    }
    *out = psa;
    UIA_S_OK
}

unsafe fn from_point_impl(
    _base: *mut ProviderObj,
    x: f64,
    y: f64,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return UIA_E_POINTER;
    }
    *out = null_mut();
    let Some((hwnd_i, elems, _fidx)) = snap_clone() else {
        return UIA_E_FAIL;
    };
    let hwnd = hwnd_i as HWND;
    let mut wr: RECT = std::mem::zeroed();
    if hwnd.is_null() || GetWindowRect(hwnd, &mut wr) == 0 {
        return UIA_S_OK;
    }
    let lx = x - wr.left as f64;
    let ly = y - wr.top as f64;
    for (i, e) in elems.iter().enumerate() {
        let l = e.rect[0] as f64;
        let t = e.rect[1] as f64;
        let r = l + e.rect[2] as f64;
        let b = t + e.rect[3] as f64;
        if lx >= l && lx < r && ly >= t && ly < b {
            *out = new_provider(i as i32) as *mut c_void;
            break;
        }
    }
    UIA_S_OK
}

unsafe extern "system" fn s_qi(this: *mut c_void, iid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
    qi_impl(this as *mut ProviderObj, iid, ppv)
}
unsafe extern "system" fn f_qi(this: *mut c_void, iid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
    qi_impl((this as *mut u8).sub(8) as *mut ProviderObj, iid, ppv)
}
unsafe extern "system" fn r_qi(this: *mut c_void, iid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
    qi_impl((this as *mut u8).sub(16) as *mut ProviderObj, iid, ppv)
}
unsafe extern "system" fn s_addref(this: *mut c_void) -> u32 {
    addref_impl(this as *mut ProviderObj)
}
unsafe extern "system" fn f_addref(this: *mut c_void) -> u32 {
    addref_impl((this as *mut u8).sub(8) as *mut ProviderObj)
}
unsafe extern "system" fn r_addref(this: *mut c_void) -> u32 {
    addref_impl((this as *mut u8).sub(16) as *mut ProviderObj)
}
unsafe extern "system" fn s_release(this: *mut c_void) -> u32 {
    release_impl(this as *mut ProviderObj)
}
unsafe extern "system" fn f_release(this: *mut c_void) -> u32 {
    release_impl((this as *mut u8).sub(8) as *mut ProviderObj)
}
unsafe extern "system" fn r_release(this: *mut c_void) -> u32 {
    release_impl((this as *mut u8).sub(16) as *mut ProviderObj)
}
unsafe extern "system" fn s_get_provider_options(_this: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return UIA_E_POINTER;
    }
    *out = 1; // ProviderOptions_ServerSideProvider
    UIA_S_OK
}
unsafe extern "system" fn s_get_pattern_provider(
    _this: *mut c_void,
    _pattern: i32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return UIA_E_POINTER;
    }
    *out = null_mut();
    UIA_S_OK
}
unsafe extern "system" fn s_get_property_value(this: *mut c_void, prop: i32, out: *mut c_void) -> HRESULT {
    get_property_impl(this as *mut ProviderObj, prop, out)
}
unsafe extern "system" fn s_get_host_raw(this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return UIA_E_POINTER;
    }
    *out = null_mut();
    let base = this as *mut ProviderObj;
    if base.is_null() {
        return UIA_E_POINTER;
    }
    let o = &*base;
    if o.index >= 0 {
        return UIA_S_OK;
    }
    let hwnd = UI_SNAP.lock().ok().map(|s| s.hwnd as HWND).unwrap_or(null_mut());
    if hwnd.is_null() {
        return UIA_S_OK;
    }
    UiaHostProviderFromHwnd(hwnd, out)
}
unsafe extern "system" fn f_navigate(this: *mut c_void, dir: i32, out: *mut *mut c_void) -> HRESULT {
    navigate_impl((this as *mut u8).sub(8) as *mut ProviderObj, dir, out)
}
unsafe extern "system" fn f_get_bounds(this: *mut c_void, out: *mut f64) -> HRESULT {
    bounds_impl((this as *mut u8).sub(8) as *mut ProviderObj, out)
}
unsafe extern "system" fn f_get_embedded(this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    let _ = this;
    if out.is_null() {
        return UIA_E_POINTER;
    }
    *out = null_mut();
    UIA_S_OK
}
unsafe extern "system" fn f_set_focus(_this: *mut c_void) -> HRESULT {
    UIA_S_OK
}
unsafe extern "system" fn f_get_fragment_root(this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    let _ = this;
    if out.is_null() {
        return UIA_E_POINTER;
    }
    *out = new_provider(-1) as *mut c_void;
    UIA_S_OK
}
unsafe extern "system" fn f_get_runtime_id(this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    runtime_id_impl((this as *mut u8).sub(8) as *mut ProviderObj, out)
}
unsafe extern "system" fn r_from_point(
    this: *mut c_void,
    x: f64,
    y: f64,
    out: *mut *mut c_void,
) -> HRESULT {
    from_point_impl((this as *mut u8).sub(16) as *mut ProviderObj, x, y, out)
}
unsafe extern "system" fn r_get_focus(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return UIA_E_POINTER;
    }
    *out = null_mut();
    let fidx = UI_SNAP.lock().ok().and_then(|s| s.focus_idx);
    if let Some(i) = fidx {
        *out = new_provider(i as i32) as *mut c_void;
    }
    UIA_S_OK
}

static SIMPLE_VTBL: SimpleVtbl = SimpleVtbl {
    query_interface: s_qi,
    add_ref: s_addref,
    release: s_release,
    get_provider_options: s_get_provider_options,
    get_pattern_provider: s_get_pattern_provider,
    get_property_value: s_get_property_value,
    get_host_raw_element_provider: s_get_host_raw,
};
static FRAGMENT_VTBL: FragmentVtbl = FragmentVtbl {
    query_interface: f_qi,
    add_ref: f_addref,
    release: f_release,
    navigate: f_navigate,
    get_runtime_id: f_get_runtime_id,
    get_bounding_rectangle: f_get_bounds,
    get_embedded_fragment_roots: f_get_embedded,
    set_focus: f_set_focus,
    get_fragment_root: f_get_fragment_root,
};
static ROOT_VTBL: RootVtbl = RootVtbl {
    query_interface: r_qi,
    add_ref: r_addref,
    release: r_release,
    element_provider_from_point: r_from_point,
    get_focus: r_get_focus,
};

// ---------------------------------------------------------------------------
// WndProc
// ---------------------------------------------------------------------------

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        wnd_proc_inner(hwnd, msg, wparam, lparam)
    })) {
        Ok(result) => result,
        Err(_) => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn wnd_proc_inner(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ACTIVATE => {
            if (wparam & 0xFFFF) == WA_INACTIVE as usize
                && !SUPPRESS_DEACTIVATE.load(Ordering::SeqCst)
            {
                hide();
            }
            0
        }
        WM_TIMER => {
            if wparam == TIMER_RIGHT_POPUP {
                let popup = WATCH_POPUP.load(Ordering::SeqCst) as HWND;
                let alive = !popup.is_null()
                    && IsWindow(popup) != 0
                    && IsWindowVisible(popup) != 0;
                if !alive {
                    KillTimer(hwnd, TIMER_RIGHT_POPUP);
                    WATCH_POPUP.store(0, Ordering::SeqCst);
                    SUPPRESS_DEACTIVATE.store(false, Ordering::SeqCst);
                    if GetForegroundWindow() != hwnd {
                        hide();
                    } else {
                        SetWindowPos(
                            hwnd,
                            HWND_TOPMOST,
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                }
            } else if wparam == TIMER_TICK {
                tick(hwnd);
            }
            0
        }
        WM_KEYDOWN => {
            let vk = wparam as u16;
            match vk {
                VK_ESCAPE => {
                    let armed = MGR.with(|m| m.borrow().confirm.is_some());
                    if armed {
                        MGR.with(|m| {
                            let mut m = m.borrow_mut();
                            m.confirm = None;
                            m.confirm_since = None;
                            m.tip_shown = false;
                            m.tip_since = Some(Instant::now());
                        });
                        hide_tip_now();
                        InvalidateRect(hwnd, null_mut(), FALSE);
                    } else {
                        hide();
                    }
                }
                VK_LEFT | VK_UP | VK_RIGHT | VK_DOWN | VK_TAB => {
                    let back = vk == VK_LEFT || vk == VK_UP;
                    let next = MGR.with(|m| {
                        let m = m.borrow();
                        let hits = nav_hits(&m);
                        if hits.is_empty() {
                            return None;
                        }
                        let cur = m.focus.and_then(|f| hits.iter().position(|&h| h == f));
                        let idx = match cur {
                            Some(i) => {
                                if back {
                                    (i as i32 - 1).rem_euclid(hits.len() as i32) as usize
                                } else {
                                    ((i + 1) % hits.len()) as usize
                                }
                            }
                            None => {
                                if back {
                                    hits.len() - 1
                                } else {
                                    0
                                }
                            }
                        };
                        Some(hits[idx])
                    });
                    if let Some(h) = next {
                        MGR.with(|m| {
                            let mut m = m.borrow_mut();
                            m.focus = Some(h);
                            m.focus_visible = true;
                            m.hover = Hit::None;
                            m.tip_since = Some(Instant::now());
                            m.tip_shown = false;
                        });
                        hide_tip_now();
                        InvalidateRect(hwnd, null_mut(), FALSE);
                        sync_uia(hwnd);
                    }
                }
                VK_RETURN | VK_SPACE => {
                    let f = MGR.with(|m| m.borrow().focus);
                    if let Some(hit) = f {
                        if hit != Hit::None {
                            perform_hit(hwnd, hit);
                        }
                    }
                }
                _ => {}
            }
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let h = MGR.with(|m| {
                let mm = m.borrow();
                hit_test(&mm, x, y)
            });
            update_hover(hwnd, h);

            let started = MGR.with(|m| {
                let mut m = m.borrow_mut();
                if let Some((Hit::Tile(from), sx, sy)) = m.press {
                    let down = (GetKeyState(VK_LBUTTON as i32) as u16 & 0x8000) != 0;
                    if m.drag.is_none() && down && ((x - sx).abs() > 5 || (y - sy).abs() > 5) {
                        m.drag = Some(DragState { from, target: from });
                        m.tip_shown = false;
                        m.tip_since = None;
                        return true;
                    }
                }
                false
            });
            if started {
                hide_tip_now();
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            if let Some(drag) = MGR.with(|m| m.borrow().drag) {
                if let Hit::Tile(t) = h {
                    let moved = MGR.with(|m| {
                        let mut m = m.borrow_mut();
                        if let Some(d) = m.drag {
                            if d.target != t {
                                m.drag = Some(DragState { from: d.from, target: t });
                                return true;
                            }
                        }
                        false
                    });
                    let _ = drag;
                    if moved {
                        InvalidateRect(hwnd, null_mut(), FALSE);
                    }
                }
            }
            let mut tme: TRACKMOUSEEVENT = std::mem::zeroed();
            tme.cbSize = std::mem::size_of::<TRACKMOUSEEVENT>() as u32;
            tme.dwFlags = TME_LEAVE;
            tme.hwndTrack = hwnd;
            TrackMouseEvent(&mut tme);
            0
        }
        WM_MOUSELEAVE => {
            update_hover(hwnd, Hit::None);
            0
        }
        WM_CAPTURECHANGED => {
            let had = MGR.with(|m| {
                let mut m = m.borrow_mut();
                let had = m.press.is_some() || m.drag.is_some();
                m.press = None;
                m.drag = None;
                had
            });
            if had {
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let hit = MGR.with(|m| {
                let mm = m.borrow();
                hit_test(&mm, x, y)
            });
            let clearing = MGR.with(|m| {
                let mut m = m.borrow_mut();
                let different = m.confirm.is_some() && m.confirm != Some(hit);
                if different {
                    m.confirm = None;
                    m.confirm_since = None;
                    m.tip_shown = false;
                    m.tip_since = Some(Instant::now());
                }
                m.press = Some((hit, x, y));
                m.drag = None;
                different
            });
            if clearing {
                hide_tip_now();
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            SetCapture(hwnd);
            0
        }
        WM_LBUTTONUP => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let up_hit = MGR.with(|m| {
                let mm = m.borrow();
                hit_test(&mm, x, y)
            });
            let (press, drag) = MGR.with(|m| {
                let mut m = m.borrow_mut();
                (m.press.take(), m.drag.take())
            });
            ReleaseCapture();
            if let Some(d) = drag {
                if d.target != d.from {
                    let changed = MGR.with(|m| {
                        let mut m = m.borrow_mut();
                        if d.from < m.tiles.len() && d.target < m.tiles.len() {
                            let item = m.tiles.remove(d.from);
                            m.tiles.insert(d.target, item);
                            return true;
                        }
                        false
                    });
                    if changed {
                        let keys: Vec<String> = MGR.with(|m| {
                            m.borrow().tiles.iter().map(|t| t.key.clone()).collect()
                        });
                        save_order(&keys);
                    }
                }
                MGR.with(|m| {
                    let mut m = m.borrow_mut();
                    m.tip_shown = false;
                    m.tip_since = Some(Instant::now());
                });
                hide_tip_now();
                update_hover(hwnd, up_hit);
                InvalidateRect(hwnd, null_mut(), FALSE);
            } else if let Some((phit, _, _)) = press {
                if phit != Hit::None && up_hit == phit {
                    perform_hit(hwnd, phit);
                }
            }
            0
        }
        WM_RBUTTONUP => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let hit = MGR.with(|m| {
                let mm = m.borrow();
                hit_test(&mm, x, y)
            });
            if let Hit::Tile(i) = hit {
                hide_tip_now();
                let action = MGR.with(|m| m.borrow().tiles.get(i).map(|t| t.action.clone()));
                match action {
                    Some(TileAction::TrayApp(exe)) => {
                        crate::tray_apps::grant_foreground(&exe);
                        KillTimer(hwnd, TIMER_RIGHT_POPUP);
                        WATCH_POPUP.store(0, Ordering::SeqCst);
                        SUPPRESS_DEACTIVATE.store(true, Ordering::SeqCst);
                        // Drop out of the topmost band so the app's context menu or
                        // small tray popup can render above the still-open panel.
                        SetWindowPos(
                            hwnd,
                            HWND_NOTOPMOST,
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                        let res = crate::tray_apps::invoke_right(&exe);
                        if res.keep_open && !res.popup.is_null() {
                            WATCH_POPUP.store(res.popup as isize, Ordering::SeqCst);
                            SetTimer(hwnd, TIMER_RIGHT_POPUP, 120, None);
                        } else {
                            SUPPRESS_DEACTIVATE.store(false, Ordering::SeqCst);
                            hide();
                        }
                    }
                    Some(TileAction::Window(target)) => {
                        let owner = hwnd;
                        hide();
                        if IsWindow(target) != 0 {
                            let menu = CreatePopupMenu();
                            if !menu.is_null() {
                                let zoomed = IsZoomed(target) != 0;
                                let w_close = wide("Close window");
                                let w_min = wide("Minimize");
                                let w_max = wide(if zoomed { "Restore" } else { "Maximize" });
                                let w_front = wide("Bring to front");
                                AppendMenuW(menu, MF_STRING, 1, w_close.as_ptr());
                                AppendMenuW(menu, MF_STRING, 2, w_min.as_ptr());
                                AppendMenuW(menu, MF_STRING, 3, w_max.as_ptr());
                                AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
                                AppendMenuW(menu, MF_STRING, 4, w_front.as_ptr());
                                let cmd = crate::menu::track_popup_menu(owner, menu, false);
                                match cmd {
                                    1 => {
                                        PostMessageW(target, WM_CLOSE, 0, 0);
                                    }
                                    2 => {
                                        ShowWindow(target, SW_MINIMIZE);
                                    }
                                    3 => {
                                        if zoomed {
                                            ShowWindow(target, SW_RESTORE);
                                        } else {
                                            ShowWindow(target, SW_MAXIMIZE);
                                        }
                                    }
                                    4 => {
                                        if IsIconic(target) != 0 {
                                            ShowWindow(target, SW_RESTORE);
                                        }
                                        SetForegroundWindow(target);
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    None => {}
                }
            }
            0
        }
        WM_GETOBJECT => {
            if lparam == UiaRootObjectId as isize {
                let root = new_provider(-1);
                if root.is_null() {
                    0
                } else {
                    UiaReturnRawElementProvider(hwnd, wparam, lparam, root as *mut c_void)
                }
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
