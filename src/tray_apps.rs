//! Live Windows 11 tray apps shown in the Ferrum Tray panel.
//!
//! Windows 11 records every app that uses the notification area in
//! `HKCU\Control Panel\NotifyIconSettings` (executable path, tooltip and
//! order). When Ferrum replaces `explorer.exe` there is no native
//! `Shell_TrayWnd`, so the promoted-icon harvest has nothing to read. This
//! module mirrors the registered tray apps that are currently running — the
//! icons Windows 11 would keep in its system tray — and focuses or launches
//! them when clicked.

use std::cell::{Cell, RefCell};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ptr::null_mut;
use std::rc::Rc;

use windows_sys::core::{BOOL, GUID, HRESULT};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::icons::AppIcon;
use crate::state::{with_state, TrayApp};
use crate::util::wide;

fn utf16_z(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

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
    fn GdipCreateBitmapFromFile(
        filename: *const u16,
        bitmap: *mut *mut core::ffi::c_void,
    ) -> i32;
    fn GdipGetImageWidth(image: *mut core::ffi::c_void, width: *mut u32) -> i32;
    fn GdipGetImageHeight(image: *mut core::ffi::c_void, height: *mut u32) -> i32;
    fn GdipBitmapGetPixel(
        bitmap: *mut core::ffi::c_void,
        x: i32,
        y: i32,
        color: *mut u32,
    ) -> i32;
    fn GdipDisposeImage(image: *mut core::ffi::c_void) -> i32;
}

thread_local! {
    static GDIP_READY: Cell<bool> = Cell::new(false);
    static SNAP_ICONS: RefCell<HashMap<String, Option<Rc<AppIcon>>>> =
        RefCell::new(HashMap::new());
}

unsafe fn ensure_gdiplus() {
    GDIP_READY.with(|ready| {
        if !ready.get() {
            ready.set(true);
            let input = GdiplusStartupInput {
                version: 1,
                debug_event_callback: null_mut(),
                suppress_background_thread: 0,
                suppress_external_codecs: 0,
            };
            let mut token = 0usize;
            GdiplusStartup(&mut token, &input, null_mut());
        }
    });
}

/// Decode the PNG snapshot Windows 11 stores beside each notification icon.
unsafe fn icon_from_png(png: &[u8]) -> Option<Rc<AppIcon>> {
    if png.is_empty() {
        return None;
    }
    ensure_gdiplus();
    let mut hasher = DefaultHasher::new();
    png.hash(&mut hasher);
    let path = std::env::temp_dir().join(format!("ferrum-tray-{:016x}.png", hasher.finish()));
    std::fs::write(&path, png).ok()?;
    let wpath = wide(&path.to_string_lossy());
    let mut bmp: *mut core::ffi::c_void = null_mut();
    let st = GdipCreateBitmapFromFile(wpath.as_ptr(), &mut bmp);
    if st != 0 || bmp.is_null() {
        let _ = std::fs::remove_file(&path);
        return None;
    }
    let mut w = 0u32;
    let mut h = 0u32;
    GdipGetImageWidth(bmp, &mut w);
    GdipGetImageHeight(bmp, &mut h);
    if w == 0 || h == 0 || w > 256 || h > 256 {
        GdipDisposeImage(bmp);
        let _ = std::fs::remove_file(&path);
        return None;
    }
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    let mut ok = true;
    for y in 0..h {
        for x in 0..w {
            let mut argb = 0u32;
            if GdipBitmapGetPixel(bmp, x as i32, y as i32, &mut argb) != 0 {
                ok = false;
                break;
            }
            let a = (argb >> 24) & 0xFF;
            let r = (argb >> 16) & 0xFF;
            let g = (argb >> 8) & 0xFF;
            let b = argb & 0xFF;
            let i = ((y * w + x) * 4) as usize;
            pixels[i] = ((b * a + 127) / 255) as u8;
            pixels[i + 1] = ((g * a + 127) / 255) as u8;
            pixels[i + 2] = ((r * a + 127) / 255) as u8;
            pixels[i + 3] = a as u8;
        }
        if !ok {
            break;
        }
    }
    GdipDisposeImage(bmp);
    let _ = std::fs::remove_file(&path);
    if !ok {
        return None;
    }
    Some(AppIcon::from_premultiplied(w as usize, h as usize, pixels))
}

unsafe fn snapshot_icon(exe: &str, png: &[u8]) -> Option<Rc<AppIcon>> {
    let key = exe.to_ascii_lowercase();
    if let Some(hit) = SNAP_ICONS.with(|c| c.borrow().get(&key).cloned()) {
        return hit;
    }
    let icon = icon_from_png(png);
    SNAP_ICONS.with(|c| {
        c.borrow_mut().insert(key, icon.clone());
    });
    icon
}

