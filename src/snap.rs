//! Windows 11 Snap Layouts & window tiling engine.
//!
//! Provides:
//! * **`Win+Z` Snap Layouts popup**: a rounded Mica overlay anchored near the
//!   top-center of the active window with 5 Windows 11 tiling layouts:
//!   - 50 / 50 split (left / right)
//!   - 65 / 35 split (wide left / narrow right)
//!   - 3 equal columns
//!   - Left half + right quarters (top-right / bottom-right)
//!   - 2 × 2 grid (all four corners)
//! * **`Win+Arrow` instant snap**:
//!   - `Win+Left` / `Win+Right`: snap to half (or corner when already in a top/bottom half)
//!   - `Win+Up`: maximize (or top quarter when already in a left/right half)
//!   - `Win+Down`: restore/minimize (or bottom quarter when already in a left/right half)

use std::cell::RefCell;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DwmRegisterThumbnail, DwmUnregisterThumbnail,
    DwmUpdateThumbnailProperties, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
    DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION,
    DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE,
};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, SetFocus, VK_ESCAPE, VK_LBUTTON};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::canvas::Canvas;
use crate::util::{mix, rgb, wide};

const WM_MOUSELEAVE: u32 = 0x02A3;
const GAP: i32 = 4;
const POPUP_W: i32 = 352;
const POPUP_H: i32 = 192;
/// Matches DWM's `DWMWCP_ROUND` hardware corner so the border never double-curves.
const CORNER_R: i32 = 8;

/// Fractional rectangle inside the monitor work area `(x0, y0, x1, y1)` in `[0.0, 1.0]`.
#[derive(Clone, Copy)]
struct FracZone {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

/// The 5 Windows 11 Snap Layouts (each slice is one clickable zone).
const LAYOUTS: &[&[FracZone]] = &[
    // 1. 50 / 50 split
    &[
        FracZone { x0: 0.0, y0: 0.0, x1: 0.5, y1: 1.0 },
        FracZone { x0: 0.5, y0: 0.0, x1: 1.0, y1: 1.0 },
    ],
    // 2. 65 / 35 split
    &[
        FracZone { x0: 0.0, y0: 0.0, x1: 0.65, y1: 1.0 },
        FracZone { x0: 0.65, y0: 0.0, x1: 1.0, y1: 1.0 },
    ],
    // 3. 3 equal columns
    &[
        FracZone { x0: 0.0, y0: 0.0, x1: 0.3333, y1: 1.0 },
        FracZone { x0: 0.3333, y0: 0.0, x1: 0.6667, y1: 1.0 },
        FracZone { x0: 0.6667, y0: 0.0, x1: 1.0, y1: 1.0 },
    ],
    // 4. Left half + right quarters
    &[
        FracZone { x0: 0.0, y0: 0.0, x1: 0.5, y1: 1.0 },
        FracZone { x0: 0.5, y0: 0.0, x1: 1.0, y1: 0.5 },
        FracZone { x0: 0.5, y0: 0.5, x1: 1.0, y1: 1.0 },
    ],
    // 5. 2 × 2 grid
    &[
        FracZone { x0: 0.0, y0: 0.0, x1: 0.5, y1: 0.5 },
        FracZone { x0: 0.5, y0: 0.0, x1: 1.0, y1: 0.5 },
        FracZone { x0: 0.0, y0: 0.5, x1: 0.5, y1: 1.0 },
        FracZone { x0: 0.5, y0: 0.5, x1: 1.0, y1: 1.0 },
    ],
];

struct SnapState {
    hwnd: HWND,
    target: HWND,
    hover: Option<(usize, usize)>,
}

thread_local! {
    static SNAP: RefCell<SnapState> = RefCell::new(SnapState {
        hwnd: null_mut(),
        target: null_mut(),
        hover: None,
    });
}

static VISIBLE: AtomicBool = AtomicBool::new(false);
static HOVER_OPENED: AtomicBool = AtomicBool::new(false);
static REGISTERED: AtomicUsize = AtomicUsize::new(0);
static HOVER_TARGET: AtomicUsize = AtomicUsize::new(0);
static HOVER_TICKS: AtomicUsize = AtomicUsize::new(0);
static LEAVE_TICKS: AtomicUsize = AtomicUsize::new(0);
// Drag-to-top Snap Bar state (Windows 11 style drop-at-top-edge layouts)
static DRAG_OPENED: AtomicBool = AtomicBool::new(false);
static DRAG_MOVING: AtomicBool = AtomicBool::new(false);
static DRAG_HWND: AtomicUsize = AtomicUsize::new(0);
static DRAG_START_X: AtomicI32 = AtomicI32::new(0);
static DRAG_START_Y: AtomicI32 = AtomicI32::new(0);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SnapDir {
    Left,
    Right,
    Up,
    Down,
}

unsafe fn is_snappable(hwnd: HWND) -> bool {
    if hwnd.is_null() || IsWindow(hwnd) == 0 || IsWindowVisible(hwnd) == 0 {
        return false;
    }
    // Skip shell/taskbar/desktop windows.
    let mut cls = [0u16; 128];
    let n = GetClassNameW(hwnd, cls.as_mut_ptr(), cls.len() as i32);
    let name = String::from_utf16_lossy(&cls[..n.max(0) as usize]);
    if matches!(
        name.as_str(),
        "Progman"
            | "WorkerW"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "TaskbarRustWindow"
            | "TaskbarRustFlyout"
            | "TaskbarRustStart"
            | "TaskbarRustQuick"
            | "TaskbarRustSearch"
            | "TaskbarRustWidgets"
            | "TaskbarRustPreview"
            | "TaskbarRustSnap"
            | "TaskbarRustSnapAssist"
            | "FerrumDesktop"
    ) {
        return false;
    }
    true
}

unsafe fn monitor_work(hwnd: HWND) -> RECT {
    let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if GetMonitorInfoW(mon, &mut mi) != 0 {
        mi.rcWork
    } else {
        RECT {
            left: 0,
            top: 0,
            right: GetSystemMetrics(SM_CXSCREEN),
            bottom: GetSystemMetrics(SM_CYSCREEN) - 48,
        }
    }
}

/// Visual bounds (excluding the invisible DWM resize shadow border).
unsafe fn visual_rect(hwnd: HWND) -> RECT {
    let mut r: RECT = std::mem::zeroed();
    let hr = DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS as u32,
        &mut r as *mut RECT as *mut _,
        std::mem::size_of::<RECT>() as u32,
    );
    if hr == 0 {
        r
    } else {
        GetWindowRect(hwnd, &mut r);
        r
    }
}

/// Move `hwnd` so its *visible* edges match `target` exactly.
unsafe fn apply_snap_rect(hwnd: HWND, target: RECT) {
    if IsZoomed(hwnd) != 0 || IsIconic(hwnd) != 0 {
        ShowWindow(hwnd, SW_RESTORE);
    }
    let mut wr: RECT = std::mem::zeroed();
    GetWindowRect(hwnd, &mut wr);
    let vr = visual_rect(hwnd);
    let pad_l = (vr.left - wr.left).max(0);
    let pad_t = (vr.top - wr.top).max(0);
    let pad_r = (wr.right - vr.right).max(0);
    let pad_b = (wr.bottom - vr.bottom).max(0);

    let x = target.left - pad_l;
    let y = target.top - pad_t;
    let w = (target.right - target.left) + pad_l + pad_r;
    let h = (target.bottom - target.top) + pad_t + pad_b;
    SetWindowPos(hwnd, null_mut(), x, y, w.max(100), h.max(100), SWP_NOZORDER | SWP_NOACTIVATE);
    SetForegroundWindow(hwnd);
}

