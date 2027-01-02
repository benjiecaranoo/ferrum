#![windows_subsystem = "windows"]
#![allow(non_snake_case)]

//! winrust-explorer: Windows 11 style native Win32 File Explorer in Rust.
//! Features real Shell icons (small + large), rounded Fluent surfaces,
//! Home view (Quick Access + Drives with free-space bars), multi-tabs,
//! Back/Forward/Up navigation, clickable breadcrumb bar, Command bar with
//! `+ New` and `Sort` dropdown menus, Details & Icons view modes, Show/Hide
//! hidden items, multi-selection (Ctrl/Shift/Ctrl+A + marquee lasso),
//! internal & external drag-and-drop (onto subfolders, sidebar, breadcrumbs,
//! and tabs), system CF_HDROP clipboard interop, Undo (Ctrl+Z), Recycle Bin
//! and permanent delete, F2 inline Unicode rename, and live folder search.

mod menu;
mod ole_drag;
#[allow(dead_code)]
#[path = "../../rim.rs"]
mod rim;

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[repr(C)]
struct GdiplusStartupInput {
    version: u32,
    debug_event_callback: *mut core::ffi::c_void,
    suppress_background_thread: i32,
    suppress_external_codecs: i32,
}

#[link(name = "gdiplus")]
extern "system" {
    fn GdiplusStartup(
        token: *mut usize,
        input: *const GdiplusStartupInput,
        output: *mut core::ffi::c_void,
    ) -> i32;
    fn GdiplusShutdown(token: usize);
    fn GdipCreateBitmapFromFile(
        filename: *const u16,
        bitmap: *mut *mut core::ffi::c_void,
    ) -> i32;
    fn GdipCreateBitmapFromScan0(
        width: i32,
        height: i32,
        stride: i32,
        format: i32,
        scan0: *mut u8,
        bitmap: *mut *mut core::ffi::c_void,
    ) -> i32;
    fn GdipGetImageWidth(image: *mut core::ffi::c_void, width: *mut u32) -> i32;
    fn GdipGetImageHeight(image: *mut core::ffi::c_void, height: *mut u32) -> i32;
    fn GdipGetImageGraphicsContext(
        image: *mut core::ffi::c_void,
        graphics: *mut *mut core::ffi::c_void,
    ) -> i32;
    fn GdipSetInterpolationMode(graphics: *mut core::ffi::c_void, mode: i32) -> i32;
    fn GdipDrawImageRectI(
        graphics: *mut core::ffi::c_void,
        image: *mut core::ffi::c_void,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> i32;
    fn GdipDeleteGraphics(graphics: *mut core::ffi::c_void) -> i32;
    fn GdipCreateHBITMAPFromBitmap(
        bitmap: *mut core::ffi::c_void,
        hbm_return: *mut HBITMAP,
        background: u32,
    ) -> i32;
    fn GdipDisposeImage(image: *mut core::ffi::c_void) -> i32;
}

static GDIPLUS_TOKEN: AtomicUsize = AtomicUsize::new(0);
static PREVIEW_OPEN: AtomicBool = AtomicBool::new(false);
const PREVIEW_W: i32 = 264;
const THUMB_MAX: u32 = 240;

#[derive(Clone, Copy)]
struct ThumbEntry {
    hbm: HBITMAP,
    w: i32,
    h: i32,
    orig_w: u32,
    orig_h: u32,
}

fn is_image_ext(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "bmp" | "gif" | "tif" | "tiff" | "ico"
    )
}

unsafe fn load_thumbnail(path: &Path) -> Option<ThumbEntry> {
    if GDIPLUS_TOKEN.load(Ordering::Relaxed) == 0 {
        return None;
    }
    let wp = wide(&path.to_string_lossy());
    let mut src: *mut core::ffi::c_void = null_mut();
    if GdipCreateBitmapFromFile(wp.as_ptr(), &mut src) != 0 || src.is_null() {
        return None;
    }
    let mut orig_w: u32 = 0;
    let mut orig_h: u32 = 0;
    GdipGetImageWidth(src, &mut orig_w);
    GdipGetImageHeight(src, &mut orig_h);
    if orig_w == 0 || orig_h == 0 {
        GdipDisposeImage(src);
        return None;
    }
    let longest = orig_w.max(orig_h);
    let (tw, th) = if longest > THUMB_MAX {
        let s = THUMB_MAX as f64 / longest as f64;
        (
            (orig_w as f64 * s).round().max(1.0) as i32,
            (orig_h as f64 * s).round().max(1.0) as i32,
        )
    } else {
        (orig_w as i32, orig_h as i32)
    };
    let mut dst: *mut core::ffi::c_void = null_mut();
    // PixelFormat32bppARGB = 0x0026200A
    if GdipCreateBitmapFromScan0(tw, th, 0, 0x0026200A, null_mut(), &mut dst) != 0 || dst.is_null()
    {
        GdipDisposeImage(src);
        return None;
    }
    let mut gfx: *mut core::ffi::c_void = null_mut();
    if GdipGetImageGraphicsContext(dst, &mut gfx) == 0 && !gfx.is_null() {
        // InterpolationModeHighQualityBicubic = 7
        GdipSetInterpolationMode(gfx, 7);
        GdipDrawImageRectI(gfx, src, 0, 0, tw, th);
        GdipDeleteGraphics(gfx);
    }
    let mut hbm: HBITMAP = null_mut();
    let ok = GdipCreateHBITMAPFromBitmap(dst, &mut hbm, 0x00000000);
    GdipDisposeImage(dst);
    GdipDisposeImage(src);
    if ok != 0 || hbm.is_null() {
        return None;
    }
    Some(ThumbEntry {
        hbm,
        w: tw,
        h: th,
        orig_w,
        orig_h,
    })
}

unsafe fn draw_thumb_fit(
    hdc: HDC,
    thumb: ThumbEntry,
    box_r: &RECT,
    border_col: Option<u32>,
) {
    let bw = (box_r.right - box_r.left).max(1);
    let bh = (box_r.bottom - box_r.top).max(1);
    let scale = (bw as f64 / thumb.w.max(1) as f64).min(bh as f64 / thumb.h.max(1) as f64);
    let dw = (thumb.w as f64 * scale).round().max(1.0) as i32;
    let dh = (thumb.h as f64 * scale).round().max(1.0) as i32;
    let dx = box_r.left + (bw - dw) / 2;
    let dy = box_r.top + (bh - dh) / 2;

    let src_dc = CreateCompatibleDC(hdc);
    if src_dc.is_null() {
        return;
    }
    let old_b = SelectObject(src_dc, thumb.hbm as HGDIOBJ);
    SetStretchBltMode(hdc, HALFTONE as i32);
    SetBrushOrgEx(hdc, 0, 0, null_mut());
    StretchBlt(
        hdc, dx, dy, dw, dh, src_dc, 0, 0, thumb.w, thumb.h, SRCCOPY,
    );
    SelectObject(src_dc, old_b);
    DeleteDC(src_dc);

    if let Some(bc) = border_col {
        let pen = CreatePen(PS_SOLID, 1, bc);
        let op = SelectObject(hdc, pen as HGDIOBJ);
        let ob = SelectObject(hdc, GetStockObject(NULL_BRUSH));
        Rectangle(hdc, dx, dy, dx + dw, dy + dh);
        SelectObject(hdc, ob);
        SelectObject(hdc, op);
        DeleteObject(pen as HGDIOBJ);
    }
}

fn content_right(w: i32) -> i32 {
    if PREVIEW_OPEN.load(Ordering::Relaxed) {
        (w - PREVIEW_W).max(SIDEBAR_W + 260)
    } else {
        w
    }
}

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_SYSTEM,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, RegisterClipboardFormatW,
    SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY_CURRENT_USER, KEY_READ,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK,
    VK_CONTROL, VK_DELETE, VK_DOWN, VK_ESCAPE, VK_F2, VK_F5, VK_LEFT, VK_MENU, VK_RETURN, VK_RIGHT,
    VK_SHIFT, VK_UP,
};
use windows_sys::Win32::UI::Shell::{
    DragAcceptFiles, DragFinish, DragQueryFileW, DragQueryPoint, ExtractIconExW, SHFileOperationW,
    SHGetFileInfoW, SHObjectProperties, ShellExecuteW, DROPFILES, FOF_ALLOWUNDO,
    FOF_NOCONFIRMATION, FOF_SILENT, FO_DELETE, HDROP, SHFILEINFOW, SHFILEOPSTRUCTW, SHGFI_ICON,
    SHGFI_LARGEICON, SHGFI_SMALLICON, SHGFI_TYPENAME, SHGFI_USEFILEATTRIBUTES, SHOP_FILEPATH,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_DROPFILES: u32 = 0x0233;
const CF_HDROP: u32 = 15;
const CF_UNICODETEXT: u32 = 13;
const DROPEFFECT_COPY: u32 = 1;
const DROPEFFECT_MOVE: u32 = 2;

const TITLE_H: i32 = 52;
const WIN_CLOSE_HOVER: u32 = rgb(196, 43, 28);
const TAB_BAR_H: i32 = 36;
const NAV_BAR_H: i32 = 42;
const CMD_BAR_H: i32 = 40;
const SIDEBAR_W: i32 = 212;
const COL_HDR_H: i32 = 30;
const ROW_H: i32 = 30;
const GRID_CELL_H: i32 = 74;
const STATUS_H: i32 = 28;
const TIMER_SNAP_OPEN: usize = 9101;

const HIT_NONE: i32 = -1;
const HIT_BACK: i32 = -2;
const HIT_FWD: i32 = -3;
const HIT_UP: i32 = -4;
const HIT_REFRESH: i32 = -5;
const HIT_PATH: i32 = -6;
const HIT_SEARCH: i32 = -7;
const HIT_NEW_TAB: i32 = -8;

const HIT_CMD_NEW: i32 = -20;
const HIT_CMD_CUT: i32 = -21;
const HIT_CMD_COPY: i32 = -22;
const HIT_CMD_PASTE: i32 = -23;
const HIT_CMD_RENAME: i32 = -24;
const HIT_CMD_DELETE: i32 = -25;
const HIT_CMD_SORT: i32 = -26;
const HIT_CMD_VIEW: i32 = -27;
const HIT_CMD_HIDDEN: i32 = -28;
const HIT_CMD_PREVIEW: i32 = -29;
const HIT_CMD_TERM: i32 = -30;
const HIT_CMD_COPYPATH: i32 = -31;

const HIT_COL_BASE: i32 = -40; // -40..-43
const HIT_WIN_MIN: i32 = -60;
const HIT_WIN_MAX: i32 = -61;
const HIT_WIN_CLOSE: i32 = -62;
const HIT_TITLE_SEARCH: i32 = -63;
const HIT_TAB_BASE: i32 = -100; // -100 - idx
const HIT_TAB_CLOSE_BASE: i32 = -200; // -200 - idx
const HIT_SIDE_BASE: i32 = -300; // -300 - idx
const HIT_CRUMB_BASE: i32 = -400; // -400 - idx
const HIT_HOME_QA_BASE: i32 = -500; // -500 - idx
const HIT_HOME_DRV_BASE: i32 = -600; // -600 - idx
const HIT_SNAP_BASE: i32 = -700; // -700..-710

const CMD_OPEN: usize = 1;
const CMD_NEW_TAB: usize = 2;
const CMD_TERMINAL: usize = 3;
const CMD_COPY_ITEM: usize = 4;
const CMD_CUT_ITEM: usize = 5;
const CMD_PASTE_ITEM: usize = 6;
const CMD_COPY_PATH: usize = 7;
const CMD_RENAME: usize = 8;
const CMD_DELETE: usize = 9;
const CMD_PERM_DELETE: usize = 10;
const CMD_NEW_FOLDER: usize = 11;
const CMD_NEW_TXT: usize = 12;
const CMD_NEW_MD: usize = 13;
const CMD_NEW_JSON: usize = 14;
const CMD_PROPERTIES: usize = 15;
const CMD_SELECT_ALL: usize = 16;
const CMD_UNDO: usize = 17;
const CMD_TOGGLE_HIDDEN: usize = 18;
const CMD_TOGGLE_VIEW: usize = 19;
const CMD_ZIP: usize = 20;
const CMD_UNZIP: usize = 21;
const CMD_CALC_SIZE: usize = 30;
const CMD_SORT_NAME: usize = 20;
const CMD_SORT_DATE: usize = 21;
const CMD_SORT_TYPE: usize = 22;
const CMD_SORT_SIZE: usize = 23;
const CMD_SORT_ASC: usize = 24;
const CMD_SORT_DESC: usize = 25;

#[derive(Clone, Copy)]
struct Palette {
    bg: u32,
    surface: u32,
    chrome: u32,
    cmdbar: u32,
    row_alt: u32,
    row_hov: u32,
    row_sel: u32,
    border: u32,
    text: u32,
    dim: u32,
    accent: u32,
    accent_bg: u32,
    danger: u32,
    folder: u32,
    bar_bg: u32,
}

const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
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
    let ok = RegQueryValueExW(
        hkey,
        wide("AppsUseLightTheme").as_ptr(),
        null_mut(),
        &mut ty,
        &mut data as *mut u32 as *mut u8,
        &mut size,
    );
    RegCloseKey(hkey);
    if ok == 0 {
        data == 0
    } else {
        true
    }
}