fn basename_lower(path: &str) -> String {
    path.rsplit(['\\', '/'])
        .next()
        .unwrap_or(path)
        .trim()
        .to_ascii_lowercase()
}

fn sys_root() -> Option<String> {
    std::env::var("SystemRoot")
        .or_else(|_| std::env::var("WINDIR"))
        .ok()
}

/// Resolve the known-folder GUID prefixes Windows 11 stores in the registry
/// (`{1AC14E77-...}\Taskmgr.exe` etc.) to real filesystem paths.
fn expand_known(raw: &str) -> String {
    let s = raw.trim().trim_matches('"').trim();
    if s.starts_with('{') {
        if let Some(close) = s.find('}') {
            let guid = s[..=close].to_ascii_uppercase();
            let rest = &s[close + 1..];
            let dir = match guid.as_str() {
                "{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}" => {
                    sys_root().map(|r| format!("{}\\System32", r.trim_end_matches('\\')))
                }
                "{F38BF404-1D43-42F2-9305-67DE0B28FC23}" => {
                    sys_root().map(|r| r.trim_end_matches('\\').to_string())
                }
                "{6D809377-6AF0-444B-8957-A3773F02200E}" => std::env::var("ProgramFiles")
                    .ok()
                    .map(|r| r.trim_end_matches('\\').to_string()),
                "{7C5A40EF-A0FB-4BFC-874A-C0F2E0B9FA8E}" => std::env::var("ProgramFiles(x86)")
                    .or_else(|_| std::env::var("ProgramFiles"))
                    .ok()
                    .map(|r| r.trim_end_matches('\\').to_string()),
                _ => None,
            };
            if let Some(dir) = dir {
                return format!("{}{}", dir, rest);
            }
        }
    }
    s.to_string()
}

fn display_name(tooltip: &str, exe: &str) -> String {
    let tip = tooltip.trim();
    if !tip.is_empty() {
        return tip.to_string();
    }
    let stem = std::path::Path::new(exe)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("App")
        .trim();
    let mut chars = stem.chars();
    match chars.next() {
        Some(c) => {
            let mut out = c.to_uppercase().collect::<String>();
            out.push_str(chars.as_str());
            out
        }
        None => "App".to_string(),
    }
}

fn skip_app(base: &str) -> bool {
    matches!(
        base,
        "explorer.exe" | "winrust-taskbar.exe" | "winrust-explorer.exe"
    ) || base.starts_with("winrust-")
}

unsafe fn reg_string(hkey: HKEY, name: &str) -> Option<String> {
    let wname = wide(name);
    let mut ty = 0u32;
    let mut bytes = 0u32;
    if RegQueryValueExW(
        hkey,
        wname.as_ptr(),
        null_mut(),
        &mut ty,
        null_mut(),
        &mut bytes,
    ) != 0
        || bytes == 0
        || bytes > 16 * 1024
    {
        return None;
    }
    let mut buf = vec![0u16; (bytes as usize / 2).max(1)];
    let mut got = (buf.len() * 2) as u32;
    if RegQueryValueExW(
        hkey,
        wname.as_ptr(),
        null_mut(),
        &mut ty,
        buf.as_mut_ptr() as *mut u8,
        &mut got,
    ) != 0
    {
        return None;
    }
    let len = (got as usize / 2).min(buf.len());
    let s = String::from_utf16_lossy(&buf[..len]);
    Some(s.trim_end_matches('\0').trim().to_string())
}

unsafe fn reg_bytes(hkey: HKEY, name: &str) -> Option<Vec<u8>> {
    let wname = wide(name);
    let mut ty = 0u32;
    let mut bytes = 0u32;
    if RegQueryValueExW(
        hkey,
        wname.as_ptr(),
        null_mut(),
        &mut ty,
        null_mut(),
        &mut bytes,
    ) != 0
        || bytes == 0
        || bytes > 512 * 1024
    {
        return None;
    }
    let mut buf = vec![0u8; bytes as usize];
    let mut got = bytes;
    if RegQueryValueExW(
        hkey,
        wname.as_ptr(),
        null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut got,
    ) != 0
    {
        return None;
    }
    buf.truncate(got as usize);
    Some(buf)
}

unsafe fn reg_u32(hkey: HKEY, name: &str) -> Option<u32> {
    let wname = wide(name);
    let mut ty = 0u32;
    let mut val = 0u32;
    let mut bytes = 4u32;
    if RegQueryValueExW(
        hkey,
        wname.as_ptr(),
        null_mut(),
        &mut ty,
        &mut val as *mut u32 as *mut u8,
        &mut bytes,
    ) != 0
    {
        return None;
    }
    Some(val)
}

