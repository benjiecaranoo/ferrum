#![windows_subsystem = "windows"]
#![allow(non_snake_case)]

//! winrust-taskbar: a Windows taskbar replacement written directly against Win32.
//!
//! * one always-on-top bar per monitor, at the right per-monitor DPI
//! * Windows 11 style centred app group, grouped by application
//! * frosted-glass backdrop, rounded buttons, running indicators
//! * hover previews using DWM thumbnails
//! * a clock and bell that open the Notification Center + calendar flyout
//! * pinned launchers and drag-to-reorder

mod alttab;
mod bar;
mod canvas;
mod clip;
mod desktop;
mod diag;
mod flyout;
mod glyphs;
mod icons;
mod jump;
mod menu;
mod mft;
mod osd;
mod preview;
mod quake;
mod quick;
mod run;
mod search;
mod shelf;
mod snap;
mod snip;
mod start;
mod state;
mod taskview;
mod theme;
mod tray;
mod tray_apps;
mod tray_mgr;
mod util;
mod macwidgets;
mod menubar;
mod widgets;
mod winkey;

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, InvalidateRect, ScreenToClient, MONITORINFO};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, GetCurrentProcessId, OpenProcess, WaitForSingleObject, CREATE_NO_WINDOW,
    INFINITE, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, STARTUPINFOW,
};

/// `SYNCHRONIZE` access right for `OpenProcess`.
const SYNCHRONIZE: u32 = 0x0010_0000;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use bar::BAR_HEIGHT;
use util::wide;
use std::ptr::null_mut;
use state::{with_state, AppState, Bar, Hover};

const WM_MOUSELEAVE: u32 = 0x02A3;

/// True while our bar is replacing the real taskbar.
static HIDE_SHELL: AtomicBool = AtomicBool::new(false);

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_NAME: &str = "winrust-taskbar";

/// True while the Windows taskbar is hidden in favour of ours.
pub(crate) fn shell_replaced() -> bool {
    HIDE_SHELL.load(Ordering::Relaxed)
}

/// Switch between this bar as the main taskbar and the Windows default one.
/// Replacing hides the shell taskbar (transparently, so its notification-area
/// UI Automation tree survives); restoring makes it visible again.
pub(crate) unsafe fn apply_replace(replace: bool) {
    HIDE_SHELL.store(replace, Ordering::Relaxed);
    if replace {
        hide_shell_layered();
    } else {
        restore_shell();
    }
}

/// True when the per-user Run key launches this bar at sign-in.
pub(crate) fn autostart_enabled() -> bool {
    unsafe {
        let mut hkey = null_mut();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            wide(RUN_KEY).as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        ) != 0
        {
            return false;
        }
        let name = wide(RUN_NAME);
        let mut ty = 0u32;
        let mut size = 0u32;
        let res = RegQueryValueExW(
            hkey,
            name.as_ptr(),
            std::ptr::null(),
            &mut ty,
            null_mut(),
            &mut size,
        );
        RegCloseKey(hkey);
        res == 0 && ty == REG_SZ && size > 2
    }
}

/// Add or remove this executable from the per-user Run key.
pub(crate) unsafe fn set_autostart(enable: bool) -> bool {
    let mut hkey = null_mut();
    if RegOpenKeyExW(
        HKEY_CURRENT_USER,
        wide(RUN_KEY).as_ptr(),
        0,
        KEY_SET_VALUE,
        &mut hkey,
    ) != 0
    {
        return false;
    }
    let name = wide(RUN_NAME);
    let ok = if enable {
        match std::env::current_exe() {
            Ok(exe) => {
                let cmd = format!("\"{}\"", exe.display());
                let buf = wide(&cmd);
                let bytes = (buf.len() * std::mem::size_of::<u16>()) as u32;
                RegSetValueExW(hkey, name.as_ptr(), 0, REG_SZ, buf.as_ptr() as *const u8, bytes)
                    == 0
            }
            Err(_) => false,
        }
    } else {
        let res = RegDeleteValueW(hkey, name.as_ptr());
        // Deleting a missing value is fine.
        res == 0 || res == 2
    };
    RegCloseKey(hkey);
    ok
}

/// Hide the real taskbar by making it fully transparent rather than
/// `SW_HIDE`: a hidden `Shell_TrayWnd` unloads its XAML tray, which takes the
/// notification-area UI Automation tree our hidden-icons flyout reads with
/// it. A layered window at alpha 0 stays visible to the shell and to UI
/// Automation while rendering nothing.
unsafe fn hide_shell_layered() {
    let shell = FindWindowW(wide("Shell_TrayWnd").as_ptr(), null_mut());
    if shell.is_null() {
        return;
    }
    let ex = GetWindowLongPtrW(shell, GWL_EXSTYLE);
    if (ex as u32 & WS_EX_LAYERED) == 0 {
        SetWindowLongPtrW(shell, GWL_EXSTYLE, ex | WS_EX_LAYERED as isize);
    }
    SetLayeredWindowAttributes(shell, 0, 0, LWA_ALPHA);
}

/// Undo `hide_shell_layered` so the real taskbar is visible again.
unsafe fn restore_shell() {
    let shell = FindWindowW(wide("Shell_TrayWnd").as_ptr(), null_mut());
    if shell.is_null() {
        return;
    }
    SetLayeredWindowAttributes(shell, 0, 255, LWA_ALPHA);
    let ex = GetWindowLongPtrW(shell, GWL_EXSTYLE);
    if (ex as u32 & WS_EX_LAYERED) != 0 {
        SetWindowLongPtrW(shell, GWL_EXSTYLE, ex & !(WS_EX_LAYERED as isize));
    }
}

/// Command-line marks for the recovery watchdog process.
const WATCHDOG_FLAG: &str = "--watchdog";
const WATCHDOG_SPAWN_FLAG: &str = "--watchdog-spawn";

/// Launch this executable with extra arguments; returns the process handle.
unsafe fn spawn_self(extra: &str) -> HANDLE {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(_) => return null_mut(),
    };
    let cmd = format!("\"{}\" {}", exe.display(), extra);
    let mut buf = wide(&cmd);
    let mut si: STARTUPINFOW = std::mem::zeroed();
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
    let ok = CreateProcessW(
        std::ptr::null(),
        buf.as_mut_ptr(),
        std::ptr::null(),
        std::ptr::null(),
        0,
        CREATE_NO_WINDOW,
        std::ptr::null_mut(),
        std::ptr::null(),
        &si,
        &mut pi,
    );
    if ok == 0 {
        return null_mut();
    }
    CloseHandle(pi.hThread);
    pi.hProcess
}