fn palette_for(dark: bool) -> Palette {
    if dark {
        // Lumina 11 Refractive Obsidian Glass Explorer palette (matches reference)
        Palette {
            bg: rgb(25, 31, 46),        // luminous slate-obsidian main canvas
            surface: rgb(35, 43, 62),   // frosted floating glass cards
            chrome: rgb(18, 23, 35),    // darker inset sidebar & titlebar
            cmdbar: rgb(22, 28, 42),    // subtle toolbar strip
            row_alt: rgb(28, 35, 51),   // subtle alternating row
            row_hov: rgb(44, 54, 76),   // soft glass hover
            row_sel: rgb(34, 58, 92),   // #60A5FA selection tint
            border: rgb(58, 70, 96),    // crisp specular hairline
            text: rgb(248, 250, 252),   // #F8FAFC primary text
            dim: rgb(164, 176, 196),    // spec secondary text
            accent: rgb(96, 165, 250),  // #60A5FA spec accent.primary
            accent_bg: rgb(30, 52, 84), // soft #60A5FA pill
            danger: rgb(239, 68, 68),   // spec close red
            folder: rgb(251, 191, 36),  // warm amber folder hue
            bar_bg: rgb(38, 48, 70),    // inset track/bar bg
        }
    } else {
        // Lumina 11 Arctic Pearl (Light)
        Palette {
            bg: rgb(245, 249, 255),
            surface: rgb(252, 254, 255),
            chrome: rgb(232, 240, 250),
            cmdbar: rgb(240, 246, 253),
            row_alt: rgb(242, 247, 253),
            row_hov: rgb(226, 236, 248),
            row_sel: rgb(208, 230, 252),
            border: rgb(208, 220, 236),
            text: rgb(15, 23, 42),
            dim: rgb(71, 85, 105),
            accent: rgb(2, 132, 199),   // #0284C7 arctic sky accent
            accent_bg: rgb(214, 236, 252),
            danger: rgb(225, 29, 72),
            folder: rgb(245, 158, 11),
            bar_bg: rgb(220, 230, 244),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortCol {
    Name,
    Date,
    Type,
    Size,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ViewMode {
    Details,
    Icons,
}

#[derive(Clone, PartialEq, Eq)]
enum Location {
    Home,
    Dir(PathBuf),
    ShellUri(String),
}

#[derive(Clone)]
struct Entry {
    is_dir: bool,
    is_hidden: bool,
    name: String,
    path: PathBuf,
    size: u64,
    mtime_secs: u64,
    mtime: String,
    type_name: String,
    icon_key: String,
}

#[derive(Clone)]
struct DriveInfo {
    label: String,
    path: PathBuf,
    free_gb: f64,
    total_gb: f64,
}

#[derive(Clone)]
struct QaInfo {
    label: String,
    path: PathBuf,
    items: usize,
}

#[derive(Clone)]
struct TabState {
    loc: Location,
    back: Vec<Location>,
    fwd: Vec<Location>,
    entries: Vec<Entry>,
    filtered: Vec<usize>,
    search: String,
    selected: BTreeSet<usize>,
    anchor: i32,
    focused: i32,
    scroll: i32,
}

impl TabState {
    fn select_only(&mut self, idx: i32) {
        self.selected.clear();
        if idx >= 0 && (idx as usize) < self.filtered.len() {
            self.selected.insert(idx as usize);
            self.anchor = idx;
            self.focused = idx;
        } else {
            self.anchor = -1;
            self.focused = -1;
        }
    }

    fn primary_selected(&self) -> Option<usize> {
        if self.focused >= 0 && self.selected.contains(&(self.focused as usize)) {
            Some(self.focused as usize)
        } else {
            self.selected.iter().next().copied()
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FocusMode {
    List,
    Path,
    Search,
    Rename,
}

#[derive(Clone)]
struct ClipState {
    paths: Vec<PathBuf>,
    cut: bool,
}

#[derive(Clone)]
enum UndoOp {
    Rename { from: PathBuf, to: PathBuf },
    Move { pairs: Vec<(PathBuf, PathBuf)> }, // (original, moved_to)
    Copy { created: Vec<PathBuf> },
    Created { path: PathBuf },
}

struct IconEntry {
    small: HICON,
    large: HICON,
    type_name: String,
}

struct ExState {
    pal: Palette,
    tabs: Vec<TabState>,
    active_tab: usize,
    sidebar: Vec<(String, Location)>,
    home_qa: Vec<QaInfo>,
    home_drives: Vec<DriveInfo>,
    sort_col: SortCol,
    sort_desc: bool,
    view: ViewMode,
    show_hidden: bool,
    focus: FocusMode,
    input_buf: String,
    hover: i32,
    clip: Option<ClipState>,
    status_note: String,
    icons: HashMap<String, IconEntry>,
    thumbs: HashMap<PathBuf, Option<ThumbEntry>>,
    undo: Vec<UndoOp>,

    // Internal drag-and-drop
    drag_pending: Option<(POINT, Vec<PathBuf>)>,
    dragging: bool,
    drag_paths: Vec<PathBuf>,
    drag_pos: POINT,
    drop_hit: i32,
    drag_copy: bool,

    // Marquee (rubber-band) selection
    lasso_pending: bool,
    lasso_active: bool,
    lasso_start: POINT,
    lasso_cur: POINT,
    lasso_base: BTreeSet<usize>,

    // Maximize-button Snap Layouts hover popover
    snap_open: bool,
}

thread_local! {
    static STATE: RefCell<ExState> = RefCell::new(ExState {
        pal: palette_for(true),
        tabs: Vec::new(),
        active_tab: 0,
        sidebar: Vec::new(),
        home_qa: Vec::new(),
        home_drives: Vec::new(),
        sort_col: SortCol::Name,
        sort_desc: false,
        view: ViewMode::Icons,
        show_hidden: false,
        focus: FocusMode::List,
        input_buf: String::new(),
        hover: HIT_NONE,
        clip: None,
        status_note: String::new(),
        icons: HashMap::new(),
        thumbs: HashMap::new(),
        undo: Vec::new(),
        drag_pending: None,
        dragging: false,
        drag_paths: Vec::new(),
        drag_pos: POINT { x: 0, y: 0 },
        drop_hit: HIT_NONE,
        drag_copy: false,
        lasso_pending: false,
        lasso_active: false,
        lasso_start: POINT { x: 0, y: 0 },
        lasso_cur: POINT { x: 0, y: 0 },
        lasso_base: BTreeSet::new(),
        snap_open: false,
    });
}

fn ctrl_down() -> bool {
    unsafe { (GetKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0 }
}

fn shift_down() -> bool {
    unsafe { (GetKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0 }
}

fn alt_down() -> bool {
    unsafe { (GetKeyState(VK_MENU as i32) as u16 & 0x8000) != 0 }
}

unsafe fn query_shell_icons(key: &str, is_dir: bool) -> (HICON, HICON, String) {
    let mut sfi_sm: SHFILEINFOW = std::mem::zeroed();
    let mut sfi_lg: SHFILEINFOW = std::mem::zeroed();
    let sample = if key == "__DRIVE__" {
        "C:\\".to_string()
    } else if is_dir {
        "folder".to_string()
    } else if key.is_empty() {
        "file".to_string()
    } else {
        format!("file.{}", key)
    };
    let attrs = if is_dir || key == "__DRIVE__" {
        FILE_ATTRIBUTE_DIRECTORY
    } else {
        FILE_ATTRIBUTE_NORMAL
    };
    let base_flags = if key == "__DRIVE__" {
        SHGFI_ICON | SHGFI_TYPENAME
    } else {
        SHGFI_ICON | SHGFI_TYPENAME | SHGFI_USEFILEATTRIBUTES
    };
    let wsample = wide(&sample);
    let ok_sm = SHGetFileInfoW(
        wsample.as_ptr(),
        attrs,
        &mut sfi_sm,
        std::mem::size_of::<SHFILEINFOW>() as u32,
        base_flags | SHGFI_SMALLICON,
    );
    let ok_lg = SHGetFileInfoW(
        wsample.as_ptr(),
        attrs,
        &mut sfi_lg,
        std::mem::size_of::<SHFILEINFOW>() as u32,
        (base_flags & !SHGFI_TYPENAME) | SHGFI_LARGEICON,
    );
    let tname = if ok_sm != 0 {
        let tlen = sfi_sm
            .szTypeName
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(sfi_sm.szTypeName.len());
        let tn = String::from_utf16_lossy(&sfi_sm.szTypeName[..tlen])
            .trim()
            .to_string();
        if tn.is_empty() {
            if is_dir {
                "File folder".to_string()
            } else {
                "File".to_string()
            }
        } else {
            tn
        }
    } else if is_dir {
        "File folder".to_string()
    } else {
        "File".to_string()
    };
    let small = if ok_sm != 0 { sfi_sm.hIcon } else { null_mut() };
    let large = if ok_lg != 0 { sfi_lg.hIcon } else { small };
    (small, large, tname)
}

unsafe fn get_icon_and_type(key: &str, is_dir: bool) -> (HICON, HICON, String) {
    let cached = STATE.with(|s| {
        s.borrow()
            .icons
            .get(key)
            .map(|e| (e.small, e.large, e.type_name.clone()))
    });
    if let Some(t) = cached {
        return t;
    }
    let (small, large, type_name) = query_shell_icons(key, is_dir);
    STATE.with(|s| {
        s.borrow_mut().icons.insert(
            key.to_string(),
            IconEntry {
                small,
                large,
                type_name: type_name.clone(),
            },
        );
    });
    (small, large, type_name)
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

fn fmt_mtime(st: SystemTime) -> (u64, String) {
    let Ok(dur) = st.duration_since(UNIX_EPOCH) else {
        return (0, String::new());
    };
    let secs = dur.as_secs();
    let days = (secs as i64).div_euclid(86_400);
    let rem = (secs as i64).rem_euclid(86_400);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (secs, format!("{:04}-{:02}-{:02} {:02}:{:02}", year, m, d, hh, mm))
}

fn user_sub(sub: &str) -> PathBuf {
    std::env::var("USERPROFILE")
        .map(|p| PathBuf::from(p).join(sub))
        .unwrap_or_else(|_| PathBuf::from("C:\\"))
}

const WM_HOME_LOADED: u32 = WM_APP + 0x41;
const WM_FOLDER_SIZE: u32 = WM_APP + 0x42;

fn walk_folder_size(dir: &Path, depth: u32) -> (u64, u64) {
    if depth > 16 {
        return (0, 0);
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return (0, 0);
    };
    let mut bytes = 0u64;
    let mut files = 0u64;
    for ent in rd.flatten() {
        let Ok(ft) = ent.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            let (b, f) = walk_folder_size(&ent.path(), depth + 1);
            bytes = bytes.saturating_add(b);
            files = files.saturating_add(f);
        } else if let Ok(md) = ent.metadata() {
            bytes = bytes.saturating_add(md.len());
            files = files.saturating_add(1);
        }
    }
    (bytes, files)
}

fn count_items_fast(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .map(|rd| rd.take(999).count())
        .unwrap_or(0)
}

unsafe fn disk_space_gb(root: &Path) -> (f64, f64) {
    let mut free_avail = 0u64;
    let mut total = 0u64;
    let mut free_tot = 0u64;
    if GetDiskFreeSpaceExW(
        wide(&root.to_string_lossy()).as_ptr(),
        &mut free_avail,
        &mut total,
        &mut free_tot,
    ) != 0
    {
        let g = 1024.0 * 1024.0 * 1024.0;
        (free_avail as f64 / g, total as f64 / g)
    } else {
        (0.0, 0.0)
    }
}

unsafe fn shell32_small_icon(idx: i32) -> HICON {
    let mut small: HICON = null_mut();
    let n = ExtractIconExW(
        wide("C:\\Windows\\System32\\shell32.dll").as_ptr(),
        idx,
        null_mut(),
        &mut small,
        1,
    );
    if n > 0 && !small.is_null() {
        small
    } else {
        null_mut()
    }
}

unsafe fn path_small_icon(path: &Path) -> HICON {
    let mut sfi: SHFILEINFOW = std::mem::zeroed();
    if SHGetFileInfoW(
        wide(&path.to_string_lossy()).as_ptr(),
        0,
        &mut sfi,
        std::mem::size_of::<SHFILEINFOW>() as u32,
        SHGFI_ICON | SHGFI_SMALLICON,
    ) != 0
    {
        sfi.hIcon
    } else {
        null_mut()
    }
}

unsafe fn load_places() -> (Vec<(String, Location)>, Vec<QaInfo>, Vec<DriveInfo>) {
    let mut side = vec![("Home".to_string(), Location::Home)];
    let pics = user_sub("Pictures");
    if pics.exists() {
        side.push(("Gallery".to_string(), Location::Dir(pics.clone())));
    }
    let mut qa = Vec::new();
    for label in [
        "Desktop",
        "Downloads",
        "Documents",
        "Pictures",
        "Music",
        "Videos",
    ] {
        let p = user_sub(label);
        if p.exists() {
            side.push((label.to_string(), Location::Dir(p.clone())));
            // Item counts are filled asynchronously on a background thread so
            // Explorer opens instantaneously even on huge Downloads folders.
            qa.push(QaInfo {
                label: label.to_string(),
                items: 0,
                path: p,
            });
        }
    }
    let shots = pics.join("Screenshots");
    if shots.exists() {
        side.push(("Screenshots".to_string(), Location::Dir(shots)));
    }
    side.push(("This PC".to_string(), Location::Home));
    let mut drives = Vec::new();
    // Use the instant kernel drive bitmask instead of probing all C..=Z letters.
    let mask = windows_sys::Win32::Storage::FileSystem::GetLogicalDrives();
    for idx in 2..26u32 {
        if (mask & (1 << idx)) == 0 {
            continue;
        }
        let ch = (b'A' + idx as u8) as char;
        let p = PathBuf::from(format!("{}:\\", ch));
        let lbl = format!("Local Disk ({}:)", ch);
        side.push((lbl.clone(), Location::Dir(p.clone())));
        drives.push(DriveInfo {
            label: lbl,
            path: p,
            free_gb: 0.0,
            total_gb: 0.0,
        });
    }
    side.push((
        "Network".to_string(),
        Location::ShellUri("shell:NetworkPlacesFolder".to_string()),
    ));
    if Path::new("C:\\Windows\\System32\\wsl.exe").exists() {
        side.push(("Linux".to_string(), Location::ShellUri("\\\\wsl$".to_string())));
    }
    side.push((
        "Recycle Bin".to_string(),
        Location::ShellUri("shell:RecycleBinFolder".to_string()),
    ));
    side.push((
        "Control Panel".to_string(),
        Location::ShellUri("control.exe".to_string()),
    ));
    (side, qa, drives)
}

unsafe fn spawn_home_metrics(hwnd: HWND) {
    let qa_paths: Vec<PathBuf> = STATE.with(|s| {
        s.borrow().home_qa.iter().map(|q| q.path.clone()).collect()
    });
    let drv_paths: Vec<PathBuf> = STATE.with(|s| {
        s.borrow().home_drives.iter().map(|d| d.path.clone()).collect()
    });
    let hwnd_addr = hwnd as usize;
    std::thread::spawn(move || {
        let counts: Vec<(PathBuf, usize)> = qa_paths
            .into_iter()
            .map(|p| {
                let c = count_items_fast(&p);
                (p, c)
            })
            .collect();
        let spaces: Vec<(PathBuf, f64, f64)> = drv_paths
            .into_iter()
            .map(|p| {
                let (free_gb, total_gb) = disk_space_gb(&p);
                (p, free_gb, total_gb)
            })
            .collect();
        let payload = Box::new((counts, spaces));
        let ptr = Box::into_raw(payload);
        let hw = hwnd_addr as HWND;
        if IsWindow(hw) != 0 {
            PostMessageW(hw, WM_HOME_LOADED, 0, ptr as LPARAM);
        } else {
            let _ = Box::from_raw(ptr);
        }
    });
}

fn breadcrumbs(path: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let mut acc = PathBuf::new();
    for comp in path.components() {
        acc.push(comp.as_os_str());
        let label = comp
            .as_os_str()
            .to_string_lossy()
            .trim_end_matches('\\')
            .to_string();
        if !label.is_empty() {
            let nav = if label.ends_with(':') {
                PathBuf::from(format!("{}\\", label))
            } else {
                acc.clone()
            };
            out.push((label, nav));
        }
    }
    out
}

unsafe fn read_entries(dir: &Path) -> Vec<Entry> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for ent in rd.flatten() {
        let path = ent.path();
        let name = ent.file_name().to_string_lossy().to_string();
        if let Ok(md) = ent.metadata() {
            let is_dir = md.is_dir();
            let attrs = md.file_attributes();
            let is_hidden =
                (attrs & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM)) != 0 || name.starts_with('.');
            let (mtime_secs, mtime) = md.modified().map(fmt_mtime).unwrap_or((0, String::new()));
            let icon_key = if is_dir {
                "__DIR__".to_string()
            } else {
                path.extension()
                    .map(|e| e.to_string_lossy().to_lowercase())
                    .unwrap_or_default()
            };
            let (_, _, type_name) = get_icon_and_type(&icon_key, is_dir);
            out.push(Entry {
                is_dir,
                is_hidden,
                name,
                path,
                size: if is_dir { 0 } else { md.len() },
                mtime_secs,
                mtime,
                type_name,
                icon_key,
            });
        }
    }
    out
}

fn sort_entries(entries: &mut [Entry], col: SortCol, desc: bool) {
    entries.sort_by(|a, b| {
        // Always keep folders grouped before files like Windows 11.
        match (a.is_dir, b.is_dir) {
            (true, false) => return std::cmp::Ordering::Less,
            (false, true) => return std::cmp::Ordering::Greater,
            _ => {}
        }
        let ord = match col {
            SortCol::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            SortCol::Date => a.mtime_secs.cmp(&b.mtime_secs),
            SortCol::Type => a.type_name.to_lowercase().cmp(&b.type_name.to_lowercase()),
            SortCol::Size => a.size.cmp(&b.size),
        };
        if desc {
            ord.reverse()
        } else {
            ord
        }
    });
}

fn apply_filter(tab: &mut TabState, show_hidden: bool) {
    let q = tab.search.trim().to_lowercase();
    tab.filtered = tab
        .entries
        .iter()
        .enumerate()
        .filter(|(_, e)| (show_hidden || !e.is_hidden) && (q.is_empty() || e.name.to_lowercase().contains(&q)))
        .map(|(i, _)| i)
        .collect();
    let flen = tab.filtered.len();
    tab.selected.retain(|&i| i < flen);
    if tab.focused >= flen as i32 {
        tab.focused = flen as i32 - 1;
    }
    if tab.anchor >= flen as i32 {
        tab.anchor = flen as i32 - 1;
    }
    if tab.scroll >= flen as i32 {
        tab.scroll = 0;
    }
}

fn loc_title(loc: &Location) -> String {
    match loc {
        Location::Home => "Home".to_string(),
        Location::Dir(p) => p
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| p.to_string_lossy().to_string()),
        Location::ShellUri(u) => u.clone(),
    }
}

unsafe fn navigate_active(loc: Location, push_hist: bool) {
    if let Location::ShellUri(ref uri) = loc {
        let _ = ShellExecuteW(
            null_mut(),
            wide("open").as_ptr(),
            wide(uri).as_ptr(),
            null_mut(),
            null_mut(),
            SW_SHOWNORMAL,
        );
        return;
    }
    let (sort_col, sort_desc, show_hidden) = STATE.with(|s| {
        let s = s.borrow();
        (s.sort_col, s.sort_desc, s.show_hidden)
    });
    let mut entries = match &loc {
        Location::Home => Vec::new(),
        Location::Dir(d) => {
            if !d.is_dir() {
                return;
            }
            read_entries(d)
        }
        Location::ShellUri(_) => return,
    };
    sort_entries(&mut entries, sort_col, sort_desc);
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let idx = s.active_tab;
        if let Some(tab) = s.tabs.get_mut(idx) {
            let same = tab.loc == loc;
            if push_hist && !same {
                let old = tab.loc.clone();
                tab.back.push(old);
                tab.fwd.clear();
            }
            tab.loc = loc;
            tab.entries = entries;
            if !same {
                tab.selected.clear();
                tab.anchor = -1;
                tab.focused = -1;
                tab.scroll = 0;
            }
            apply_filter(tab, show_hidden);
        }
        s.focus = FocusMode::List;
    });
}

unsafe fn open_new_tab(loc: Location) {
    let (sort_col, sort_desc, show_hidden) = STATE.with(|s| {
        let s = s.borrow();
        (s.sort_col, s.sort_desc, s.show_hidden)
    });
    let mut entries = match &loc {
        Location::Home | Location::ShellUri(_) => Vec::new(),
        Location::Dir(d) => read_entries(d),
    };
    sort_entries(&mut entries, sort_col, sort_desc);
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let mut tab = TabState {
            loc,
            back: Vec::new(),
            fwd: Vec::new(),
            entries,
            filtered: Vec::new(),
            search: String::new(),
            selected: BTreeSet::new(),
            anchor: -1,
            focused: -1,
            scroll: 0,
        };
        apply_filter(&mut tab, show_hidden);
        s.tabs.push(tab);
        s.active_tab = s.tabs.len() - 1;
        s.focus = FocusMode::List;
    });
}

unsafe fn recycle_delete_paths(hwnd: HWND, paths: &[PathBuf], permanent: bool) -> bool {
    if paths.is_empty() {
        return false;
    }
    let mut from: Vec<u16> = Vec::new();
    for p in paths {
        from.extend(p.to_string_lossy().encode_utf16());
        from.push(0);
    }
    from.push(0);
    let mut op: SHFILEOPSTRUCTW = std::mem::zeroed();
    op.hwnd = hwnd;
    op.wFunc = FO_DELETE;
    op.pFrom = from.as_ptr();
    op.fFlags = if permanent {
        (FOF_NOCONFIRMATION | FOF_SILENT) as u16
    } else {
        (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT) as u16
    };
    SHFileOperationW(&mut op) == 0 && op.fAnyOperationsAborted == 0
}

fn copy_dir_all(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            copy_dir_all(&entry.path(), &dst.join(entry.file_name()))?;
        } else {
            std::fs::copy(entry.path(), dst.join(entry.file_name()))?;
        }
    }
    Ok(())
}

fn unique_dest(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    if !p.exists() {
        return p;
    }
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| name.to_string());
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    for i in 2..1000 {
        let cand = dir.join(format!("{} ({}){}", stem, i, ext));
        if !cand.exists() {
            return cand;
        }
    }
    p
}

fn is_descendant(src: &Path, dst_dir: &Path) -> bool {
    if src == dst_dir {
        return true;
    }
    if src.is_dir() {
        let s = src.to_string_lossy().to_lowercase();
        let d = dst_dir.to_string_lossy().to_lowercase();
        if d.starts_with(&s) && (d.len() == s.len() || d.as_bytes().get(s.len()) == Some(&b'\\')) {
            return true;
        }
    }
    false
}

/// Move or copy a batch of paths into `dst_dir`. Cross-drive moves fall back
/// to copy + delete. Returns `(count_ok, undo_op)`.
unsafe fn transfer_paths(
    paths: &[PathBuf],
    dst_dir: &Path,
    is_copy: bool,
) -> (usize, Option<UndoOp>) {
    if !dst_dir.is_dir() {
        return (0, None);
    }
    let mut moved_pairs = Vec::new();
    let mut copied = Vec::new();
    for src in paths {
        if !src.exists() {
            continue;
        }
        if is_descendant(src, dst_dir) {
            continue;
        }
        if !is_copy && src.parent() == Some(dst_dir) {
            continue;
        }
        let Some(fname) = src.file_name().map(|n| n.to_string_lossy().to_string()) else {
            continue;
        };
        let dst = unique_dest(dst_dir, &fname);
        if is_copy {
            let ok = if src.is_dir() {
                copy_dir_all(src, &dst).is_ok()
            } else {
                std::fs::copy(src, &dst).is_ok()
            };
            if ok {
                copied.push(dst);
            }
        } else {
            let ok = if std::fs::rename(src, &dst).is_ok() {
                true
            } else {
                let c_ok = if src.is_dir() {
                    copy_dir_all(src, &dst).is_ok()
                } else {
                    std::fs::copy(src, &dst).is_ok()
                };
                if c_ok {
                    if src.is_dir() {
                        std::fs::remove_dir_all(src).is_ok()
                    } else {
                        std::fs::remove_file(src).is_ok()
                    }
                } else {
                    false
                }
            };
            if ok {
                moved_pairs.push((src.clone(), dst));
            }
        }
    }
    if is_copy {
        let n = copied.len();
        (n, if n > 0 { Some(UndoOp::Copy { created: copied }) } else { None })
    } else {
        let n = moved_pairs.len();
        (
            n,
            if n > 0 {
                Some(UndoOp::Move { pairs: moved_pairs })
            } else {
                None
            },
        )
    }
}

unsafe fn set_clipboard_files(paths: &[PathBuf], cut: bool) {
    if paths.is_empty() {
        return;
    }
    let mut wide_list: Vec<u16> = Vec::new();
    for p in paths {
        wide_list.extend(p.to_string_lossy().encode_utf16());
        wide_list.push(0);
    }
    wide_list.push(0);

    if OpenClipboard(null_mut()) == 0 {
        return;
    }
    EmptyClipboard();

    let hdr_size = std::mem::size_of::<DROPFILES>();
    let total = hdr_size + wide_list.len() * 2;
    let hdrop = GlobalAlloc(GMEM_MOVEABLE, total);
    if !hdrop.is_null() {
        let ptr = GlobalLock(hdrop) as *mut u8;
        if !ptr.is_null() {
            let df = ptr as *mut DROPFILES;
            (*df).pFiles = hdr_size as u32;
            (*df).pt = POINT { x: 0, y: 0 };
            (*df).fNC = 0;
            (*df).fWide = 1;
            std::ptr::copy_nonoverlapping(
                wide_list.as_ptr() as *const u8,
                ptr.add(hdr_size),
                wide_list.len() * 2,
            );
            GlobalUnlock(hdrop);
            SetClipboardData(CF_HDROP, hdrop as _);
        }
    }

    let fmt = RegisterClipboardFormatW(wide("Preferred DropEffect").as_ptr());
    if fmt != 0 {
        let hfx = GlobalAlloc(GMEM_MOVEABLE, 4);
        if !hfx.is_null() {
            let ptr = GlobalLock(hfx) as *mut u32;
            if !ptr.is_null() {
                *ptr = if cut { DROPEFFECT_MOVE } else { DROPEFFECT_COPY };
                GlobalUnlock(hfx);
                SetClipboardData(fmt, hfx as _);
            }
        }
    }
    CloseClipboard();
}

unsafe fn read_clipboard_files() -> Option<ClipState> {
    if OpenClipboard(null_mut()) == 0 {
        return None;
    }
    let hdata = GetClipboardData(CF_HDROP);
    if hdata.is_null() {
        CloseClipboard();
        return None;
    }
    let hdrop = hdata as HDROP;
    let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, null_mut(), 0);
    let mut paths = Vec::new();
    for i in 0..count {
        let len = DragQueryFileW(hdrop, i, null_mut(), 0) as usize;
        if len == 0 {
            continue;
        }
        let mut buf = vec![0u16; len + 1];
        DragQueryFileW(hdrop, i, buf.as_mut_ptr(), len as u32 + 1);
        paths.push(PathBuf::from(String::from_utf16_lossy(&buf[..len])));
    }
    let fmt = RegisterClipboardFormatW(wide("Preferred DropEffect").as_ptr());
    let mut cut = false;
    if fmt != 0 {
        let hfx = GetClipboardData(fmt);
        if !hfx.is_null() {
            let ptr = GlobalLock(hfx) as *const u32;
            if !ptr.is_null() {
                cut = (*ptr & DROPEFFECT_MOVE) != 0;
                GlobalUnlock(hfx);
            }
        }
    }
    CloseClipboard();
    if paths.is_empty() {
        None
    } else {
        Some(ClipState { paths, cut })
    }
}

unsafe fn paste_clip(hwnd: HWND) {
    let clip = read_clipboard_files().or_else(|| STATE.with(|s| s.borrow().clip.clone()));
    let Some(clip) = clip else {
        return;
    };
    let Some(dst_dir) = STATE.with(|s| match s.borrow().tabs.get(s.borrow().active_tab).map(|t| &t.loc) {
        Some(Location::Dir(d)) => Some(d.clone()),
        _ => None,
    }) else {
        return;
    };
    let (count, undo) = transfer_paths(&clip.paths, &dst_dir, !clip.cut);
    if count > 0 {
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            s.status_note = if clip.cut {
                format!("Moved {} item{}", count, if count == 1 { "" } else { "s" })
            } else {
                format!("Copied {} item{}", count, if count == 1 { "" } else { "s" })
            };
            if clip.cut {
                s.clip = None;
            }
            if let Some(u) = undo {
                s.undo.push(u);
            }
        });
        if clip.cut && OpenClipboard(null_mut()) != 0 {
            EmptyClipboard();
            CloseClipboard();
        }
        navigate_active(Location::Dir(dst_dir), false);
        InvalidateRect(hwnd, null_mut(), FALSE);
    }
}

unsafe fn perform_undo(hwnd: HWND) {
    let op = STATE.with(|s| s.borrow_mut().undo.pop());
    let Some(op) = op else {
        STATE.with(|s| s.borrow_mut().status_note = "Nothing to undo".to_string());
        InvalidateRect(hwnd, null_mut(), FALSE);
        return;
    };
    let msg = match op {
        UndoOp::Rename { from, to } => {
            if std::fs::rename(&to, &from).is_ok() {
                "Undid rename".to_string()
            } else {
                "Undo rename failed".to_string()
            }
        }
        UndoOp::Move { pairs } => {
            let mut ok = 0;
            for (orig, moved) in pairs {
                if std::fs::rename(&moved, &orig).is_ok() {
                    ok += 1;
                }
            }
            format!("Undid move ({} item{})", ok, if ok == 1 { "" } else { "s" })
        }
        UndoOp::Copy { created } => {
            let _ = recycle_delete_paths(hwnd, &created, true);
            format!(
                "Undid copy ({} item{})",
                created.len(),
                if created.len() == 1 { "" } else { "s" }
            )
        }
        UndoOp::Created { path } => {
            let _ = recycle_delete_paths(hwnd, &[path], true);
            "Undid create".to_string()
        }
    };
    STATE.with(|s| s.borrow_mut().status_note = msg);
    if let Some(cur) = STATE.with(|s| {
        s.borrow()
            .tabs
            .get(s.borrow().active_tab)
            .map(|t| t.loc.clone())
    }) {
        navigate_active(cur, false);
    }
    InvalidateRect(hwnd, null_mut(), FALSE);
}

unsafe fn apply_theme(hwnd: HWND) {
    let dark = is_dark_theme();
    STATE.with(|s| s.borrow_mut().pal = palette_for(dark));
    let flag: i32 = if dark { 1 } else { 0 };
    let _ = DwmSetWindowAttribute(
        hwnd,
        20,
        &flag as *const i32 as *const core::ffi::c_void,
        std::mem::size_of::<i32>() as u32,
    );
    let backdrop: i32 = 4; // DWMSBT_TABBEDWINDOW (Mica Alt)
    let _ = DwmSetWindowAttribute(
        hwnd,
        38,
        &backdrop as *const i32 as *const core::ffi::c_void,
        std::mem::size_of::<i32>() as u32,
    );
    let cap_col: u32 = if dark { rgb(12, 17, 29) } else { rgb(232, 240, 250) };
    let _ = DwmSetWindowAttribute(
        hwnd,
        35, // DWMWA_CAPTION_COLOR
        &cap_col as *const u32 as *const core::ffi::c_void,
        4,
    );
    let border_col: u32 = if dark { rgb(64, 82, 114) } else { rgb(203, 213, 225) };
    let _ = DwmSetWindowAttribute(
        hwnd,
        34, // DWMWA_BORDER_COLOR
        &border_col as *const u32 as *const core::ffi::c_void,
        4,
    );
    let corner_pref: i32 = 2; // DWMWCP_ROUND (16px Windows 11 rounded corners)
    let _ = DwmSetWindowAttribute(
        hwnd,
        33, // DWMWA_WINDOW_CORNER_PREFERENCE
        &corner_pref as *const i32 as *const core::ffi::c_void,
        4,
    );
    // Fully solid window: no layered alpha, nothing shows through.
}

unsafe fn copy_text_to_clipboard(text: &str) {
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
            SetClipboardData(CF_UNICODETEXT, hmem as _);
        }
    }
    CloseClipboard();
}

unsafe fn open_entry(e: &Entry) {
    if e.is_dir {
        navigate_active(Location::Dir(e.path.clone()), true);
        return;
    }
    let ext = e
        .path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let companion = if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "bmp" | "gif" | "ico" | "tif" | "tiff") {
        Some("winrust-viewer.exe")
    } else if matches!(ext.as_str(), "txt" | "log" | "md" | "ini" | "cfg") {
        Some("winrust-notepad.exe")
    } else {
        None
    };
    if let Some(exe_name) = companion {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let exe = PathBuf::from(local)
                .join("Programs")
                .join("winrust-taskbar")
                .join(exe_name);
            if exe.exists() {
                let arg = format!("\"{}\"", e.path.to_string_lossy());
                let _ = ShellExecuteW(
                    null_mut(),
                    wide("open").as_ptr(),
                    wide(&exe.to_string_lossy()).as_ptr(),
                    wide(&arg).as_ptr(),
                    null_mut(),
                    SW_SHOWNORMAL,
                );
                return;
            }
        }
    }
    let _ = ShellExecuteW(
        null_mut(),
        wide("open").as_ptr(),
        wide(&e.path.to_string_lossy()).as_ptr(),
        null_mut(),
        null_mut(),
        SW_SHOWNORMAL,
    );
}

fn selected_entries(s: &ExState) -> Vec<Entry> {
    let Some(tab) = s.tabs.get(s.active_tab) else {
        return Vec::new();
    };
    tab.selected
        .iter()
        .filter_map(|&fi| tab.filtered.get(fi))
        .filter_map(|&ei| tab.entries.get(ei))
        .cloned()
        .collect()
}