/// Apps Windows 11 has registered in the notification area, in tray order.
unsafe fn registry_tray_apps() -> Vec<(TrayApp, Vec<u8>)> {
    let root = wide("Control Panel\\NotifyIconSettings");
    let mut hkey: HKEY = null_mut();
    if RegOpenKeyExW(HKEY_CURRENT_USER, root.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
        return Vec::new();
    }
    let mut rows: Vec<(u32, String, String, Vec<u8>)> = Vec::new();
    let mut idx = 0u32;
    loop {
        let mut name = [0u16; 256];
        let mut nlen = name.len() as u32;
        if RegEnumKeyExW(
            hkey,
            idx,
            name.as_mut_ptr(),
            &mut nlen,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        ) != 0
        {
            break;
        }
        idx += 1;
        let subname = String::from_utf16_lossy(&name[..nlen as usize]);
        let wsub = wide(&subname);
        let mut sub: HKEY = null_mut();
        if RegOpenKeyExW(hkey, wsub.as_ptr(), 0, KEY_READ, &mut sub) != 0 {
            continue;
        }
        let exe = reg_string(sub, "ExecutablePath").unwrap_or_default();
        let tip = reg_string(sub, "InitialTooltip").unwrap_or_default();
        let uid = reg_u32(sub, "UID").unwrap_or(u32::MAX);
        let snapshot = reg_bytes(sub, "IconSnapshot").unwrap_or_default();
        RegCloseKey(sub);
        if exe.trim().is_empty() {
            continue;
        }
        let exe = expand_known(&exe);
        let base = basename_lower(&exe);
        if base.is_empty() || skip_app(&base) {
            continue;
        }
        rows.push((uid, display_name(&tip, &exe), exe, snapshot));
    }
    RegCloseKey(hkey);
    rows.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (_, name, exe, snapshot) in rows {
        let base = basename_lower(&exe);
        if seen.insert(base) {
            out.push((
                TrayApp {
                    name,
                    exe,
                    icon: None,
                },
                snapshot,
            ));
        }
    }
    out
}

unsafe fn running_processes() -> Vec<String> {
    let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if snap.is_null() || snap == INVALID_HANDLE_VALUE {
        return Vec::new();
    }
    let mut pe: PROCESSENTRY32W = std::mem::zeroed();
    pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut out = Vec::new();
    if Process32FirstW(snap, &mut pe) != 0 {
        loop {
            out.push(utf16_z(&pe.szExeFile).to_ascii_lowercase());
            if Process32NextW(snap, &mut pe) == 0 {
                break;
            }
        }
    }
    CloseHandle(snap);
    out
}

/// Currently running Windows 11 tray apps with their live icons.
pub unsafe fn harvest() -> Vec<TrayApp> {
    let running = running_processes();
    let mut out = Vec::new();
    for (mut app, snapshot) in registry_tray_apps() {
        let base = basename_lower(&app.exe);
        if !running.iter().any(|n| *n == base) {
            continue;
        }
        if !std::path::Path::new(&app.exe).exists() {
            continue;
        }
        app.icon = AppIcon::for_exe(&app.exe).or_else(|| snapshot_icon(&app.exe, &snapshot));
        out.push(app);
    }
    out
}

/// Re-read the running tray apps, keeping icons cached across ticks. Returns
/// true when the bar needs to be redrawn. A failure in the registry or icon
/// probing must never take the taskbar down with it.
pub fn refresh() -> bool {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        refresh_inner()
    }))
    .unwrap_or(false)
}

unsafe fn refresh_inner() -> bool {
    let fresh = harvest();
    let names: Vec<String> = fresh.iter().map(|a| a.name.clone()).collect();
    let changed = with_state(|st| {
        let same = st.tray_apps.len() == fresh.len()
            && st
                .tray_apps
                .iter()
                .zip(fresh.iter())
                .all(|(a, b)| a.name == b.name && a.exe == b.exe && a.icon.is_some() == b.icon.is_some());
        if same {
            false
        } else {
            st.tray_apps = fresh;
            true
        }
    });
    if changed {
        crate::diag::log_line("tray_apps", &format!("apps: {}", names.join(", ")));
    }
    changed
}

struct WinInfo {
    hwnd: HWND,
    class: String,
    title: String,
    visible: bool,
    iconic: bool,
    tool: bool,
    rect: RECT,
}

struct WinCollect<'a> {
    pids: &'a [u32],
    out: Vec<WinInfo>,
}