unsafe fn zone_to_rect(work: &RECT, z: FracZone) -> RECT {
    let ww = (work.right - work.left) as f32;
    let wh = (work.bottom - work.top) as f32;
    let half = GAP / 2;
    let left = work.left + (z.x0 * ww).round() as i32 + if z.x0 <= 0.001 { GAP } else { half };
    let top = work.top + (z.y0 * wh).round() as i32 + if z.y0 <= 0.001 { GAP } else { half };
    let right = work.left + (z.x1 * ww).round() as i32 - if z.x1 >= 0.999 { GAP } else { half };
    let bottom = work.top + (z.y1 * wh).round() as i32 - if z.y1 >= 0.999 { GAP } else { half };
    RECT {
        left,
        top,
        right,
        bottom,
    }
}

/// Instant `Win+Arrow` snap for the current foreground window.
pub unsafe fn snap_foreground(dir: SnapDir) {
    let fg = GetForegroundWindow();
    if !is_snappable(fg) {
        return;
    }
    let work = monitor_work(fg);
    let ww = (work.right - work.left).max(1);
    let wh = (work.bottom - work.top).max(1);
    let vr = visual_rect(fg);
    let eps = 24;

    let near_l = (vr.left - work.left).abs() < eps;
    let near_r = (vr.right - work.right).abs() < eps;
    let near_t = (vr.top - work.top).abs() < eps;
    let near_b = (vr.bottom - work.bottom).abs() < eps;
    let is_half_w = ((vr.right - vr.left) - ww / 2).abs() < eps * 2;
    let is_half_h = ((vr.bottom - vr.top) - wh / 2).abs() < eps * 2;
    let in_top_half = near_t && is_half_h;
    let in_bot_half = near_b && is_half_h;
    let in_left_half = near_l && is_half_w;
    let in_right_half = near_r && is_half_w;

    match dir {
        SnapDir::Left => {
            let z = if in_top_half {
                FracZone { x0: 0.0, y0: 0.0, x1: 0.5, y1: 0.5 }
            } else if in_bot_half {
                FracZone { x0: 0.0, y0: 0.5, x1: 0.5, y1: 1.0 }
            } else {
                FracZone { x0: 0.0, y0: 0.0, x1: 0.5, y1: 1.0 }
            };
            apply_snap_rect(fg, zone_to_rect(&work, z));
            if !in_top_half && !in_bot_half {
                show_assist(0, vec![1], vec![fg], work);
            }
        }
        SnapDir::Right => {
            let z = if in_top_half {
                FracZone { x0: 0.5, y0: 0.0, x1: 1.0, y1: 0.5 }
            } else if in_bot_half {
                FracZone { x0: 0.5, y0: 0.5, x1: 1.0, y1: 1.0 }
            } else {
                FracZone { x0: 0.5, y0: 0.0, x1: 1.0, y1: 1.0 }
            };
            apply_snap_rect(fg, zone_to_rect(&work, z));
            if !in_top_half && !in_bot_half {
                show_assist(0, vec![0], vec![fg], work);
            }
        }
        SnapDir::Up => {
            if in_left_half && !in_top_half {
                apply_snap_rect(fg, zone_to_rect(&work, FracZone { x0: 0.0, y0: 0.0, x1: 0.5, y1: 0.5 }));
            } else if in_right_half && !in_top_half {
                apply_snap_rect(fg, zone_to_rect(&work, FracZone { x0: 0.5, y0: 0.0, x1: 1.0, y1: 0.5 }));
            } else {
                ShowWindow(fg, SW_MAXIMIZE);
            }
        }
        SnapDir::Down => {
            if IsZoomed(fg) != 0 {
                ShowWindow(fg, SW_RESTORE);
            } else if in_left_half && in_top_half {
                apply_snap_rect(fg, zone_to_rect(&work, FracZone { x0: 0.0, y0: 0.0, x1: 0.5, y1: 1.0 }));
            } else if in_right_half && in_top_half {
                apply_snap_rect(fg, zone_to_rect(&work, FracZone { x0: 0.5, y0: 0.0, x1: 1.0, y1: 1.0 }));
            } else if in_left_half {
                apply_snap_rect(fg, zone_to_rect(&work, FracZone { x0: 0.0, y0: 0.5, x1: 0.5, y1: 1.0 }));
            } else if in_right_half {
                apply_snap_rect(fg, zone_to_rect(&work, FracZone { x0: 0.5, y0: 0.5, x1: 1.0, y1: 1.0 }));
            } else {
                ShowWindow(fg, SW_MINIMIZE);
            }
        }
    }
}

fn zone_caption(li: usize, zi: usize) -> &'static str {
    match (li, zi) {
        (0, 0) => "Left half  ·  50%",
        (0, 1) => "Right half  ·  50%",
        (1, 0) => "Main left  ·  65%",
        (1, 1) => "Side right  ·  35%",
        (2, 0) => "Left column  ·  33%",
        (2, 1) => "Center column  ·  33%",
        (2, 2) => "Right column  ·  33%",
        (3, 0) => "Left half  ·  50%",
        (3, 1) => "Top-right  ·  25%",
        (3, 2) => "Bottom-right  ·  25%",
        (4, 0) => "Top-left  ·  25%",
        (4, 1) => "Top-right  ·  25%",
        (4, 2) => "Bottom-left  ·  25%",
        (4, 3) => "Bottom-right  ·  25%",
        _ => "Snap to zone",
    }
}

/// Compute the 5 layout preview cards (3 on row 1, 2 on row 2) inside the popup.
fn layout_cards(w: i32, h: i32) -> Vec<(RECT, usize)> {
    let pad = 14;
    let gap_x = 10;
    let gap_y = 10;
    let top = 42;
    let footer = 28;
    let card_w = (w - pad * 2 - gap_x * 2) / 3;
    let card_h = (h - top - footer - gap_y) / 2;
    let mut out = Vec::with_capacity(LAYOUTS.len());
    // Row 1: layouts 0, 1, 2
    for i in 0..3 {
        let l = pad + i as i32 * (card_w + gap_x);
        out.push((
            RECT {
                left: l,
                top,
                right: l + card_w,
                bottom: top + card_h,
            },
            i,
        ));
    }
    // Row 2: layouts 3, 4 centred
    let row2_w = card_w * 2 + gap_x;
    let row2_l = (w - row2_w) / 2;
    let row2_t = top + card_h + gap_y;
    for i in 0..2 {
        let l = row2_l + i as i32 * (card_w + gap_x);
        out.push((
            RECT {
                left: l,
                top: row2_t,
                right: l + card_w,
                bottom: row2_t + card_h,
            },
            3 + i,
        ));
    }
    out
}