fn single_selected_entry(s: &ExState) -> Option<Entry> {
    let tab = s.tabs.get(s.active_tab)?;
    let fi = tab.primary_selected()?;
    let &ei = tab.filtered.get(fi)?;
    tab.entries.get(ei).cloned()
}

fn pt_in(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn rects_intersect(a: &RECT, b: &RECT) -> bool {
    a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
}

fn norm_rect(a: POINT, b: POINT) -> RECT {
    RECT {
        left: a.x.min(b.x),
        top: a.y.min(b.y),
        right: a.x.max(b.x),
        bottom: a.y.max(b.y),
    }
}

fn title_btn_rects(w: i32) -> (RECT, RECT, RECT, RECT) {
    let bw = 40;
    let bh = 32;
    let top = (TITLE_H - bh) / 2;
    // Close fills a full-height caption column flush to the top-right corner; Min/Max keep compact pills.
    let col = 46;
    let close_r = RECT {
        left: w - col,
        top: 0,
        right: w,
        bottom: TITLE_H,
    };
    let max_r = RECT {
        left: close_r.left - bw,
        top,
        right: close_r.left,
        bottom: top + bh,
    };
    let min_r = RECT {
        left: max_r.left - bw,
        top,
        right: max_r.left,
        bottom: top + bh,
    };
    let sw = 340.min((w - 420).max(180));
    let sl = ((w - sw) / 2).max(240).min(min_r.left - sw - 16);
    let search_r = RECT {
        left: sl,
        top: (TITLE_H - 34) / 2,
        right: (sl + sw).min(min_r.left - 12),
        bottom: (TITLE_H + 34) / 2,
    };
    (search_r, min_r, max_r, close_r)
}

fn snap_popover_rect(w: i32) -> RECT {
    let pop_w = 252;
    let pop_h = 154;
    let right = (w - 10).max(pop_w + 10);
    RECT {
        left: right - pop_w,
        top: TITLE_H - 2,
        right,
        bottom: TITLE_H - 2 + pop_h,
    }
}

/// Returns `(rect, label, fx0, fy0, fx1, fy1)` for all 11 Snap Layout zones.
fn snap_zone_rects(w: i32) -> Vec<(RECT, &'static str, f64, f64, f64, f64)> {
    let p = snap_popover_rect(w);
    let pad = 12;
    let gap = 10;
    let inner_g = 4;
    let gw = (p.right - p.left - pad * 2 - gap) / 2;
    let gh = (p.bottom - p.top - pad * 2 - gap) / 2;

    let gx0 = p.left + pad;
    let gx1 = gx0 + gw + gap;
    let gy0 = p.top + pad;
    let gy1 = gy0 + gh + gap;

    let mut out = Vec::with_capacity(11);
    // Group 0: [50 | 50]
    let w50 = (gw - inner_g) / 2;
    out.push((RECT { left: gx0, top: gy0, right: gx0 + w50, bottom: gy0 + gh }, "50", 0.0, 0.0, 0.5, 1.0));
    out.push((RECT { left: gx0 + w50 + inner_g, top: gy0, right: gx0 + gw, bottom: gy0 + gh }, "50", 0.5, 0.0, 1.0, 1.0));

    // Group 1: [65 | 35]
    let w65 = ((gw - inner_g) * 65) / 100;
    out.push((RECT { left: gx1, top: gy0, right: gx1 + w65, bottom: gy0 + gh }, "65", 0.0, 0.0, 0.65, 1.0));
    out.push((RECT { left: gx1 + w65 + inner_g, top: gy0, right: gx1 + gw, bottom: gy0 + gh }, "35", 0.65, 0.0, 1.0, 1.0));

    // Group 2: [33 | 33 | 33]
    let w33 = (gw - inner_g * 2) / 3;
    out.push((RECT { left: gx0, top: gy1, right: gx0 + w33, bottom: gy1 + gh }, "33", 0.0, 0.0, 1.0 / 3.0, 1.0));
    out.push((RECT { left: gx0 + w33 + inner_g, top: gy1, right: gx0 + w33 * 2 + inner_g, bottom: gy1 + gh }, "33", 1.0 / 3.0, 0.0, 2.0 / 3.0, 1.0));
    out.push((RECT { left: gx0 + (w33 + inner_g) * 2, top: gy1, right: gx0 + gw, bottom: gy1 + gh }, "33", 2.0 / 3.0, 0.0, 1.0, 1.0));

    // Group 3: [2x2 grid]
    let qw = (gw - inner_g) / 2;
    let qh = (gh - inner_g) / 2;
    out.push((RECT { left: gx1, top: gy1, right: gx1 + qw, bottom: gy1 + qh }, "", 0.0, 0.0, 0.5, 0.5));
    out.push((RECT { left: gx1 + qw + inner_g, top: gy1, right: gx1 + gw, bottom: gy1 + qh }, "", 0.5, 0.0, 1.0, 0.5));
    out.push((RECT { left: gx1, top: gy1 + qh + inner_g, right: gx1 + qw, bottom: gy1 + gh }, "", 0.0, 0.5, 0.5, 1.0));
    out.push((RECT { left: gx1 + qw + inner_g, top: gy1 + qh + inner_g, right: gx1 + gw, bottom: gy1 + gh }, "", 0.5, 0.5, 1.0, 1.0));
    out
}

unsafe fn apply_snap_zone(hwnd: HWND, zone_idx: usize) {
    let zones = snap_zone_rects(1000);
    let Some(&(_, _, fx0, fy0, fx1, fy1)) = zones.get(zone_idx) else {
        return;
    };
    let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(mon, &mut mi) == 0 {
        return;
    }
    let margin = 12;
    let wa = mi.rcWork;
    let aw = (wa.right - wa.left - margin * 2).max(400);
    let ah = (wa.bottom - wa.top - margin * 2).max(300);
    let x = wa.left + margin + (aw as f64 * fx0).round() as i32;
    let y = wa.top + margin + (ah as f64 * fy0).round() as i32;
    let rw = ((aw as f64 * (fx1 - fx0)).round() as i32).max(320);
    let rh = ((ah as f64 * (fy1 - fy0)).round() as i32).max(240);
    if IsZoomed(hwnd) != 0 {
        ShowWindow(hwnd, SW_RESTORE);
    }
    SetWindowPos(hwnd, null_mut(), x, y, rw, rh, SWP_NOZORDER | SWP_NOACTIVATE);
}

fn nav_rects(w: i32) -> (RECT, RECT, RECT, RECT, RECT, RECT) {
    let t = TITLE_H + TAB_BAR_H + 6;
    let b = TITLE_H + TAB_BAR_H + NAV_BAR_H - 6;
    let base_x = SIDEBAR_W + 14;
    let r_search = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    (
        RECT { left: base_x, top: t, right: base_x + 28, bottom: b },
        RECT { left: base_x + 32, top: t, right: base_x + 60, bottom: b },
        RECT { left: base_x + 64, top: t, right: base_x + 92, bottom: b },
        RECT { left: base_x + 96, top: t, right: base_x + 124, bottom: b },
        RECT {
            left: base_x + 134,
            top: t,
            right: (w - 14).max(base_x + 220),
            bottom: b,
        },
        r_search,
    )
}

fn get_thumb_cached(path: &Path, icon_key: &str) -> Option<ThumbEntry> {
    if !is_image_ext(icon_key) {
        return None;
    }
    let existing = STATE.with(|s| s.borrow().thumbs.get(path).copied());
    if let Some(opt) = existing {
        return opt;
    }
    let loaded = unsafe { load_thumbnail(path) };
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        if s.thumbs.len() > 240 {
            for (_, v) in s.thumbs.drain() {
                if let Some(t) = v {
                    unsafe {
                        let _ = DeleteObject(t.hbm as HGDIOBJ);
                    }
                }
            }
        }
        s.thumbs.insert(path.to_path_buf(), loaded);
    });
    loaded
}

fn cmd_rects(w: i32, view: ViewMode, show_hidden: bool) -> Vec<(RECT, String, i32)> {
    let t = TITLE_H + TAB_BAR_H + NAV_BAR_H + 5;
    let b = TITLE_H + TAB_BAR_H + NAV_BAR_H + CMD_BAR_H - 5;
    let mut x = SIDEBAR_W + 14;
    let view_lbl = if view == ViewMode::Details {
        "Cards"
    } else {
        "Details"
    };
    let hid_lbl = if show_hidden {
        "Hidden: On"
    } else {
        "Hidden: Off"
    };
    let prev_lbl = if PREVIEW_OPEN.load(Ordering::Relaxed) {
        "Preview: On"
    } else {
        "Preview"
    };
    let items: [(i32, &str, i32); 11] = [
        (64, "New", HIT_CMD_NEW),
        (52, "Cut", HIT_CMD_CUT),
        (58, "Copy", HIT_CMD_COPY),
        (62, "Paste", HIT_CMD_PASTE),
        (72, "Rename", HIT_CMD_RENAME),
        (68, "Delete", HIT_CMD_DELETE),
        (60, "Sort", HIT_CMD_SORT),
        (68, view_lbl, HIT_CMD_VIEW),
        (108, hid_lbl, HIT_CMD_HIDDEN),
        (86, prev_lbl, HIT_CMD_PREVIEW),
        (114, "Open Terminal", HIT_CMD_TERM),
    ];
    let mut out = Vec::with_capacity(items.len());
    for (cw, lbl, id) in items {
        if id == HIT_CMD_SORT {
            x += 8; // visual gap for hairline divider between file ops & view tools
        }
        if x + cw > w - 10 {
            break;
        }
        out.push((
            RECT {
                left: x,
                top: t,
                right: x + cw,
                bottom: b,
            },
            lbl.to_string(),
            id,
        ));
        x += cw + 4;
    }
    out
}

fn crumb_rects(path_r: &RECT, loc: &Location) -> Vec<(RECT, String, Location)> {
    let mut out = Vec::new();
    let mut x = path_r.left + 10;
    match loc {
        Location::Home | Location::ShellUri(_) => {
            out.push((
                RECT {
                    left: x,
                    top: path_r.top + 3,
                    right: x + 64,
                    bottom: path_r.bottom - 3,
                },
                "Home".to_string(),
                Location::Home,
            ));
        }
        Location::Dir(p) => {
            for (label, nav) in breadcrumbs(p) {
                let cw = (label.len() as i32 * 7 + 18).clamp(34, 150);
                if x + cw > path_r.right - 8 {
                    break;
                }
                out.push((
                    RECT {
                        left: x,
                        top: path_r.top + 3,
                        right: x + cw,
                        bottom: path_r.bottom - 3,
                    },
                    label,
                    Location::Dir(nav),
                ));
                x += cw + 12;
            }
        }
    }
    out
}

fn tab_rects(w: i32, count: usize) -> (Vec<(RECT, RECT)>, RECT) {
    let base_x = SIDEBAR_W + 14;
    let max_avail = (w - base_x - 48).max(120);
    let tw = (max_avail / count.max(1) as i32).clamp(110, 200);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let l = base_x + i as i32 * (tw + 6);
        let r = l + tw;
        out.push((
            RECT {
                left: l,
                top: TITLE_H + 6,
                right: r,
                bottom: TITLE_H + TAB_BAR_H,
            },
            RECT {
                left: r - 24,
                top: TITLE_H + 10,
                right: r - 6,
                bottom: TITLE_H + TAB_BAR_H - 5,
            },
        ));
    }
    let pl = base_x + count as i32 * (tw + 6) + 2;
    (
        out,
        RECT {
            left: pl,
            top: TITLE_H + 8,
            right: pl + 28,
            bottom: TITLE_H + TAB_BAR_H - 4,
        },
    )
}

fn side_rect(i: usize) -> RECT {
    let top = TITLE_H + 14 + i as i32 * 32;
    RECT {
        left: 10,
        top,
        right: SIDEBAR_W - 10,
        bottom: top + 28,
    }
}

fn col_bounds(w: i32) -> (i32, i32, i32) {
    let cw = content_right(w);
    (cw - 415, cw - 270, cw - 96)
}

fn grid_cols(w: i32) -> usize {
    let cw = content_right(w);
    let avail = (cw - SIDEBAR_W - 32).max(200);
    if avail >= 920 {
        3
    } else if avail >= 480 {
        2
    } else {
        1
    }
}

fn list_area(w: i32, h: i32, view: ViewMode) -> RECT {
    let cw = content_right(w);
    let top_y = TITLE_H + TAB_BAR_H + NAV_BAR_H + CMD_BAR_H;
    let list_top = if view == ViewMode::Details {
        top_y + COL_HDR_H
    } else {
        top_y + 12
    };
    RECT {
        left: SIDEBAR_W + 14,
        top: list_top,
        right: cw - 16,
        bottom: h - STATUS_H,
    }
}

fn visible_capacity(w: i32, h: i32, view: ViewMode) -> usize {
    let area = list_area(w, h, view);
    let ah = (area.bottom - area.top).max(1);
    match view {
        ViewMode::Details => (ah / ROW_H).max(1) as usize,
        ViewMode::Icons => ((ah / (GRID_CELL_H + 10)).max(1) as usize) * grid_cols(w),
    }
}

fn item_rect(w: i32, h: i32, view: ViewMode, scroll: i32, fidx: usize) -> Option<RECT> {
    let area = list_area(w, h, view);
    let sc = scroll.max(0) as usize;
    if fidx < sc {
        return None;
    }
    let rel = fidx - sc;
    match view {
        ViewMode::Details => {
            let top = area.top + rel as i32 * ROW_H + 1;
            let bot = top + ROW_H - 1;
            if top >= area.bottom {
                return None;
            }
            Some(RECT {
                left: area.left,
                top,
                right: area.right,
                bottom: bot,
            })
        }
        ViewMode::Icons => {
            let cols = grid_cols(w);
            let gap = 12;
            let card_w = ((area.right - area.left - gap * (cols as i32 - 1)) / cols as i32).max(160);
            let row = (rel / cols) as i32;
            let col = (rel % cols) as i32;
            let left = area.left + col * (card_w + gap);
            let top = area.top + row * (GRID_CELL_H + 10);
            if top >= area.bottom {
                return None;
            }
            Some(RECT {
                left,
                top,
                right: left + card_w,
                bottom: top + GRID_CELL_H,
            })
        }
    }
}

fn home_qa_rect(w: i32, idx: usize) -> RECT {
    let cols = 2;
    let gap = 14;
    let cw = ((w - SIDEBAR_W - 44 - gap * (cols - 1)) / cols).clamp(180, 340);
    let r = (idx / cols as usize) as i32;
    let c = (idx % cols as usize) as i32;
    let top = TITLE_H + TAB_BAR_H + NAV_BAR_H + CMD_BAR_H + 46 + r * 78;
    let left = SIDEBAR_W + 20 + c * (cw + gap);
    RECT {
        left,
        top,
        right: left + cw,
        bottom: top + 66,
    }
}

fn home_drv_rect(w: i32, qa_count: usize, idx: usize) -> RECT {
    let qa_rows = ((qa_count + 1) / 2) as i32;
    let base_y = TITLE_H + TAB_BAR_H + NAV_BAR_H + CMD_BAR_H + 46 + qa_rows * 78 + 42;
    let cols = 2;
    let gap = 14;
    let cw = ((w - SIDEBAR_W - 44 - gap * (cols - 1)) / cols).clamp(190, 340);
    let r = (idx / cols as usize) as i32;
    let c = (idx % cols as usize) as i32;
    let top = base_y + r * 78;
    let left = SIDEBAR_W + 20 + c * (cw + gap);
    RECT {
        left,
        top,
        right: left + cw,
        bottom: top + 66,
    }
}

fn hit_test(w: i32, h: i32, x: i32, y: i32) -> i32 {
    let (tab_count, side_count, qa_count, drv_count, scroll, flen, focus, loc, view, show_hidden, snap_open) =
        STATE.with(|s| {
            let s = s.borrow();
            let (sc, fl, lc) = s
                .tabs
                .get(s.active_tab)
                .map(|t| (t.scroll, t.filtered.len(), t.loc.clone()))
                .unwrap_or((0, 0, Location::Home));
            (
                s.tabs.len(),
                s.sidebar.len(),
                s.home_qa.len(),
                s.home_drives.len(),
                sc,
                fl,
                s.focus,
                lc,
                s.view,
                s.show_hidden,
                s.snap_open,
            )
        });

    if snap_open {
        let pop = snap_popover_rect(w);
        if pt_in(&pop, x, y) {
            for (i, (zr, _, _, _, _, _)) in snap_zone_rects(w).iter().enumerate() {
                if pt_in(zr, x, y) {
                    return HIT_SNAP_BASE - i as i32;
                }
            }
            return HIT_WIN_MAX; // keep popover open inside padding
        }
    }

    if y < TITLE_H {
        let (r_search, r_min, r_max, r_close) = title_btn_rects(w);
        if pt_in(&r_close, x, y) {
            return HIT_WIN_CLOSE;
        }
        if pt_in(&r_max, x, y) {
            return HIT_WIN_MAX;
        }
        if pt_in(&r_min, x, y) {
            return HIT_WIN_MIN;
        }
        if pt_in(&r_search, x, y) {
            return HIT_TITLE_SEARCH;
        }
        return HIT_NONE;
    }
    if x < SIDEBAR_W && y < h - STATUS_H {
        for i in 0..side_count {
            if pt_in(&side_rect(i), x, y) {
                return HIT_SIDE_BASE - i as i32;
            }
        }
        return HIT_NONE;
    }
    if y < TITLE_H + TAB_BAR_H {
        let (trs, plus_r) = tab_rects(w, tab_count);
        if pt_in(&plus_r, x, y) {
            return HIT_NEW_TAB;
        }
        for (i, (tr, cr)) in trs.iter().enumerate() {
            if tab_count > 1 && pt_in(cr, x, y) {
                return HIT_TAB_CLOSE_BASE - i as i32;
            }
            if pt_in(tr, x, y) {
                return HIT_TAB_BASE - i as i32;
            }
        }
        return HIT_NONE;
    }
    if y < TITLE_H + TAB_BAR_H + NAV_BAR_H {
        let (rb, rf, ru, rr, rp, rs) = nav_rects(w);
        if pt_in(&rb, x, y) {
            return HIT_BACK;
        }
        if pt_in(&rf, x, y) {
            return HIT_FWD;
        }
        if pt_in(&ru, x, y) {
            return HIT_UP;
        }
        if pt_in(&rr, x, y) {
            return HIT_REFRESH;
        }
        if pt_in(&rs, x, y) {
            return HIT_SEARCH;
        }
        if pt_in(&rp, x, y) {
            if focus != FocusMode::Path {
                for (i, (cr, _, _)) in crumb_rects(&rp, &loc).iter().enumerate() {
                    if pt_in(cr, x, y) {
                        return HIT_CRUMB_BASE - i as i32;
                    }
                }
            }
            return HIT_PATH;
        }
        return HIT_NONE;
    }
    if y < TITLE_H + TAB_BAR_H + NAV_BAR_H + CMD_BAR_H {
        for (r, _, id) in cmd_rects(w, view, show_hidden) {
            if pt_in(&r, x, y) {
                return id;
            }
        }
        return HIT_NONE;
    }
    if x < SIDEBAR_W {
        for i in 0..side_count {
            if pt_in(&side_rect(i), x, y) {
                return HIT_SIDE_BASE - i as i32;
            }
        }
        return HIT_NONE;
    }
    if loc == Location::Home {
        for i in 0..qa_count {
            if pt_in(&home_qa_rect(w, i), x, y) {
                return HIT_HOME_QA_BASE - i as i32;
            }
        }
        for i in 0..drv_count {
            if pt_in(&home_drv_rect(w, qa_count, i), x, y) {
                return HIT_HOME_DRV_BASE - i as i32;
            }
        }
        return HIT_NONE;
    }
    let hdr_y = TITLE_H + TAB_BAR_H + NAV_BAR_H + CMD_BAR_H;
    if view == ViewMode::Details && y >= hdr_y && y < hdr_y + COL_HDR_H {
        let (date_x, type_x, size_x) = col_bounds(w);
        if x < date_x {
            return HIT_COL_BASE;
        }
        if x < type_x {
            return HIT_COL_BASE - 1;
        }
        if x < size_x {
            return HIT_COL_BASE - 2;
        }
        return HIT_COL_BASE - 3;
    }
    let area = list_area(w, h, view);
    if pt_in(&area, x, y) {
        let sc = scroll.max(0) as usize;
        let vis = visible_capacity(w, h, view);
        for fidx in sc..(sc + vis).min(flen) {
            if let Some(ir) = item_rect(w, h, view, scroll, fidx) {
                if pt_in(&ir, x, y) {
                    return fidx as i32;
                }
            }
        }
    }
    HIT_NONE
}

/// Resolve a drop target directory given a hit-test code (for both internal
/// drag-and-drop and external `WM_DROPFILES`).
fn drop_dir_for_hit(w: i32, h: i32, hit: i32) -> Option<PathBuf> {
    STATE.with(|s| {
        let s = s.borrow();
        let tab = s.tabs.get(s.active_tab)?;
        if hit >= 0 {
            let &ei = tab.filtered.get(hit as usize)?;
            let e = tab.entries.get(ei)?;
            if e.is_dir {
                return Some(e.path.clone());
            }
        } else if hit <= HIT_SIDE_BASE && hit > HIT_SIDE_BASE - 64 {
            let idx = (HIT_SIDE_BASE - hit) as usize;
            if let Some((_, Location::Dir(p))) = s.sidebar.get(idx) {
                return Some(p.clone());
            }
        } else if hit <= HIT_CRUMB_BASE && hit > HIT_CRUMB_BASE - 32 {
            let idx = (HIT_CRUMB_BASE - hit) as usize;
            let (_, _, _, _, rp, _) = nav_rects(w);
            if let Some((_, _, Location::Dir(p))) = crumb_rects(&rp, &tab.loc).into_iter().nth(idx)
            {
                return Some(p);
            }
        } else if hit <= HIT_TAB_BASE && hit > HIT_TAB_BASE - 64 {
            let idx = (HIT_TAB_BASE - hit) as usize;
            if let Some(t) = s.tabs.get(idx) {
                if let Location::Dir(ref p) = t.loc {
                    return Some(p.clone());
                }
            }
        } else if hit <= HIT_HOME_QA_BASE && hit > HIT_HOME_QA_BASE - 32 {
            let idx = (HIT_HOME_QA_BASE - hit) as usize;
            if let Some(q) = s.home_qa.get(idx) {
                return Some(q.path.clone());
            }
        } else if hit <= HIT_HOME_DRV_BASE && hit > HIT_HOME_DRV_BASE - 32 {
            let idx = (HIT_HOME_DRV_BASE - hit) as usize;
            if let Some(d) = s.home_drives.get(idx) {
                return Some(d.path.clone());
            }
        }
        let _ = h;
        None
    })
}