unsafe fn process_path(pid: u32) -> Option<String> {
    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if h.is_null() {
        return None;
    }
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
    CloseHandle(h);
    if ok == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

/// PIDs of every running process backed by the given executable path.
unsafe fn matching_pids(exe: &str) -> Vec<u32> {
    let target = exe.trim().to_ascii_lowercase();
    if target.is_empty() {
        return Vec::new();
    }
    let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if snap.is_null() || snap == INVALID_HANDLE_VALUE {
        return Vec::new();
    }
    let mut pe: PROCESSENTRY32W = std::mem::zeroed();
    pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut out = Vec::new();
    if Process32FirstW(snap, &mut pe) != 0 {
        loop {
            let pid = pe.th32ProcessID;
            if pid != 0 {
                if let Some(path) = process_path(pid) {
                    if path.trim().to_ascii_lowercase() == target {
                        out.push(pid);
                    }
                }
            }
            if Process32NextW(snap, &mut pe) == 0 {
                break;
            }
        }
    }
    CloseHandle(snap);
    out
}

unsafe extern "system" fn collect_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &mut *(lparam as *mut WinCollect);
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if !ctx.pids.contains(&pid) {
        return 1;
    }
    let mut cbuf = [0u16; 256];
    let clen = GetClassNameW(hwnd, cbuf.as_mut_ptr(), cbuf.len() as i32).max(0) as usize;
    let class = String::from_utf16_lossy(&cbuf[..clen.min(cbuf.len())]);
    let mut tbuf = [0u16; 512];
    let tlen = GetWindowTextW(hwnd, tbuf.as_mut_ptr(), tbuf.len() as i32).max(0) as usize;
    let title = String::from_utf16_lossy(&tbuf[..tlen.min(tbuf.len())]);
    let mut rect: RECT = std::mem::zeroed();
    GetWindowRect(hwnd, &mut rect);
    let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    ctx.out.push(WinInfo {
        hwnd,
        class,
        title,
        visible: IsWindowVisible(hwnd) != 0,
        iconic: IsIconic(hwnd) != 0,
        tool: (ex & WS_EX_TOOLWINDOW as u32) != 0,
        rect,
    });
    1
}

unsafe fn collect_windows(pids: &[u32]) -> Vec<WinInfo> {
    let mut ctx = WinCollect {
        pids,
        out: Vec::new(),
    };
    EnumWindows(
        Some(collect_window_proc),
        &mut ctx as *mut WinCollect as LPARAM,
    );
    ctx.out
}

fn visible_sig(wins: &[WinInfo]) -> Vec<(isize, i32, i32, i32, i32)> {
    let mut v: Vec<_> = wins
        .iter()
        .filter(|w| {
            w.visible
                && w.rect.right > w.rect.left
                && w.rect.bottom > w.rect.top
                && w.rect.left > -30000
        })
        .map(|w| {
            (
                w.hwnd as isize,
                w.rect.left,
                w.rect.top,
                w.rect.right,
                w.rect.bottom,
            )
        })
        .collect();
    v.sort_unstable();
    v
}

/// Result of a framework tray-click dispatch: whether the app owns a tray
/// callback, plus the window it opened (if any) so the caller can tell a small
/// context menu from a full app panel/window.
struct ClickAction {
    handled: bool,
    new_window: Option<(HWND, i32, i32)>,
}

impl ClickAction {
    fn none() -> Self {
        ClickAction {
            handled: false,
            new_window: None,
        }
    }
    fn handled(new_window: Option<(HWND, i32, i32)>) -> Self {
        ClickAction {
            handled: true,
            new_window,
        }
    }
}

fn is_small_popup(width: i32, height: i32) -> bool {
    width > 0
        && height > 0
        && width <= 520
        && height <= 520
        && (width as i64 * height as i64) <= 320_000
}

/// Visible windows of the app that were not present in the baseline signature
/// (newly shown or resized/moved), smallest first.
unsafe fn new_visible_windows(
    pids: &[u32],
    base: &[(isize, i32, i32, i32, i32)],
) -> Vec<(HWND, i32, i32)> {
    let wins = collect_windows(pids);
    let mut out = Vec::new();
    for w in &wins {
        if !w.visible {
            continue;
        }
        let ww = w.rect.right - w.rect.left;
        let hh = w.rect.bottom - w.rect.top;
        if ww <= 0 || hh <= 0 || w.rect.left <= -30000 {
            continue;
        }
        let sig = (
            w.hwnd as isize,
            w.rect.left,
            w.rect.top,
            w.rect.right,
            w.rect.bottom,
        );
        if !base.contains(&sig) {
            out.push((w.hwnd, ww, hh));
        }
    }
    out.sort_by_key(|&(_, ww, hh)| ww as i64 * hh as i64);
    out
}