fn zone_preview_rect(card: &RECT, z: FracZone) -> RECT {
    let inset = 5;
    let cw = ((card.right - card.left) - inset * 2) as f32;
    let ch = ((card.bottom - card.top) - inset * 2) as f32;
    let ox = card.left + inset;
    let oy = card.top + inset;
    let pad = 2;
    RECT {
        left: ox + (z.x0 * cw).round() as i32 + pad,
        top: oy + (z.y0 * ch).round() as i32 + pad,
        right: ox + (z.x1 * cw).round() as i32 - pad,
        bottom: oy + (z.y1 * ch).round() as i32 - pad,
    }
}

fn hit_test(w: i32, h: i32, x: i32, y: i32) -> Option<(usize, usize)> {
    for (card, li) in layout_cards(w, h) {
        for (zi, &z) in LAYOUTS[li].iter().enumerate() {
            let zr = zone_preview_rect(&card, z);
            if x >= zr.left && x < zr.right && y >= zr.top && y < zr.bottom {
                return Some((li, zi));
            }
        }
    }
    None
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

    let Some(mut canvas) = Canvas::new(w, h) else {
        EndPaint(hwnd, &ps);
        return;
    };
    let th = crate::theme::current();
    // Obsidian Frosted Glass UI: Smoked Obsidian (#181B22) solid surface
    canvas.blend_round_rect(&rc, CORNER_R, rgb(24, 27, 34), 1.0);
    let c_text = rgb(248, 250, 252);
    let c_dim = rgb(164, 174, 192);
    let c_cyan = rgb(104, 232, 250);
    let c_peri = rgb(106, 168, 255);
    let c_violet = rgb(158, 123, 255);
    let c_slate = rgb(43, 46, 54);
    let _ = th;

    let font = CreateFontW(
        -13,
        0,
        0,
        0,
        500,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        4, // ANTIALIASED_QUALITY — crisp grayscale AA
        DEFAULT_PITCH as u32,
        wide("Segoe UI Variable Text").as_ptr(),
    );
    let font_sm = CreateFontW(
        -11,
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        4,
        DEFAULT_PITCH as u32,
        wide("Segoe UI Variable Small").as_ptr(),
    );

    // Header row: Cyan/Periwinkle 4-pane Snap icon + "Snap layouts" + "Win + Z" pill.
    let ic_l = 14;
    let ic_t = 13;
    let ic_r = RECT { left: ic_l, top: ic_t, right: ic_l + 15, bottom: ic_t + 15 };
    canvas.stroke_round_rect_aa(&ic_r, 3, c_cyan, 0.90);
    canvas.blend_vline(ic_l + 7, ic_t + 1, ic_t + 14, c_peri, 0.85);
    canvas.blend_hline(ic_l + 1, ic_l + 14, ic_t + 7, c_peri, 0.85);

    let old_f = SelectObject(canvas.dc, font as HGDIOBJ);
    SetTextColor(canvas.dc, c_text);
    SetBkMode(canvas.dc, TRANSPARENT as i32);
    let title = wide("Snap layouts");
    let mut tr = RECT {
        left: 36,
        top: 10,
        right: w - 84,
        bottom: 32,
    };
    DrawTextW(
        canvas.dc,
        title.as_ptr(),
        title.len() as i32 - 1,
        &mut tr,
        DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX,
    );

    let badge = RECT {
        left: w - 74,
        top: 11,
        right: w - 14,
        bottom: 31,
    };
    canvas.blend_round_rect(&badge, 6, c_slate, 1.0);
    canvas.stroke_round_rect_aa(&badge, 6, rgb(255, 255, 255), 0.16);
    SelectObject(canvas.dc, font_sm as HGDIOBJ);
    SetTextColor(canvas.dc, c_dim);
    let mut br = badge;
    let bw = wide("Win + Z");
    DrawTextW(
        canvas.dc,
        bw.as_ptr(),
        bw.len() as i32 - 1,
        &mut br,
        DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX,
    );

    let hover = SNAP.with(|s| s.borrow().hover);

    for (card, li) in layout_cards(w, h) {
        let layout_hovered = matches!(hover, Some((hli, _)) if hli == li);
        canvas.blend_round_rect(&card, 8, rgb(30, 33, 42), 1.0);
        canvas.stroke_round_rect_aa(
            &card,
            8,
            if layout_hovered { c_cyan } else { rgb(255, 255, 255) },
            if layout_hovered { 0.48 } else { 0.12 },
        );

        for (zi, &z) in LAYOUTS[li].iter().enumerate() {
            let zr = zone_preview_rect(&card, z);
            let is_hov = hover == Some((li, zi));
            if is_hov {
                // Soft cyan-violet halo + smooth Cyan (#68E8FA) -> Violet (#9E7BFF) gradient zone
                let glow = RECT { left: zr.left - 2, top: zr.top - 2, right: zr.right + 2, bottom: zr.bottom + 2 };
                canvas.blend_round_rect(&glow, 6, c_cyan, 0.24);
                let zw = (zr.right - zr.left).max(1);
                for x in zr.left..zr.right {
                    let t = (x - zr.left) as f32 / zw as f32;
                    let col = if t < 0.5 {
                        mix(c_cyan, c_peri, t * 2.0)
                    } else {
                        mix(c_peri, c_violet, (t - 0.5) * 2.0)
                    };
                    let inset_y = if x <= zr.left + 1 || x >= zr.right - 2 { 1 } else { 0 };
                    canvas.blend_vline(x, zr.top + inset_y, zr.bottom - inset_y, col, 1.0);
                }
                canvas.stroke_round_rect_aa(&zr, 4, rgb(255, 255, 255), 0.55);
            } else {
                canvas.blend_round_rect(&zr, 4, if layout_hovered { rgb(52, 56, 68) } else { c_slate }, 1.0);
                canvas.stroke_round_rect_aa(&zr, 4, rgb(255, 255, 255), if layout_hovered { 0.30 } else { 0.18 });
            }
        }
    }

    // Compact footer: live zone caption on hover, or "Click a zone to snap · [Esc] to close"
    if let Some((li, zi)) = hover {
        SetTextColor(canvas.dc, c_cyan);
        let mut fr = RECT { left: 14, top: h - 25, right: w - 14, bottom: h - 6 };
        let cw = wide(zone_caption(li, zi));
        DrawTextW(canvas.dc, cw.as_ptr(), cw.len() as i32 - 1, &mut fr, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX);
    } else {
        SetTextColor(canvas.dc, c_dim);
        let mut fr_l = RECT { left: 14, top: h - 25, right: w / 2 + 20, bottom: h - 6 };
        let wl = wide("Click a zone to snap  ·");
        DrawTextW(canvas.dc, wl.as_ptr(), wl.len() as i32 - 1, &mut fr_l, DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_NOPREFIX);

        let esc_r = RECT { left: w / 2 + 26, top: h - 24, right: w / 2 + 54, bottom: h - 7 };
        canvas.blend_round_rect(&esc_r, 4, c_slate, 1.0);
        canvas.stroke_round_rect_aa(&esc_r, 4, rgb(255, 255, 255), 0.16);
        let mut er = esc_r;
        let we = wide("Esc");
        DrawTextW(canvas.dc, we.as_ptr(), we.len() as i32 - 1, &mut er, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX);

        let mut fr_r = RECT { left: esc_r.right + 6, top: h - 25, right: w - 14, bottom: h - 6 };
        let wr = wide("to close");
        DrawTextW(canvas.dc, wr.as_ptr(), wr.len() as i32 - 1, &mut fr_r, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX);
    }
    SelectObject(canvas.dc, old_f);
    DeleteObject(font as HGDIOBJ);
    DeleteObject(font_sm as HGDIOBJ);

    // Single crisp 1px specular border, drawn last so nothing overwrites the corners.
    canvas.stroke_round_rect_aa(&rc, CORNER_R, rgb(255, 255, 255), 0.22);

    BitBlt(hdc, 0, 0, w, h, canvas.dc, 0, 0, SRCCOPY);
    drop(canvas);
    EndPaint(hwnd, &ps);
}