unsafe fn round_rect_fill(dc: HDC, r: &RECT, rad: i32, fill: u32, border: Option<u32>) {
    let w = r.right - r.left;
    let h = r.bottom - r.top;
    if w <= 0 || h <= 0 {
        return;
    }
    if rad <= 0 {
        let br = CreateSolidBrush(fill);
        FillRect(dc, r, br);
        DeleteObject(br as HGDIOBJ);
        if let Some(bc) = border {
            let pen = CreatePen(PS_SOLID, 1, bc);
            let ob = SelectObject(dc, GetStockObject(NULL_BRUSH));
            let op = SelectObject(dc, pen as HGDIOBJ);
            Rectangle(dc, r.left, r.top, r.right, r.bottom);
            SelectObject(dc, op);
            SelectObject(dc, ob);
            DeleteObject(pen as HGDIOBJ);
        }
        return;
    }
    let rad_f = (rad as f32).min(w as f32 * 0.5).min(h as f32 * 0.5);
    let tmp_dc = CreateCompatibleDC(dc);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        },
        bmiColors: [std::mem::zeroed(); 1],
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let dib = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
    if !dib.is_null() && !bits.is_null() {
        let old = SelectObject(tmp_dc, dib as HGDIOBJ);
        let px = std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize);
        let (fr, fg, fb) = ((fill & 0xFF) as f32, ((fill >> 8) & 0xFF) as f32, ((fill >> 16) & 0xFF) as f32);
        let (br, bg, bb) = match border {
            Some(bc) => ((bc & 0xFF) as f32, ((bc >> 8) & 0xFF) as f32, ((bc >> 16) & 0xFF) as f32),
            None => (fr, fg, fb),
        };
        let hx = w as f32 * 0.5;
        let hy = h as f32 * 0.5;
        for y in 0..h {
            let qy = (y as f32 + 0.5 - hy).abs() - (hy - rad_f);
            for x in 0..w {
                let qx = (x as f32 + 0.5 - hx).abs() - (hx - rad_f);
                let dist = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - rad_f;
                let outer_a = (0.5 - dist).clamp(0.0, 1.0);
                if outer_a <= 0.0 {
                    px[(y * w + x) as usize] = 0;
                    continue;
                }
                let (cr, cg, cb) = if border.is_some() {
                    let b_mix = (dist + 1.0).clamp(0.0, 1.0);
                    (fr * (1.0 - b_mix) + br * b_mix, fg * (1.0 - b_mix) + bg * b_mix, fb * (1.0 - b_mix) + bb * b_mix)
                } else {
                    (fr, fg, fb)
                };
                let pa = (outer_a * 255.0) as u32;
                let pr = (cr * outer_a) as u32;
                let pg = (cg * outer_a) as u32;
                let pb = (cb * outer_a) as u32;
                px[(y * w + x) as usize] = (pa << 24) | (pr << 16) | (pg << 8) | pb;
            }
        }
        let bf = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        AlphaBlend(dc, r.left, r.top, w, h, tmp_dc, 0, 0, w, h, bf);
        SelectObject(tmp_dc, old);
        DeleteObject(dib as HGDIOBJ);
    }
    DeleteDC(tmp_dc);
}

unsafe fn stroke_round_rect(dc: HDC, r: &RECT, rad: i32, color: u32, width: i32) {
    let w = r.right - r.left;
    let h = r.bottom - r.top;
    if w <= 0 || h <= 0 {
        return;
    }
    let rad_f = (rad as f32).min(w as f32 * 0.5).min(h as f32 * 0.5).max(0.0);
    let sw = width.max(1) as f32;
    let tmp_dc = CreateCompatibleDC(dc);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        },
        bmiColors: [std::mem::zeroed(); 1],
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let dib = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
    if !dib.is_null() && !bits.is_null() {
        let old = SelectObject(tmp_dc, dib as HGDIOBJ);
        let px = std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize);
        let (cr, cg, cb) = ((color & 0xFF) as f32, ((color >> 8) & 0xFF) as f32, ((color >> 16) & 0xFF) as f32);
        let hx = w as f32 * 0.5;
        let hy = h as f32 * 0.5;
        for y in 0..h {
            let qy = (y as f32 + 0.5 - hy).abs() - (hy - rad_f);
            for x in 0..w {
                let qx = (x as f32 + 0.5 - hx).abs() - (hx - rad_f);
                let dist = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - rad_f;
                let a = (0.5 - (dist + sw * 0.5).abs() + sw * 0.5).clamp(0.0, 1.0);
                if a <= 0.0 {
                    px[(y * w + x) as usize] = 0;
                } else {
                    px[(y * w + x) as usize] = ((a * 255.0) as u32) << 24
                        | ((cr * a) as u32) << 16
                        | ((cg * a) as u32) << 8
                        | (cb * a) as u32;
                }
            }
        }
        let bf = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        AlphaBlend(dc, r.left, r.top, w, h, tmp_dc, 0, 0, w, h, bf);
        SelectObject(tmp_dc, old);
        DeleteObject(dib as HGDIOBJ);
    }
    DeleteDC(tmp_dc);
}