/// Start the detached recovery watchdog. Being killed from Task Manager skips
/// the `WM_DESTROY` cleanup, so a separate small process waits on us and puts
/// the Windows taskbar back if we disappear without restoring it.
unsafe fn launch_watchdog() {
    // An intermediate launcher spawns the real watchdog and exits at once,
    // so the watchdog is orphaned and survives a process-tree kill of ours.
    let launcher = spawn_self(&format!("{} {}", WATCHDOG_SPAWN_FLAG, GetCurrentProcessId()));
    if !launcher.is_null() {
        // Only waits for the launcher, which ends as soon as the watchdog exists.
        WaitForSingleObject(launcher, 2000);
        CloseHandle(launcher);
    }
}

/// Launcher mode: create the real watchdog, then exit so it is no longer our
/// child process.
unsafe fn spawn_watchdog(parent_pid: u32) {
    let watchdog = spawn_self(&format!("{} {}", WATCHDOG_FLAG, parent_pid));
    if !watchdog.is_null() {
        CloseHandle(watchdog);
    }
}

unsafe fn find_bar_window() -> HWND {
    FindWindowW(wide("TaskbarRustWindow").as_ptr(), null_mut())
}

unsafe fn find_shell_window() -> HWND {
    FindWindowW(wide("Shell_TrayWnd").as_ptr(), null_mut())
}

unsafe fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, &mut pid);
    pid
}

unsafe fn open_bar_process(pid: u32) -> HANDLE {
    if pid == 0 {
        return null_mut();
    }
    OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid)
}