unsafe fn hide_popup() {
    if !VISIBLE.swap(false, Ordering::Relaxed) {
        return;
    }
    HOVER_OPENED.store(false, Ordering::Relaxed);
    DRAG_OPENED.store(false, Ordering::Relaxed);
    LEAVE_TICKS.store(0, Ordering::Relaxed);
    let hwnd = SNAP.with(|s| {
        let mut s = s.borrow_mut();
        s.hover = None;
        s.hwnd
    });
    if !hwnd.is_null() {
        ShowWindow(hwnd, SW_HIDE);
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let h = hit_test(rc.right, rc.bottom, x, y);
            let changed = SNAP.with(|s| {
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
            let mut tme: windows_sys::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT =
                std::mem::zeroed();
            tme.cbSize =
                std::mem::size_of::<windows_sys::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT>()
                    as u32;
            tme.dwFlags = windows_sys::Win32::UI::Input::KeyboardAndMouse::TME_LEAVE;
            tme.hwndTrack = hwnd;
            windows_sys::Win32::UI::Input::KeyboardAndMouse::TrackMouseEvent(&mut tme);
            0
        }
        WM_MOUSELEAVE => {
            SNAP.with(|s| s.borrow_mut().hover = None);
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let picked = hit_test(rc.right, rc.bottom, x, y);
            let target = SNAP.with(|s| s.borrow().target);
            hide_popup();
            if let Some((li, zi)) = picked {
                if is_snappable(target) {
                    let work = monitor_work(target);
                    let r = zone_to_rect(&work, LAYOUTS[li][zi]);
                    apply_snap_rect(target, r);
                    let remaining: Vec<usize> = (0..LAYOUTS[li].len())
                        .filter(|&k| k != zi)
                        .collect();
                    if !remaining.is_empty() {
                        show_assist(li, remaining, vec![target], work);
                    }
                }
            }
            0
        }
        WM_KEYDOWN => {
            if wparam as u16 == VK_ESCAPE {
                hide_popup();
            }
            0
        }
        WM_ACTIVATE => {
            let active = (wparam as u32 & 0xFFFF) != 0;
            if !active {
                hide_popup();
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn ensure_window() -> HWND {
    let existing = SNAP.with(|s| s.borrow().hwnd);
    if !existing.is_null() && IsWindow(existing) != 0 {
        return existing;
    }
    let hinst = GetModuleHandleW(null_mut());
    let cls = wide("TaskbarRustSnap");
    if REGISTERED.swap(1, Ordering::Relaxed) == 0 {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_HAND),
            hbrBackground: null_mut(),
            lpszMenuName: null_mut(),
            lpszClassName: cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc);
    }
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        cls.as_ptr(),
        wide("Snap Layouts").as_ptr(),
        WS_POPUP,
        0,
        0,
        POPUP_W,
        POPUP_H,
        null_mut(),
        null_mut(),
        hinst,
        null_mut(),
    );
    SNAP.with(|s| s.borrow_mut().hwnd = hwnd);
    hwnd
}

unsafe fn show_at(target: HWND, x: i32, y: i32, activate: bool, hover_opened: bool) {
    let hwnd = ensure_window();
    if hwnd.is_null() {
        return;
    }
    let work = monitor_work(target);
    let cx = x.clamp(work.left + 8, (work.right - POPUP_W - 8).max(work.left + 8));
    let cy = y.clamp(work.top + 8, (work.bottom - POPUP_H - 8).max(work.top + 8));

    crate::util::round_window_smooth(hwnd, false);
    SNAP.with(|s| {
        let mut s = s.borrow_mut();
        s.target = target;
        s.hover = None;
    });
    HOVER_OPENED.store(hover_opened, Ordering::Relaxed);
    LEAVE_TICKS.store(0, Ordering::Relaxed);
    VISIBLE.store(true, Ordering::Relaxed);
    let flags = if activate {
        SWP_SHOWWINDOW
    } else {
        SWP_NOACTIVATE | SWP_SHOWWINDOW
    };
    SetWindowPos(hwnd, HWND_TOPMOST, cx, cy, POPUP_W, POPUP_H, flags);
    if activate {
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
    }
    InvalidateRect(hwnd, null_mut(), FALSE);
}

unsafe fn is_over_max_button(hwnd: HWND, pt: POINT) -> bool {
    let mut hit: usize = 0;
    let lp = ((pt.y as u16 as usize) << 16) | (pt.x as u16 as usize);
    let ok = SendMessageTimeoutW(
        hwnd,
        WM_NCHITTEST,
        0,
        lp as LPARAM,
        SMTO_ABORTIFHUNG | SMTO_BLOCK,
        25,
        &mut hit,
    );
    ok != 0 && hit == HTMAXBUTTON as usize
}

pub fn is_dragging() -> bool {
    DRAG_MOVING.load(Ordering::Relaxed) || DRAG_OPENED.load(Ordering::Relaxed)
}

/// Polled on the fast timer & main timer: detects when the user drags any
/// window to the top edge of the monitor and surfaces the centered Obsidian
/// Snap Layouts bar so releasing the mouse drops the window into that zone.
pub unsafe fn tick_drag() {
    let ldown = (GetAsyncKeyState(VK_LBUTTON as i32) as u16 & 0x8000) != 0;
    let mut pt: POINT = std::mem::zeroed();
    if GetCursorPos(&mut pt) == 0 {
        return;
    }

    if !ldown {
        if DRAG_OPENED.swap(false, Ordering::Relaxed) {
            let (target, hov) = SNAP.with(|s| {
                let s = s.borrow();
                (s.target, s.hover)
            });
            hide_popup();
            if let Some((li, zi)) = hov {
                if !target.is_null() && IsWindow(target) != 0 {
                    let work = monitor_work(target);
                    apply_snap_rect(target, zone_to_rect(&work, LAYOUTS[li][zi]));
                    let rem: Vec<usize> = (0..LAYOUTS[li].len()).filter(|&i| i != zi).collect();
                    if !rem.is_empty() {
                        show_assist(li, rem, vec![target], work);
                    }
                }
            }
        }
        DRAG_HWND.store(0, Ordering::Relaxed);
        DRAG_MOVING.store(false, Ordering::Relaxed);
        return;
    }

    let fg = GetForegroundWindow();
    if !is_snappable(fg) {
        return;
    }
    let vr = visual_rect(fg);
    let prev = DRAG_HWND.load(Ordering::Relaxed);
    if prev != fg as usize {
        DRAG_HWND.store(fg as usize, Ordering::Relaxed);
        DRAG_START_X.store(vr.left, Ordering::Relaxed);
        DRAG_START_Y.store(vr.top, Ordering::Relaxed);
        DRAG_MOVING.store(false, Ordering::Relaxed);
        return;
    }

    if !DRAG_MOVING.load(Ordering::Relaxed) {
        let dx = (vr.left - DRAG_START_X.load(Ordering::Relaxed)).abs();
        let dy = (vr.top - DRAG_START_Y.load(Ordering::Relaxed)).abs();
        if dx > 8 || dy > 8 {
            DRAG_MOVING.store(true, Ordering::Relaxed);
        } else {
            return;
        }
    }

    // Monitor under cursor
    let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    let work = if GetMonitorInfoW(mon, &mut mi) != 0 {
        mi.rcWork
    } else {
        monitor_work(fg)
    };

    if DRAG_OPENED.load(Ordering::Relaxed) {
        let popup_hwnd = SNAP.with(|s| s.borrow().hwnd);
        if !popup_hwnd.is_null() {
            let mut pr: RECT = std::mem::zeroed();
            if GetWindowRect(popup_hwnd, &mut pr) != 0 {
                if pt.y > pr.bottom + 84 {
                    hide_popup();
                    return;
                }
                let lx = pt.x - pr.left;
                let ly = pt.y - pr.top;
                let h = hit_test(pr.right - pr.left, pr.bottom - pr.top, lx, ly);
                let changed = SNAP.with(|s| {
                    let mut s = s.borrow_mut();
                    if s.hover != h {
                        s.hover = h;
                        true
                    } else {
                        false
                    }
                });
                if changed {
                    InvalidateRect(popup_hwnd, null_mut(), FALSE);
                }
            }
        }
    } else if pt.y <= work.top + 64 && !VISIBLE.load(Ordering::Relaxed) {
        let x = work.left + ((work.right - work.left) - POPUP_W) / 2;
        let y = work.top + 8;
        DRAG_OPENED.store(true, Ordering::Relaxed);
        show_at(fg, x, y, false, false);
    }
}

/// Polled every ~150 ms from the controller timer to open Snap Layouts when
/// the pointer dwells on any window's maximize/restore button.
pub unsafe fn tick() {
    tick_drag();
    if DRAG_OPENED.load(Ordering::Relaxed) || DRAG_MOVING.load(Ordering::Relaxed) {
        return;
    }
    let mut pt: POINT = std::mem::zeroed();
    if GetCursorPos(&mut pt) == 0 {
        return;
    }

    if VISIBLE.load(Ordering::Relaxed) {
        if !HOVER_OPENED.load(Ordering::Relaxed) {
            return;
        }
        let (popup_hwnd, target) = SNAP.with(|s| {
            let s = s.borrow();
            (s.hwnd, s.target)
        });
        let mut in_popup = false;
        if !popup_hwnd.is_null() {
            let mut pr: RECT = std::mem::zeroed();
            if GetWindowRect(popup_hwnd, &mut pr) != 0 {
                // Generous margin so diagonal movement from □ into the popup stays open.
                in_popup = pt.x >= pr.left - 12
                    && pt.x < pr.right + 12
                    && pt.y >= pr.top - 28
                    && pt.y < pr.bottom + 12;
            }
        }
        let on_max = !in_popup && is_snappable(target) && is_over_max_button(target, pt);
        if in_popup || on_max {
            LEAVE_TICKS.store(0, Ordering::Relaxed);
        } else {
            let n = LEAVE_TICKS.fetch_add(1, Ordering::Relaxed) + 1;
            if n >= 2 {
                hide_popup();
            }
        }
        return;
    }

    let under = WindowFromPoint(pt);
    if under.is_null() {
        HOVER_TICKS.store(0, Ordering::Relaxed);
        return;
    }
    let root = GetAncestor(under, GA_ROOT);
    if !is_snappable(root) {
        HOVER_TICKS.store(0, Ordering::Relaxed);
        return;
    }
    if is_over_max_button(root, pt) {
        let same = HOVER_TARGET.swap(root as usize, Ordering::Relaxed) == root as usize;
        let ticks = if same {
            HOVER_TICKS.fetch_add(1, Ordering::Relaxed) + 1
        } else {
            HOVER_TICKS.store(1, Ordering::Relaxed);
            1
        };
        if ticks >= 2 {
            HOVER_TICKS.store(0, Ordering::Relaxed);
            let vr = visual_rect(root);
            // Align popup right edge slightly past the maximize button, just below the titlebar.
            let x = pt.x + 32 - POPUP_W;
            let y = (vr.top + 36).max(pt.y + 16);
            show_at(root, x, y, false, true);
        }
    } else {
        HOVER_TICKS.store(0, Ordering::Relaxed);
    }
}

/// Toggle the `Win+Z` Snap Layouts popup for the current foreground window.
pub unsafe fn toggle() {
    let fg = GetForegroundWindow();
    toggle_for(fg);
}

/// Toggle the Snap Layouts popup targeting a specific window (e.g. from a
/// taskbar hover preview card).
pub unsafe fn toggle_for(target: HWND) {
    if VISIBLE.load(Ordering::Relaxed) {
        let same = SNAP.with(|s| s.borrow().target == target);
        hide_popup();
        if same {
            return;
        }
    }
    if !is_snappable(target) {
        return;
    }
    let work = monitor_work(target);
    let x = work.left + (work.right - work.left - POPUP_W) / 2;
    let y = work.top + 48;
    show_at(target, x, y, true, false);
}

// ---------------------------------------------------------------------------
// Snap Assist — thumbnail picker filling remaining empty layout zones.
// ---------------------------------------------------------------------------

struct AssistCandidate {
    hwnd: HWND,
    title: String,
    icon: HICON,
    thumb: isize,
}

struct AssistState {
    hwnd: HWND,
    layout: usize,
    remaining: Vec<usize>,
    used: Vec<HWND>,
    work: RECT,
    zone_rect: RECT,
    candidates: Vec<AssistCandidate>,
    hover: Option<usize>,
}

thread_local! {
    static ASSIST: RefCell<AssistState> = RefCell::new(AssistState {
        hwnd: null_mut(),
        layout: 0,
        remaining: Vec::new(),
        used: Vec::new(),
        work: RECT { left: 0, top: 0, right: 0, bottom: 0 },
        zone_rect: RECT { left: 0, top: 0, right: 0, bottom: 0 },
        candidates: Vec::new(),
        hover: None,
    });
}

static ASSIST_VISIBLE: AtomicBool = AtomicBool::new(false);
static ASSIST_REGISTERED: AtomicUsize = AtomicUsize::new(0);

// ---------------------------------------------------------------------------
// Snap Groups — coupled edge resizing between snapped sibling windows.
// ---------------------------------------------------------------------------

struct SnapMember {
    hwnd: HWND,
    last_rect: RECT,
}

thread_local! {
    static SNAP_GROUP: RefCell<Vec<SnapMember>> = RefCell::new(Vec::new());
}

unsafe fn set_group_windows(hwnds: &[HWND]) {
    let members: Vec<SnapMember> = hwnds
        .iter()
        .copied()
        .filter(|&h| is_snappable(h))
        .map(|hwnd| SnapMember {
            hwnd,
            last_rect: visual_rect(hwnd),
        })
        .collect();
    SNAP_GROUP.with(|g| *g.borrow_mut() = members);
}

unsafe fn apply_snap_rect_no_focus(hwnd: HWND, target: RECT) {
    let mut wr: RECT = std::mem::zeroed();
    GetWindowRect(hwnd, &mut wr);
    let vr = visual_rect(hwnd);
    let pad_l = (vr.left - wr.left).max(0);
    let pad_t = (vr.top - wr.top).max(0);
    let pad_r = (wr.right - vr.right).max(0);
    let pad_b = (wr.bottom - vr.bottom).max(0);

    let x = target.left - pad_l;
    let y = target.top - pad_t;
    let w = (target.right - target.left) + pad_l + pad_r;
    let h = (target.bottom - target.top) + pad_t + pad_b;
    SetWindowPos(
        hwnd,
        null_mut(),
        x,
        y,
        w.max(200),
        h.max(120),
        SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
    );
}

/// Returns `true` when a sibling window was resized this tick (so the
/// controller keeps the animation timer at 60 FPS during a drag).
pub unsafe fn tick_group() -> bool {
    let updates: Vec<(HWND, RECT)> = SNAP_GROUP.with(|g| {
        let mut g = g.borrow_mut();
        if g.len() < 2 {
            return Vec::new();
        }
        g.retain(|m| is_snappable(m.hwnd));
        if g.len() < 2 {
            return Vec::new();
        }
        let mut cur_rects: Vec<RECT> = Vec::with_capacity(g.len());
        let mut changed_idx: Option<usize> = None;
        for (i, m) in g.iter().enumerate() {
            if IsZoomed(m.hwnd) != 0 || IsIconic(m.hwnd) != 0 {
                cur_rects.push(m.last_rect);
                continue;
            }
            let r = visual_rect(m.hwnd);
            if changed_idx.is_none()
                && ((r.left - m.last_rect.left).abs() >= 1
                    || (r.right - m.last_rect.right).abs() >= 1
                    || (r.top - m.last_rect.top).abs() >= 1
                    || (r.bottom - m.last_rect.bottom).abs() >= 1)
            {
                changed_idx = Some(i);
            }
            cur_rects.push(r);
        }
        let Some(ci) = changed_idx else {
            return Vec::new();
        };
        let old = g[ci].last_rect;
        let new = cur_rects[ci];
        let moved_r = (new.right - old.right).abs() >= 1 && (new.left - old.left).abs() <= 2;
        let moved_l = (new.left - old.left).abs() >= 1 && (new.right - old.right).abs() <= 2;
        let moved_b = (new.bottom - old.bottom).abs() >= 1 && (new.top - old.top).abs() <= 2;
        let moved_t = (new.top - old.top).abs() >= 1 && (new.bottom - old.bottom).abs() <= 2;

        let tol = GAP + 18;
        let mut out = Vec::new();
        for i in 0..g.len() {
            if i == ci {
                g[i].last_rect = new;
                continue;
            }
            let sr = g[i].last_rect;
            let mut nr = sr;
            let mut touched = false;
            let overlap_y = sr.bottom > old.top + 8 && sr.top < old.bottom - 8;
            let overlap_x = sr.right > old.left + 8 && sr.left < old.right - 8;

            if moved_r && overlap_y && (sr.left - old.right).abs() <= tol {
                nr.left = new.right + GAP;
                if nr.right - nr.left >= 220 {
                    touched = true;
                }
            }
            if moved_l && overlap_y && (old.left - sr.right).abs() <= tol {
                nr.right = new.left - GAP;
                if nr.right - nr.left >= 220 {
                    touched = true;
                }
            }
            if moved_b && overlap_x && (sr.top - old.bottom).abs() <= tol {
                nr.top = new.bottom + GAP;
                if nr.bottom - nr.top >= 140 {
                    touched = true;
                }
            }
            if moved_t && overlap_x && (old.top - sr.bottom).abs() <= tol {
                nr.bottom = new.top - GAP;
                if nr.bottom - nr.top >= 140 {
                    touched = true;
                }
            }
            if touched {
                g[i].last_rect = nr;
                out.push((g[i].hwnd, nr));
            } else {
                g[i].last_rect = cur_rects[i];
            }
        }
        out
    });
    let active = !updates.is_empty();
    for (hwnd, r) in updates {
        apply_snap_rect_no_focus(hwnd, r);
    }
    active
}

/// Returns `true` when a Snap Group currently has 2+ live windows.
pub fn has_active_group() -> bool {
    SNAP_GROUP.with(|g| g.borrow().len() >= 2)
}

unsafe fn window_title(hwnd: HWND) -> String {
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len as usize) + 1];
    let got = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    String::from_utf16_lossy(&buf[..got.max(0) as usize]).trim().to_string()
}