/// Distance from a point to a line segment, used to build the anti-aliased
/// coverage of a stroked polyline.
fn seg_dist(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let vx = bx - ax;
    let vy = by - ay;
    let wx = px - ax;
    let wy = py - ay;
    let len2 = vx * vx + vy * vy;
    let t = if len2 > 0.0 {
        ((wx * vx + wy * vy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dx = wx - vx * t;
    let dy = wy - vy * t;
    (dx * dx + dy * dy).sqrt()
}

/// Draw a disclosure chevron (the `>` / `v` arrow of an expandable tree
/// node) as an anti-aliased stroked polyline.
///
/// The Explorer used to draw these as the Unicode characters `›` and `⌄` in
/// Segoe UI Variable, which have no real chevron glyph in that face: they
/// rendered as thin, malformed specks. Stroking the shape directly keeps
/// them crisp at every DPI and lets us control the exact geometry.
unsafe fn draw_chevron(dc: HDC, cx: i32, cy: i32, size: i32, color: u32, down: bool) {
    // True 90-degree (45-degree arms) Windows 11 Fluent chevron:
    //   down ('v'):  2*arm wide x arm tall  (e.g. ~8px x 4px at size=8)
    //   right ('>'): arm wide x 2*arm tall  (e.g. ~4px x 8px at size=8)
    let arm = (size.max(6) as f32) * 0.44;
    let half_depth = arm * 0.5;
    let stroke = 1.55f32;
    let half = stroke * 0.5;

    let (p0, p1, p2) = if down {
        (
            (cx as f32 - arm, cy as f32 - half_depth),
            (cx as f32, cy as f32 + half_depth),
            (cx as f32 + arm, cy as f32 - half_depth),
        )
    } else {
        (
            (cx as f32 - half_depth, cy as f32 - arm),
            (cx as f32 + half_depth, cy as f32),
            (cx as f32 - half_depth, cy as f32 + arm),
        )
    };

    let min_x = p0.0.min(p1.0).min(p2.0) - half - 1.0;
    let max_x = p0.0.max(p1.0).max(p2.0) + half + 1.0;
    let min_y = p0.1.min(p1.1).min(p2.1) - half - 1.0;
    let max_y = p0.1.max(p1.1).max(p2.1) + half + 1.0;
    let bx = min_x.floor() as i32;
    let by = min_y.floor() as i32;
    let w = (max_x.ceil() as i32 - bx).max(1);
    let h = (max_y.ceil() as i32 - by).max(1);

    let tmp_dc = CreateCompatibleDC(dc);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        },
        bmiColors: [std::mem::zeroed(); 1],
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let dib = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
    if !dib.is_null() && !bits.is_null() {
        let old = SelectObject(tmp_dc, dib as HGDIOBJ);
        let px = std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize);
        let (cr, cg, cb) = (
            (color & 0xFF) as f32,
            ((color >> 8) & 0xFF) as f32,
            ((color >> 16) & 0xFF) as f32,
        );
        for y in 0..h {
            for x in 0..w {
                let fx = bx as f32 + x as f32 + 0.5;
                let fy = by as f32 + y as f32 + 0.5;
                let d = seg_dist(fx, fy, p0.0, p0.1, p1.0, p1.1)
                    .min(seg_dist(fx, fy, p1.0, p1.1, p2.0, p2.1));
                let a = (half + 0.5 - d).clamp(0.0, 1.0);
                if a <= 0.0 {
                    px[(y * w + x) as usize] = 0;
                } else {
                    px[(y * w + x) as usize] = ((a * 255.0) as u32) << 24
                        | ((cr * a) as u32) << 16
                        | ((cg * a) as u32) << 8
                        | (cb * a) as u32;
                }
            }
        }
        let bf = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        AlphaBlend(dc, bx, by, w, h, tmp_dc, 0, 0, w, h, bf);
        SelectObject(tmp_dc, old);
        DeleteObject(dib as HGDIOBJ);
    }
    DeleteDC(tmp_dc);
}

unsafe fn draw_text(dc: HDC, text: &str, r: &RECT, font: HFONT, color: u32, flags: u32) {
    let mut rc = *r;
    let buf = wide(text);
    let of = SelectObject(dc, font as HGDIOBJ);
    let oc = SetTextColor(dc, color);
    SetBkMode(dc, TRANSPARENT as i32);
    DrawTextW(
        dc,
        buf.as_ptr(),
        buf.len() as i32 - 1,
        &mut rc,
        flags | DT_NOPREFIX,
    );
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
        6, // CLEARTYPE_NATURAL_QUALITY
        DEFAULT_PITCH as u32,
        wide(face).as_ptr(),
    )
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

    let (dir_icon, _, _) = get_icon_and_type("__DIR__", true);
    let (drv_icon, _, _) = get_icon_and_type("__DRIVE__", true);
    let pc_icon = shell32_small_icon(15);
    let net_icon = shell32_small_icon(17);
    let linux_icon = {
        let mut small: HICON = null_mut();
        let n = ExtractIconExW(
            wide("C:\\Windows\\System32\\wsl.exe").as_ptr(),
            0,
            null_mut(),
            &mut small,
            1,
        );
        if n > 0 && !small.is_null() {
            small
        } else {
            shell32_small_icon(14)
        }
    };
    let bin_icon = shell32_small_icon(31);
    let cp_icon = shell32_small_icon(21);

    let mem = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, w, h);
    let old_bmp = SelectObject(mem, bmp as HGDIOBJ);

    let f_ui = make_font(13, 400, "Segoe UI Variable Text");
    let f_semi = make_font(13, 600, "Segoe UI Variable Text");
    let f_hdr = make_font(14, 600, "Segoe UI Variable Display");
    let f_small = make_font(12, 400, "Segoe UI Variable Text");
    let f_mono = make_font(12, 400, "Cascadia Mono");
    let f_icon = make_font(14, 400, "Segoe Fluent Icons");
    let f_chev = make_font(10, 400, "Segoe Fluent Icons");

    // Pre-warm thumbnails for visible image entries and the selected image
    // before borrowing STATE for painting.
    let to_warm: Vec<(PathBuf, String)> = STATE.with(|s| {
        let s = s.borrow();
        let Some(tab) = s.tabs.get(s.active_tab) else {
            return Vec::new();
        };
        if tab.loc == Location::Home {
            return Vec::new();
        }
        let vis = visible_capacity(w, h, s.view);
        let mut out = Vec::new();
        for &eidx in tab
            .filtered
            .iter()
            .skip(tab.scroll.max(0) as usize)
            .take(vis)
        {
            if let Some(e) = tab.entries.get(eidx) {
                if is_image_ext(&e.icon_key) && !s.thumbs.contains_key(&e.path) {
                    out.push((e.path.clone(), e.icon_key.clone()));
                }
            }
        }
        if let Some(e) = single_selected_entry(&s) {
            if is_image_ext(&e.icon_key) && !s.thumbs.contains_key(&e.path) {
                out.push((e.path.clone(), e.icon_key.clone()));
            }
        }
        out
    });
    for (p, ext) in to_warm {
        let _ = get_thumb_cached(&p, &ext);
    }

    STATE.with(|s| {
        let s = s.borrow();
        let pal = s.pal;
        let bg = CreateSolidBrush(pal.bg);
        FillRect(mem, &rc, bg);
        DeleteObject(bg as HGDIOBJ);

        // Lumina 11 Glass Explorer custom titlebar (y = 0..TITLE_H)
        let tbr = CreateSolidBrush(pal.surface);
        FillRect(
            mem,
            &RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: TITLE_H,
            },
            tbr,
        );
        DeleteObject(tbr as HGDIOBJ);
        // Subtle specular top rim highlight
        let rim_p = CreatePen(PS_SOLID, 1, pal.border);
        let old_rp = SelectObject(mem, rim_p as HGDIOBJ);
        MoveToEx(mem, 0, TITLE_H - 1, null_mut());
        LineTo(mem, w, TITLE_H - 1);
        SelectObject(mem, old_rp);
        DeleteObject(rim_p as HGDIOBJ);

        // Titlebar left: Folder icon + "Glass Explorer" + breadcrumb subtitle
        if !dir_icon.is_null() {
            DrawIconEx(mem, 16, (TITLE_H - 22) / 2, dir_icon, 22, 22, 0, null_mut(), DI_NORMAL);
        }
        let sub_path = s
            .tabs
            .get(s.active_tab)
            .map(|t| match &t.loc {
                Location::Home => "Home  >  Quick Access".to_string(),
                Location::Dir(p) => {
                    let parts: Vec<String> = breadcrumbs(p).into_iter().map(|(l, _)| l).collect();
                    if parts.is_empty() {
                        "Home".to_string()
                    } else {
                        format!("Home  >  {}", parts.join("  >  "))
                    }
                }
                Location::ShellUri(u) => u.clone(),
            })
            .unwrap_or_else(|| "Home".to_string());
        let (r_tsearch, r_min, r_max, r_close) = title_btn_rects(w);
        draw_text(
            mem,
            "Ferrum Explorer",
            &RECT {
                left: 46,
                top: 7,
                right: (r_tsearch.left - 12).max(160),
                bottom: 27,
            },
            f_hdr,
            pal.text,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
        );
        draw_text(
            mem,
            &sub_path,
            &RECT {
                left: 46,
                top: 26,
                right: (r_tsearch.left - 12).max(160),
                bottom: 45,
            },
            f_small,
            pal.dim,
            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
        );

        // Titlebar center: frosted "Search files..." pill
        if r_tsearch.right > r_tsearch.left + 80 {
            let search_val = s
                .tabs
                .get(s.active_tab)
                .map(|t| t.search.as_str())
                .unwrap_or("");
            let t_focused = s.focus == FocusMode::Search;
            let t_hov = s.hover == HIT_TITLE_SEARCH;
            round_rect_fill(
                mem,
                &r_tsearch,
                9,
                if t_focused || t_hov { pal.row_hov } else { pal.cmdbar },
                Some(if t_focused { pal.accent } else { pal.border }),
            );
            draw_text(
                mem,
                "\u{E721}",
                &RECT {
                    left: r_tsearch.left + 10,
                    top: r_tsearch.top,
                    right: r_tsearch.left + 28,
                    bottom: r_tsearch.bottom,
                },
                f_icon,
                pal.dim,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
            let ts_owned;
            let ts_txt = if t_focused {
                ts_owned = format!("{}|", search_val);
                &ts_owned
            } else if search_val.is_empty() {
                "Search files, tags, or commands..."
            } else {
                search_val
            };
            draw_text(
                mem,
                ts_txt,
                &RECT {
                    left: r_tsearch.left + 32,
                    top: r_tsearch.top,
                    right: r_tsearch.right - 56,
                    bottom: r_tsearch.bottom,
                },
                f_ui,
                if search_val.is_empty() && !t_focused { pal.dim } else { pal.text },
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
            );
            // Right-aligned Ctrl+F shortcut pill
            let kbd_r = RECT {
                left: r_tsearch.right - 48,
                top: r_tsearch.top + 5,
                right: r_tsearch.right - 6,
                bottom: r_tsearch.bottom - 5,
            };
            round_rect_fill(mem, &kbd_r, 5, pal.chrome, Some(pal.border));
            draw_text(
                mem,
                "Ctrl+F",
                &kbd_r,
                f_small,
                pal.dim,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
        }

        // Titlebar right: Minimize, Maximize (Snap Layouts), Close
        for (r, glyph, hid, is_close) in [
            (&r_min, "\u{E921}", HIT_WIN_MIN, false),
            (&r_max, if IsZoomed(hwnd) != 0 { "\u{E923}" } else { "\u{E922}" }, HIT_WIN_MAX, false),
            (&r_close, "\u{E8BB}", HIT_WIN_CLOSE, true),
        ] {
            let hov = s.hover == hid || (hid == HIT_WIN_MAX && s.snap_open);
            if hov {
                if is_close {
                    // Win11-style close hover: full-height red block flush to the corner.
                    round_rect_fill(mem, r, 0, WIN_CLOSE_HOVER, None);
                } else {
                    round_rect_fill(mem, r, 8, pal.row_hov, Some(pal.border));
                }
            }
            draw_text(
                mem,
                glyph,
                r,
                f_chev,
                if hov && is_close { rgb(255, 255, 255) } else { pal.text },
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
        }

        // Full-height darker translucent inset sidebar (starts right below TITLE_H)
        let sbr = CreateSolidBrush(pal.chrome);
        FillRect(
            mem,
            &RECT {
                left: 0,
                top: TITLE_H,
                right: SIDEBAR_W,
                bottom: h - STATUS_H,
            },
            sbr,
        );
        DeleteObject(sbr as HGDIOBJ);

        // Right-pane toolbar strip background (subtle, clean, no duplicate chrome over sidebar)
        let cmbr = CreateSolidBrush(pal.cmdbar);
        FillRect(
            mem,
            &RECT {
                left: SIDEBAR_W,
                top: TITLE_H + TAB_BAR_H,
                right: w,
                bottom: TITLE_H + TAB_BAR_H + NAV_BAR_H + CMD_BAR_H,
            },
            cmbr,
        );
        DeleteObject(cmbr as HGDIOBJ);

        // Tabs
        let (trs, plus_r) = tab_rects(w, s.tabs.len());
        for (i, (tr, cr)) in trs.iter().enumerate() {
            let act = i == s.active_tab;
            let hov = s.hover == HIT_TAB_BASE - i as i32
                || s.hover == HIT_TAB_CLOSE_BASE - i as i32;
            let is_drop = s.dragging && s.drop_hit == HIT_TAB_BASE - i as i32;
            round_rect_fill(
                mem,
                tr,
                7,
                if act {
                    pal.surface
                } else if is_drop {
                    pal.accent_bg
                } else if hov {
                    pal.row_hov
                } else {
                    pal.chrome
                },
                if is_drop { Some(pal.accent) } else { None },
            );
            if act {
                round_rect_fill(
                    mem,
                    &RECT {
                        left: tr.left + 12,
                        top: tr.top,
                        right: tr.right - 12,
                        bottom: tr.top + 2,
                    },
                    1,
                    pal.accent,
                    None,
                );
            }
            if act && !dir_icon.is_null() {
                DrawIconEx(mem, tr.left + 9, tr.top + 8, dir_icon, 16, 16, 0, null_mut(), DI_NORMAL);
            }
            let title_l = if act && !dir_icon.is_null() {
                tr.left + 30
            } else {
                tr.left + 12
            };
            draw_text(
                mem,
                &loc_title(&s.tabs[i].loc),
                &RECT {
                    left: title_l,
                    top: tr.top,
                    right: tr.right - 26,
                    bottom: tr.bottom,
                },
                if act { f_semi } else { f_ui },
                if act { pal.text } else { pal.dim },
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
            );
            if s.tabs.len() > 1 {
                let chov = s.hover == HIT_TAB_CLOSE_BASE - i as i32;
                if chov {
                    round_rect_fill(mem, cr, 4, pal.row_sel, None);
                }
                draw_text(
                    mem,
                    "×",
                    cr,
                    f_ui,
                    if chov { pal.text } else { pal.dim },
                    DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                );
            }
        }
        round_rect_fill(
            mem,
            &plus_r,
            6,
            if s.hover == HIT_NEW_TAB {
                pal.row_hov
            } else {
                pal.chrome
            },
            None,
        );
        draw_text(
            mem,
            "+",
            &plus_r,
            f_semi,
            pal.text,
            DT_SINGLELINE | DT_VCENTER | DT_CENTER,
        );

        // Nav bar
        let (rb, rf, ru, rr, rp, rs) = nav_rects(w);
        let can_back = s
            .tabs
            .get(s.active_tab)
            .map(|t| !t.back.is_empty())
            .unwrap_or(false);
        let can_fwd = s
            .tabs
            .get(s.active_tab)
            .map(|t| !t.fwd.is_empty())
            .unwrap_or(false);
        for (r, lbl, hid, en) in [
            (&rb, "\u{E72B}", HIT_BACK, can_back),
            (&rf, "\u{E72A}", HIT_FWD, can_fwd),
            (&ru, "\u{E74A}", HIT_UP, true),
            (&rr, "\u{E72C}", HIT_REFRESH, true),
        ] {
            if en && s.hover == hid {
                round_rect_fill(mem, r, 6, pal.row_hov, None);
            }
            draw_text(
                mem,
                lbl,
                r,
                f_icon,
                if en { pal.text } else { pal.dim },
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
        }

        // Address bar (flat surface, accent ring only when focused)
        round_rect_fill(
            mem,
            &rp,
            6,
            pal.surface,
            if s.focus == FocusMode::Path {
                Some(pal.accent)
            } else {
                None
            },
        );
        if s.focus == FocusMode::Path {
            let txt = format!("{}|", s.input_buf);
            draw_text(
                mem,
                &txt,
                &RECT {
                    left: rp.left + 10,
                    top: rp.top,
                    right: rp.right - 10,
                    bottom: rp.bottom,
                },
                f_ui,
                pal.text,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
            );
        } else if let Some(tab) = s.tabs.get(s.active_tab) {
            let crumbs = crumb_rects(&rp, &tab.loc);
            let n = crumbs.len();
            for (i, (cr, label, _)) in crumbs.iter().enumerate() {
                let is_drop = s.dragging && s.drop_hit == HIT_CRUMB_BASE - i as i32;
                if is_drop {
                    round_rect_fill(mem, cr, 5, pal.accent_bg, Some(pal.accent));
                } else if s.hover == HIT_CRUMB_BASE - i as i32 {
                    round_rect_fill(mem, cr, 5, pal.row_hov, None);
                }
                draw_text(
                    mem,
                    label,
                    cr,
                    if i + 1 == n { f_semi } else { f_ui },
                    if i + 1 == n { pal.text } else { pal.dim },
                    DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_END_ELLIPSIS,
                );
                if i + 1 < n {
                    draw_text(
                        mem,
                        "\u{E76C}",
                        &RECT {
                            left: cr.right,
                            top: rp.top,
                            right: cr.right + 12,
                            bottom: rp.bottom,
                        },
                        f_chev,
                        pal.dim,
                        DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                    );
                }
            }
        }

        // Search box (skip if empty rect — search lives in the Glass Titlebar)
        if rs.right > rs.left {
            let search_val = s
                .tabs
                .get(s.active_tab)
                .map(|t| t.search.as_str())
                .unwrap_or("");
            let s_owned;
            let s_txt = if s.focus == FocusMode::Search {
                s_owned = format!("{}|", search_val);
                &s_owned
            } else if search_val.is_empty() {
                "Search folder"
            } else {
                search_val
            };
            round_rect_fill(
                mem,
                &rs,
                6,
                pal.surface,
                if s.focus == FocusMode::Search {
                    Some(pal.accent)
                } else {
                    None
                },
            );
            draw_text(
                mem,
                "\u{E721}",
                &RECT {
                    left: rs.left + 8,
                    top: rs.top,
                    right: rs.left + 26,
                    bottom: rs.bottom,
                },
                f_icon,
                pal.dim,
                DT_SINGLELINE | DT_VCENTER | DT_CENTER,
            );
            draw_text(
                mem,
                s_txt,
                &RECT {
                    left: rs.left + 28,
                    top: rs.top,
                    right: rs.right - 10,
                    bottom: rs.bottom,
                },
                f_ui,
                if search_val.is_empty() && s.focus != FocusMode::Search {
                    pal.dim
                } else {
                    pal.text
                },
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
            );
        }

        // Command bar
        let has_sel = s
            .tabs
            .get(s.active_tab)
            .map(|t| !t.selected.is_empty() && t.loc != Location::Home)
            .unwrap_or(false);
        let in_dir = s
            .tabs
            .get(s.active_tab)
            .map(|t| t.loc != Location::Home)
            .unwrap_or(false);
        for (r, lbl, id) in cmd_rects(w, s.view, s.show_hidden) {
            let en = match id {
                HIT_CMD_CUT | HIT_CMD_COPY | HIT_CMD_RENAME | HIT_CMD_DELETE => has_sel,
                HIT_CMD_PASTE => in_dir,
                HIT_CMD_NEW => in_dir,
                _ => true,
            };
            let active_toggle = (id == HIT_CMD_HIDDEN && s.show_hidden)
                || (id == HIT_CMD_PREVIEW && PREVIEW_OPEN.load(Ordering::Relaxed));
            if active_toggle || (id == HIT_CMD_NEW && en) {
                round_rect_fill(mem, &r, 6, pal.accent_bg, Some(pal.accent));
            } else if en && s.hover == id {
                round_rect_fill(mem, &r, 6, pal.row_hov, Some(pal.border));
            } else {
                round_rect_fill(mem, &r, 6, pal.surface, Some(pal.border));
            }
            let fg = if !en {
                pal.dim
            } else if id == HIT_CMD_NEW || active_toggle {
                pal.accent
            } else if id == HIT_CMD_DELETE && s.hover == id {
                pal.danger
            } else {
                pal.text
            };
            let glyph = match id {
                HIT_CMD_NEW => "\u{E710}",
                HIT_CMD_CUT => "\u{E8C6}",
                HIT_CMD_COPY => "\u{E8C8}",
                HIT_CMD_PASTE => "\u{E77F}",
                HIT_CMD_RENAME => "\u{E8AC}",
                HIT_CMD_DELETE => "\u{E74D}",
                HIT_CMD_SORT => "\u{E8CB}",
                HIT_CMD_VIEW => if s.view == ViewMode::Details { "\u{F0E2}" } else { "\u{E8FD}" },
                HIT_CMD_HIDDEN => "\u{E7B3}",
                HIT_CMD_PREVIEW => "\u{E890}",
                HIT_CMD_TERM => "\u{E756}",
                HIT_CMD_COPYPATH => "\u{E71B}",
                _ => "",
            };
            if id == HIT_CMD_SORT {
                let sep_p = CreatePen(PS_SOLID, 1, pal.border);
                let old_p = SelectObject(mem, sep_p as HGDIOBJ);
                MoveToEx(mem, r.left - 6, r.top + 6, null_mut());
                LineTo(mem, r.left - 6, r.bottom - 6);
                SelectObject(mem, old_p);
                DeleteObject(sep_p as HGDIOBJ);
            }
            if !glyph.is_empty() {
                draw_text(
                    mem,
                    glyph,
                    &RECT {
                        left: r.left + 7,
                        top: r.top,
                        right: r.left + 23,
                        bottom: r.bottom,
                    },
                    f_icon,
                    fg,
                    DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                );
                draw_text(
                    mem,
                    &lbl,
                    &RECT {
                        left: r.left + 24,
                        top: r.top,
                        right: r.right - 5,
                        bottom: r.bottom,
                    },
                    if id == HIT_CMD_NEW || active_toggle {
                        f_semi
                    } else {
                        f_ui
                    },
                    fg,
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT,
                );
            } else {
                draw_text(
                    mem,
                    &lbl,
                    &r,
                    if id == HIT_CMD_NEW || active_toggle {
                        f_semi
                    } else {
                        f_ui
                    },
                    fg,
                    DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                );
            }
        }

        // Dividers (sidebar runs full height below TITLE_H; horizontal hairlines only in main pane)
        let top_y = TITLE_H + TAB_BAR_H + NAV_BAR_H + CMD_BAR_H;
        let dp = CreatePen(PS_SOLID, 1, pal.border);
        let op = SelectObject(mem, dp as HGDIOBJ);
        MoveToEx(mem, SIDEBAR_W, TITLE_H + TAB_BAR_H, null_mut());
        LineTo(mem, w, TITLE_H + TAB_BAR_H);
        MoveToEx(mem, SIDEBAR_W, top_y, null_mut());
        LineTo(mem, w, top_y);
        MoveToEx(mem, SIDEBAR_W, TITLE_H, null_mut());
        LineTo(mem, SIDEBAR_W, h - STATUS_H);
        MoveToEx(mem, 0, h - STATUS_H, null_mut());
        LineTo(mem, w, h - STATUS_H);
        SelectObject(mem, op);
        DeleteObject(dp as HGDIOBJ);

        // Sidebar
        let cur_loc = s.tabs.get(s.active_tab).map(|t| &t.loc);
        let div_p2 = CreatePen(PS_SOLID, 1, pal.border);
        let op2 = SelectObject(mem, div_p2 as HGDIOBJ);
        for (i, (label, loc)) in s.sidebar.iter().enumerate() {
            let sr = side_rect(i);
            if sr.bottom > h - STATUS_H {
                break;
            }
            if label == "Desktop" || label == "This PC" {
                MoveToEx(mem, sr.left + 8, sr.top - 2, null_mut());
                LineTo(mem, sr.right - 8, sr.top - 2);
            }
            let act = cur_loc == Some(loc) && label != "This PC" && label != "Gallery";
            let hov = s.hover == HIT_SIDE_BASE - i as i32;
            let is_drop = s.dragging && s.drop_hit == HIT_SIDE_BASE - i as i32;
            if is_drop {
                round_rect_fill(mem, &sr, 6, pal.accent_bg, Some(pal.accent));
            } else if act {
                round_rect_fill(mem, &sr, 7, pal.row_sel, Some(rgb(56, 189, 248)));
                round_rect_fill(
                    mem,
                    &RECT {
                        left: sr.left + 2,
                        top: sr.top + 6,
                        right: sr.left + 5,
                        bottom: sr.bottom - 6,
                    },
                    2,
                    rgb(56, 189, 248),
                    None,
                );
            } else if hov {
                round_rect_fill(mem, &sr, 6, pal.row_hov, None);
            }

            let is_drive = matches!(loc, Location::Dir(p) if p.to_string_lossy().len() <= 3);
            let indent = if is_drive { 14 } else { 0 };
            // Every icon stays in one aligned column; rows that can expand get
            // their chevron in the narrow gutter to the left of it, so the
            // arrow never overlaps the icon it belongs to.
            let expandable = label == "This PC" || is_drive || label == "Network" || label == "Linux";
            let chevron_cx = sr.left + indent + 10;
            let icon_x = sr.left + indent + 22;
            if label == "This PC" {
                draw_chevron(mem, chevron_cx, (sr.top + sr.bottom) / 2, 8, pal.dim, true);
            } else if expandable {
                draw_chevron(mem, chevron_cx, (sr.top + sr.bottom) / 2, 8, pal.dim, false);
            }

            let custom_ic = match loc {
                Location::Dir(p) if !is_drive && label != "Screenshots" => path_small_icon(p),
                _ => null_mut(),
            };
            let ic = if !custom_ic.is_null() {
                custom_ic
            } else if label == "This PC" {
                pc_icon
            } else if label == "Network" {
                net_icon
            } else if label == "Linux" {
                linux_icon
            } else if label == "Recycle Bin" {
                bin_icon
            } else if label == "Control Panel" {
                cp_icon
            } else if is_drive {
                drv_icon
            } else {
                dir_icon
            };
            let ic_x = icon_x;
            if !ic.is_null() {
                DrawIconEx(mem, ic_x, sr.top + (sr.bottom - sr.top - 16) / 2, ic, 16, 16, 0, null_mut(), DI_NORMAL);
            }
            if !custom_ic.is_null() {
                let _ = DestroyIcon(custom_ic);
            }
            draw_text(
                mem,
                label,
                &RECT {
                    left: ic_x + 22,
                    top: sr.top,
                    right: sr.right - 8,
                    bottom: sr.bottom,
                },
                if act { f_semi } else { f_ui },
                pal.text,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
            );
        }
        SelectObject(mem, op2);
        DeleteObject(div_p2 as HGDIOBJ);

        // Main pane
        if let Some(tab) = s.tabs.get(s.active_tab) {
            if tab.loc == Location::Home {
                draw_text(
                    mem,
                    "Quick access",
                    &RECT {
                        left: SIDEBAR_W + 20,
                        top: top_y + 14,
                        right: w - 20,
                        bottom: top_y + 38,
                    },
                    f_hdr,
                    pal.text,
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT,
                );
                for (i, qa) in s.home_qa.iter().enumerate() {
                    let r = home_qa_rect(w, i);
                    let hov = s.hover == HIT_HOME_QA_BASE - i as i32;
                    let is_drop = s.dragging && s.drop_hit == HIT_HOME_QA_BASE - i as i32;
                    round_rect_fill(
                        mem,
                        &r,
                        8,
                        if is_drop {
                            pal.accent_bg
                        } else if hov {
                            pal.row_hov
                        } else {
                            pal.surface
                        },
                        Some(if is_drop { pal.accent } else { pal.border }),
                    );
                    let qa_ic = path_small_icon(&qa.path);
                    let use_ic = if !qa_ic.is_null() { qa_ic } else { dir_icon };
                    if !use_ic.is_null() {
                        DrawIconEx(mem, r.left + 14, r.top + 22, use_ic, 18, 18, 0, null_mut(), DI_NORMAL);
                    }
                    if !qa_ic.is_null() {
                        let _ = DestroyIcon(qa_ic);
                    }
                    draw_text(
                        mem,
                        &qa.label,
                        &RECT {
                            left: r.left + 40,
                            top: r.top + 10,
                            right: r.right - 12,
                            bottom: r.top + 30,
                        },
                        f_semi,
                        pal.text,
                        DT_SINGLELINE | DT_LEFT | DT_END_ELLIPSIS,
                    );
                    let items_lbl = format!(
                        "{} item{}",
                        qa.items,
                        if qa.items == 1 { "" } else { "s" }
                    );
                    draw_text(
                        mem,
                        &items_lbl,
                        &RECT {
                            left: r.left + 40,
                            top: r.top + 31,
                            right: r.right - 12,
                            bottom: r.bottom - 10,
                        },
                        f_small,
                        pal.dim,
                        DT_SINGLELINE | DT_LEFT,
                    );
                }

                let qa_rows = ((s.home_qa.len() + 1) / 2) as i32;
                let drv_hdr_y = top_y + 46 + qa_rows * 78 + 12;
                draw_text(
                    mem,
                    "Devices and drives",
                    &RECT {
                        left: SIDEBAR_W + 20,
                        top: drv_hdr_y,
                        right: w - 20,
                        bottom: drv_hdr_y + 24,
                    },
                    f_hdr,
                    pal.text,
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT,
                );
                for (i, drv) in s.home_drives.iter().enumerate() {
                    let r = home_drv_rect(w, s.home_qa.len(), i);
                    let hov = s.hover == HIT_HOME_DRV_BASE - i as i32;
                    let is_drop = s.dragging && s.drop_hit == HIT_HOME_DRV_BASE - i as i32;
                    round_rect_fill(
                        mem,
                        &r,
                        8,
                        if is_drop {
                            pal.accent_bg
                        } else if hov {
                            pal.row_hov
                        } else {
                            pal.surface
                        },
                        Some(if is_drop { pal.accent } else { pal.border }),
                    );
                    if !drv_icon.is_null() {
                        DrawIconEx(mem, r.left + 14, r.top + 24, drv_icon, 16, 16, 0, null_mut(), DI_NORMAL);
                    }
                    draw_text(
                        mem,
                        &drv.label,
                        &RECT {
                            left: r.left + 38,
                            top: r.top + 8,
                            right: r.right - 76,
                            bottom: r.top + 26,
                        },
                        f_semi,
                        pal.text,
                        DT_SINGLELINE | DT_LEFT | DT_END_ELLIPSIS,
                    );
                    // Top-right "82% free" pill badge
                    let free_pct = if drv.total_gb > 0.0 {
                        ((drv.free_gb / drv.total_gb) * 100.0).round().clamp(0.0, 100.0) as i32
                    } else {
                        0
                    };
                    let pct_r = RECT {
                        left: r.right - 70,
                        top: r.top + 8,
                        right: r.right - 12,
                        bottom: r.top + 25,
                    };
                    round_rect_fill(mem, &pct_r, 5, pal.chrome, Some(pal.border));
                    draw_text(
                        mem,
                        &format!("{}% free", free_pct),
                        &pct_r,
                        f_small,
                        pal.dim,
                        DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                    );
                    let track = RECT {
                        left: r.left + 38,
                        top: r.top + 31,
                        right: r.right - 14,
                        bottom: r.top + 39,
                    };
                    round_rect_fill(mem, &track, 4, pal.bar_bg, None);
                    let used_frac = if drv.total_gb > 0.0 {
                        ((drv.total_gb - drv.free_gb) / drv.total_gb).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let fw = ((track.right - track.left) as f64 * used_frac).round() as i32;
                    if fw > 0 {
                        let fill_c = if used_frac > 0.85 {
                            rgb(245, 158, 11)
                        } else {
                            rgb(56, 189, 248)
                        };
                        round_rect_fill(
                            mem,
                            &RECT {
                                right: (track.left + fw).min(track.right),
                                ..track
                            },
                            4,
                            fill_c,
                            None,
                        );
                    }
                    draw_text(
                        mem,
                        &format!("{:.1} GB free of {:.1} GB", drv.free_gb, drv.total_gb),
                        &RECT {
                            left: r.left + 38,
                            top: r.top + 44,
                            right: r.right - 12,
                            bottom: r.bottom - 6,
                        },
                        f_small,
                        pal.dim,
                        DT_SINGLELINE | DT_LEFT,
                    );
                }
            } else {
                let area = list_area(w, h, s.view);
                let vis = visible_capacity(w, h, s.view);
                let cut_set: Option<&[PathBuf]> = s
                    .clip
                    .as_ref()
                    .filter(|c| c.cut)
                    .map(|c| c.paths.as_slice());

                if s.view == ViewMode::Details {
                    let (date_x, type_x, size_x) = col_bounds(w);
                    let col_lbl = |lbl: &str, c: SortCol| -> String {
                        if s.sort_col == c {
                            format!("{} {}", lbl, if s.sort_desc { "▼" } else { "▲" })
                        } else {
                            lbl.to_string()
                        }
                    };
                    let c_col = |c: SortCol, idx: i32| {
                        if s.sort_col == c {
                            pal.accent
                        } else if s.hover == HIT_COL_BASE - idx {
                            pal.text
                        } else {
                            pal.dim
                        }
                    };
                    draw_text(
                        mem,
                        &col_lbl("Name", SortCol::Name),
                        &RECT {
                            left: SIDEBAR_W + 38,
                            top: top_y,
                            right: date_x,
                            bottom: top_y + COL_HDR_H,
                        },
                        f_small,
                        c_col(SortCol::Name, 0),
                        DT_SINGLELINE | DT_VCENTER | DT_LEFT,
                    );
                    draw_text(
                        mem,
                        &col_lbl("Date modified", SortCol::Date),
                        &RECT {
                            left: date_x,
                            top: top_y,
                            right: type_x,
                            bottom: top_y + COL_HDR_H,
                        },
                        f_small,
                        c_col(SortCol::Date, 1),
                        DT_SINGLELINE | DT_VCENTER | DT_LEFT,
                    );
                    draw_text(
                        mem,
                        &col_lbl("Type", SortCol::Type),
                        &RECT {
                            left: type_x,
                            top: top_y,
                            right: size_x,
                            bottom: top_y + COL_HDR_H,
                        },
                        f_small,
                        c_col(SortCol::Type, 2),
                        DT_SINGLELINE | DT_VCENTER | DT_LEFT,
                    );
                        let cw = content_right(w);
                        draw_text(
                            mem,
                            &col_lbl("Size", SortCol::Size),
                            &RECT {
                                left: size_x,
                                top: top_y,
                                right: cw - 20,
                                bottom: top_y + COL_HDR_H,
                            },
                            f_small,
                            c_col(SortCol::Size, 3),
                            DT_SINGLELINE | DT_VCENTER | DT_RIGHT,
                        );

                    for (slot, (fidx, &eidx)) in tab
                        .filtered
                        .iter()
                        .enumerate()
                        .skip(tab.scroll.max(0) as usize)
                        .take(vis)
                        .enumerate()
                    {
                        let e = &tab.entries[eidx];
                        let Some(rr) = item_rect(w, h, s.view, tab.scroll, fidx) else {
                            continue;
                        };
                        let sel = tab.selected.contains(&fidx);
                        let is_primary = tab.primary_selected() == Some(fidx);
                        let hov = s.hover == fidx as i32;
                        let is_drop = s.dragging && e.is_dir && s.drop_hit == fidx as i32;
                        let is_cut = cut_set.map(|cs| cs.contains(&e.path)).unwrap_or(false);

                        if is_drop {
                            round_rect_fill(mem, &rr, 5, pal.accent_bg, Some(pal.accent));
                        } else if sel {
                            round_rect_fill(mem, &rr, 5, pal.row_sel, None);
                            round_rect_fill(
                                mem,
                                &RECT {
                                    left: rr.left + 2,
                                    top: rr.top + 6,
                                    right: rr.left + 5,
                                    bottom: rr.bottom - 6,
                                },
                                2,
                                pal.accent,
                                None,
                            );
                        } else if hov {
                            round_rect_fill(mem, &rr, 5, pal.row_hov, None);
                        } else if slot % 2 == 1 {
                            round_rect_fill(mem, &rr, 4, pal.row_alt, None);
                        }

                        let drawn_thumb = if is_image_ext(&e.icon_key) {
                            if let Some(th) = s.thumbs.get(&e.path).and_then(|o| *o) {
                                let tr = RECT {
                                    left: rr.left + 10,
                                    top: rr.top + (ROW_H - 18) / 2,
                                    right: rr.left + 28,
                                    bottom: rr.top + (ROW_H + 18) / 2,
                                };
                                draw_thumb_fit(mem, th, &tr, Some(pal.border));
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        };
                        if !drawn_thumb {
                            if let Some(ic) = s
                                .icons
                                .get(&e.icon_key)
                                .map(|i| i.small)
                                .filter(|h| !h.is_null())
                            {
                                DrawIconEx(
                                    mem,
                                    rr.left + 10,
                                    rr.top + (ROW_H - 17) / 2,
                                    ic,
                                    16,
                                    16,
                                    0,
                                    null_mut(),
                                    DI_NORMAL,
                                );
                            } else {
                                round_rect_fill(
                                    mem,
                                    &RECT {
                                        left: rr.left + 10,
                                        top: rr.top + 7,
                                        right: rr.left + 24,
                                        bottom: rr.bottom - 7,
                                    },
                                    3,
                                    if e.is_dir { pal.folder } else { pal.accent },
                                    None,
                                );
                            }
                        }

                        let d_owned;
                        let display = if is_primary && s.focus == FocusMode::Rename {
                            d_owned = format!("{}|", s.input_buf);
                            &d_owned
                        } else {
                            &e.name
                        };
                        let name_color = if is_cut || e.is_hidden {
                            pal.dim
                        } else {
                            pal.text
                        };
                        draw_text(
                            mem,
                            display,
                            &RECT {
                                left: rr.left + 34,
                                top: rr.top,
                                right: date_x - 8,
                                bottom: rr.bottom,
                            },
                            if sel { f_semi } else { f_ui },
                            name_color,
                            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
                        );
                        draw_text(
                            mem,
                            &e.mtime,
                            &RECT {
                                left: date_x,
                                top: rr.top,
                                right: type_x - 8,
                                bottom: rr.bottom,
                            },
                            f_mono,
                            pal.dim,
                            DT_SINGLELINE | DT_VCENTER | DT_LEFT,
                        );
                        draw_text(
                            mem,
                            &e.type_name,
                            &RECT {
                                left: type_x,
                                top: rr.top,
                                right: size_x - 8,
                                bottom: rr.bottom,
                            },
                            f_small,
                            pal.dim,
                            DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
                        );
                        draw_text(
                            mem,
                            &if e.is_dir {
                                String::new()
                            } else {
                                fmt_size(e.size)
                            },
                            &RECT {
                                left: size_x,
                                top: rr.top,
                                right: rr.right - 8,
                                bottom: rr.bottom,
                            },
                            f_mono,
                            pal.dim,
                            DT_SINGLELINE | DT_VCENTER | DT_RIGHT,
                        );
                    }
                } else {
                    // Lumina 11 2-Column Frosted Glass Cards view
                    for (fidx, &eidx) in tab
                        .filtered
                        .iter()
                        .enumerate()
                        .skip(tab.scroll.max(0) as usize)
                        .take(vis)
                    {
                        let e = &tab.entries[eidx];
                        let Some(rr) = item_rect(w, h, s.view, tab.scroll, fidx) else {
                            continue;
                        };
                        let sel = tab.selected.contains(&fidx);
                        let is_primary = tab.primary_selected() == Some(fidx);
                        let hov = s.hover == fidx as i32;
                        let is_drop = s.dragging && e.is_dir && s.drop_hit == fidx as i32;
                        let is_cut = cut_set.map(|cs| cs.contains(&e.path)).unwrap_or(false);

                        let (fill_c, border_c) = if is_drop {
                            (pal.accent_bg, pal.accent)
                        } else if sel {
                            (pal.row_sel, pal.accent)
                        } else if hov {
                            (pal.row_hov, pal.border)
                        } else {
                            (pal.surface, pal.border)
                        };
                        round_rect_fill(mem, &rr, 12, fill_c, Some(border_c));

                        let icon_box = RECT {
                            left: rr.left + 14,
                            top: rr.top + (GRID_CELL_H - 36) / 2,
                            right: rr.left + 50,
                            bottom: rr.top + (GRID_CELL_H + 36) / 2,
                        };
                        let drawn_thumb = if is_image_ext(&e.icon_key) {
                            if let Some(th) = s.thumbs.get(&e.path).and_then(|o| *o) {
                                draw_thumb_fit(mem, th, &icon_box, Some(pal.border));
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        };
                        if !drawn_thumb {
                            if let Some(ic) = s
                                .icons
                                .get(&e.icon_key)
                                .map(|i| i.large)
                                .filter(|h| !h.is_null())
                            {
                                DrawIconEx(
                                    mem,
                                    icon_box.left + 2,
                                    icon_box.top + 2,
                                    ic,
                                    32,
                                    32,
                                    0,
                                    null_mut(),
                                    DI_NORMAL,
                                );
                            } else {
                                round_rect_fill(
                                    mem,
                                    &RECT {
                                        left: icon_box.left + 2,
                                        top: icon_box.top + 4,
                                        right: icon_box.right - 2,
                                        bottom: icon_box.bottom - 4,
                                    },
                                    6,
                                    if e.is_dir { pal.folder } else { pal.accent },
                                    None,
                                );
                            }
                        }

                        let d_owned;
                        let display = if is_primary && s.focus == FocusMode::Rename {
                            d_owned = format!("{}|", s.input_buf);
                            &d_owned
                        } else {
                            &e.name
                        };
                        let cy = (rr.top + rr.bottom) / 2;
                        draw_text(
                            mem,
                            display,
                            &RECT {
                                left: icon_box.right + 12,
                                top: cy - 20,
                                right: rr.right - 12,
                                bottom: cy + 2,
                            },
                            f_semi,
                            if is_cut || e.is_hidden { pal.dim } else { pal.text },
                            DT_SINGLELINE | DT_BOTTOM | DT_LEFT | DT_END_ELLIPSIS,
                        );
                        let meta_line = if e.is_dir {
                            if e.mtime.is_empty() {
                                "Folder".to_string()
                            } else {
                                format!("Folder  ·  Modified {}", e.mtime)
                            }
                        } else if e.mtime.is_empty() {
                            fmt_size(e.size)
                        } else {
                            format!("{}  ·  Modified {}", fmt_size(e.size), e.mtime)
                        };
                        draw_text(
                            mem,
                            &meta_line,
                            &RECT {
                                left: icon_box.right + 12,
                                top: cy + 3,
                                right: rr.right - 12,
                                bottom: cy + 22,
                            },
                            f_small,
                            pal.dim,
                            DT_SINGLELINE | DT_TOP | DT_LEFT | DT_END_ELLIPSIS,
                        );
                    }
                }

                if tab.filtered.is_empty() {
                    draw_text(
                        mem,
                        "This folder is empty. Drop files here to copy or move.",
                        &area,
                        f_ui,
                        pal.dim,
                        DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                    );
                }

                // Custom scrollbar thumb
                let total = tab.filtered.len();
                if total > vis {
                    let track_h = (area.bottom - area.top - 8).max(20);
                    let thumb_h = ((vis as f32 / total as f32) * track_h as f32)
                        .round()
                        .max(24.0) as i32;
                    let max_scroll = (total - vis).max(1) as f32;
                    let thumb_y = area.top
                        + 4
                        + ((tab.scroll as f32 / max_scroll) * (track_h - thumb_h) as f32).round()
                            as i32;
                    let cw = content_right(w);
                    round_rect_fill(
                        mem,
                        &RECT {
                            left: cw - 8,
                            top: thumb_y,
                            right: cw - 4,
                            bottom: thumb_y + thumb_h,
                        },
                        2,
                        pal.bar_bg,
                        None,
                    );
                }

                // Marquee selection box
                if s.lasso_active {
                    let lr = norm_rect(s.lasso_start, s.lasso_cur);
                    stroke_round_rect(mem, &lr, 2, pal.accent, 1);
                }
            }

            // Right-side Windows 11 Preview Pane
            if PREVIEW_OPEN.load(Ordering::Relaxed) && tab.loc != Location::Home {
                let px = content_right(w);
                let pane_r = RECT {
                    left: px,
                    top: top_y,
                    right: w,
                    bottom: h - STATUS_H,
                };
                let pbr = CreateSolidBrush(pal.surface);
                FillRect(mem, &pane_r, pbr);
                DeleteObject(pbr as HGDIOBJ);
                let ppen = CreatePen(PS_SOLID, 1, pal.border);
                let pop = SelectObject(mem, ppen as HGDIOBJ);
                MoveToEx(mem, px, top_y, null_mut());
                LineTo(mem, px, h - STATUS_H);
                SelectObject(mem, pop);
                DeleteObject(ppen as HGDIOBJ);

                if let Some(e) = single_selected_entry(&s) {
                    let img_box = RECT {
                        left: px + 16,
                        top: top_y + 16,
                        right: w - 16,
                        bottom: top_y + 220,
                    };
                    let th_opt = s.thumbs.get(&e.path).and_then(|o| *o);
                    if let Some(th) = th_opt {
                        round_rect_fill(mem, &img_box, 8, pal.bg, Some(pal.border));
                        let inner = RECT {
                            left: img_box.left + 8,
                            top: img_box.top + 8,
                            right: img_box.right - 8,
                            bottom: img_box.bottom - 8,
                        };
                        draw_thumb_fit(mem, th, &inner, None);
                    } else {
                        round_rect_fill(mem, &img_box, 8, pal.bg, Some(pal.border));
                        if let Some(ic) = s
                            .icons
                            .get(&e.icon_key)
                            .map(|i| i.large)
                            .filter(|h| !h.is_null())
                        {
                            DrawIconEx(
                                mem,
                                (img_box.left + img_box.right - 48) / 2,
                                (img_box.top + img_box.bottom - 48) / 2,
                                ic,
                                48,
                                48,
                                0,
                                null_mut(),
                                DI_NORMAL,
                            );
                        }
                    }

                    let mut y = img_box.bottom + 14;
                    draw_text(
                        mem,
                        &e.name,
                        &RECT {
                            left: px + 16,
                            top: y,
                            right: w - 16,
                            bottom: y + 42,
                        },
                        f_hdr,
                        pal.text,
                        DT_WORDBREAK | DT_LEFT | DT_END_ELLIPSIS,
                    );
                    y += 46;
                    let mut meta_lines: Vec<(&str, String)> = vec![("Type", e.type_name.clone())];
                    if let Some(th) = th_opt {
                        meta_lines.push(("Dimensions", format!("{} × {} px", th.orig_w, th.orig_h)));
                    }
                    if !e.is_dir {
                        meta_lines.push(("Size", fmt_size(e.size)));
                    }
                    if !e.mtime.is_empty() {
                        meta_lines.push(("Modified", e.mtime.clone()));
                    }
                    for (k, v) in meta_lines {
                        if y + 34 > h - STATUS_H {
                            break;
                        }
                        draw_text(
                            mem,
                            k,
                            &RECT {
                                left: px + 16,
                                top: y,
                                right: w - 16,
                                bottom: y + 16,
                            },
                            f_small,
                            pal.dim,
                            DT_SINGLELINE | DT_LEFT,
                        );
                        draw_text(
                            mem,
                            &v,
                            &RECT {
                                left: px + 16,
                                top: y + 15,
                                right: w - 16,
                                bottom: y + 33,
                            },
                            f_ui,
                            pal.text,
                            DT_SINGLELINE | DT_LEFT | DT_END_ELLIPSIS,
                        );
                        y += 38;
                    }
                } else {
                    draw_text(
                        mem,
                        "Select a file to preview",
                        &pane_r,
                        f_ui,
                        pal.dim,
                        DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                    );
                }
            }

            // Drag ghost pill following cursor
            if s.dragging && !s.drag_paths.is_empty() {
                let n = s.drag_paths.len();
                let verb = if s.drag_copy { "Copy" } else { "Move" };
                let label = if n == 1 {
                    let nm = s.drag_paths[0]
                        .file_name()
                        .map(|x| x.to_string_lossy().to_string())
                        .unwrap_or_else(|| "item".to_string());
                    format!("{} {}", verb, nm)
                } else {
                    format!("{} {} items", verb, n)
                };
                let bw = (label.len() as i32 * 7 + 26).clamp(96, 280);
                let bx = (s.drag_pos.x + 14).min(w - bw - 8).max(8);
                let by = (s.drag_pos.y + 14).min(h - STATUS_H - 30).max(8);
                let br = RECT {
                    left: bx,
                    top: by,
                    right: bx + bw,
                    bottom: by + 26,
                };
                round_rect_fill(mem, &br, 6, pal.accent_bg, Some(pal.accent));
                draw_text(
                    mem,
                    &label,
                    &RECT {
                        left: br.left + 10,
                        top: br.top,
                        right: br.right - 10,
                        bottom: br.bottom,
                    },
                    f_semi,
                    pal.text,
                    DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
                );
            }

            // Status bar
            let status_txt = match &tab.loc {
                Location::Home | Location::ShellUri(_) => format!(
                    "{} pinned folders  |  {} drives  ·  Ferrum v0.8.2",
                    s.home_qa.len(),
                    s.home_drives.len()
                ),
                Location::Dir(_) => {
                    let sel_info = if !tab.selected.is_empty() {
                        let mut bytes = 0u64;
                        let mut files = 0usize;
                        for &fi in &tab.selected {
                            if let Some(e) = tab.filtered.get(fi).and_then(|&ei| tab.entries.get(ei))
                            {
                                if !e.is_dir {
                                    bytes += e.size;
                                    files += 1;
                                }
                            }
                        }
                        if files > 0 {
                            format!(
                                "  |  {} item{} selected  ({})",
                                tab.selected.len(),
                                if tab.selected.len() == 1 { "" } else { "s" },
                                fmt_size(bytes)
                            )
                        } else {
                            format!(
                                "  |  {} item{} selected",
                                tab.selected.len(),
                                if tab.selected.len() == 1 { "" } else { "s" }
                            )
                        }
                    } else {
                        String::new()
                    };
                    let note = if !s.status_note.is_empty() {
                        format!("  |  {}", s.status_note)
                    } else {
                        String::new()
                    };
                    format!("{} items{}{}", tab.filtered.len(), sel_info, note)
                }
            };
            draw_text(
                mem,
                &status_txt,
                &RECT {
                    left: 12,
                    top: h - STATUS_H,
                    right: w - 180,
                    bottom: h,
                },
                f_small,
                pal.dim,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS,
            );
            let total_gb: f64 = s.home_drives.iter().map(|d| d.total_gb).sum();
            if total_gb > 0.0 {
                let total_lbl = if total_gb >= 1000.0 {
                    format!("{:.1} TB total storage", total_gb / 1024.0)
                } else {
                    format!("{:.0} GB total storage", total_gb)
                };
                draw_text(
                    mem,
                    &total_lbl,
                    &RECT {
                        left: w - 180,
                        top: h - STATUS_H,
                        right: w - 14,
                        bottom: h,
                    },
                    f_small,
                    pal.dim,
                    DT_SINGLELINE | DT_VCENTER | DT_RIGHT,
                );
            }
        }
        // Maximize Hover Snap Layouts Popover (drawn on top of all content)
        if s.snap_open {
            let pop = snap_popover_rect(w);
            round_rect_fill(mem, &pop, 14, pal.surface, Some(rgb(96, 120, 160)));
            let zones = snap_zone_rects(w);
            for (i, (zr, lbl, _, _, _, _)) in zones.iter().enumerate() {
                let z_hov = s.hover == HIT_SNAP_BASE - i as i32;
                let (zf, zb, zt) = if z_hov {
                    (rgb(125, 211, 252), rgb(186, 230, 253), rgb(15, 23, 42))
                } else {
                    (pal.row_hov, pal.border, pal.text)
                };
                round_rect_fill(mem, zr, 6, zf, Some(zb));
                if !lbl.is_empty() {
                    draw_text(
                        mem,
                        lbl,
                        zr,
                        f_semi,
                        zt,
                        DT_SINGLELINE | DT_VCENTER | DT_CENTER,
                    );
                }
            }
        }
    });

    for ic in [pc_icon, net_icon, linux_icon, bin_icon, cp_icon] {
        if !ic.is_null() {
            let _ = DestroyIcon(ic);
        }
    }
    BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
    for f in [f_ui, f_semi, f_hdr, f_small, f_mono, f_icon, f_chev] {
        DeleteObject(f as HGDIOBJ);
    }
    SelectObject(mem, old_bmp);
    DeleteObject(bmp as HGDIOBJ);
    DeleteDC(mem);
    EndPaint(hwnd, &ps);
}

unsafe fn show_new_menu(hwnd: HWND, x: i32, y: i32) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    AppendMenuW(menu, MF_STRING, CMD_NEW_FOLDER, wide("Folder  (Ctrl+Shift+N)").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(menu, MF_STRING, CMD_NEW_TXT, wide("Text Document (.txt)").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_NEW_MD, wide("Markdown Document (.md)").as_ptr());
    AppendMenuW(menu, MF_STRING, CMD_NEW_JSON, wide("JSON File (.json)").as_ptr());
    let mut pt = POINT { x, y };
    ClientToScreen(hwnd, &mut pt);
    let cmd = menu::track_popup_menu(hwnd, menu, pt.x, pt.y);
    match cmd {
        CMD_NEW_FOLDER => create_new_folder(hwnd),
        CMD_NEW_TXT => create_new_file(hwnd, "New Text Document", "txt"),
        CMD_NEW_MD => create_new_file(hwnd, "New Note", "md"),
        CMD_NEW_JSON => create_new_file(hwnd, "data", "json"),
        _ => {}
    }
}

unsafe fn show_sort_menu(hwnd: HWND, x: i32, y: i32) {
    let (col, desc) = STATE.with(|s| {
        let s = s.borrow();
        (s.sort_col, s.sort_desc)
    });
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let chk = |b: bool| if b { MF_CHECKED } else { MF_UNCHECKED };
    AppendMenuW(menu, MF_STRING | chk(col == SortCol::Name), CMD_SORT_NAME, wide("Name").as_ptr());
    AppendMenuW(menu, MF_STRING | chk(col == SortCol::Date), CMD_SORT_DATE, wide("Date modified").as_ptr());
    AppendMenuW(menu, MF_STRING | chk(col == SortCol::Type), CMD_SORT_TYPE, wide("Type").as_ptr());
    AppendMenuW(menu, MF_STRING | chk(col == SortCol::Size), CMD_SORT_SIZE, wide("Size").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
    AppendMenuW(menu, MF_STRING | chk(!desc), CMD_SORT_ASC, wide("Ascending").as_ptr());
    AppendMenuW(menu, MF_STRING | chk(desc), CMD_SORT_DESC, wide("Descending").as_ptr());
    let mut pt = POINT { x, y };
    ClientToScreen(hwnd, &mut pt);
    let cmd = menu::track_popup_menu(hwnd, menu, pt.x, pt.y);
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        match cmd {
            CMD_SORT_NAME => { s.sort_col = SortCol::Name; s.sort_desc = false; }
            CMD_SORT_DATE => { s.sort_col = SortCol::Date; s.sort_desc = true; }
            CMD_SORT_TYPE => { s.sort_col = SortCol::Type; s.sort_desc = false; }
            CMD_SORT_SIZE => { s.sort_col = SortCol::Size; s.sort_desc = true; }
            CMD_SORT_ASC => s.sort_desc = false,
            CMD_SORT_DESC => s.sort_desc = true,
            _ => return,
        }
        let (c, d, ai, hid) = (s.sort_col, s.sort_desc, s.active_tab, s.show_hidden);
        if let Some(t) = s.tabs.get_mut(ai) {
            sort_entries(&mut t.entries, c, d);
            apply_filter(t, hid);
        }
    });
    InvalidateRect(hwnd, null_mut(), FALSE);
}

unsafe fn show_context_menu(hwnd: HWND) {
    let (sel_entries, single, has_undo, show_hidden, view) = STATE.with(|s| {
        let s = s.borrow();
        (
            selected_entries(&s),
            single_selected_entry(&s),
            !s.undo.is_empty(),
            s.show_hidden,
            s.view,
        )
    });
    let has_clip = read_clipboard_files().is_some() || STATE.with(|s| s.borrow().clip.is_some());
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }

    if !sel_entries.is_empty() {
        if let Some(ref entry) = single {
            AppendMenuW(menu, MF_STRING, CMD_OPEN, wide("Open").as_ptr());
            if entry.is_dir {
                AppendMenuW(menu, MF_STRING, CMD_NEW_TAB, wide("Open in new tab").as_ptr());
            }
            AppendMenuW(menu, MF_STRING, CMD_TERMINAL, wide("Open in Terminal").as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
        }
        let suffix = if sel_entries.len() > 1 {
            format!(" ({})", sel_entries.len())
        } else {
            String::new()
        };
        AppendMenuW(menu, MF_STRING, CMD_COPY_ITEM, wide(&format!("Copy{}  (Ctrl+C)", suffix)).as_ptr());
        AppendMenuW(menu, MF_STRING, CMD_CUT_ITEM, wide(&format!("Cut{}  (Ctrl+X)", suffix)).as_ptr());
        if has_clip {
            AppendMenuW(menu, MF_STRING, CMD_PASTE_ITEM, wide("Paste  (Ctrl+V)").as_ptr());
        }
        if single.is_some() {
            AppendMenuW(menu, MF_STRING, CMD_COPY_PATH, wide("Copy as path").as_ptr());
            AppendMenuW(menu, MF_STRING, CMD_RENAME, wide("Rename  (F2)").as_ptr());
        }
        AppendMenuW(menu, MF_STRING, CMD_ZIP, wide("Compress to ZIP").as_ptr());
        if let Some(ref entry) = single {
            let is_zip = entry
                .path
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.eq_ignore_ascii_case("zip"))
                .unwrap_or(false);
            if is_zip {
                AppendMenuW(menu, MF_STRING, CMD_UNZIP, wide("Extract All…").as_ptr());
            }
            if entry.is_dir {
                AppendMenuW(menu, MF_STRING, CMD_CALC_SIZE, wide("Calculate folder size").as_ptr());
            }
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
        AppendMenuW(menu, MF_STRING, CMD_DELETE, wide(&format!("Move to Recycle Bin{}  (Del)", suffix)).as_ptr());
        AppendMenuW(menu, MF_STRING, CMD_PERM_DELETE, wide(&format!("Delete permanently{}  (Shift+Del)", suffix)).as_ptr());
        if single.is_some() {
            AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
            AppendMenuW(menu, MF_STRING, CMD_PROPERTIES, wide("Properties  (Alt+Enter)").as_ptr());
        }
    } else {
        AppendMenuW(menu, MF_STRING, CMD_NEW_FOLDER, wide("New folder  (Ctrl+Shift+N)").as_ptr());
        AppendMenuW(menu, MF_STRING, CMD_NEW_TXT, wide("New Text Document").as_ptr());
        AppendMenuW(menu, MF_STRING, CMD_NEW_MD, wide("New Markdown Document").as_ptr());
        if has_clip {
            AppendMenuW(menu, MF_STRING, CMD_PASTE_ITEM, wide("Paste  (Ctrl+V)").as_ptr());
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
        AppendMenuW(menu, MF_STRING, CMD_SELECT_ALL, wide("Select all  (Ctrl+A)").as_ptr());
        if has_undo {
            AppendMenuW(menu, MF_STRING, CMD_UNDO, wide("Undo  (Ctrl+Z)").as_ptr());
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
        AppendMenuW(
            menu,
            MF_STRING | if view == ViewMode::Icons { MF_CHECKED } else { MF_UNCHECKED },
            CMD_TOGGLE_VIEW,
            wide("Icon grid view").as_ptr(),
        );
        AppendMenuW(
            menu,
            MF_STRING | if show_hidden { MF_CHECKED } else { MF_UNCHECKED },
            CMD_TOGGLE_HIDDEN,
            wide("Show hidden items").as_ptr(),
        );
    }

    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    let cmd = menu::track_popup_menu(hwnd, menu, pt.x, pt.y);

    match cmd {
        CMD_NEW_FOLDER => create_new_folder(hwnd),
        CMD_NEW_TXT => create_new_file(hwnd, "New Text Document", "txt"),
        CMD_NEW_MD => create_new_file(hwnd, "New Note", "md"),
        CMD_NEW_JSON => create_new_file(hwnd, "data", "json"),
        CMD_PASTE_ITEM => paste_clip(hwnd),
        CMD_UNDO => perform_undo(hwnd),
        CMD_SELECT_ALL => {
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                let ai = s.active_tab;
                if let Some(t) = s.tabs.get_mut(ai) {
                    t.selected = (0..t.filtered.len()).collect();
                }
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
        }
        CMD_TOGGLE_HIDDEN => cmd_action(hwnd, HIT_CMD_HIDDEN),
        CMD_TOGGLE_VIEW => cmd_action(hwnd, HIT_CMD_VIEW),
        CMD_OPEN => {
            if let Some(e) = single {
                open_entry(&e);
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
        }
        CMD_NEW_TAB => {
            if let Some(e) = single {
                open_new_tab(Location::Dir(e.path));
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
        }
        CMD_TERMINAL => {
            if let Some(e) = single {
                let dir = if e.is_dir {
                    e.path
                } else {
                    e.path
                        .parent()
                        .map(|p| p.to_path_buf())
                        .unwrap_or_else(|| PathBuf::from("C:\\"))
                };
                open_terminal_in(&dir);
            }
        }
        CMD_COPY_ITEM => cmd_action(hwnd, HIT_CMD_COPY),
        CMD_CUT_ITEM => cmd_action(hwnd, HIT_CMD_CUT),
        CMD_COPY_PATH => {
            if let Some(e) = single {
                copy_text_to_clipboard(&e.path.to_string_lossy());
                STATE.with(|s| s.borrow_mut().status_note = "Path copied".to_string());
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
        }
        CMD_RENAME => cmd_action(hwnd, HIT_CMD_RENAME),
        CMD_CALC_SIZE => {
            if let Some(ref entry) = single {
                if entry.is_dir {
                    let target = entry.path.clone();
                    let label = entry.name.clone();
                    let hw = hwnd as usize;
                    STATE.with(|s| {
                        s.borrow_mut().status_note = format!("Calculating size of {}…", label);
                    });
                    InvalidateRect(hwnd, null_mut(), FALSE);
                    std::thread::spawn(move || {
                        let (bytes, files) = walk_folder_size(&target, 0);
                        let ptr = Box::into_raw(Box::new((label, bytes, files)));
                        let h = hw as HWND;
                        if IsWindow(h) != 0 {
                            PostMessageW(h, WM_FOLDER_SIZE, 0, ptr as LPARAM);
                        } else {
                            let _ = Box::from_raw(ptr);
                        }
                    });
                }
            }
        }
        CMD_ZIP => {
            if let Some(first) = sel_entries.first() {
                if let Some(parent) = first.path.parent() {
                    let stem = first
                        .path
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| "Archive".to_string());
                    let zip_name = format!("{}.zip", stem);
                    let mut args = format!("-a -cf \"{}\"", zip_name);
                    for e in &sel_entries {
                        if let Some(n) = e.path.file_name() {
                            args.push_str(&format!(" \"{}\"", n.to_string_lossy()));
                        }
                    }
                    let _ = ShellExecuteW(
                        null_mut(),
                        wide("open").as_ptr(),
                        wide("tar.exe").as_ptr(),
                        wide(&args).as_ptr(),
                        wide(&parent.to_string_lossy()).as_ptr(),
                        SW_HIDE,
                    );
                    STATE.with(|s| {
                        s.borrow_mut().status_note = format!("Compressing to {}", zip_name);
                    });
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
            }
        }
        CMD_UNZIP => {
            if let Some(e) = single {
                if let Some(parent) = e.path.parent() {
                    let stem = e
                        .path
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| "Extracted".to_string());
                    let dest = parent.join(&stem);
                    let _ = std::fs::create_dir_all(&dest);
                    let args = format!(
                        "-xf \"{}\" -C \"{}\"",
                        e.path.to_string_lossy(),
                        dest.to_string_lossy()
                    );
                    let _ = ShellExecuteW(
                        null_mut(),
                        wide("open").as_ptr(),
                        wide("tar.exe").as_ptr(),
                        wide(&args).as_ptr(),
                        wide(&parent.to_string_lossy()).as_ptr(),
                        SW_HIDE,
                    );
                    STATE.with(|s| {
                        s.borrow_mut().status_note = format!("Extracting to {}\\", stem);
                    });
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
            }
        }
        CMD_DELETE => cmd_action(hwnd, HIT_CMD_DELETE),
        CMD_PERM_DELETE => {
            let paths: Vec<PathBuf> = sel_entries.into_iter().map(|e| e.path).collect();
            if recycle_delete_paths(hwnd, &paths, true) {
                STATE.with(|s| {
                    s.borrow_mut().status_note = format!("Deleted {} item(s)", paths.len());
                });
                if let Some(cur) = STATE.with(|s| {
                    s.borrow()
                        .tabs
                        .get(s.borrow().active_tab)
                        .map(|t| t.loc.clone())
                }) {
                    navigate_active(cur, false);
                }
            }
            InvalidateRect(hwnd, null_mut(), FALSE);
        }
        CMD_PROPERTIES => {
            if let Some(e) = single {
                let _ = SHObjectProperties(
                    hwnd,
                    SHOP_FILEPATH as u32,
                    wide(&e.path.to_string_lossy()).as_ptr(),
                    null_mut(),
                );
            }
        }
        _ => {}
    }
}

unsafe fn create_new_file(hwnd: HWND, stem: &str, ext: &str) {
    let cur = STATE.with(|s| match s.borrow().tabs.get(s.borrow().active_tab).map(|t| &t.loc) {
        Some(Location::Dir(d)) => Some(d.clone()),
        _ => None,
    });
    if let Some(dir) = cur {
        let mut name = format!("{}.{}", stem, ext);
        let mut i = 2;
        while dir.join(&name).exists() {
            name = format!("{} ({}).{}", stem, i, ext);
            i += 1;
        }
        let target = dir.join(&name);
        if std::fs::write(&target, "").is_ok() {
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                s.undo.push(UndoOp::Created { path: target });
                s.status_note = format!("Created {}", name);
            });
            navigate_active(Location::Dir(dir), false);
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                let ai = s.active_tab;
                if let Some(t) = s.tabs.get_mut(ai) {
                    if let Some(fi) = t.filtered.iter().position(|&ei| t.entries[ei].name == name) {
                        t.select_only(fi as i32);
                        s.focus = FocusMode::Rename;
                        s.input_buf = name;
                    }
                }
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
        }
    }
}

unsafe fn create_new_folder(hwnd: HWND) {
    let cur = STATE.with(|s| match s.borrow().tabs.get(s.borrow().active_tab).map(|t| &t.loc) {
        Some(Location::Dir(d)) => Some(d.clone()),
        _ => None,
    });
    if let Some(dir) = cur {
        let mut name = "New folder".to_string();
        let mut i = 2;
        while dir.join(&name).exists() {
            name = format!("New folder ({})", i);
            i += 1;
        }
        let target = dir.join(&name);
        if std::fs::create_dir(&target).is_ok() {
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                s.undo.push(UndoOp::Created { path: target });
                s.status_note = format!("Created {}", name);
            });
            navigate_active(Location::Dir(dir), false);
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                let ai = s.active_tab;
                if let Some(t) = s.tabs.get_mut(ai) {
                    if let Some(fi) = t.filtered.iter().position(|&ei| t.entries[ei].name == name) {
                        t.select_only(fi as i32);
                        s.focus = FocusMode::Rename;
                        s.input_buf = name;
                    }
                }
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
        }
    }
}

unsafe fn cmd_action(hwnd: HWND, id: i32) {
    let (picked, single) = STATE.with(|s| {
        let s = s.borrow();
        (selected_entries(&s), single_selected_entry(&s))
    });
    match id {
        HIT_CMD_NEW => {
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            show_new_menu(hwnd, 12, TITLE_H + TAB_BAR_H + NAV_BAR_H + CMD_BAR_H - 4);
            return;
        }
        HIT_CMD_CUT => {
            if !picked.is_empty() {
                let paths: Vec<PathBuf> = picked.into_iter().map(|e| e.path).collect();
                set_clipboard_files(&paths, true);
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.status_note = format!("Cut {} item(s)", paths.len());
                    s.clip = Some(ClipState { paths, cut: true });
                });
            }
        }
        HIT_CMD_COPY => {
            if !picked.is_empty() {
                let paths: Vec<PathBuf> = picked.into_iter().map(|e| e.path).collect();
                set_clipboard_files(&paths, false);
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.status_note = format!("Copied {} item(s)", paths.len());
                    s.clip = Some(ClipState { paths, cut: false });
                });
            }
        }
        HIT_CMD_PASTE => paste_clip(hwnd),
        HIT_CMD_RENAME => {
            if let Some(e) = single {
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.focus = FocusMode::Rename;
                    s.input_buf = e.name;
                });
            } else if picked.len() > 1 {
                let seed = picked[0]
                    .path
                    .file_stem()
                    .map(|x| x.to_string_lossy().to_string())
                    .unwrap_or_else(|| "Item".to_string());
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.focus = FocusMode::Rename;
                    s.input_buf = seed;
                    s.status_note = format!(
                        "Batch rename {} items: type prefix and press Enter (Esc to cancel)",
                        picked.len()
                    );
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
        }
        HIT_CMD_DELETE => {
            if !picked.is_empty() {
                let paths: Vec<PathBuf> = picked.into_iter().map(|e| e.path).collect();
                let perm = shift_down();
                if recycle_delete_paths(hwnd, &paths, perm) {
                    STATE.with(|s| {
                        s.borrow_mut().status_note = format!(
                            "{} {} item(s)",
                            if perm { "Deleted" } else { "Recycled" },
                            paths.len()
                        );
                    });
                    if let Some(cur) = STATE.with(|s| {
                        s.borrow()
                            .tabs
                            .get(s.borrow().active_tab)
                            .map(|t| t.loc.clone())
                    }) {
                        navigate_active(cur, false);
                    }
                }
            }
        }
        HIT_CMD_SORT => {
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let x = STATE.with(|s| {
                let s = s.borrow();
                cmd_rects(rc.right, s.view, s.show_hidden)
                    .into_iter()
                    .find(|(_, _, cid)| *cid == HIT_CMD_SORT)
                    .map(|(r, _, _)| r.left)
                    .unwrap_or(400)
            });
            show_sort_menu(hwnd, x, TITLE_H + TAB_BAR_H + NAV_BAR_H + CMD_BAR_H - 4);
            return;
        }
        HIT_CMD_VIEW => {
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                s.view = match s.view {
                    ViewMode::Details => ViewMode::Icons,
                    ViewMode::Icons => ViewMode::Details,
                };
                let ai = s.active_tab;
                if let Some(t) = s.tabs.get_mut(ai) {
                    t.scroll = 0;
                }
            });
        }
        HIT_CMD_HIDDEN => {
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                s.show_hidden = !s.show_hidden;
                let hid = s.show_hidden;
                let ai = s.active_tab;
                if let Some(t) = s.tabs.get_mut(ai) {
                    apply_filter(t, hid);
                }
                s.status_note = if hid {
                    "Showing hidden items".to_string()
                } else {
                    "Hiding hidden items".to_string()
                };
            });
        }
        HIT_CMD_PREVIEW => {
            let now = !PREVIEW_OPEN.load(Ordering::Relaxed);
            PREVIEW_OPEN.store(now, Ordering::Relaxed);
            STATE.with(|s| {
                s.borrow_mut().status_note = if now {
                    "Preview pane on  (Alt+P)".to_string()
                } else {
                    "Preview pane off".to_string()
                };
            });
        }
        HIT_CMD_TERM => {
            let dir = STATE.with(|s| {
                let s = s.borrow();
                if let Some(e) = single_selected_entry(&s) {
                    if e.is_dir {
                        return e.path;
                    }
                    if let Some(p) = e.path.parent() {
                        return p.to_path_buf();
                    }
                }
                match s.tabs.get(s.active_tab).map(|t| &t.loc) {
                    Some(Location::Dir(p)) => p.clone(),
                    _ => PathBuf::from(std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\".to_string())),
                }
            });
            open_terminal_in(&dir);
            STATE.with(|s| {
                s.borrow_mut().status_note = "Opened Terminal".to_string();
            });
        }
        HIT_CMD_COPYPATH => {
            let path = STATE.with(|s| {
                let s = s.borrow();
                if let Some(e) = single_selected_entry(&s) {
                    return Some(e.path.to_string_lossy().to_string());
                }
                match s.tabs.get(s.active_tab).map(|t| &t.loc) {
                    Some(Location::Dir(p)) => Some(p.to_string_lossy().to_string()),
                    _ => None,
                }
            });
            if let Some(p) = path {
                copy_text_to_clipboard(&p);
                STATE.with(|s| s.borrow_mut().status_note = format!("Copied: {}", p));
            }
        }
        _ => {}
    }
    InvalidateRect(hwnd, null_mut(), FALSE);
}