/// Electron/Chromium apps (Twinkle Tray, MiniMax Code, ...) receive tray
/// clicks on their hidden `Electron_NotifyIconHostWindow`: WM_APP + 1 with
/// wParam = icon id and lParam = the mouse message (WM_LBUTTONDOWN /
/// WM_RBUTTONDOWN). Icon ids start at 2-3 depending on the Electron build, so
/// try the usual candidates until the app visibly reacts.
unsafe fn try_electron_click(pids: &[u32], right: bool) -> ClickAction {
    let wins = collect_windows(pids);
    let hosts: Vec<HWND> = wins
        .iter()
        .filter(|w| w.class == "Electron_NotifyIconHostWindow")
        .map(|w| w.hwnd)
        .collect();
    if hosts.is_empty() {
        return ClickAction::none();
    }
    let lparam: isize = if right { 0x0204 } else { 0x0201 };
    let base = visible_sig(&wins);
    for id in [3u64, 2, 4, 1, 5, 6] {
        for &h in &hosts {
            let _ = PostMessageW(h, 0x8001, id as WPARAM, lparam);
            for _ in 0..8 {
                Sleep(25);
                let fresh = new_visible_windows(pids, &base);
                if let Some(first) = fresh.first().copied() {
                    crate::diag::log_line(
                        "tray_apps",
                        &format!("tray click via Electron id={} right={}", id, right),
                    );
                    return ClickAction::handled(Some(first));
                }
            }
        }
    }
    crate::diag::log_line(
        "tray_apps",
        &format!("tray click posted to Electron host right={}", right),
    );
    ClickAction::handled(None)
}

/// Tauri apps (via the tray-icon crate) receive tray clicks on a hidden
/// `tray_icon_app` window: WM_USER + 6002 with wParam = icon id and
/// lParam = WM_LBUTTONUP / WM_RBUTTONUP.
unsafe fn try_tauri_click(pids: &[u32], right: bool) -> ClickAction {
    let wins = collect_windows(pids);
    let hosts: Vec<HWND> = wins
        .iter()
        .filter(|w| w.class == "tray_icon_app")
        .map(|w| w.hwnd)
        .collect();
    if hosts.is_empty() {
        return ClickAction::none();
    }
    let lparam: isize = if right { 0x0205 } else { 0x0202 };
    let base = visible_sig(&wins);
    for h in hosts {
        let _ = PostMessageW(h, 6002, 0, lparam);
    }
    crate::diag::log_line(
        "tray_apps",
        &format!("tray click via Tauri right={}", right),
    );
    if right {
        // Tauri tray panels open asynchronously; wait briefly so a large panel
        // (e.g. CC Switch) can be told apart from a small native menu.
        for _ in 0..20 {
            Sleep(25);
            let fresh = new_visible_windows(pids, &base);
            if let Some(first) = fresh.first().copied() {
                return ClickAction::handled(Some(first));
            }
        }
    }
    ClickAction::handled(None)
}

/// WinForms (.NET) tray icons listen on a hidden WindowsForms window for
/// WM_USER + 1024 with lParam WM_LBUTTONUP / WM_RBUTTONUP.
unsafe fn try_winforms_click(pids: &[u32], right: bool) -> ClickAction {
    let wins = collect_windows(pids);
    let targets: Vec<HWND> = wins
        .iter()
        .filter(|w| !w.visible && w.class.starts_with("WindowsForms10.Window."))
        .map(|w| w.hwnd)
        .collect();
    if targets.is_empty() {
        return ClickAction::none();
    }
    let lparam: isize = if right { 0x0205 } else { 0x0202 };
    let base = visible_sig(&wins);
    for h in targets {
        let _ = PostMessageW(h, 0x0800, 0, lparam);
    }
    crate::diag::log_line(
        "tray_apps",
        &format!("tray click via WinForms right={}", right),
    );
    for _ in 0..10 {
        Sleep(25);
        let fresh = new_visible_windows(pids, &base);
        if let Some(first) = fresh.first().copied() {
            return ClickAction::handled(Some(first));
        }
    }
    ClickAction::handled(None)
}

/// Tray icon ids the app registered in Windows 11's notification-area
/// settings; for Chromium browsers this is the uID passed to Shell_NotifyIcon.
unsafe fn registry_icon_ids(exe: &str) -> Vec<u32> {
    let target = exe.trim().to_ascii_lowercase();
    if target.is_empty() {
        return Vec::new();
    }
    let root = wide("Control Panel\\NotifyIconSettings");
    let mut hkey: HKEY = null_mut();
    if RegOpenKeyExW(HKEY_CURRENT_USER, root.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
        return Vec::new();
    }
    let mut ids = Vec::new();
    let mut idx = 0u32;
    loop {
        let mut name = [0u16; 256];
        let mut nlen = name.len() as u32;
        if RegEnumKeyExW(
            hkey,
            idx,
            name.as_mut_ptr(),
            &mut nlen,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        ) != 0
        {
            break;
        }
        idx += 1;
        let subname = String::from_utf16_lossy(&name[..nlen as usize]);
        let wsub = wide(&subname);
        let mut sub: HKEY = null_mut();
        if RegOpenKeyExW(hkey, wsub.as_ptr(), 0, KEY_READ, &mut sub) != 0 {
            continue;
        }
        let path = reg_string(sub, "ExecutablePath")
            .map(|p| expand_known(&p))
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if path == target {
            if let Some(uid) = reg_u32(sub, "UID") {
                if uid != u32::MAX && !ids.contains(&uid) {
                    ids.push(uid);
                }
            }
        }
        RegCloseKey(sub);
    }
    RegCloseKey(hkey);
    ids
}