unsafe fn window_icon(hwnd: HWND) -> HICON {
    let mut res: usize = 0;
    let ok = SendMessageTimeoutW(
        hwnd,
        WM_GETICON,
        ICON_SMALL as WPARAM,
        0,
        SMTO_ABORTIFHUNG | SMTO_BLOCK,
        20,
        &mut res,
    );
    if ok != 0 && res != 0 {
        return res as HICON;
    }
    let cls_ic = GetClassLongPtrW(hwnd, GCLP_HICONSM);
    if cls_ic != 0 {
        return cls_ic as HICON;
    }
    let cls_lg = GetClassLongPtrW(hwnd, GCLP_HICON);
    cls_lg as HICON
}

unsafe fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    let hr = DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED as u32,
        &mut cloaked as *mut u32 as *mut _,
        std::mem::size_of::<u32>() as u32,
    );
    hr == 0 && cloaked != 0
}

unsafe fn collect_assist_candidates(used: &[HWND]) -> Vec<AssistCandidate> {
    struct Ctx<'a> {
        used: &'a [HWND],
        out: Vec<AssistCandidate>,
    }
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> i32 {
        let ctx = &mut *(lparam as *mut Ctx<'_>);
        if ctx.out.len() >= 12 {
            return 0;
        }
        if ctx.used.contains(&hwnd) || !is_snappable(hwnd) || is_cloaked(hwnd) {
            return 1;
        }
        if !GetWindow(hwnd, GW_OWNER).is_null() {
            return 1;
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex & WS_EX_TOOLWINDOW) != 0 {
            return 1;
        }
        let title = window_title(hwnd);
        if title.is_empty() {
            return 1;
        }
        let icon = window_icon(hwnd);
        ctx.out.push(AssistCandidate {
            hwnd,
            title,
            icon,
            thumb: 0,
        });
        1
    }
    let mut ctx = Ctx {
        used,
        out: Vec::new(),
    };
    EnumWindows(Some(cb), &mut ctx as *mut Ctx<'_> as LPARAM);
    ctx.out
}

fn assist_card_rects(w: i32, h: i32, count: usize) -> Vec<RECT> {
    if count == 0 {
        return Vec::new();
    }
    let pad = 18;
    let header = 42;
    let gap = 14;
    let avail_w = (w - pad * 2).max(120);
    let avail_h = (h - header - pad).max(100);
    let cols = if count == 1 {
        1
    } else if avail_w >= 620 && count >= 3 {
        3
    } else {
        2
    };
    let rows = (count + cols - 1) / cols;
    let cw = ((avail_w - gap * (cols as i32 - 1)) / cols as i32).clamp(120, 320);
    let ch = ((avail_h - gap * (rows as i32 - 1)) / rows as i32).clamp(90, 220);
    let total_w = cw * cols as i32 + gap * (cols as i32 - 1);
    let total_h = ch * rows as i32 + gap * (rows as i32 - 1);
    let start_x = pad + ((avail_w - total_w) / 2).max(0);
    let start_y = header + ((avail_h - total_h) / 2).max(0);

    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let r = (i / cols) as i32;
        let c = (i % cols) as i32;
        let l = start_x + c * (cw + gap);
        let t = start_y + r * (ch + gap);
        out.push(RECT {
            left: l,
            top: t,
            right: l + cw,
            bottom: t + ch,
        });
    }
    out
}