unsafe fn open_terminal_in(dir: &Path) {
    let raw = dir.to_string_lossy().to_string();
    let raw = raw.strip_prefix("\\\\?\\").unwrap_or(&raw);
    let trimmed = raw.trim_end_matches(|c| c == '\\' || c == '/');
    let cwd = if trimmed.ends_with(':') {
        format!("{}\\", trimmed)
    } else if trimmed.is_empty() {
        "C:\\".to_string()
    } else {
        trimmed.to_string()
    };
    // Avoid trailing backslash before closing quote (`"C:\"` escapes the quote).
    let wt_arg_dir = if cwd.ends_with('\\') {
        format!("{}.", cwd)
    } else {
        cwd.clone()
    };
    let wt_args = format!("-w 0 nt -d \"{}\"", wt_arg_dir);
    let wt_res = ShellExecuteW(
        null_mut(),
        wide("open").as_ptr(),
        wide("wt.exe").as_ptr(),
        wide(&wt_args).as_ptr(),
        wide(&cwd).as_ptr(),
        SW_SHOWNORMAL,
    ) as isize;
    if wt_res <= 32 {
        let escaped = cwd.replace('\'', "''");
        let ps_args = format!("-NoExit -Command \"Set-Location -LiteralPath '{}'\"", escaped);
        let _ = ShellExecuteW(
            null_mut(),
            wide("open").as_ptr(),
            wide("powershell.exe").as_ptr(),
            wide(&ps_args).as_ptr(),
            wide(&cwd).as_ptr(),
            SW_SHOWNORMAL,
        );
    }
}