/// Watchdog mode: a single persistent supervisor for the shell. It waits on
/// the bar process, re-attaches when the bar restarts itself, and brings
/// Ferrum back whenever the taskbar disappears without a Windows shell
/// taskbar to fall back to. It keeps retrying with a small backoff so even a
/// crash loop cannot leave the desktop without a taskbar.
unsafe fn watchdog(parent_pid: u32) {
    use windows_sys::Win32::System::Threading::CreateMutexW;
    // Only one watchdog per session; extra bars rely on this one.
    let mx = CreateMutexW(
        null_mut(),
        FALSE,
        wide("Local\\FerrumTaskbarWatchdog").as_ptr(),
    );
    if !mx.is_null() && GetLastError() == ERROR_ALREADY_EXISTS {
        CloseHandle(mx);
        return;
    }
    diag::log_line("watchdog", &format!("supervising bar pid {}", parent_pid));
    let mut pid = parent_pid;
    let mut failures = 0u32;
    loop {
        if pid != 0 {
            let handle = open_bar_process(pid);
            if !handle.is_null() {
                let started = std::time::Instant::now();
                WaitForSingleObject(handle, INFINITE);
                CloseHandle(handle);
                diag::log_line("watchdog", &format!("bar pid {} exited", pid));
                if started.elapsed().as_secs() >= 5 {
                    failures = 0;
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
        // A replacement bar (Restart Shell, manual launch) may already be up.
        let bar = find_bar_window();
        if !bar.is_null() {
            let next = window_pid(bar);
            if next != 0 {
                if next != pid {
                    diag::log_line("watchdog", &format!("watching bar pid {}", next));
                }
                pid = next;
                continue;
            }
        }
        if !find_shell_window().is_null() {
            restore_shell();
            diag::log_line("watchdog", "restored Windows taskbar; supervisor exiting");
            break;
        }
        // Neither Ferrum nor the Windows taskbar is on screen. Respawn Ferrum.
        if failures > 0 {
            let wait = 400u64.saturating_mul(failures.min(6) as u64);
            std::thread::sleep(std::time::Duration::from_millis(wait));
            let bar = find_bar_window();
            if !bar.is_null() {
                let next = window_pid(bar);
                if next != 0 {
                    pid = next;
                    continue;
                }
            }
            if !find_shell_window().is_null() {
                restore_shell();
                diag::log_line(
                    "watchdog",
                    "restored Windows taskbar; supervisor exiting",
                );
                break;
            }
        }
        let spawned = std::env::current_exe().ok().and_then(|exe| {
            std::process::Command::new(exe)
                .spawn()
                .ok()
                .map(|child| child.id())
        });
        match spawned {
            Some(next) => {
                diag::log_line("watchdog", &format!("respawned bar pid {}", next));
                pid = next;
            }
            None => {
                diag::log_line("watchdog", "failed to respawn bar");
                pid = 0;
            }
        }
        failures = failures.saturating_add(1);
    }
}
const TIMER_ANIMATE: usize = 1;
const TIMER_REFRESH: usize = 2;
/// Fast timer for the audio level, so the volume OSD follows the media keys
/// immediately instead of waiting for the once-a-second refresh.
const TIMER_AUDIO: usize = 3;

/// Snap the animation timer to 33 ms right away on hover changes instead of
/// waiting for the idle 120 ms tick.
unsafe fn kick_anim_timer() {
    let c = CONTROLLER_HWND.load(Ordering::Relaxed);
    if c != 0 {
        SetTimer(c as HWND, TIMER_ANIMATE, 33, None);
    }
}

/// Counts refresh ticks so inline tray icons are re-harvested every other
/// second rather than on every tick.
static INLINE_TICK: AtomicU32 = AtomicU32::new(0);

fn point(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam as u32 & 0xFFFF) as i32 as i16 as i32;
    let y = ((lparam as u32 >> 16) & 0xFFFF) as i32 as i16 as i32;
    (x, y)
}

unsafe fn request_mouse_leave(hwnd: HWND) {
    let mut tme: TRACKMOUSEEVENT = std::mem::zeroed();
    tme.cbSize = std::mem::size_of::<TRACKMOUSEEVENT>() as u32;
    tme.dwFlags = TME_LEAVE;
    tme.hwndTrack = hwnd;
    TrackMouseEvent(&mut tme);
}

/// Advance the hover animations. Returns true when something moved.
fn animate(st: &mut AppState) -> bool {
    let mut changed = false;
    for b in st.bars.iter_mut() {
        if b.hover != b.hover_last {
            b.hover_prev = b.hover_last;
            b.anim_prev = b.anim_cur;
            b.anim_cur = 0.0;
            b.hover_last = b.hover;
            changed = true;
        }
        if b.anim_cur < 1.0 {
            b.anim_cur = (b.anim_cur + 0.2).min(1.0);
            changed = true;
        }
        if b.anim_prev > 0.0 {
            b.anim_prev = (b.anim_prev - 0.2).max(0.0);
            changed = true;
        }
        // Dock magnification: each icon eases independently toward its target
        // weight so moving across slots never snaps back to base size.
        let n = b.entries.len();
        if b.entry_mag.len() != n {
            b.entry_mag.resize(n, 0.0);
            changed = true;
        }
        let hovered = match b.hover {
            Hover::Entry(k) => Some(k),
            _ => None,
        };
        for i in 0..n {
            let target = match hovered {
                Some(k) => match i.abs_diff(k) {
                    0 => 1.0,
                    1 => 0.42,
                    2 => 0.14,
                    _ => 0.0,
                },
                None => 0.0,
            };
            let cur = b.entry_mag[i];
            let diff = target - cur;
            if diff.abs() > 0.0005 {
                b.entry_mag[i] = cur + diff * 0.36;
                changed = true;
            } else if cur != target {
                b.entry_mag[i] = target;
                changed = true;
            }
        }
        // Same Dock magnification for the left-wing browser icons.
        let bh = if matches!(b.hover, Hover::Widgets) {
            b.browser_hover
        } else {
            -1
        };
        for i in 0..3 {
            let target = if bh >= 0 {
                match (i as i32 - bh).abs() {
                    0 => 1.0,
                    1 => 0.42,
                    2 => 0.14,
                    _ => 0.0,
                }
            } else {
                0.0
            };
            let cur = b.browser_mag[i];
            let diff = target - cur;
            if diff.abs() > 0.0005 {
                b.browser_mag[i] = cur + diff * 0.36;
                changed = true;
            } else if cur != target {
                b.browser_mag[i] = target;
                changed = true;
            }
        }
    }
    let mask = (st.flyout.visible as u32)
        | ((st.start.visible as u32) << 1)
        | ((st.search.visible as u32) << 2)
        | ((st.widgets.visible as u32) << 3)
        | ((st.quick.visible as u32) << 4)
        | ((st.tray.visible as u32) << 5)
        | ((st.taskview.visible as u32) << 6);
    if mask != st.panel_mask {
        st.panel_mask = mask;
        changed = true;
    }
    changed
}

/// Redraw every bar through its layered canvas.
unsafe fn render_bars() {
    with_state(|st| {
        for i in 0..st.bars.len() {
            let hwnd = st.bars[i].hwnd;
            bar::render(hwnd, st);
        }
    });
}

/// Panics must never unwind through the Win32 window-procedure boundary:
/// that aborts the whole shell. Catch here so one failed interaction never
/// takes the taskbar down.
unsafe extern "system" fn bar_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        bar_wnd_proc_inner(hwnd, msg, wparam, lparam)
    })) {
        Ok(result) => result,
        Err(_) => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn bar_wnd_proc_inner(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEMOVE => {
            let (x, y) = point(lparam);
            // Hover changes drive the 33 ms animation timer; a plain pointer
            // move inside the same hit target needs no repaint at all.
            let changed = with_state(|st| {
                let changed = st
                    .bar_index_of(hwnd)
                    .map(|i| bar::on_mouse_move(st, i, x, y))
                    .unwrap_or(false);
                if changed {
                    animate(st);
                }
                changed
            });
            if changed {
                kick_anim_timer();
                render_bars();
            }
            request_mouse_leave(hwnd);
            0
        }
        WM_MOUSELEAVE => {
            let changed = with_state(|st| {
                let changed = st
                    .bar_index_of(hwnd)
                    .map(|i| {
                        if st.bars[i].hover != Hover::None {
                            st.bars[i].hover = Hover::None;
                            preview::hover_changed(st, i, Hover::None);
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);
                if changed {
                    animate(st);
                }
                changed
            });
            if changed {
                kick_anim_timer();
                render_bars();
            }
            0
        }
        WM_MOUSEACTIVATE => {
            // Clicking an inline tray icon must not activate the bar: its
            // owner (e.g. a tray flyout that is open) would lose focus and
            // hide, then our forwarded click would reopen it instead of
            // toggling it closed. Leave activation alone everywhere else.
            let mut pt: POINT = std::mem::zeroed();
            GetCursorPos(&mut pt);
            ScreenToClient(hwnd, &mut pt);
            let no_activate = state::try_with_state(|st| {
                st.bar_index_of(hwnd)
                    .map(|i| {
                        matches!(
                            bar::hit_test(&st.bars[i], pt.x, pt.y),
                            Hover::Entry(_)
                                | Hover::InlineTray(_)
                                | Hover::TrayApp(_)
                                | Hover::Chevron
                                | Hover::Clock
                                | Hover::Bell
                        )
                    })
                    .unwrap_or(false)
            })
            .unwrap_or(false);
            if no_activate {
                MA_NOACTIVATE as LRESULT
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_LBUTTONDOWN => {
            let (x, y) = point(lparam);
            let mut open_tray = None;
            let mut invoke_inline = None;
            let mut open_tray_app = None;
            with_state(|st| {
                if let Some(i) = st.bar_index_of(hwnd) {
                    bar::on_left_down(hwnd, st, i, x, y);
                    open_tray = st.tray_toggle.take();
                    invoke_inline = st.inline_tray_invoke.take();
                    open_tray_app = st.tray_app_open.take();
                }
            });
            // Opening the hidden-icons flyout and clicking an inline tray icon
            // both query the shell through UI Automation, so they run after
            // the state borrow ends.
            if let Some(i) = open_tray {
                tray::toggle(i);
            }
            if let Some((name, index)) = invoke_inline {
                tray::invoke_inline(&name, index);
            }
            if let Some(exe) = open_tray_app {
                tray_apps::open(&exe);
            }
            // Opening the Notification Center flyout harvests the shell's
            // notifications through UI Automation, which must not hold the
            // state borrow.
            let flyout_refresh = state::try_with_state(|st| {
                if st.flyout.refresh {
                    Some(st.flyout.hwnd)
                } else {
                    None
                }
            })
            .flatten();
            if let Some(fh) = flyout_refresh {
                windows_sys::Win32::Graphics::Gdi::UpdateWindow(fh);
                flyout::refresh();
            }
            render_bars();
            0
        }
        WM_LBUTTONUP => {
            let (x, y) = point(lparam);
            let mut deferred_launch = None;
            with_state(|st| {
                if let Some(i) = st.bar_index_of(hwnd) {
                    deferred_launch = bar::on_left_up(st, i, x, y);
                }
            });
            if let Some(path) = deferred_launch {
                util::launch(&path);
            }
            render_bars();
            0
        }
        WM_DROPFILES => {
            let hdrop = wparam as windows_sys::Win32::UI::Shell::HDROP;
            with_state(|st| {
                if let Some(i) = st.bar_index_of(hwnd) {
                    bar::on_drop_files(st, i, hdrop);
                }
            });
            0
        }
        WM_MBUTTONDOWN => {
            let (x, y) = point(lparam);
            with_state(|st| {
                if let Some(i) = st.bar_index_of(hwnd) {
                    bar::on_middle_down(st, i, x, y);
                }
            });
            0
        }
        WM_RBUTTONDOWN => {
            let (x, y) = point(lparam);
            let target = with_state(|st| {
                st.bar_index_of(hwnd)
                    .map(|i| (i, bar::hit_test(&st.bars[i], x, y)))
            });
            // Popups run outside the state borrow: the jump list queries the
            // shell, and context menus pump their own modal message loop.
            if let Some((i, hover)) = target {
                match hover {
                    Hover::Entry(slot) => jump::open(i, slot),
                    Hover::Start => {
                        bar::show_start_menu(i);
                    }
                    Hover::Clock | Hover::Bell => {
                        bar::show_clock_menu(i);
                    }
                    Hover::Quick => {
                        bar::show_quick_menu(i);
                    }
                    Hover::InlineTray(idx) => {
                        tray::show_inline_menu(i, idx);
                    }
                    Hover::Chevron => {
                        tray::show_chevron_menu(i);
                    }
                    Hover::None => {
                        bar::show_bar_menu(i);
                    }
                    _ => {}
                }
            }
            render_bars();
            0
        }
        WM_CLOSE => {
            // The taskbar surface is not user-closable; ignore stray closes.
            diag::log_line("bar", "ignored WM_CLOSE");
            0
        }
        WM_DESTROY => {
            diag::log_line("bar", "WM_DESTROY");
            if HIDE_SHELL.load(Ordering::Relaxed) {
                restore_shell();
            }
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub unsafe extern "system" fn preview_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            with_state(|st| preview::paint(hwnd, st));
            0
        }
        WM_MOUSEMOVE => {
            let (x, y) = point(lparam);
            let _ = state::try_with_state(|st| preview::on_mouse_move(st, x, y));
            0
        }
        WM_MOUSELEAVE => {
            let _ = state::try_with_state(|st| preview::on_mouse_leave(st));
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = point(lparam);
            with_state(|st| preview::on_left_down(st, x, y));
            0
        }
        WM_MBUTTONDOWN => {
            let (x, y) = point(lparam);
            with_state(|st| preview::on_middle_down(st, x, y));
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub unsafe extern "system" fn flyout_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            let _ = state::try_with_state(|st| flyout::paint(hwnd, st));
            0
        }
        WM_MOUSEMOVE => {
            let (x, y) = point(lparam);
            let changed =
                state::try_with_state(|st| flyout::on_mouse_move(st, x, y)).unwrap_or(false);
            if changed {
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            request_mouse_leave(hwnd);
            0
        }
        WM_MOUSELEAVE => {
            let changed = state::try_with_state(flyout::on_mouse_leave).unwrap_or(false);
            if changed {
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            0
        }
        WM_SETCURSOR => {
            let hand = state::try_with_state(|st| flyout::hover_active(st)).unwrap_or(false);
            if hand {
                SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                1
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_LBUTTONDOWN => {
            let (x, y) = point(lparam);
            let _ = state::try_with_state(|st| flyout::on_left_down(st, x, y));
            let action = state::try_with_state(|st| st.flyout.action.take()).flatten();
            if let Some(action) = action {
                flyout::run_action(action);
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = (((wparam >> 16) & 0xFFFF) as u16 as i16) as i32;
            let _ = state::try_with_state(|st| {
                if bar::is_hovering_quick(st, hwnd) {
                    quick::step_volume(st, delta);
                } else {
                    flyout::on_wheel(st, delta);
                }
            });
            0
        }
        WM_KEYDOWN => {
            let _ = state::try_with_state(|st| flyout::on_key_down(st, wparam as u16));
            0
        }
        WM_ACTIVATE => {
            let active = (wparam as u32 & 0xFFFF) != 0;
            if !active {
                let _ = state::try_with_state(|st| flyout::hide_external(st));
            }
            0
        }
        WM_CLOSE => {
            let _ = state::try_with_state(|st| flyout::hide(st));
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn controller_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        controller_wnd_proc_inner(hwnd, msg, wparam, lparam)
    })) {
        Ok(result) => result,
        Err(_) => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn controller_wnd_proc_inner(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TIMER => {
            match wparam {
                TIMER_ANIMATE => {
                    let mut redraw = false;
                    let mut active = false;
                    let ran = state::try_with_state(|st| {
                        st.tick += 1;
                        redraw = animate(st);
                        preview::tick(st);
                        taskview::track_foreground(st);
                        if st.show_taskview || st.taskview.visible {
                            taskview::tick(st);
                        }
                        bar::tick_autohide(st);
                        bar::tick_tooltip(st);
                        active = redraw
                            || st.preview.visible
                            || st.autohide
                            || st.bars.iter().any(|b| !matches!(b.hover, Hover::None));
                    });
                    let snap_moved = snap::tick_group();
                    snap::tick_drag();
                    let snap_fast = snap_moved || snap::has_active_group() || snap::is_dragging();
                    if ran.is_some() && redraw {
                        render_bars();
                    }
                    // Adaptive timer: 16 ms (~60 FPS) when resizing a Snap Group,
                    // 33 ms while animating/hovering, 120 ms when idle.
                    static FAST_MODE: std::sync::atomic::AtomicU8 =
                        std::sync::atomic::AtomicU8::new(1);
                    let mode: u8 = if snap_fast {
                        2
                    } else if active {
                        1
                    } else {
                        0
                    };
                    if mode != FAST_MODE.load(Ordering::Relaxed) {
                        FAST_MODE.store(mode, Ordering::Relaxed);
                        let ms = match mode {
                            2 => 16,
                            1 => 33,
                            _ => 120,
                        };
                        SetTimer(hwnd, TIMER_ANIMATE, ms, None);
                    }
                }
                TIMER_AUDIO => {
                    // Poll the audio endpoint often so the volume OSD tracks
                    // the media keys the way Windows 11 does.
                    state::try_with_state(|st| quick::refresh_audio(st));
                    // Detect pointer dwell on any window's maximize/restore
                    // button to surface the Windows 11 Snap Layouts popup.
                    snap::tick();
                }
                TIMER_REFRESH => {
                    if HIDE_SHELL.load(Ordering::Relaxed) {
                        hide_shell_layered();
                    }
                    let theme_changed = theme::refresh();
                    let refresh_tick = INLINE_TICK.fetch_add(1, Ordering::Relaxed);
                    let ran = state::try_with_state(|st| {
                        // Keep every bar strictly above open/maximized apps.
                        for b in &st.bars {
                            SetWindowPos(
                                b.hwnd,
                                HWND_TOPMOST,
                                0,
                                0,
                                0,
                                0,
                                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                            );
                        }
                        if refresh_tick % 5 == 0 {
                            st.wifi = util::network_is_wifi();
                        }
                        st.refresh_tasks();
                        if st.show_taskview || st.taskview.visible {
                            taskview::refresh(st);
                        }
                        if st.show_widgets || st.widgets.visible {
                            widgets::refresh(st);
                        }
                        if st.flyout.visible {
                            flyout::tick_focus(st);
                        }
                        if theme_changed {
                            glyphs::clear_cache();
                            // Open panels were painted with the old palette.
                            for hwnd in [
                                st.flyout.hwnd,
                                st.start.hwnd,
                                st.quick.hwnd,
                                st.jump.hwnd,
                                st.tray.hwnd,
                                st.taskview.hwnd,
                                st.widgets.hwnd,
                                st.search.hwnd,
                            ] {
                                if !hwnd.is_null() {
                                    InvalidateRect(hwnd, std::ptr::null_mut(), FALSE);
                                }
                            }
                        }
                    });
                    let inline_due = refresh_tick % 3 == 0;
                    let inline_changed = inline_due && tray::refresh_inline();
                    let tray_apps_changed = inline_due && tray_apps::refresh();
                    if ran.is_some() || inline_changed || tray_apps_changed {
                        render_bars();
                    }
                }
                _ => {}
            }
            0
        }
        WM_REFRESH_NOW => {
            let ran = state::try_with_state(|st| {
                st.refresh_tasks();
            });
            if ran.is_some() {
                render_bars();
            }
            0
        }
        WM_CLOSE => {
            diag::log_line("controller", "ignored WM_CLOSE");
            0
        }
        WM_DESTROY => {
            diag::log_line("controller", "WM_DESTROY");
            uninstall_win_hooks();
            if HIDE_SHELL.load(Ordering::Relaxed) {
                restore_shell();
            }
            PostQuitMessage(0);
            0
        }
        winkey::WM_WINKEY_SNIP => {
            snip::start();
            0
        }
        winkey::WM_WINKEY_SETTINGS => {
            util::open_settings(None);
            0
        }
        winkey::WM_WINKEY_TASKVIEW => {
            let ran = state::try_with_state(|st| {
                if !st.bars.is_empty() {
                    taskview::toggle(st, 0);
                }
            });
            if ran.is_some() {
                render_bars();
            }
            0
        }
        winkey::WM_WINKEY_RUN => {
            run::toggle();
            0
        }
        winkey::WM_WINKEY_CLIP => {
            clip::toggle();
            0
        }
        winkey::WM_WINKEY_EMOJI => {
            clip::toggle_emoji();
            0
        }
        winkey::WM_WINKEY_VDESK_NEW => {
            let ran = state::try_with_state(|st| taskview::new_desktop(st));
            if ran.is_some() {
                render_bars();
            }
            0
        }
        winkey::WM_WINKEY_VDESK_PREV => {
            let ran = state::try_with_state(|st| taskview::step_desktop(st, -1));
            if ran.is_some() {
                render_bars();
            }
            0
        }
        winkey::WM_WINKEY_VDESK_NEXT => {
            let ran = state::try_with_state(|st| taskview::step_desktop(st, 1));
            if ran.is_some() {
                render_bars();
            }
            0
        }
        winkey::WM_ALTTAB_STEP => {
            let _ = state::try_with_state(|st| alttab::step(st, wparam != 0));
            0
        }
        winkey::WM_ALTTAB_COMMIT => {
            alttab::commit();
            0
        }
        winkey::WM_ALTTAB_CANCEL => {
            alttab::cancel();
            0
        }
        winkey::WM_ALTTAB_JUMP => {
            alttab::jump(wparam);
            0
        }
        winkey::WM_ALTTAB_CLOSE => {
            alttab::close_selected();
            0
        }
        winkey::WM_WINKEY_WINX => {
            run::show_winx_menu(hwnd);
            0
        }
        0x031D => {
            // WM_CLIPBOARDUPDATE
            clip::on_clipboard_update();
            0
        }
        0x8072 => {
            // WM_APP + 0x72: live reload settings triggered by Ferrum Settings.
            let ran = state::try_with_state(|st| {
                st.reload_settings();
                st.rebuild_entries();
            });
            if ran.is_some() {
                render_bars();
            }
            0
        }
        winkey::WM_WINKEY_SNAP => {
            snap::toggle();
            0
        }
        winkey::WM_WINKEY_QUAKE => {
            quake::toggle();
            0
        }
        winkey::WM_WINKEY_SHELF => {
            shelf::toggle();
            0
        }
        winkey::WM_WINKEY_SNAP_LEFT => {
            snap::snap_foreground(snap::SnapDir::Left);
            0
        }
        winkey::WM_WINKEY_SNAP_RIGHT => {
            snap::snap_foreground(snap::SnapDir::Right);
            0
        }
        winkey::WM_WINKEY_SNAP_UP => {
            snap::snap_foreground(snap::SnapDir::Up);
            0
        }
        winkey::WM_WINKEY_SNAP_DOWN => {
            snap::snap_foreground(snap::SnapDir::Down);
            0
        }
        winkey::WM_WINKEY_DESKTOP => {
            state::try_with_state(|st| bar::show_desktop(st));
            0
        }
        winkey::WM_WINKEY_QUICK => {
            let ran = state::try_with_state(|st| {
                if st.taskview.visible {
                    taskview::hide(st);
                }
                widgets::hide(st);
                if !st.bars.is_empty() {
                    quick::toggle(st, 0);
                }
            });
            if ran.is_some() {
                render_bars();
            }
            0
        }
        winkey::WM_WINKEY_NOTIF => {
            let ran = state::try_with_state(|st| {
                if st.taskview.visible {
                    taskview::hide(st);
                }
                widgets::hide(st);
                if !st.bars.is_empty() {
                    flyout::toggle_flyout(st, 0, true);
                }
            });
            if ran.is_some() {
                render_bars();
            }
            0
        }
        winkey::WM_WINKEY_EXPLORER => {
            launch_winrust_explorer();
            0
        }
        winkey::WM_WINKEY_SEARCH => {
            let ran = state::try_with_state(|st| {
                if st.taskview.visible {
                    taskview::hide(st);
                }
                widgets::hide(st);
                if !st.bars.is_empty() {
                    search::toggle_from_key(st, 0);
                }
            });
            if ran.is_some() {
                render_bars();
            }
            0
        }
        winkey::WM_WINKEY => {
            let ran = state::try_with_state(|st| {
                if st.taskview.visible {
                    taskview::hide(st);
                }
                widgets::hide(st);
                search::hide(st);
                if !st.bars.is_empty() {
                    start::toggle_from_key(st, 0);
                }
            });
            if ran.is_some() {
                render_bars();
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

static WINEVENT_HOOK_FOCUS: AtomicUsize = AtomicUsize::new(0);
static WINEVENT_HOOK_LIFE: AtomicUsize = AtomicUsize::new(0);
static CONTROLLER_HWND: AtomicUsize = AtomicUsize::new(0);
const WM_REFRESH_NOW: u32 = WM_APP + 0x70;

unsafe extern "system" fn on_win_event(
    _hook: windows_sys::Win32::UI::Accessibility::HWINEVENTHOOK,
    event: u32,
    _hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    // Only react to top-level window lifecycle/foreground events.
    if id_object != 0 || id_child != 0 {
        return;
    }
    const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
    const EVENT_OBJECT_CREATE: u32 = 0x8000;
    const EVENT_OBJECT_DESTROY: u32 = 0x8001;
    if matches!(
        event,
        EVENT_SYSTEM_FOREGROUND | EVENT_OBJECT_CREATE | EVENT_OBJECT_DESTROY
    ) {
        let ctrl = CONTROLLER_HWND.load(Ordering::Relaxed) as HWND;
        if !ctrl.is_null() {
            PostMessageW(ctrl, WM_REFRESH_NOW, 0, 0);
        }
    }
}

unsafe fn install_win_hooks(ctrl: HWND) {
    use windows_sys::Win32::UI::Accessibility::SetWinEventHook;
    CONTROLLER_HWND.store(ctrl as usize, Ordering::Relaxed);
    const WINEVENT_OUTOFCONTEXT: u32 = 0;
    const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
    const EVENT_OBJECT_CREATE: u32 = 0x8000;
    const EVENT_OBJECT_DESTROY: u32 = 0x8001;
    let h1 = SetWinEventHook(
        EVENT_SYSTEM_FOREGROUND,
        EVENT_SYSTEM_FOREGROUND,
        null_mut(),
        Some(on_win_event),
        0,
        0,
        WINEVENT_OUTOFCONTEXT,
    );
    let h2 = SetWinEventHook(
        EVENT_OBJECT_CREATE,
        EVENT_OBJECT_DESTROY,
        null_mut(),
        Some(on_win_event),
        0,
        0,
        WINEVENT_OUTOFCONTEXT,
    );
    WINEVENT_HOOK_FOCUS.store(h1 as usize, Ordering::Relaxed);
    WINEVENT_HOOK_LIFE.store(h2 as usize, Ordering::Relaxed);
}

unsafe fn uninstall_win_hooks() {
    use windows_sys::Win32::UI::Accessibility::{UnhookWinEvent, HWINEVENTHOOK};
    let h1 = WINEVENT_HOOK_FOCUS.swap(0, Ordering::Relaxed) as HWINEVENTHOOK;
    let h2 = WINEVENT_HOOK_LIFE.swap(0, Ordering::Relaxed) as HWINEVENTHOOK;
    if !h1.is_null() {
        UnhookWinEvent(h1);
    }
    if !h2.is_null() {
        UnhookWinEvent(h2);
    }
}

fn shell_backup_path() -> std::path::PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".to_string());
    std::path::PathBuf::from(base)
        .join("winrust-taskbar")
        .join("shell-backup.txt")
}

unsafe fn install_winlogon_shell() {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_READ, KEY_WRITE, REG_SZ,
    };
    let exe = match std::env::current_exe() {
        Ok(p) => p.to_string_lossy().to_string(),
        Err(_) => return,
    };
    let sub = wide("Software\\Microsoft\\Windows NT\\CurrentVersion\\Winlogon");
    let val = wide("Shell");
    let mut hkey: HKEY = null_mut();
    if RegCreateKeyExW(
        HKEY_CURRENT_USER,
        sub.as_ptr(),
        0,
        null_mut(),
        0,
        KEY_READ | KEY_WRITE,
        null_mut(),
        &mut hkey,
        null_mut(),
    ) != 0
    {
        return;
    }
    let mut buf = [0u16; 512];
    let mut bytes = (buf.len() * 2) as u32;
    let backup = shell_backup_path();
    if let Some(dir) = backup.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if !backup.exists() {
        let prev = if RegQueryValueExW(
            hkey,
            val.as_ptr(),
            null_mut(),
            null_mut(),
            buf.as_mut_ptr() as *mut u8,
            &mut bytes,
        ) == 0
        {
            let chars = (bytes as usize / 2).min(buf.len());
            String::from_utf16_lossy(&buf[..chars])
                .trim_end_matches('\0')
                .to_string()
        } else {
            String::new()
        };
        let _ = std::fs::write(&backup, prev);
    }
    let wexe = wide(&exe);
    let _ = RegSetValueExW(
        hkey,
        val.as_ptr(),
        0,
        REG_SZ,
        wexe.as_ptr() as *const u8,
        (wexe.len() * 2) as u32,
    );
    RegCloseKey(hkey);
}

pub fn launch_winrust_explorer() {
    if let Some(p) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("winrust-explorer.exe")))
        .filter(|p| p.exists())
    {
        let _ = std::process::Command::new(p).spawn();
    } else {
        let _ = std::process::Command::new("explorer.exe").spawn();
    }
}

unsafe fn set_default_explorer() {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, REG_SZ,
    };
    let Some(exe) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("winrust-explorer.exe")))
        .filter(|p| p.exists())
    else {
        return;
    };
    let cmd = format!("\"{}\" \"%1\"", exe.to_string_lossy());
    let wcmd = wide(&cmd);
    for sub in [
        "Software\\Classes\\Directory\\shell\\open\\command",
        "Software\\Classes\\Drive\\shell\\open\\command",
    ] {
        let mut hkey: HKEY = null_mut();
        if RegCreateKeyW(HKEY_CURRENT_USER, wide(sub).as_ptr(), &mut hkey) == 0 {
            let _ = RegSetValueExW(
                hkey,
                null_mut(),
                0,
                REG_SZ,
                wcmd.as_ptr() as *const u8,
                (wcmd.len() * 2) as u32,
            );
            RegCloseKey(hkey);
        }
    }
}

unsafe fn reset_default_explorer() {
    use windows_sys::Win32::System::Registry::{RegDeleteTreeW, HKEY_CURRENT_USER};
    for sub in [
        "Software\\Classes\\Directory\\shell\\open",
        "Software\\Classes\\Drive\\shell\\open",
    ] {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, wide(sub).as_ptr());
    }
}

/// When Ferrum replaces `explorer.exe` as `Winlogon\Shell`, Windows no longer
/// launches `HKCU\...\Run` entries automatically — run them **once per boot**
/// directly via `ShellExecuteW` (no `cmd.exe` flash, never re-runs on taskbar restart).
unsafe fn launch_hkcu_run_entries() {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumValueW, RegOpenKeyExW, HKEY_CURRENT_USER, KEY_READ,
    };
    use windows_sys::Win32::System::SystemInformation::GetTickCount64;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;

    // Only run during initial sign-in boot window (first 2 minutes), never on manual relaunch.
    if GetTickCount64() > 120_000 {
        return;
    }
    let marker = std::env::temp_dir().join("ferrum-run-launched.flag");
    if marker.exists() {
        return;
    }
    let _ = std::fs::write(&marker, "1");

    let mut hkey = null_mut();
    let sub = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
        return;
    }
    let mut idx = 0u32;
    loop {
        let mut nbuf = [0u16; 256];
        let mut nlen = nbuf.len() as u32;
        let mut vbuf = [0u16; 1024];
        let mut vbytes = (vbuf.len() * 2) as u32;
        let mut ty = 0u32;
        let rc = RegEnumValueW(
            hkey,
            idx,
            nbuf.as_mut_ptr(),
            &mut nlen,
            null_mut(),
            &mut ty,
            vbuf.as_mut_ptr() as *mut u8,
            &mut vbytes,
        );
        if rc != 0 {
            break;
        }
        idx += 1;
        let name = String::from_utf16_lossy(&nbuf[..nlen as usize]).to_lowercase();
        let vlen = (vbytes as usize / 2).min(vbuf.len());
        let cmd = String::from_utf16_lossy(&vbuf[..vlen])
            .trim_end_matches('\0')
            .trim()
            .to_string();
        if name.contains("winrust")
            || name.contains("ferrum")
            || cmd.to_lowercase().contains("winrust-taskbar")
            || cmd.is_empty()
        {
            continue;
        }
        let (exe, args) = if let Some(rest) = cmd.strip_prefix('"') {
            match rest.find('"') {
                Some(end) => (rest[..end].to_string(), rest[end + 1..].trim().to_string()),
                None => (rest.to_string(), String::new()),
            }
        } else {
            match cmd.find(' ') {
                Some(sp) => (cmd[..sp].to_string(), cmd[sp + 1..].trim().to_string()),
                None => (cmd.clone(), String::new()),
            }
        };
        let wexe = wide(&exe);
        let wargs = wide(&args);
        let args_ptr = if args.is_empty() { null_mut() } else { wargs.as_ptr() };
        let _ = ShellExecuteW(
            null_mut(),
            wide("open").as_ptr(),
            wexe.as_ptr(),
            args_ptr,
            null_mut(),
            SW_SHOWNORMAL,
        );
    }
    RegCloseKey(hkey);
}

unsafe fn rollback_winlogon_shell() {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_WRITE, REG_SZ,
    };
    let sub = wide("Software\\Microsoft\\Windows NT\\CurrentVersion\\Winlogon");
    let val = wide("Shell");
    let mut hkey: HKEY = null_mut();
    if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_WRITE, &mut hkey) == 0 {
        let backup = shell_backup_path();
        let prev = std::fs::read_to_string(&backup).unwrap_or_default();
        if prev.trim().is_empty() {
            let _ = RegDeleteValueW(hkey, val.as_ptr());
        } else {
            let wprev = wide(prev.trim());
            let _ = RegSetValueExW(
                hkey,
                val.as_ptr(),
                0,
                REG_SZ,
                wprev.as_ptr() as *const u8,
                (wprev.len() * 2) as u32,
            );
        }
        RegCloseKey(hkey);
        let _ = std::fs::remove_file(&backup);
    }
    let _ = std::process::Command::new("explorer.exe").spawn();
}

fn reclaim_xaml_hosts() {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // Keep ShellExperienceHost alive so Snipping Tool / ms-screenclip overlays work.
    for host in ["SearchHost.exe", "StartMenuExperienceHost.exe"] {
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/IM", host])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        let msg = format!("{}", info);
        let p = std::env::temp_dir().join("ferrum-crash.log");
        let _ = std::fs::write(&p, format!("{}\n{}\n", diag::timestamp(), msg));
        diag::log_line("panic", &msg.replace('\n', " | "));
    }));
    diag::install();
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 2 {
        match args[1].as_str() {
            "--install-shell" => {
                unsafe { install_winlogon_shell() };
                return;
            }
            "--rollback-shell" => {
                unsafe { rollback_winlogon_shell() };
                return;
            }
            "--reclaim-ram" => {
                reclaim_xaml_hosts();
                return;
            }
            "--set-default-explorer" => {
                unsafe { set_default_explorer() };
                return;
            }
            "--reset-default-explorer" => {
                unsafe { reset_default_explorer() };
                return;
            }
            _ => {}
        }
    }
    if args.len() >= 3 {
        if let Ok(pid) = args[2].parse::<u32>() {
            if args[1] == WATCHDOG_FLAG {
                unsafe { watchdog(pid) };
                return;
            }
            if args[1] == WATCHDOG_SPAWN_FLAG {
                unsafe { spawn_watchdog(pid) };
                return;
            }
        }
    }

    diag::log_line("main", &format!("bar starting {}", args.join(" ")));

    // Prevent duplicate instances when Winlogon restarts the shell or user relaunches.
    unsafe {
        let _single = windows_sys::Win32::System::Threading::CreateMutexW(
            null_mut(),
            FALSE,
            wide("Local\\FerrumTaskbarSingleInstance").as_ptr(),
        );
        if GetLastError() == ERROR_ALREADY_EXISTS {
            diag::log_line("main", "another instance is already running; exiting");
            return;
        }
    }

    unsafe {
        // Per-monitor DPI awareness so every bar can scale itself.
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        let hinstance = GetModuleHandleW(null_mut());

        // Controller window: owns the timers that drive animation and refresh.
        let controller_class = wide("TaskbarRustController");
        let controller_wnd = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(controller_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null_mut(),
            lpszClassName: controller_class.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&controller_wnd);
        let controller = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            controller_class.as_ptr(),
            wide("Controller").as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            hinstance,
            null_mut(),
        );
        if !controller.is_null() {
            CONTROLLER_HWND.store(controller as usize, Ordering::Relaxed);
            let _ = windows_sys::Win32::System::DataExchange::AddClipboardFormatListener(controller);
        }

        // Taskbar class. WS_EX_LAYERED lets us push a per-pixel canvas.
        let bar_class = wide("TaskbarRustWindow");
        let bar_wnd = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(bar_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null_mut(),
            lpszClassName: bar_class.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&bar_wnd);

        with_state(|st| st.load_config());

        // One bar per monitor.
        for (index, (monitor, work)) in state::monitors().into_iter().enumerate() {
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED,
                bar_class.as_ptr(),
                wide("Taskbar").as_ptr(),
                WS_POPUP,
                work.left,
                work.bottom - BAR_HEIGHT,
                work.right - work.left,
                BAR_HEIGHT,
                null_mut(),
                null_mut(),
                hinstance,
                null_mut(),
            );
            if hwnd.is_null() {
                continue;
            }
            let dpi = GetDpiForWindow(hwnd);
            let dpi = if dpi == 0 { 96 } else { dpi };
            let scale = dpi as f64 / 96.0;
            let height = (BAR_HEIGHT as f64 * scale).round() as i32;
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            let rc_monitor = if GetMonitorInfoW(monitor, &mut mi) != 0 {
                mi.rcMonitor
            } else {
                work
            };
            // Sit on the monitor's bottom edge, not on the work area: the
            // Windows taskbar is only hidden, so Windows still reserves its
            // strip and the work area stops short of the screen bottom.
            let rc_shown = RECT {
                left: rc_monitor.left,
                top: rc_monitor.bottom - height,
                right: rc_monitor.right,
                bottom: rc_monitor.bottom,
            };
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                rc_shown.left,
                rc_shown.top,
                rc_shown.right - rc_shown.left,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );

            windows_sys::Win32::UI::Shell::DragAcceptFiles(hwnd, TRUE);
            with_state(|st| {
                st.bars.push(Bar {
                    hwnd,
                    index,
                    monitor,
                    rc_work: work,
                    rc_monitor,
                    rc_shown,
                    slide: 0.0,
                    hide_at: 0,
                    dpi,
                    scale,
                    task_order: Vec::new(),
                    tasks: Vec::new(),
                    entries: Vec::new(),
                    hover: Hover::None,
                    hover_last: Hover::None,
                    hover_prev: Hover::None,
                    anim_cur: 0.0,
                    anim_prev: 0.0,
                    entry_mag: Vec::new(),
                    browser_hover: -1,
                    browser_mag: [0.0; 3],
                    drag: None,
                    start_rect: std::mem::zeroed(),
                    search_rect: std::mem::zeroed(),
                    taskview_rect: std::mem::zeroed(),
                    widgets_rect: std::mem::zeroed(),
                    chevron_rect: std::mem::zeroed(),
                    inline_rects: Vec::new(),
                    tray_app_rects: Vec::new(),
                    quick_rect: std::mem::zeroed(),
                    clock_rect: std::mem::zeroed(),
                    focus_rect: std::mem::zeroed(),
                    bell_rect: std::mem::zeroed(),
                    desktop_rect: std::mem::zeroed(),
                    entry_rects: Vec::new(),
                    backdrop: None,
                    backdrop_tinted: None,
                    backdrop_age: 0,
                });
            });
        }

        let preview_hwnd = preview::create(hinstance);
        let flyout_hwnd = flyout::create(hinstance);
        let start_hwnd = start::create(hinstance);
        let quick_hwnd = quick::create(hinstance);
        let jump_hwnd = jump::create(hinstance);
        let tray_hwnd = null_mut();
        let taskview_hwnd = taskview::create(hinstance);
        let widgets_hwnd = widgets::create(hinstance);
        let menubar_hwnd = menubar::create(hinstance);
        let search_hwnd = search::create(hinstance);
        let _osd_hwnd = osd::create(hinstance);
        with_state(|st| {
            st.menubar.hwnd = menubar_hwnd;
            theme::set_aether_active(st.menubar_mode || st.island_mode);
            if st.menubar_mode {
                menubar::set_visible(st, true);
            }
            bar::sync_work_area(st);
            if let Some(primary) = st.bars.first() {
                extern "system" {
                    fn SetTaskmanWindow(hwnd: HWND) -> i32;
                }
                let _ = SetTaskmanWindow(primary.hwnd);
            }
            #[repr(C)]
            struct MinimizedMetrics {
                cb_size: u32,
                i_width: i32,
                i_horz_gap: i32,
                i_vert_gap: i32,
                i_arrange: i32,
            }
            let mut mm = MinimizedMetrics {
                cb_size: std::mem::size_of::<MinimizedMetrics>() as u32,
                i_width: 154,
                i_horz_gap: 0,
                i_vert_gap: 0,
                i_arrange: 8, // ARW_HIDE: hide minimized stubs instead of drawing them on desktop
            };
            let _ = windows_sys::Win32::UI::WindowsAndMessaging::SystemParametersInfoW(
                0x002C, // SPI_SETMINIMIZEDMETRICS
                mm.cb_size,
                &mut mm as *mut MinimizedMetrics as *mut core::ffi::c_void,
                windows_sys::Win32::UI::WindowsAndMessaging::SPIF_SENDCHANGE,
            );
            // Allow the taskbar to switch foreground apps immediately without
            // Windows' foreground lock blocking SetForegroundWindow.
            let _ = windows_sys::Win32::UI::WindowsAndMessaging::SystemParametersInfoW(
                0x2001, // SPI_SETFOREGROUNDLOCKTIMEOUT
                0,
                null_mut(),
                0,
            );
            st.preview.hwnd = preview_hwnd;
            st.flyout.hwnd = flyout_hwnd;
            st.start.hwnd = start_hwnd;
            st.quick.hwnd = quick_hwnd;
            st.jump.hwnd = jump_hwnd;
            st.tray.hwnd = tray_hwnd;
            st.taskview.hwnd = taskview_hwnd;
            st.widgets.hwnd = widgets_hwnd;
            st.search.hwnd = search_hwnd;
            st.wifi = util::network_is_wifi();
            st.refresh_tasks();
        });

        SetTimer(controller, TIMER_ANIMATE, 33, None);
        SetTimer(controller, TIMER_REFRESH, 1000, None);
        SetTimer(controller, TIMER_AUDIO, 150, None);
        install_win_hooks(controller);

        // A standalone Windows-key press opens our Start menu, not the
        // shell's; Win+<key> shortcuts still reach the shell.
        winkey::install(controller);

        // A detached watchdog restores the Windows taskbar if this process
        // is killed without running its cleanup.
        launch_watchdog();

        // Every launch makes this bar the main taskbar; the bar's right-click
        // menu can hand the desktop back to the Windows taskbar.
        apply_replace(true);
        let is_primary_shell = desktop::start();
        if is_primary_shell {
            std::thread::spawn(|| {
                std::thread::sleep(std::time::Duration::from_secs(3));
                launch_hkcu_run_entries();
            });
        }

        // Pick up the system palette and any icons the shell currently
        // promotes to its tray.
        theme::refresh();
        state::with_state(|st| {
            quick::refresh_audio(st);
            quick::refresh_battery(st);
        });
        mft::ensure_started();
        let _ = tray::refresh_inline();
        let _ = tray_apps::refresh();
        render_bars();

        // Reclaim idle Windows XAML hosts once shortly after startup so the
        // memory stays free. Do not kill them on a repeating timer: constant
        // process churn delays Start/Search and causes periodic stalls.
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(2000));
            if HIDE_SHELL.load(Ordering::Relaxed) {
                reclaim_xaml_hosts();
            }
        });

        let mut msg: MSG = std::mem::zeroed();
        let mut reason = "WM_QUIT";
        loop {
            let r = GetMessageW(&mut msg, null_mut(), 0, 0);
            if r > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            } else if r == 0 {
                break;
            } else {
                reason = "GetMessage error";
                break;
            }
        }
        diag::log_line("main", &format!("message loop ended: {}", reason));
        winkey::uninstall();
        taskview::restore_all_desktops();
        diag::log_line("main", "exit");
    }
}