fn assist_hit_test(w: i32, h: i32, x: i32, y: i32) -> Option<usize> {
    let count = ASSIST.with(|s| s.borrow().candidates.len());
    for (i, r) in assist_card_rects(w, h, count).into_iter().enumerate() {
        if x >= r.left && x < r.right && y >= r.top && y < r.bottom {
            return Some(i);
        }
    }
    None
}

unsafe fn hide_assist() {
    if !ASSIST_VISIBLE.swap(false, Ordering::Relaxed) {
        return;
    }
    let (hwnd, thumbs) = ASSIST.with(|s| {
        let mut s = s.borrow_mut();
        s.hover = None;
        let ts: Vec<isize> = s
            .candidates
            .drain(..)
            .filter_map(|c| if c.thumb != 0 { Some(c.thumb) } else { None })
            .collect();
        (s.hwnd, ts)
    });
    for th in thumbs {
        let _ = DwmUnregisterThumbnail(th);
    }
    if !hwnd.is_null() {
        ShowWindow(hwnd, SW_HIDE);
    }
}

unsafe fn assist_paint(hwnd: HWND) {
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

    let Some(mut canvas) = Canvas::new(w, h) else {
        EndPaint(hwnd, &ps);
        return;
    };
    let th = crate::theme::current();
    let lumina = crate::theme::is_aether_active();
    if lumina {
        // Lumina 11 refractive glass: translucent acrylic + obsidian tint.
        canvas.paint_acrylic_panel(hwnd, &rc, CORNER_R, 0.56, 0.68);
        canvas.blend_round_rect(&rc, 0, rgb(22, 28, 42), 0.24);
    } else {
        canvas.paint_mica_panel(&rc, CORNER_R);
    }
    let c_text = if lumina { rgb(248, 250, 252) } else { th.text };
    let c_dim = if lumina { rgb(148, 163, 184) } else { th.text_dim };
    let c_acc = if lumina { rgb(96, 165, 250) } else { th.accent };
    let c_acc_txt = if lumina { rgb(125, 211, 252) } else { th.accent };
    let _ = (c_text, c_dim, c_acc, c_acc_txt);

    let font_hdr = CreateFontW(
        -14, 0, 0, 0, 600, 0, 0, 0, DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32, 6, DEFAULT_PITCH as u32,
        wide("Segoe UI Semibold").as_ptr(),
    );
    let font_t = CreateFontW(
        -12, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32, 6, DEFAULT_PITCH as u32,
        wide("Segoe UI").as_ptr(),
    );
    let font_sm = CreateFontW(
        -11, 0, 0, 0, 600, 0, 0, 0, DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32, 6, DEFAULT_PITCH as u32,
        wide("Segoe UI Semibold").as_ptr(),
    );
    SetBkMode(canvas.dc, TRANSPARENT as i32);

    let (hover, layout_idx, step_done, step_total, active_zi, remaining_copy, cards_data) =
        ASSIST.with(|s| {
            let s = s.borrow();
            let total = LAYOUTS[s.layout].len();
            let done = total.saturating_sub(s.remaining.len());
            // The zone we're currently filling is the one matching `s.zone_rect`.
            let cur_zi = LAYOUTS[s.layout]
                .iter()
                .position(|&z| zone_to_rect(&s.work, z).left == s.zone_rect.left
                    && zone_to_rect(&s.work, z).top == s.zone_rect.top)
                .unwrap_or(0);
            let cs: Vec<(String, HICON)> = s
                .candidates
                .iter()
                .map(|c| (c.title.clone(), c.icon))
                .collect();
            (s.hover, s.layout, done, total, cur_zi, s.remaining.clone(), cs)
        });

    // Header bar with mini layout diagram, title, accent step pill, and Esc hint.
    let mini = RECT {
        left: 18,
        top: 12,
        right: 52,
        bottom: 32,
    };
    canvas.blend_round_rect(&mini, 3, th.bar_hover, 0.08);
    for (zi, &z) in LAYOUTS[layout_idx].iter().enumerate() {
        let mw = (mini.right - mini.left - 2) as f32;
        let mh = (mini.bottom - mini.top - 2) as f32;
        let zr = RECT {
            left: mini.left + 1 + (z.x0 * mw).round() as i32 + 1,
            top: mini.top + 1 + (z.y0 * mh).round() as i32 + 1,
            right: mini.left + 1 + (z.x1 * mw).round() as i32 - 1,
            bottom: mini.top + 1 + (z.y1 * mh).round() as i32 - 1,
        };
        if zi == active_zi {
            canvas.blend_round_rect(&zr, 2, th.accent, 0.95);
        } else if remaining_copy.contains(&zi) {
            canvas.blend_round_rect(&zr, 2, th.text_dim, 0.25);
        } else {
            canvas.blend_round_rect(&zr, 2, th.text, 0.50);
        }
    }

    let of = SelectObject(canvas.dc, font_hdr as HGDIOBJ);
    SetTextColor(canvas.dc, th.text);
    let mut hr = RECT { left: 62, top: 8, right: w - 140, bottom: 36 };
    let hw = wide("Choose a window");
    DrawTextW(canvas.dc, hw.as_ptr(), hw.len() as i32 - 1, &mut hr, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX);

    // Step pill badge (e.g. "2 / 2")
    let pill = RECT { left: w - 134, top: 13, right: w - 88, bottom: 31 };
    canvas.blend_round_rect(&pill, 9, th.accent, 0.22);
    canvas.stroke_round_rect_aa(&pill, 9, th.accent, 0.65);
    SelectObject(canvas.dc, font_sm as HGDIOBJ);
    SetTextColor(canvas.dc, th.accent);
    let mut pr = pill;
    let pw = wide(&format!("{} / {}", step_done, step_total));
    DrawTextW(canvas.dc, pw.as_ptr(), pw.len() as i32 - 1, &mut pr, DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX);

    // Esc hint
    SetTextColor(canvas.dc, th.text_dim);
    let mut er = RECT { left: w - 80, top: 13, right: w - 18, bottom: 31 };
    let ew = wide("Esc to skip");
    DrawTextW(canvas.dc, ew.as_ptr(), ew.len() as i32 - 1, &mut er, DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_NOPREFIX);
    SelectObject(canvas.dc, of);

    // Subtle header divider.
    canvas.blend_hline(16, w - 16, 40, th.bar_top_border, if th.light { 0.12 } else { 0.14 });

    let rects = assist_card_rects(w, h, cards_data.len());
    let card_bg = if th.light { mix(th.flyout_tile, 0xFFFFFF, 0.5) } else { mix(th.flyout_tile, 0x000000, 0.22) };
    let of2 = SelectObject(canvas.dc, font_t as HGDIOBJ);
    for (i, ((title, icon), cr)) in cards_data.into_iter().zip(rects.iter()).enumerate() {
        let is_hov = hover == Some(i);
        canvas.blend_round_rect(cr, 10, card_bg, if is_hov { 0.98 } else { 0.80 });
        if is_hov {
            let glow = RECT {
                left: cr.left - 1,
                top: cr.top - 1,
                right: cr.right + 1,
                bottom: cr.bottom + 1,
            };
            canvas.stroke_round_rect_aa(&glow, 11, th.accent, 0.50);
            canvas.stroke_round_rect_aa(cr, 10, th.accent, 1.0);
        } else {
            canvas.stroke_round_rect_aa(cr, 10, th.bar_top_border, if th.light { 0.22 } else { 0.26 });
        }
        if !icon.is_null() {
            DrawIconEx(canvas.dc, cr.left + 10, cr.top + 6, icon, 16, 16, 0, null_mut(), DI_NORMAL);
        }
        let tl = if !icon.is_null() { cr.left + 32 } else { cr.left + 10 };
        SetTextColor(canvas.dc, th.text);
        let mut tr = RECT { left: tl, top: cr.top + 2, right: cr.right - 10, bottom: cr.top + 26 };
        let tw = wide(&title);
        DrawTextW(canvas.dc, tw.as_ptr(), tw.len() as i32 - 1, &mut tr, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS | DT_NOPREFIX);
    }
    SelectObject(canvas.dc, of2);
    DeleteObject(font_hdr as HGDIOBJ);
    DeleteObject(font_t as HGDIOBJ);
    DeleteObject(font_sm as HGDIOBJ);

    BitBlt(hdc, 0, 0, w, h, canvas.dc, 0, 0, SRCCOPY);
    drop(canvas);
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn assist_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            assist_paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let h = assist_hit_test(rc.right, rc.bottom, x, y);
            let changed = ASSIST.with(|s| {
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
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let picked = assist_hit_test(rc.right, rc.bottom, x, y);
            let next = if let Some(idx) = picked {
                ASSIST.with(|s| {
                    let s = s.borrow();
                    s.candidates.get(idx).map(|c| {
                        (c.hwnd, s.zone_rect, s.layout, s.remaining.clone(), s.used.clone(), s.work)
                    })
                })
            } else {
                None
            };
            hide_assist();
            if let Some((chosen, zr, layout, remaining, mut used, work)) = next {
                if is_snappable(chosen) {
                    apply_snap_rect(chosen, zr);
                    used.push(chosen);
                    set_group_windows(&used);
                    if !remaining.is_empty() {
                        show_assist(layout, remaining, used, work);
                    }
                }
            }
            0
        }
        WM_KEYDOWN => {
            if wparam as u16 == VK_ESCAPE {
                hide_assist();
            }
            0
        }
        WM_ACTIVATE => {
            let active = (wparam as u32 & 0xFFFF) != 0;
            if !active {
                hide_assist();
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn ensure_assist_window() -> HWND {
    let existing = ASSIST.with(|s| s.borrow().hwnd);
    if !existing.is_null() && IsWindow(existing) != 0 {
        return existing;
    }
    let hinst = GetModuleHandleW(null_mut());
    let cls = wide("TaskbarRustSnapAssist");
    if ASSIST_REGISTERED.swap(1, Ordering::Relaxed) == 0 {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(assist_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_HAND),
            hbrBackground: null_mut(),
            lpszMenuName: null_mut(),
            lpszClassName: cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc);
    }
    let hwnd = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        cls.as_ptr(),
        wide("Snap Assist").as_ptr(),
        WS_POPUP,
        0, 0, 400, 400,
        null_mut(), null_mut(), hinst, null_mut(),
    );
    ASSIST.with(|s| s.borrow_mut().hwnd = hwnd);
    hwnd
}

/// Show Windows 11 Snap Assist in the next remaining empty zone of `layout`.
unsafe fn show_assist(layout: usize, mut remaining: Vec<usize>, used: Vec<HWND>, work: RECT) {
    hide_assist();
    if remaining.is_empty() {
        return;
    }
    let mut candidates = collect_assist_candidates(&used);
    if candidates.is_empty() {
        return;
    }
    let next_zi = remaining.remove(0);
    let zr = zone_to_rect(&work, LAYOUTS[layout][next_zi]);
    let zw = (zr.right - zr.left).max(160);
    let zh = (zr.bottom - zr.top).max(160);

    let hwnd = ensure_assist_window();
    if hwnd.is_null() {
        return;
    }

    // Register live DWM thumbnails for each candidate card.
    let rects = assist_card_rects(zw, zh, candidates.len());
    for (c, cr) in candidates.iter_mut().zip(rects.iter()) {
        let mut thumb: isize = 0;
        if DwmRegisterThumbnail(hwnd, c.hwnd, &mut thumb) == 0 && thumb != 0 {
            let props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION
                    | DWM_TNP_VISIBLE
                    | DWM_TNP_OPACITY
                    | DWM_TNP_SOURCECLIENTAREAONLY,
                rcDestination: RECT {
                    left: cr.left + 8,
                    top: cr.top + 28,
                    right: cr.right - 8,
                    bottom: cr.bottom - 8,
                },
                rcSource: RECT { left: 0, top: 0, right: 0, bottom: 0 },
                opacity: 255,
                fVisible: 1,
                fSourceClientAreaOnly: 0,
            };
            DwmUpdateThumbnailProperties(thumb, &props);
            c.thumb = thumb;
        }
    }

    crate::util::round_window_smooth(hwnd, false);
    ASSIST.with(|s| {
        let mut s = s.borrow_mut();
        s.layout = layout;
        s.remaining = remaining;
        s.used = used;
        s.work = work;
        s.zone_rect = zr;
        s.candidates = candidates;
        s.hover = None;
    });
    ASSIST_VISIBLE.store(true, Ordering::Relaxed);
    SetWindowPos(hwnd, HWND_TOPMOST, zr.left, zr.top, zw, zh, SWP_SHOWWINDOW);
    ShowWindow(hwnd, SW_SHOW);
    SetForegroundWindow(hwnd);
    SetFocus(hwnd);
    InvalidateRect(hwnd, null_mut(), FALSE);
}