unsafe fn ensure_visible(hwnd: HWND, fidx: i32) {
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let vis = visible_capacity(rc.right, rc.bottom, s.view) as i32;
        let ai = s.active_tab;
        if let Some(t) = s.tabs.get_mut(ai) {
            if fidx < t.scroll {
                t.scroll = fidx.max(0);
            } else if fidx >= t.scroll + vis {
                t.scroll = (fidx - vis + 1).max(0);
            }
        }
    });
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_NCACTIVATE => 1,
        WM_NCCALCSIZE => {
            if wparam != 0 {
                // Keep native borderless DWM rounded corners + shadow, adjust maximized inset.
                if IsZoomed(hwnd) != 0 {
                    let params = lparam as *mut NCCALCSIZE_PARAMS;
                    if !params.is_null() {
                        let pad = GetSystemMetrics(SM_CXFRAME) + GetSystemMetrics(SM_CXPADDEDBORDER);
                        (*params).rgrc[0].left += pad;
                        (*params).rgrc[0].top += pad;
                        (*params).rgrc[0].right -= pad;
                        (*params).rgrc[0].bottom -= pad;
                    }
                }
                0
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_NCHITTEST => {
            let mut wr: RECT = std::mem::zeroed();
            GetWindowRect(hwnd, &mut wr);
            let sx = (lparam & 0xFFFF) as i16 as i32;
            let sy = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let lx = sx - wr.left;
            let ly = sy - wr.top;
            let w = wr.right - wr.left;
            let h = wr.bottom - wr.top;
            let b = 6;
            if IsZoomed(hwnd) == 0 {
                let left = lx < b;
                let right = lx >= w - b;
                let top = ly < b;
                let bot = ly >= h - b;
                if top && left { return HTTOPLEFT as LRESULT; }
                if top && right { return HTTOPRIGHT as LRESULT; }
                if bot && left { return HTBOTTOMLEFT as LRESULT; }
                if bot && right { return HTBOTTOMRIGHT as LRESULT; }
                if left { return HTLEFT as LRESULT; }
                if right { return HTRIGHT as LRESULT; }
                if top { return HTTOP as LRESULT; }
                if bot { return HTBOTTOM as LRESULT; }
            }
            if ly >= 0 && ly < TITLE_H {
                let (r_search, r_min, r_max, r_close) = title_btn_rects(w);
                if !pt_in(&r_search, lx, ly)
                    && !pt_in(&r_min, lx, ly)
                    && !pt_in(&r_max, lx, ly)
                    && !pt_in(&r_close, lx, ly)
                {
                    return HTCAPTION as LRESULT;
                }
            }
            HTCLIENT as LRESULT
        }
        WM_TIMER => {
            if wparam == TIMER_SNAP_OPEN {
                KillTimer(hwnd, TIMER_SNAP_OPEN);
                let should_open = STATE.with(|s| s.borrow().hover == HIT_WIN_MAX);
                if should_open {
                    STATE.with(|s| s.borrow_mut().snap_open = true);
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
            }
            0
        }
        WM_CREATE => {
            apply_theme(hwnd);
            DragAcceptFiles(hwnd, TRUE);
            let (side, qa, drv) = load_places();
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                s.sidebar = side;
                s.home_qa = qa;
                s.home_drives = drv;
            });
            let start = std::env::args()
                .nth(1)
                .map(|p| Location::Dir(PathBuf::from(p)))
                .unwrap_or(Location::Home);
            open_new_tab(start);
            spawn_home_metrics(hwnd);
            0
        }
        WM_FOLDER_SIZE => {
            let ptr = lparam as *mut (String, u64, u64);
            if !ptr.is_null() {
                let (label, bytes, files) = *Box::from_raw(ptr);
                STATE.with(|s| {
                    s.borrow_mut().status_note = format!(
                        "{}: {}  ({} file{})",
                        label,
                        fmt_size(bytes),
                        files,
                        if files == 1 { "" } else { "s" }
                    );
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            0
        }
        WM_HOME_LOADED => {
            let ptr = lparam as *mut (Vec<(PathBuf, usize)>, Vec<(PathBuf, f64, f64)>);
            if !ptr.is_null() {
                let (counts, spaces) = *Box::from_raw(ptr);
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    for (p, c) in counts {
                        if let Some(q) = s.home_qa.iter_mut().find(|q| q.path == p) {
                            q.items = c;
                        }
                    }
                    for (p, free_gb, total_gb) in spaces {
                        if let Some(d) = s.home_drives.iter_mut().find(|d| d.path == p) {
                            d.free_gb = free_gb;
                            d.total_gb = total_gb;
                        }
                    }
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            0
        }
        WM_SETTINGCHANGE => {
            apply_theme(hwnd);
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_DROPFILES => {
            let hdrop = wparam as HDROP;
            let mut pt = POINT { x: 0, y: 0 };
            DragQueryPoint(hdrop, &mut pt);
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let hit = hit_test(rc.right, rc.bottom, pt.x, pt.y);
            let dst_dir = drop_dir_for_hit(rc.right, rc.bottom, hit).or_else(|| {
                STATE.with(|s| match s.borrow().tabs.get(s.borrow().active_tab).map(|t| &t.loc) {
                    Some(Location::Dir(d)) => Some(d.clone()),
                    _ => None,
                })
            });
            let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, null_mut(), 0);
            let mut paths = Vec::new();
            for i in 0..count {
                let len = DragQueryFileW(hdrop, i, null_mut(), 0) as usize;
                if len == 0 {
                    continue;
                }
                let mut buf = vec![0u16; len + 1];
                DragQueryFileW(hdrop, i, buf.as_mut_ptr(), len as u32 + 1);
                paths.push(PathBuf::from(String::from_utf16_lossy(&buf[..len])));
            }
            DragFinish(hdrop);

            if let Some(dir) = dst_dir {
                // Default to copy on external drop; Shift forces move (like Windows).
                let is_copy = !shift_down();
                let (n, undo) = transfer_paths(&paths, &dir, is_copy);
                if n > 0 {
                    STATE.with(|s| {
                        let mut s = s.borrow_mut();
                        s.status_note = format!(
                            "{} {} item{} into {}",
                            if is_copy { "Copied" } else { "Moved" },
                            n,
                            if n == 1 { "" } else { "s" },
                            dir.file_name()
                                .map(|x| x.to_string_lossy().to_string())
                                .unwrap_or_else(|| dir.to_string_lossy().to_string())
                        );
                        if let Some(u) = undo {
                            s.undo.push(u);
                        }
                    });
                    if let Some(cur) = STATE.with(|s| {
                        s.borrow()
                            .tabs
                            .get(s.borrow().active_tab)
                            .map(|t| t.loc.clone())
                    }) {
                        navigate_active(cur, false);
                    }
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
            }
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let h = hit_test(rc.right, rc.bottom, x, y);

            // Check drag start threshold
            let start_drag = STATE.with(|s| {
                let s = s.borrow();
                if let Some((orig, ref paths)) = s.drag_pending {
                    if !paths.is_empty() && ((x - orig.x).abs() > 5 || (y - orig.y).abs() > 5) {
                        return Some(paths.clone());
                    }
                }
                None
            });
            if let Some(paths) = start_drag {
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.drag_pending = None;
                    s.dragging = true;
                    s.drag_paths = paths;
                    s.drag_pos = POINT { x, y };
                    s.drag_copy = ctrl_down();
                });
                let _ = SetCapture(hwnd);
            }

            let is_dragging = STATE.with(|s| s.borrow().dragging);
            if is_dragging {
                if x < 0 || y < 0 || x >= rc.right || y >= rc.bottom {
                    // Hand off seamlessly to Windows OLE DoDragDrop so files
                    // can be dropped into ANY other app (Chrome, Discord,
                    // Desktop, VS Code, Notepad, Photos, etc.).
                    let paths = STATE.with(|s| {
                        let mut s = s.borrow_mut();
                        s.dragging = false;
                        s.drop_hit = HIT_NONE;
                        std::mem::take(&mut s.drag_paths)
                    });
                    ReleaseCapture();
                    InvalidateRect(hwnd, null_mut(), FALSE);
                    if !paths.is_empty() {
                        let (dropped, moved) = ole_drag::start_drag(&paths);
                        if dropped && moved {
                            if let Some(cur) = STATE.with(|s| {
                                s.borrow()
                                    .tabs
                                    .get(s.borrow().active_tab)
                                    .map(|t| t.loc.clone())
                            }) {
                                navigate_active(cur, false);
                            }
                            InvalidateRect(hwnd, null_mut(), FALSE);
                        }
                    }
                    return 0;
                }
                let valid = drop_dir_for_hit(rc.right, rc.bottom, h).is_some();
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    s.drag_pos = POINT { x, y };
                    s.drag_copy = ctrl_down();
                    s.drop_hit = if valid { h } else { HIT_NONE };
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }

            // Check marquee lasso
            let lasso_changed = STATE.with(|s| {
                let mut s = s.borrow_mut();
                if s.lasso_pending {
                    if (x - s.lasso_start.x).abs() > 4 || (y - s.lasso_start.y).abs() > 4 {
                        s.lasso_pending = false;
                        s.lasso_active = true;
                    }
                }
                if s.lasso_active {
                    s.lasso_cur = POINT { x, y };
                    let lr = norm_rect(s.lasso_start, s.lasso_cur);
                    let base = s.lasso_base.clone();
                    let view = s.view;
                    let ai = s.active_tab;
                    if let Some(t) = s.tabs.get_mut(ai) {
                        t.selected = base;
                        let vis = visible_capacity(rc.right, rc.bottom, view);
                        let sc = t.scroll.max(0) as usize;
                        for fidx in sc..(sc + vis).min(t.filtered.len()) {
                            if let Some(ir) = item_rect(rc.right, rc.bottom, view, t.scroll, fidx) {
                                if rects_intersect(&lr, &ir) {
                                    t.selected.insert(fidx);
                                    t.focused = fidx as i32;
                                }
                            }
                        }
                    }
                    true
                } else {
                    false
                }
            });
            if lasso_changed {
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }

            let changed = STATE.with(|s| {
                let mut s = s.borrow_mut();
                let mut dirty = false;
                if s.hover != h {
                    s.hover = h;
                    dirty = true;
                }
                let in_snap = h == HIT_WIN_MAX || (h <= HIT_SNAP_BASE && h > HIT_SNAP_BASE - 16);
                if !in_snap && s.snap_open {
                    s.snap_open = false;
                    dirty = true;
                }
                dirty
            });
            if h == HIT_WIN_MAX {
                let already_open = STATE.with(|s| s.borrow().snap_open);
                if !already_open {
                    SetTimer(hwnd, TIMER_SNAP_OPEN, 220, None);
                }
            } else {
                KillTimer(hwnd, TIMER_SNAP_OPEN);
            }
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
            KillTimer(hwnd, TIMER_SNAP_OPEN);
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                s.hover = HIT_NONE;
                s.snap_open = false;
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let h = hit_test(rc.right, rc.bottom, x, y);
            match h {
                c if c <= HIT_SNAP_BASE && c > HIT_SNAP_BASE - 16 => {
                    let zone = (HIT_SNAP_BASE - c) as usize;
                    STATE.with(|s| s.borrow_mut().snap_open = false);
                    apply_snap_zone(hwnd, zone);
                    InvalidateRect(hwnd, null_mut(), FALSE);
                    return 0;
                }
                HIT_WIN_MIN => {
                    STATE.with(|s| s.borrow_mut().snap_open = false);
                    ShowWindow(hwnd, SW_MINIMIZE);
                    return 0;
                }
                HIT_WIN_MAX => {
                    KillTimer(hwnd, TIMER_SNAP_OPEN);
                    STATE.with(|s| s.borrow_mut().snap_open = false);
                    if IsZoomed(hwnd) != 0 {
                        ShowWindow(hwnd, SW_RESTORE);
                    } else {
                        ShowWindow(hwnd, SW_MAXIMIZE);
                    }
                    InvalidateRect(hwnd, null_mut(), FALSE);
                    return 0;
                }
                HIT_WIN_CLOSE => {
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                    return 0;
                }
                HIT_TITLE_SEARCH => {
                    STATE.with(|s| {
                        let mut s = s.borrow_mut();
                        s.snap_open = false;
                        s.focus = FocusMode::Search;
                    });
                    InvalidateRect(hwnd, null_mut(), FALSE);
                    return 0;
                }
                c if c <= HIT_CMD_NEW && c >= HIT_CMD_PREVIEW => {
                    cmd_action(hwnd, c);
                    return 0;
                }
                HIT_NEW_TAB => {
                    let cur = STATE
                        .with(|s| {
                            s.borrow()
                                .tabs
                                .get(s.borrow().active_tab)
                                .map(|t| t.loc.clone())
                        })
                        .unwrap_or(Location::Home);
                    open_new_tab(cur);
                }
                c if c <= HIT_HOME_DRV_BASE && c > HIT_HOME_DRV_BASE - 32 => {
                    let idx = (HIT_HOME_DRV_BASE - c) as usize;
                    if let Some(p) =
                        STATE.with(|s| s.borrow().home_drives.get(idx).map(|d| d.path.clone()))
                    {
                        navigate_active(Location::Dir(p), true);
                    }
                }
                c if c <= HIT_HOME_QA_BASE && c > HIT_HOME_QA_BASE - 32 => {
                    let idx = (HIT_HOME_QA_BASE - c) as usize;
                    if let Some(p) =
                        STATE.with(|s| s.borrow().home_qa.get(idx).map(|q| q.path.clone()))
                    {
                        navigate_active(Location::Dir(p), true);
                    }
                }
                c if c <= HIT_COL_BASE && c > HIT_COL_BASE - 4 => {
                    let target = match HIT_COL_BASE - c {
                        0 => SortCol::Name,
                        1 => SortCol::Date,
                        2 => SortCol::Type,
                        _ => SortCol::Size,
                    };
                    STATE.with(|s| {
                        let mut s = s.borrow_mut();
                        if s.sort_col == target {
                            s.sort_desc = !s.sort_desc;
                        } else {
                            s.sort_col = target;
                            s.sort_desc = matches!(target, SortCol::Date | SortCol::Size);
                        }
                        let (col, desc, ai, hid) =
                            (s.sort_col, s.sort_desc, s.active_tab, s.show_hidden);
                        if let Some(t) = s.tabs.get_mut(ai) {
                            sort_entries(&mut t.entries, col, desc);
                            apply_filter(t, hid);
                        }
                    });
                }
                c if c <= HIT_CRUMB_BASE && c > HIT_CRUMB_BASE - 32 => {
                    let idx = (HIT_CRUMB_BASE - c) as usize;
                    let (_, _, _, _, rp, _) = nav_rects(rc.right);
                    if let Some(loc) = STATE.with(|s| {
                        s.borrow()
                            .tabs
                            .get(s.borrow().active_tab)
                            .map(|t| t.loc.clone())
                    }) {
                        if let Some((_, _, nav)) = crumb_rects(&rp, &loc).into_iter().nth(idx) {
                            navigate_active(nav, true);
                        }
                    }
                }
                c if c <= HIT_TAB_CLOSE_BASE && c > HIT_TAB_CLOSE_BASE - 64 => {
                    let idx = (HIT_TAB_CLOSE_BASE - c) as usize;
                    STATE.with(|s| {
                        let mut s = s.borrow_mut();
                        if s.tabs.len() > 1 && idx < s.tabs.len() {
                            s.tabs.remove(idx);
                            if s.active_tab >= s.tabs.len() {
                                s.active_tab = s.tabs.len() - 1;
                            }
                        }
                    });
                }
                c if c <= HIT_TAB_BASE && c > HIT_TAB_BASE - 64 => {
                    let idx = (HIT_TAB_BASE - c) as usize;
                    STATE.with(|s| {
                        let mut s = s.borrow_mut();
                        if idx < s.tabs.len() {
                            s.active_tab = idx;
                            s.focus = FocusMode::List;
                        }
                    });
                }
                c if c <= HIT_SIDE_BASE && c > HIT_SIDE_BASE - 64 => {
                    let idx = (HIT_SIDE_BASE - c) as usize;
                    if let Some((label, loc)) = STATE.with(|s| {
                        s.borrow().sidebar.get(idx).cloned()
                    }) {
                        if label == "Gallery" {
                            STATE.with(|s| s.borrow_mut().view = ViewMode::Icons);
                            PREVIEW_OPEN.store(true, Ordering::Relaxed);
                        }
                        navigate_active(loc, true);
                    }
                }
                HIT_BACK => {
                    let target = STATE.with(|s| {
                        let mut s = s.borrow_mut();
                        let ai = s.active_tab;
                        let t = s.tabs.get_mut(ai)?;
                        let prev = t.back.pop()?;
                        let cur = t.loc.clone();
                        t.fwd.push(cur);
                        Some(prev)
                    });
                    if let Some(l) = target {
                        navigate_active(l, false);
                    }
                }
                HIT_FWD => {
                    let target = STATE.with(|s| {
                        let mut s = s.borrow_mut();
                        let ai = s.active_tab;
                        let t = s.tabs.get_mut(ai)?;
                        let next = t.fwd.pop()?;
                        let cur = t.loc.clone();
                        t.back.push(cur);
                        Some(next)
                    });
                    if let Some(l) = target {
                        navigate_active(l, false);
                    }
                }
                HIT_UP => {
                    let parent = STATE.with(|s| {
                        match s.borrow().tabs.get(s.borrow().active_tab).map(|t| &t.loc) {
                            Some(Location::Dir(p)) => Some(
                                p.parent()
                                    .map(|pp| Location::Dir(pp.to_path_buf()))
                                    .unwrap_or(Location::Home),
                            ),
                            _ => None,
                        }
                    });
                    if let Some(l) = parent {
                        navigate_active(l, true);
                    }
                }
                HIT_REFRESH => {
                    if let Some(l) = STATE.with(|s| {
                        s.borrow()
                            .tabs
                            .get(s.borrow().active_tab)
                            .map(|t| t.loc.clone())
                    }) {
                        navigate_active(l, false);
                    }
                }
                HIT_PATH => {
                    STATE.with(|s| {
                        let mut s = s.borrow_mut();
                        if let Some(t) = s.tabs.get(s.active_tab) {
                            s.input_buf = match &t.loc {
                                Location::Home | Location::ShellUri(_) => String::new(),
                                Location::Dir(p) => p.to_string_lossy().to_string(),
                            };
                        }
                        s.focus = FocusMode::Path;
                    });
                }
                HIT_SEARCH => {
                    STATE.with(|s| s.borrow_mut().focus = FocusMode::Search);
                }
                idx if idx >= 0 => {
                    let ctrl = ctrl_down();
                    let shift = shift_down();
                    STATE.with(|s| {
                        let mut s = s.borrow_mut();
                        s.focus = FocusMode::List;
                        let ai = s.active_tab;
                        if let Some(t) = s.tabs.get_mut(ai) {
                            let ui = idx as usize;
                            if shift && t.anchor >= 0 {
                                let lo = t.anchor.min(idx) as usize;
                                let hi = t.anchor.max(idx) as usize;
                                if !ctrl {
                                    t.selected.clear();
                                }
                                for k in lo..=hi {
                                    t.selected.insert(k);
                                }
                                t.focused = idx;
                            } else if ctrl {
                                if !t.selected.remove(&ui) {
                                    t.selected.insert(ui);
                                }
                                t.anchor = idx;
                                t.focused = idx;
                            } else if !t.selected.contains(&ui) {
                                t.select_only(idx);
                            } else {
                                t.focused = idx;
                                t.anchor = idx;
                            }
                        }
                        let drag_paths: Vec<PathBuf> = selected_entries(&s)
                            .into_iter()
                            .map(|e| e.path)
                            .collect();
                        if !drag_paths.is_empty() {
                            s.drag_pending = Some((POINT { x, y }, drag_paths));
                        }
                    });
                }
                _ => {
                    let ctrl = ctrl_down();
                    STATE.with(|s| {
                        let mut s = s.borrow_mut();
                        s.focus = FocusMode::List;
                        let in_list = s
                            .tabs
                            .get(s.active_tab)
                            .map(|t| {
                                t.loc != Location::Home
                                    && pt_in(&list_area(rc.right, rc.bottom, s.view), x, y)
                            })
                            .unwrap_or(false);
                        if in_list {
                            let ai = s.active_tab;
                            if !ctrl {
                                if let Some(t) = s.tabs.get_mut(ai) {
                                    t.selected.clear();
                                    t.focused = -1;
                                    t.anchor = -1;
                                }
                            }
                            s.lasso_pending = true;
                            s.lasso_start = POINT { x, y };
                            s.lasso_cur = POINT { x, y };
                            s.lasso_base = s
                                .tabs
                                .get(ai)
                                .map(|t| t.selected.clone())
                                .unwrap_or_default();
                            let _ = SetCapture(hwnd);
                        }
                    });
                }
            }
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_LBUTTONUP => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);

            let drop_info = STATE.with(|s| {
                let mut s = s.borrow_mut();
                s.drag_pending = None;
                let was_lasso = s.lasso_pending || s.lasso_active;
                s.lasso_pending = false;
                s.lasso_active = false;
                if s.dragging {
                    let paths = std::mem::take(&mut s.drag_paths);
                    let target = s.drop_hit;
                    let is_copy = s.drag_copy;
                    s.dragging = false;
                    s.drop_hit = HIT_NONE;
                    Some((paths, target, is_copy, true))
                } else if was_lasso {
                    Some((Vec::new(), HIT_NONE, false, true))
                } else {
                    None
                }
            });

            if let Some((paths, target, is_copy, rel)) = drop_info {
                if rel {
                    let _ = ReleaseCapture();
                }
                if !paths.is_empty() && target != HIT_NONE {
                    if let Some(dir) = drop_dir_for_hit(rc.right, rc.bottom, target) {
                        let (n, undo) = transfer_paths(&paths, &dir, is_copy);
                        if n > 0 {
                            STATE.with(|s| {
                                let mut s = s.borrow_mut();
                                s.status_note = format!(
                                    "{} {} item{} into {}",
                                    if is_copy { "Copied" } else { "Moved" },
                                    n,
                                    if n == 1 { "" } else { "s" },
                                    dir.file_name()
                                        .map(|nm| nm.to_string_lossy().to_string())
                                        .unwrap_or_else(|| dir.to_string_lossy().to_string())
                                );
                                if let Some(u) = undo {
                                    s.undo.push(u);
                                }
                            });
                            if let Some(cur) = STATE.with(|s| {
                                s.borrow()
                                    .tabs
                                    .get(s.borrow().active_tab)
                                    .map(|t| t.loc.clone())
                            }) {
                                navigate_active(cur, false);
                            }
                        }
                    }
                }
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            // Keep unused vars clean
            let _ = (x, y);
            0
        }
        WM_LBUTTONDBLCLK => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let h = hit_test(rc.right, rc.bottom, x, y);
            if h >= 0 {
                let picked = STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    let ai = s.active_tab;
                    let t = s.tabs.get_mut(ai)?;
                    t.select_only(h);
                    let ei = *t.filtered.get(h as usize)?;
                    t.entries.get(ei).cloned()
                });
                if let Some(e) = picked {
                    open_entry(&e);
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
            }
            0
        }
        WM_MBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let h = hit_test(rc.right, rc.bottom, x, y);
            if h >= 0 {
                let dir_opt = STATE.with(|s| {
                    let s = s.borrow();
                    let t = s.tabs.get(s.active_tab)?;
                    let e = t.filtered.get(h as usize).and_then(|&ei| t.entries.get(ei))?;
                    if e.is_dir { Some(e.path.clone()) } else { None }
                });
                if let Some(dir) = dir_opt {
                    open_new_tab(Location::Dir(dir));
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
            }
            0
        }
        WM_RBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let h = hit_test(rc.right, rc.bottom, x, y);
            if h >= 0 {
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    let ai = s.active_tab;
                    if let Some(t) = s.tabs.get_mut(ai) {
                        if !t.selected.contains(&(h as usize)) {
                            t.select_only(h);
                        } else {
                            t.focused = h;
                        }
                    }
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
                show_context_menu(hwnd);
            } else if y > TITLE_H + TAB_BAR_H + NAV_BAR_H + CMD_BAR_H && x > SIDEBAR_W {
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    let ai = s.active_tab;
                    if let Some(t) = s.tabs.get_mut(ai) {
                        t.selected.clear();
                        t.focused = -1;
                    }
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
                show_context_menu(hwnd);
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) & 0xFFFF) as u16 as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                let step = if s.view == ViewMode::Icons {
                    let cols = grid_cols(rc.right) as i32;
                    if delta > 0 { -cols } else { cols }
                } else if delta > 0 {
                    -3
                } else {
                    3
                };
                let vis = visible_capacity(rc.right, rc.bottom, s.view) as i32;
                let ai = s.active_tab;
                if let Some(t) = s.tabs.get_mut(ai) {
                    let max_s = (t.filtered.len() as i32 - vis).max(0);
                    t.scroll = (t.scroll + step).clamp(0, max_s);
                }
            });
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_KEYDOWN => {
            let vk = wparam as u16;
            let ctrl = ctrl_down();
            let shift = shift_down();
            let alt = alt_down();
            if vk == VK_F5 {
                if let Some(l) = STATE.with(|s| {
                    s.borrow()
                        .tabs
                        .get(s.borrow().active_tab)
                        .map(|t| t.loc.clone())
                }) {
                    navigate_active(l, false);
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                return 0;
            }
            if alt && vk == VK_LEFT {
                let target = STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    let ai = s.active_tab;
                    let t = s.tabs.get_mut(ai)?;
                    let prev = t.back.pop()?;
                    let cur = t.loc.clone();
                    t.fwd.push(cur);
                    Some(prev)
                });
                if let Some(l) = target {
                    navigate_active(l, false);
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                return 0;
            }
            if alt && vk == VK_RIGHT {
                let target = STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    let ai = s.active_tab;
                    let t = s.tabs.get_mut(ai)?;
                    let next = t.fwd.pop()?;
                    let cur = t.loc.clone();
                    t.back.push(cur);
                    Some(next)
                });
                if let Some(l) = target {
                    navigate_active(l, false);
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                return 0;
            }
            if alt && vk == b'P' as u16 {
                cmd_action(hwnd, HIT_CMD_PREVIEW);
                return 0;
            }
            if alt && vk == VK_UP {
                let parent = STATE.with(|s| {
                    match s.borrow().tabs.get(s.borrow().active_tab).map(|t| &t.loc) {
                        Some(Location::Dir(p)) => Some(
                            p.parent()
                                .map(|pp| Location::Dir(pp.to_path_buf()))
                                .unwrap_or(Location::Home),
                        ),
                        _ => None,
                    }
                });
                if let Some(l) = parent {
                    navigate_active(l, true);
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                return 0;
            }
            if ctrl && vk == b'T' as u16 {
                open_new_tab(Location::Home);
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            if ctrl && vk == b'W' as u16 {
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    if s.tabs.len() > 1 {
                        let i = s.active_tab;
                        s.tabs.remove(i);
                        if s.active_tab >= s.tabs.len() {
                            s.active_tab = s.tabs.len() - 1;
                        }
                    }
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            if ctrl && vk == b'L' as u16 {
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    if let Some(t) = s.tabs.get(s.active_tab) {
                        s.input_buf = match &t.loc {
                            Location::Home | Location::ShellUri(_) => String::new(),
                            Location::Dir(p) => p.to_string_lossy().to_string(),
                        };
                    }
                    s.focus = FocusMode::Path;
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            if ctrl && vk == b'F' as u16 {
                STATE.with(|s| s.borrow_mut().focus = FocusMode::Search);
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            if ctrl && shift && vk == b'N' as u16 {
                create_new_folder(hwnd);
                return 0;
            }
            if ctrl && shift && vk == b'C' as u16 {
                cmd_action(hwnd, HIT_CMD_COPYPATH);
                return 0;
            }
            if ctrl && shift && vk == b'T' as u16 {
                cmd_action(hwnd, HIT_CMD_TERM);
                return 0;
            }
            if ctrl && vk == b'A' as u16 {
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    if s.focus == FocusMode::List {
                        let ai = s.active_tab;
                        if let Some(t) = s.tabs.get_mut(ai) {
                            t.selected = (0..t.filtered.len()).collect();
                        }
                    }
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            if ctrl && vk == b'Z' as u16 {
                perform_undo(hwnd);
                return 0;
            }
            if ctrl && vk == b'C' as u16 {
                cmd_action(hwnd, HIT_CMD_COPY);
                return 0;
            }
            if ctrl && vk == b'X' as u16 {
                cmd_action(hwnd, HIT_CMD_CUT);
                return 0;
            }
            if ctrl && vk == b'V' as u16 {
                cmd_action(hwnd, HIT_CMD_PASTE);
                return 0;
            }

            let mode = STATE.with(|s| s.borrow().focus);
            if vk == VK_ESCAPE {
                STATE.with(|s| {
                    let mut s = s.borrow_mut();
                    if s.dragging {
                        s.dragging = false;
                        s.drag_paths.clear();
                        s.drop_hit = HIT_NONE;
                        let _ = ReleaseCapture();
                    } else if s.focus == FocusMode::Search {
                        let hid = s.show_hidden;
                        let ai = s.active_tab;
                        if let Some(t) = s.tabs.get_mut(ai) {
                            t.search.clear();
                            apply_filter(t, hid);
                        }
                    }
                    s.focus = FocusMode::List;
                });
                InvalidateRect(hwnd, null_mut(), FALSE);
                return 0;
            }
            if mode == FocusMode::List {
                let mut rc: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut rc);
                let step = if STATE.with(|s| s.borrow().view == ViewMode::Icons) {
                    grid_cols(rc.right) as i32
                } else {
                    1
                };
                match vk {
                    VK_UP | VK_DOWN | VK_LEFT | VK_RIGHT => {
                        let delta = match vk {
                            VK_UP => -step,
                            VK_DOWN => step,
                            VK_LEFT => -1,
                            _ => 1,
                        };
                        let next_focus = STATE.with(|s| {
                            let mut s = s.borrow_mut();
                            let ai = s.active_tab;
                            let t = s.tabs.get_mut(ai)?;
                            let len = t.filtered.len() as i32;
                            if len == 0 {
                                return None;
                            }
                            let cur = if t.focused < 0 { 0 } else { t.focused };
                            let nxt = (cur + delta).clamp(0, len - 1);
                            if shift && t.anchor >= 0 {
                                t.selected.clear();
                                let lo = t.anchor.min(nxt) as usize;
                                let hi = t.anchor.max(nxt) as usize;
                                for k in lo..=hi {
                                    t.selected.insert(k);
                                }
                                t.focused = nxt;
                            } else {
                                t.select_only(nxt);
                            }
                            Some(nxt)
                        });
                        if let Some(nf) = next_focus {
                            ensure_visible(hwnd, nf);
                        }
                        InvalidateRect(hwnd, null_mut(), FALSE);
                    }
                    VK_RETURN => {
                        let picked = STATE.with(|s| single_selected_entry(&s.borrow()));
                        if let Some(e) = picked {
                            if alt {
                                let _ = SHObjectProperties(
                                    hwnd,
                                    SHOP_FILEPATH as u32,
                                    wide(&e.path.to_string_lossy()).as_ptr(),
                                    null_mut(),
                                );
                            } else {
                                open_entry(&e);
                                InvalidateRect(hwnd, null_mut(), FALSE);
                            }
                        }
                    }
                    VK_BACK => {
                        let parent = STATE.with(|s| {
                            match s.borrow().tabs.get(s.borrow().active_tab).map(|t| &t.loc) {
                                Some(Location::Dir(p)) => Some(
                                    p.parent()
                                        .map(|pp| Location::Dir(pp.to_path_buf()))
                                        .unwrap_or(Location::Home),
                                ),
                                _ => None,
                            }
                        });
                        if let Some(l) = parent {
                            navigate_active(l, true);
                            InvalidateRect(hwnd, null_mut(), FALSE);
                        }
                    }
                    VK_DELETE => cmd_action(hwnd, HIT_CMD_DELETE),
                    VK_F2 => cmd_action(hwnd, HIT_CMD_RENAME),
                    _ => {}
                }
            }
            0
        }
        WM_CHAR => {
            if ctrl_down() {
                return 0;
            }
            let ch = wparam as u32;
            let mode = STATE.with(|s| s.borrow().focus);
            let is_printable = ch >= 32 && ch != 127;
            match mode {
                FocusMode::Path => {
                    if ch == 13 {
                        let raw = STATE.with(|s| s.borrow().input_buf.trim().to_string());
                        let l = if raw.is_empty() || raw.eq_ignore_ascii_case("home") {
                            Location::Home
                        } else {
                            Location::Dir(PathBuf::from(raw))
                        };
                        navigate_active(l, true);
                    } else if ch == 8 {
                        STATE.with(|s| {
                            s.borrow_mut().input_buf.pop();
                        });
                    } else if is_printable {
                        if let Some(c) = char::from_u32(ch) {
                            STATE.with(|s| s.borrow_mut().input_buf.push(c));
                        }
                    }
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                FocusMode::Rename => {
                    if ch == 13 {
                        let batch_info = STATE.with(|s| {
                            let s = s.borrow();
                            let t = s.tabs.get(s.active_tab)?;
                            let Location::Dir(ref dir) = t.loc else {
                                return None;
                            };
                            let sel = selected_entries(&s);
                            if sel.is_empty() {
                                None
                            } else {
                                Some((dir.clone(), sel, s.input_buf.trim().to_string()))
                            }
                        });
                        if let Some((dir, sel, new_n)) = batch_info {
                            if !new_n.is_empty() {
                                if sel.len() == 1 {
                                    let old_p = sel[0].path.clone();
                                    let new_p = dir.join(&new_n);
                                    if new_p != old_p && std::fs::rename(&old_p, &new_p).is_ok() {
                                        STATE.with(|s| {
                                            let mut s = s.borrow_mut();
                                            s.undo.push(UndoOp::Rename {
                                                from: old_p,
                                                to: new_p,
                                            });
                                            s.status_note = format!("Renamed to {}", new_n);
                                        });
                                        navigate_active(Location::Dir(dir), false);
                                    }
                                } else {
                                    let width = if sel.len() >= 100 { 3 } else if sel.len() >= 10 { 2 } else { 1 };
                                    let mut count = 0usize;
                                    for (idx, e) in sel.iter().enumerate() {
                                        let ext = e
                                            .path
                                            .extension()
                                            .map(|x| format!(".{}", x.to_string_lossy()))
                                            .unwrap_or_default();
                                        let mut seq = idx + 1;
                                        let mut candidate = dir.join(format!("{}-{:0w$}{}", new_n, seq, ext, w = width));
                                        while candidate.exists() && candidate != e.path {
                                            seq += 1;
                                            candidate = dir.join(format!("{}-{:0w$}{}", new_n, seq, ext, w = width));
                                        }
                                        if candidate != e.path && std::fs::rename(&e.path, &candidate).is_ok() {
                                            count += 1;
                                        }
                                    }
                                    if count > 0 {
                                        STATE.with(|s| {
                                            s.borrow_mut().status_note = format!("Batch renamed {} item(s)", count);
                                        });
                                        navigate_active(Location::Dir(dir), false);
                                    }
                                }
                            }
                        }
                        STATE.with(|s| s.borrow_mut().focus = FocusMode::List);
                    } else if ch == 8 {
                        STATE.with(|s| {
                            s.borrow_mut().input_buf.pop();
                        });
                    } else if is_printable {
                        if let Some(c) = char::from_u32(ch) {
                            STATE.with(|s| s.borrow_mut().input_buf.push(c));
                        }
                    }
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                FocusMode::Search => {
                    if ch == 8 {
                        STATE.with(|s| {
                            let mut s = s.borrow_mut();
                            let hid = s.show_hidden;
                            let ai = s.active_tab;
                            if let Some(t) = s.tabs.get_mut(ai) {
                                t.search.pop();
                                apply_filter(t, hid);
                            }
                        });
                    } else if is_printable {
                        if let Some(c) = char::from_u32(ch) {
                            STATE.with(|s| {
                                let mut s = s.borrow_mut();
                                let hid = s.show_hidden;
                                let ai = s.active_tab;
                                if let Some(t) = s.tabs.get_mut(ai) {
                                    t.search.push(c);
                                    apply_filter(t, hid);
                                }
                            });
                        }
                    }
                    InvalidateRect(hwnd, null_mut(), FALSE);
                }
                FocusMode::List => {}
            }
            0
        }
        WM_DESTROY => {
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                for (_, entry) in s.icons.drain() {
                    if !entry.small.is_null() {
                        let _ = DestroyIcon(entry.small);
                    }
                    if !entry.large.is_null() && entry.large != entry.small {
                        let _ = DestroyIcon(entry.large);
                    }
                }
                for (_, th) in s.thumbs.drain() {
                    if let Some(t) = th {
                        let _ = DeleteObject(t.hbm as HGDIOBJ);
                    }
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
        let _ = ole_drag::OleInitialize(null_mut());
        let hinst = GetModuleHandleW(null_mut());
        let cls = wide("WinRustExplorer");
        let mut h_lg: HICON = null_mut();
        let mut h_sm: HICON = null_mut();
        let _ = ExtractIconExW(wide("C:\\Windows\\explorer.exe").as_ptr(), 0, &mut h_lg, &mut h_sm, 1);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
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
            wide("Ferrum Explorer").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1180,
            720,
            null_mut(),
            null_mut(),
            hinst,
            null_mut(),
        );
        if !hwnd.is_null() {
            // Trigger WM_NCCALCSIZE immediately so Windows never draws a duplicate native titlebar.
            SetWindowPos(
                hwnd,
                null_mut(),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
            );
            // Paint the first frame immediately before GDI+ finishes loading codecs.
            UpdateWindow(hwnd);
            let mut token: usize = 0;
            let input = GdiplusStartupInput {
                version: 1,
                debug_event_callback: null_mut(),
                suppress_background_thread: 0,
                suppress_external_codecs: 0,
            };
            if GdiplusStartup(&mut token, &input, null_mut()) == 0 {
                GDIPLUS_TOKEN.store(token, Ordering::Relaxed);
            }
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let tok = GDIPLUS_TOKEN.swap(0, Ordering::Relaxed);
        if tok != 0 {
            GdiplusShutdown(tok);
        }
        ole_drag::OleUninitialize();
    }
}
