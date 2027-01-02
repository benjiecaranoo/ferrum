//! Live Windows 11 tray apps shown directly on the Ferrum taskbar tray.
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

use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::*;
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

struct FindCtx {
    target: String,
    found: HWND,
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

unsafe extern "system" fn find_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &mut *(lparam as *mut FindCtx);
    if IsWindowVisible(hwnd) == 0 || GetWindowTextLengthW(hwnd) == 0 {
        return 1;
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid != 0 {
        if let Some(path) = process_path(pid) {
            if path.to_ascii_lowercase() == ctx.target {
                ctx.found = hwnd;
                return 0;
            }
        }
    }
    1
}

/// Focus the app's existing window, or ask the tray app to show itself / start.
pub fn open(exe: &str) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        open_inner(exe)
    }));
}

unsafe fn open_inner(exe: &str) {
    let mut ctx = FindCtx {
        target: exe.trim().to_ascii_lowercase(),
        found: null_mut(),
    };
    EnumWindows(Some(find_window_proc), &mut ctx as *mut FindCtx as LPARAM);
    if !ctx.found.is_null() {
        if IsIconic(ctx.found) != 0 {
            ShowWindow(ctx.found, SW_RESTORE);
        } else {
            ShowWindow(ctx.found, SW_SHOW);
        }
        SetForegroundWindow(ctx.found);
        crate::diag::log_line(
            "tray_apps",
            &format!("focus {} hwnd={:?}", exe, ctx.found),
        );
        return;
    }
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
}