/// Chromium browsers (Chrome, Edge, Brave) receive status-icon callbacks on
/// their hidden `Chrome_StatusTrayWindow`: WM_APP + 1 with NOTIFYICON_VERSION_4
/// packing — wParam is the cursor anchor and lParam carries the event in the
/// low word and the icon id in the high word. Right-click is a WM_RBUTTONUP
/// followed by WM_CONTEXTMENU; a context menu (if the icon has one) appears as
/// a new visible window of the browser process.
unsafe fn try_chromium_click(pids: &[u32], exe: &str, right: bool) -> ClickAction {
    let wins = collect_windows(pids);
    let hosts: Vec<HWND> = wins
        .iter()
        .filter(|w| w.class == "Chrome_StatusTrayWindow")
        .map(|w| w.hwnd)
        .collect();
    if hosts.is_empty() {
        return ClickAction::none();
    }
    let mut ids = registry_icon_ids(exe);
    if ids.is_empty() {
        ids.push(5);
    }
    let mut pt: POINT = std::mem::zeroed();
    GetCursorPos(&mut pt);
    let anchor = ((pt.x & 0xFFFF) as usize) | (((pt.y & 0xFFFF) as usize) << 16);
    let base = visible_sig(&wins);
    let fg0 = GetForegroundWindow();
    for id in ids {
        for &h in &hosts {
            let event: isize = if right { 0x0205 } else { 0x0400 };
            let lp = event | ((id as isize & 0xFFFF) << 16);
            let _ = PostMessageW(h, 0x8001, anchor, lp);
            if right {
                Sleep(10);
                let lp_ctx = 0x007B | ((id as isize & 0xFFFF) << 16);
                let _ = PostMessageW(h, 0x8001, anchor, lp_ctx);
            }
            for _ in 0..5 {
                Sleep(25);
                let fresh = new_visible_windows(pids, &base);
                if let Some(first) = fresh.first().copied() {
                    crate::diag::log_line(
                        "tray_apps",
                        &format!("tray click via Chromium id={} right={}", id, right),
                    );
                    return ClickAction::handled(Some(first));
                }
                if GetForegroundWindow() != fg0 {
                    crate::diag::log_line(
                        "tray_apps",
                        &format!("tray click via Chromium id={} right={}", id, right),
                    );
                    return ClickAction::handled(None);
                }
            }
        }
    }
    crate::diag::log_line(
        "tray_apps",
        &format!("Chromium tray callback ignored right={}", right),
    );
    ClickAction::none()
}

fn is_helper_window(w: &WinInfo) -> bool {
    matches!(
        w.class.as_str(),
        "IME"
            | "MSCTFIME UI"
            | "CiceroUIWndFrame"
            | "GDI+ Hook Window Class"
            | "Base_PowerMessageWindow"
            | "Chrome_WidgetWin_0"
            | "Chrome_StatusTrayWindow"
            | "Electron_NotifyIconHostWindow"
            | "tray_icon_app"
    ) || w.class.starts_with(".NET-BroadcastEventWindow")
        || w.class.starts_with("WindowsForms10.")
}

fn is_helper_title(title: &str) -> bool {
    matches!(
        title.trim(),
        "" | "Hidden Window"
            | "Default IME"
            | "MSCTFIME UI"
            | "CiceroUIWndFrame"
            | "SystemResourceNotifyWindow"
            | "MediaContextNotificationWindow"
            | "NvSvc"
            | "UxdService"
    )
}

/// Bring the app's own main window to the front: restore minimized/offscreen
/// tray windows, show hidden main windows, and focus visible ones.
unsafe fn activate_existing(pids: &[u32]) -> bool {
    let wins = collect_windows(pids);
    let mut cands: Vec<&WinInfo> = wins
        .iter()
        .filter(|w| {
            let width = w.rect.right - w.rect.left;
            let height = w.rect.bottom - w.rect.top;
            !w.tool
                && !is_helper_window(w)
                && !is_helper_title(&w.title)
                && width > 0
                && height > 0
                && (w.iconic || (width >= 200 && height >= 120))
        })
        .collect();
    if cands.is_empty() {
        return false;
    }
    let score = |w: &WinInfo| -> (i32, i64) {
        let area = (w.rect.right - w.rect.left) as i64 * (w.rect.bottom - w.rect.top) as i64;
        let kind = if w.visible && !w.iconic {
            0
        } else if w.visible {
            1
        } else {
            2
        };
        (kind, -area)
    };
    cands.sort_by_key(|w| score(w));
    let target = cands[0].hwnd;
    if IsWindow(target) == 0 {
        return false;
    }
    if IsIconic(target) != 0 {
        ShowWindow(target, SW_RESTORE);
    } else if IsWindowVisible(target) == 0 {
        ShowWindow(target, SW_SHOW);
    }
    let mut r: RECT = std::mem::zeroed();
    GetWindowRect(target, &mut r);
    let offscreen = r.right <= 0
        || r.bottom <= 0
        || r.left <= -30000
        || r.top <= -30000
        || r.right - r.left <= 0
        || r.bottom - r.top <= 0;
    if offscreen {
        let mut work: RECT = std::mem::zeroed();
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            &mut work as *mut RECT as *mut core::ffi::c_void,
            0,
        );
        let w = (r.right - r.left).clamp(720, 1200);
        let h = (r.bottom - r.top).clamp(480, 900);
        let x = work.left + ((work.right - work.left) - w) / 2;
        let y = work.top + ((work.bottom - work.top) - h) / 2;
        SetWindowPos(target, HWND_TOP, x, y, w, h, SWP_SHOWWINDOW);
    }
    SetForegroundWindow(target);
    crate::diag::log_line(
        "tray_apps",
        &format!("activate hwnd={:?}", target),
    );
    true
}

const CLSID_APPLICATION_ACTIVATION_MANAGER: GUID = GUID {
    data1: 0x45BA127D,
    data2: 0x10A8,
    data3: 0x46EA,
    data4: [0x8A, 0xB7, 0x56, 0xEA, 0x90, 0x78, 0x94, 0x3C],
};
const IID_IAPPLICATION_ACTIVATION_MANAGER: GUID = GUID {
    data1: 0x2E941141,
    data2: 0x7F97,
    data3: 0x4756,
    data4: [0xBA, 0x1D, 0x9D, 0xEC, 0xDE, 0x89, 0x4A, 0x3D],
};

/// Activate a packaged app by Application User Model ID through the shell's
/// ApplicationActivationManager, the same path Windows 11 uses for its tray
/// settings links (works without explorer.exe as the shell).
unsafe fn activate_packaged_app(aumid: &str) -> bool {
    let _ = CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED as u32);
    let mut mgr: *mut core::ffi::c_void = null_mut();
    let hr = CoCreateInstance(
        &CLSID_APPLICATION_ACTIVATION_MANAGER,
        null_mut(),
        CLSCTX_LOCAL_SERVER,
        &IID_IAPPLICATION_ACTIVATION_MANAGER,
        &mut mgr,
    );
    if hr < 0 || mgr.is_null() {
        return false;
    }
    type ActivateFn = extern "system" fn(
        *mut core::ffi::c_void,
        *const u16,
        *const u16,
        i32,
        *mut u32,
    ) -> HRESULT;
    let activate: ActivateFn = crate::tray::vtable_entry(mgr, 3);
    let waumid = wide(aumid);
    let mut pid = 0u32;
    let hr = activate(mgr, waumid.as_ptr(), null_mut(), 0, &mut pid);
    crate::tray::release(mgr);
    hr >= 0
}

/// NVIDIA's tray icon is hosted by the NVDisplay.Container service; on
/// Windows 11 a click opens the NVIDIA Control Panel app.
unsafe fn launch_nvidia_control_panel() -> bool {
    if activate_packaged_app(
        "NVIDIACorp.NVIDIAControlPanel_56jybvy8sckqj!NVIDIACorp.NVIDIAControlPanel",
    ) {
        crate::diag::log_line("tray_apps", "launch NVIDIA Control Panel ok");
        return true;
    }
    crate::diag::log_line("tray_apps", "NVIDIA Control Panel activation failed");
    false
}

unsafe fn launch_exe(exe: &str) -> bool {
    let wexe = wide(exe);
    let r = ShellExecuteW(
        null_mut(),
        wide("open").as_ptr(),
        wexe.as_ptr(),
        null_mut(),
        null_mut(),
        SW_SHOWNORMAL,
    );
    let result = r as isize;
    if result <= 32 {
        crate::diag::log_line(
            "tray_apps",
            &format!("launch {} via util fallback (ShellExecute={})", exe, result),
        );
        crate::util::launch(exe);
    } else {
        crate::diag::log_line("tray_apps", &format!("launch {} ok", exe));
    }
    result > 32
}

/// Native context menu for tray apps that do not expose their own tray menu
/// handler (for example Chromium's dormant status icon or NVIDIA's service
/// icon). Mirrors the action Windows 11's tray menu offers for those icons.
unsafe fn show_fallback_menu(exe: &str, pids: &[u32]) {
    let base = basename_lower(exe);
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let nvidia = base == "nvdisplay.container.exe";
    let label = if nvidia {
        "NVIDIA Control Panel".to_string()
    } else {
        format!("Open {}", display_name("", exe))
    };
    let wlabel = wide(&label);
    AppendMenuW(menu, MF_STRING, 1, wlabel.as_ptr());
    let mut pt: POINT = std::mem::zeroed();
    GetCursorPos(&mut pt);
    let panel = FindWindowW(wide("FerrumTrayManager").as_ptr(), null_mut());
    let owner = if !panel.is_null() && IsWindowVisible(panel) != 0 {
        panel
    } else {
        let desktop = FindWindowW(wide("FerrumDesktop").as_ptr(), null_mut());
        if desktop.is_null() {
            GetForegroundWindow()
        } else {
            desktop
        }
    };
    if owner.is_null() {
        DestroyMenu(menu);
        return;
    }
    SetForegroundWindow(owner);
    let cmd = TrackPopupMenuEx(
        menu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_TOPALIGN,
        pt.x,
        pt.y,
        owner,
        null_mut(),
    );
    PostMessageW(owner, WM_NULL, 0, 0);
    DestroyMenu(menu);
    if cmd == 1 {
        crate::diag::log_line(
            "tray_apps",
            &format!("fallback menu action for {}", exe),
        );
        if nvidia {
            launch_nvidia_control_panel();
        } else if !activate_existing(pids) {
            launch_exe(exe);
        }
    }
}

/// Let the app take the foreground for its own popup/menu before the Ferrum
/// panel hides (Windows only lets the foreground process grant this).
pub fn grant_foreground(exe: &str) {
    unsafe {
        for pid in matching_pids(exe) {
            let _ = AllowSetForegroundWindow(pid);
        }
    }
}

/// Outcome of a tray right-click: whether the FERRUM tray panel should stay
/// open (small popup/menu) and which popup window to watch until it closes.
pub struct RightInvoke {
    pub keep_open: bool,
    pub popup: HWND,
}

impl RightInvoke {
    fn close() -> Self {
        RightInvoke {
            keep_open: false,
            popup: null_mut(),
        }
    }
}

/// Perform the same action Windows 11 performs when its tray icon is clicked:
/// left-click opens/toggles the app's tray UI, right-click opens its tray menu.
pub fn invoke(exe: &str, right_click: bool) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        invoke_inner(exe, right_click)
    }));
}

/// Right-click a tray app and report whether it showed a small popup/menu that
/// the FERRUM tray should stay open behind.
pub fn invoke_right(exe: &str) -> RightInvoke {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        invoke_right_inner(exe)
    }))
    .unwrap_or_else(|_| RightInvoke::close())
}

unsafe fn invoke_right_inner(exe: &str) -> RightInvoke {
    let pids = matching_pids(exe);
    if pids.is_empty() {
        show_fallback_menu(exe, &pids);
        return RightInvoke::close();
    }
    for &pid in &pids {
        let _ = AllowSetForegroundWindow(pid);
    }
    let attempt = {
        let r = try_electron_click(&pids, true);
        if r.handled {
            r
        } else {
            let r = try_winforms_click(&pids, true);
            if r.handled {
                r
            } else {
                let r = try_tauri_click(&pids, true);
                if r.handled {
                    r
                } else {
                    try_chromium_click(&pids, exe, true)
                }
            }
        }
    };
    if attempt.handled {
        if let Some((hwnd, w, h)) = attempt.new_window {
            if is_small_popup(w, h) {
                return RightInvoke {
                    keep_open: true,
                    popup: hwnd,
                };
            }
        }
        return RightInvoke::close();
    }
    show_fallback_menu(exe, &pids);
    RightInvoke::close()
}

unsafe fn invoke_inner(exe: &str, right_click: bool) {
    if right_click {
        let _ = invoke_right_inner(exe);
        return;
    }
    let pids = matching_pids(exe);
    if pids.is_empty() {
        if basename_lower(exe) == "nvdisplay.container.exe" && launch_nvidia_control_panel() {
            return;
        }
        launch_exe(exe);
        return;
    }
    for &pid in &pids {
        let _ = AllowSetForegroundWindow(pid);
    }
    if try_electron_click(&pids, false).handled {
        return;
    }
    if try_winforms_click(&pids, false).handled {
        return;
    }
    if try_tauri_click(&pids, false).handled {
        return;
    }
    if activate_existing(&pids) {
        return;
    }
    if basename_lower(exe) == "nvdisplay.container.exe" && launch_nvidia_control_panel() {
        return;
    }
    launch_exe(exe);
}
