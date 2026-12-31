//! Application icons.
//!
//! The bar draws its icons itself instead of leaning on `DrawIconEx`: the
//! executable's largest icon resource is decoded to premultiplied pixels and
//! resampled with an area-averaging filter to the exact physical pixel size
//! the bar needs. That keeps icons sharp at every DPI and avoids the blocky
//! 16 px -> 24 px stretch that `ExtractIconExW` + `DrawIconEx` produces.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use std::cell::Cell;
use windows_sys::core::{BOOL, HRESULT, PCWSTR, GUID};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::util::wide;

thread_local! {
    /// Icons are decoded once per executable and shared between pins and
    /// running windows.
    static CACHE: RefCell<HashMap<String, Option<Rc<AppIcon>>>> = RefCell::new(HashMap::new());
}

/// Decoded icon at its native resolution, plus resampled copies per target
/// size in physical pixels.
pub struct AppIcon {
    width: usize,
    height: usize,
    /// Premultiplied BGRA, top-down, `width * height * 4` bytes.
    pixels: Vec<u8>,
    cache: RefCell<Vec<(i32, Rc<Vec<u8>>)>>,
}

impl AppIcon {
    /// The icon resampled to `size` x `size` physical pixels (cached).
    pub fn bitmap(&self, size: i32) -> Rc<Vec<u8>> {
        let size = size.max(1);
        if let Some((_, hit)) = self.cache.borrow().iter().find(|(s, _)| *s == size) {
            return hit.clone();
        }
        let data = Rc::new(resize(
            &self.pixels,
            self.width,
            self.height,
            size as usize,
            size as usize,
        ));
        let mut cache = self.cache.borrow_mut();
        if cache.len() >= 4 {
            cache.remove(0);
        }
        cache.push((size, data.clone()));
        data
    }

    /// Wrap already-premultiplied BGRA pixels, such as an icon cropped from
    /// the shell's rendered tray flyout. Downscales oversized (> 64 px)
    /// icons so cached Start/taskbar art stays compact in RAM.
    pub fn from_premultiplied(width: usize, height: usize, pixels: Vec<u8>) -> Rc<AppIcon> {
        let (w, h, px) = if width > 128 || height > 128 {
            (128, 128, resize(&pixels, width, height, 128, 128))
        } else {
            (width, height, pixels)
        };
        Rc::new(AppIcon {
            width: w,
            height: h,
            pixels: px,
            cache: RefCell::new(Vec::new()),
        })
    }

    /// Icon of an executable on disk, picked by its path (cached).
    pub fn for_exe(path: &str) -> Option<Rc<AppIcon>> {
        if path.is_empty() {
            return None;
        }
        let key = path.to_lowercase();
        if let Some(hit) = CACHE.with(|c| c.borrow().get(&key).cloned()) {
            return hit;
        }
        let icon = unsafe { load_exe(path) };
        CACHE.with(|c| {
            c.borrow_mut().insert(key, icon.clone());
        });
        icon
    }

    /// Icon of a shell item such as a Start Menu shortcut, asked from the
    /// shell so .lnk and .url files resolve to their target's icon (cached).
    pub fn for_shell_path(path: &str) -> Option<Rc<AppIcon>> {
        if path.is_empty() {
            return None;
        }
        let key = format!("shell:{}", path.to_lowercase());
        if let Some(hit) = CACHE.with(|c| c.borrow().get(&key).cloned()) {
            return hit;
        }
        let icon = unsafe {
            // Resolve .lnk files to their target or custom icon so the icon is
            // the app's own, without the shortcut-arrow overlay the shell adds
            // to links.
            let mut resolved = None;
            if path.to_lowercase().ends_with(".lnk") {
                if let Some(lnk) = resolve_lnk(path) {
                    // Prefer the shortcut's explicit icon resource (often 256 px
                    // inside the exe/dll/ico) so Start menu icons are razor-sharp
                    // and free of the shell's shortcut-arrow overlay.
                    if !lnk.icon_path.is_empty() {
                        let icon_path = expand_env(&lnk.icon_path);
                        let low_icon = icon_path.to_lowercase();
                        if low_icon.ends_with(".exe") || low_icon.ends_with(".dll") {
                            resolved = AppIcon::for_icon_resource(&icon_path, lnk.icon_index)
                                .or_else(|| load_exe(&icon_path));
                        } else {
                            resolved = AppIcon::for_icon_resource(&icon_path, lnk.icon_index)
                                .or_else(|| load_shell(&icon_path));
                        }
                    }
                    // Next, extract the target executable's largest native icon
                    // (up to 256 px) instead of SHGetFileInfoW's 32 px icon.
                    if resolved.is_none() && !lnk.target.is_empty() {
                        let low_tgt = lnk.target.to_lowercase();
                        if low_tgt.ends_with(".exe") {
                            resolved = load_exe(&lnk.target);
                        }
                        if resolved.is_none() {
                            resolved = load_shell(&lnk.target);
                        }
                    }
                }
            }
            resolved.or_else(|| load_shell(path))
        };
        CACHE.with(|c| {
            c.borrow_mut().insert(key, icon.clone());
        });
        icon
    }

    /// Icon from a specific resource index inside a library or executable,
    /// as referenced by a shortcut's icon location (cached).
    pub fn for_icon_resource(path: &str, index: i32) -> Option<Rc<AppIcon>> {
        if path.is_empty() {
            return None;
        }
        let key = format!("res:{}#{}", path.to_lowercase(), index);
        if let Some(hit) = CACHE.with(|c| c.borrow().get(&key).cloned()) {
            return hit;
        }
        // Extract true HD 256px icon resource first, falling back to 48px.
        let wpath = wide(path);
        let icon = unsafe {
            extract_at(&wpath, index, 256)
                .or_else(|| extract_at(&wpath, index, 128))
                .or_else(|| extract_at(&wpath, index, 64))
                .or_else(|| extract_at(&wpath, index, 48))
                .map(Rc::new)
        };
        CACHE.with(|c| {
            c.borrow_mut().insert(key, icon.clone());
        });
        icon
    }

    /// Fallback for a window whose executable has no icon resource: use the
    /// icon the window itself advertises.
    pub unsafe fn from_window(hwnd: HWND) -> Option<Rc<AppIcon>> {
        let mut hicon =
            SendMessageW(hwnd, WM_GETICON, ICON_BIG as WPARAM, 0 as LPARAM) as HICON;
        if hicon.is_null() {
            hicon = SendMessageW(hwnd, WM_GETICON, ICON_SMALL2 as WPARAM, 0 as LPARAM) as HICON;
        }
        if hicon.is_null() {
            hicon = GetClassLongW(hwnd, GCLP_HICONSM) as usize as HICON;
        }
        if hicon.is_null() {
            return None;
        }
        // The icon belongs to the window; decode only, never destroy.
        decode_icon(hicon).map(Rc::new)
    }
}

unsafe fn load_exe(path: &str) -> Option<Rc<AppIcon>> {
    let wpath = wide(path);

    // 1. Inspect the executable's first icon group to learn which native
    //    resolutions it really ships, then ask for exactly the largest one so
    //    Windows never hands back a stretched resource.
    if let Some(size) = native_icon_size(&wpath) {
        if let Some(icon) = extract_at(&wpath, 0, size) {
            return Some(Rc::new(icon));
        }
    }

    // 2. Let Windows pick the best match.
    if let Some(icon) = extract_at(&wpath, 0, 256) {
        return Some(Rc::new(icon));
    }

    // 3. Last resort: the outline-style API used by most shell code.
    let mut large: HICON = std::ptr::null_mut();
    let mut small: HICON = std::ptr::null_mut();
    if ExtractIconExW(wpath.as_ptr(), 0, &mut large, &mut small, 1) > 0 {
        let mut out = None;
        if !large.is_null() {
            out = decode_icon(large).map(Rc::new);
        }
        if out.is_none() && !small.is_null() {
            out = decode_icon(small).map(Rc::new);
        }
        if !large.is_null() {
            DestroyIcon(large);
        }
        if !small.is_null() {
            DestroyIcon(small);
        }
        return out;
    }
    None
}

const CLSID_SHELL_LINK: GUID = GUID {
    data1: 0x00021401,
    data2: 0,
    data3: 0,
    data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
};
const IID_ISHELL_LINKW: GUID = GUID {
    data1: 0x000214F9,
    data2: 0,
    data3: 0,
    data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
};
const IID_IPERSIST_FILE: GUID = GUID {
    data1: 0x0000010b,
    data2: 0,
    data3: 0,
    data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
};

type QueryInterfaceFn =
    unsafe extern "system" fn(*mut core::ffi::c_void, *const GUID, *mut *mut core::ffi::c_void) -> HRESULT;
type ReleaseFn = unsafe extern "system" fn(*mut core::ffi::c_void) -> u32;
type LoadFn = unsafe extern "system" fn(*mut core::ffi::c_void, *const u16, u32) -> HRESULT;
type GetPathFn = unsafe extern "system" fn(
    *mut core::ffi::c_void,
    *mut u16,
    i32,
    *mut core::ffi::c_void,
    u32,
) -> HRESULT;
type GetIconLocationFn =
    unsafe extern "system" fn(*mut core::ffi::c_void, *mut u16, i32, *mut i32) -> HRESULT;

struct LnkInfo {
    target: String,
    icon_path: String,
    icon_index: i32,
}

/// Expand %VAR% references in a shell icon path.
fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(a) = rest.find('%') {
        out.push_str(&rest[..a]);
        let after = &rest[a + 1..];
        if let Some(b) = after.find('%') {
            let name = &after[..b];
            match std::env::var(name) {
                Ok(v) if !v.is_empty() => out.push_str(&v),
                _ => {
                    out.push('%');
                    out.push_str(name);
                    out.push('%');
                }
            }
            rest = &after[b + 1..];
        } else {
            out.push_str(after);
            return out;
        }
    }
    out.push_str(rest);
    out
}

thread_local! {
    static COM_READY: Cell<bool> = Cell::new(false);
}

unsafe fn vtable_entry<T: Copy>(obj: *mut core::ffi::c_void, index: usize) -> T {
    let table = *(obj as *const *const *const core::ffi::c_void);
    let slot = *table.add(index);
    std::mem::transmute_copy::<*const core::ffi::c_void, T>(&slot)
}

/// Target path and icon location of a .lnk shortcut, read through the shell
/// link COM object.
unsafe fn resolve_lnk(path: &str) -> Option<LnkInfo> {
    COM_READY.with(|ready| {
        if !ready.get() {
            ready.set(true);
            let _ = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        }
    });
    let mut link: *mut core::ffi::c_void = std::ptr::null_mut();
    let hr = CoCreateInstance(
        &CLSID_SHELL_LINK,
        std::ptr::null_mut(),
        CLSCTX_INPROC_SERVER,
        &IID_ISHELL_LINKW,
        &mut link,
    );
    if hr != 0 || link.is_null() {
        return None;
    }
    let mut persist: *mut core::ffi::c_void = std::ptr::null_mut();
    let query: QueryInterfaceFn = vtable_entry(link, 0);
    let hr = query(link, &IID_IPERSIST_FILE, &mut persist);
    if hr != 0 || persist.is_null() {
        let release: ReleaseFn = vtable_entry(link, 2);
        release(link);
        return None;
    }
    let wpath = wide(path);
    let load: LoadFn = vtable_entry(persist, 5);
    let mut result = None;
    if load(persist, wpath.as_ptr(), 0) == 0 {
        let mut target = String::new();
        let get_path: GetPathFn = vtable_entry(link, 3);
        let mut buf = [0u16; 1024];
        if get_path(link, buf.as_mut_ptr(), buf.len() as i32, std::ptr::null_mut(), 0) == 0 {
            let len = buf.iter().position(|&c| c == 0).unwrap_or(0);
            if len > 0 {
                target = String::from_utf16_lossy(&buf[..len]);
            }
        }
        let mut icon_path = String::new();
        let mut icon_index = 0i32;
        let get_icon: GetIconLocationFn = vtable_entry(link, 16);
        let mut ibuf = [0u16; 1024];
        if get_icon(link, ibuf.as_mut_ptr(), ibuf.len() as i32, &mut icon_index) == 0 {
            let len = ibuf.iter().position(|&c| c == 0).unwrap_or(0);
            if len > 0 {
                icon_path = String::from_utf16_lossy(&ibuf[..len]);
            }
        }
        if !target.is_empty() || !icon_path.is_empty() {
            result = Some(LnkInfo {
                target,
                icon_path,
                icon_index,
            });
        }
    }
    let release_p: ReleaseFn = vtable_entry(persist, 2);
    release_p(persist);
    let release_l: ReleaseFn = vtable_entry(link, 2);
    release_l(link);
    result
}

unsafe fn load_shell(path: &str) -> Option<Rc<AppIcon>> {
    let wpath = wide(path);
    let mut info: SHFILEINFOW = std::mem::zeroed();
    let res = SHGetFileInfoW(
        wpath.as_ptr(),
        0,
        &mut info,
        std::mem::size_of::<SHFILEINFOW>() as u32,
        SHGFI_ICON | SHGFI_LARGEICON,
    );
    if res == 0 || info.hIcon.is_null() {
        return None;
    }
    let icon = decode_icon(info.hIcon).map(Rc::new);
    DestroyIcon(info.hIcon);
    icon
}

/// Largest icon edge (16/24/32/48/64/256 ...) in the executable's first
/// `RT_GROUP_ICON` resource.
unsafe fn native_icon_size(wpath: &[u16]) -> Option<i32> {
    let hmod = LoadLibraryExW(
        wpath.as_ptr(),
        std::ptr::null_mut(),
        LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_IMAGE_RESOURCE,
    );
    if hmod.is_null() {
        return None;
    }

    let mut names: Vec<usize> = Vec::new();
    EnumResourceNamesW(
        hmod,
        RT_GROUP_ICON,
        Some(enum_group_names),
        &mut names as *mut Vec<usize> as isize,
    );

    let mut best = None;
    if let Some(&name) = names.first() {
        let hrsrc = FindResourceW(hmod, name as PCWSTR, RT_GROUP_ICON);
        if !hrsrc.is_null() {
            let size = SizeofResource(hmod, hrsrc);
            let handle = LoadResource(hmod, hrsrc);
            if !handle.is_null() && size >= 6 {
                let data = LockResource(handle) as *const u8;
                if !data.is_null() {
                    let bytes = std::slice::from_raw_parts(data, size as usize);
                    let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
                    let mut largest = 0i32;
                    for i in 0..count {
                        let off = 6 + i * 14;
                        if off + 14 > bytes.len() {
                            break;
                        }
                        // Width 0 encodes 256 in an icon directory entry.
                        let edge = if bytes[off] == 0 {
                            256
                        } else {
                            bytes[off] as i32
                        };
                        if edge > largest {
                            largest = edge;
                        }
                    }
                    if largest > 0 {
                        best = Some(largest);
                    }
                }
            }
        }
    }

    FreeLibrary(hmod);
    best
}

unsafe extern "system" fn enum_group_names(
    _hmodule: HMODULE,
    _lptype: PCWSTR,
    lpname: PCWSTR,
    lparam: isize,
) -> BOOL {
    if lparam != 0 {
        let names = lparam as *mut Vec<usize>;
        if !names.is_null() {
            (*names).push(lpname as usize);
        }
    }
    1
}

unsafe fn extract_at(wpath: &[u16], index: i32, size: i32) -> Option<AppIcon> {
    let mut hicon: HICON = std::ptr::null_mut();
    let mut id = 0u32;
    let n = PrivateExtractIconsW(
        wpath.as_ptr(),
        index,
        size,
        size,
        &mut hicon,
        &mut id,
        1,
        0,
    );
    if n == 0 || hicon.is_null() {
        return None;
    }
    let decoded = decode_icon(hicon);
    DestroyIcon(hicon);
    decoded
}

/// Turn an `HICON` into premultiplied BGRA pixels. Any bitmaps created by
/// `GetIconInfo` are deleted; the icon handle itself is left to the caller.
unsafe fn decode_icon(hicon: HICON) -> Option<AppIcon> {
    if hicon.is_null() {
        return None;
    }
    let mut info: ICONINFO = std::mem::zeroed();
    if GetIconInfo(hicon, &mut info) == 0 {
        return None;
    }
    let decoded = decode_info(&info);
    if !info.hbmMask.is_null() {
        DeleteObject(info.hbmMask as HGDIOBJ);
    }
    if !info.hbmColor.is_null() {
        DeleteObject(info.hbmColor as HGDIOBJ);
    }
    decoded
}

unsafe fn decode_info(info: &ICONINFO) -> Option<AppIcon> {
    // Monochrome icons expose no colour bitmap; not worth the special case.
    if info.hbmColor.is_null() {
        return None;
    }

    let mut bm: BITMAP = std::mem::zeroed();
    if GetObjectW(
        info.hbmColor as HGDIOBJ,
        std::mem::size_of::<BITMAP>() as i32,
        &mut bm as *mut BITMAP as *mut core::ffi::c_void,
    ) == 0
    {
        return None;
    }
    let w = bm.bmWidth;
    let h = bm.bmHeight.abs();
    if w <= 0 || h <= 0 || w > 1024 || h > 1024 {
        return None;
    }
    let (w, h) = (w as usize, h as usize);

    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = w as i32;
    bmi.bmiHeader.biHeight = -(h as i32); // top-down
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;

    let mut raw = vec![0u8; w * h * 4];
    let dc = GetDC(std::ptr::null_mut());
    if dc.is_null() {
        return None;
    }
    let lines = GetDIBits(
        dc,
        info.hbmColor,
        0,
        h as u32,
        raw.as_mut_ptr() as *mut core::ffi::c_void,
        &mut bmi,
        DIB_RGB_COLORS,
    );
    ReleaseDC(std::ptr::null_mut(), dc);
    if lines == 0 {
        return None;
    }

    let mut pixels = vec![0u8; w * h * 4];
    let has_alpha = raw.chunks_exact(4).any(|p| p[3] != 0);

    if has_alpha {
        for (dst, src) in pixels.chunks_exact_mut(4).zip(raw.chunks_exact(4)) {
            let a = src[3] as u32;
            dst[0] = ((src[0] as u32 * a + 127) / 255) as u8;
            dst[1] = ((src[1] as u32 * a + 127) / 255) as u8;
            dst[2] = ((src[2] as u32 * a + 127) / 255) as u8;
            dst[3] = a as u8;
        }
    } else if !info.hbmMask.is_null() {
        // Legacy icons keep transparency only in the AND mask: a set bit
        // means "leave the destination alone".
        let (mask, stride) = read_mask(info.hbmMask, w, h)?;
        for y in 0..h {
            for x in 0..w {
                let bit = (mask[y * stride + x / 8] >> (7 - (x & 7))) & 1;
                if bit == 0 {
                    let i = (y * w + x) * 4;
                    pixels[i..i + 3].copy_from_slice(&raw[i..i + 3]);
                    pixels[i + 3] = 255;
                }
            }
        }
    } else {
        for (dst, src) in pixels.chunks_exact_mut(4).zip(raw.chunks_exact(4)) {
            dst[0] = src[0];
            dst[1] = src[1];
            dst[2] = src[2];
            dst[3] = 255;
        }
    }

    Some(AppIcon {
        width: w,
        height: h,
        pixels,
        cache: RefCell::new(Vec::new()),
    })
}

/// Read a 1bpp icon mask into a byte buffer.
unsafe fn read_mask(hbm: HBITMAP, w: usize, h: usize) -> Option<(Vec<u8>, usize)> {
    let stride = (w + 31) / 32 * 4;
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = w as i32;
    bmi.bmiHeader.biHeight = -(h as i32);
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 1;
    bmi.bmiHeader.biCompression = BI_RGB;

    let mut buf = vec![0u8; stride * h];
    let dc = GetDC(std::ptr::null_mut());
    if dc.is_null() {
        return None;
    }
    let lines = GetDIBits(
        dc,
        hbm,
        0,
        h as u32,
        buf.as_mut_ptr() as *mut core::ffi::c_void,
        &mut bmi,
        DIB_RGB_COLORS,
    );
    ReleaseDC(std::ptr::null_mut(), dc);
    if lines == 0 {
        None
    } else {
        Some((buf, stride))
    }
}

fn resize(src: &[u8], sw: usize, sh: usize, tw: usize, th: usize) -> Vec<u8> {
    if sw == 0 || sh == 0 || tw == 0 || th == 0 || src.len() < sw * sh * 4 {
        return Vec::new();
    }
    if sw == tw && sh == th {
        return src.to_vec();
    }
    if sw >= tw && sh >= th {
        downscale(src, sw, sh, tw, th)
    } else {
        upscale(src, sw, sh, tw, th)
    }
}

/// Area-averaging downscale: every destination pixel is the exact weighted
/// average of the source pixels it covers. Works on premultiplied pixels, so
/// edges stay clean without halos.
fn downscale(src: &[u8], sw: usize, sh: usize, tw: usize, th: usize) -> Vec<u8> {
    let mut out = vec![0u8; tw * th * 4];
    let x_ratio = sw as f64 / tw as f64;
    let y_ratio = sh as f64 / th as f64;

    for ty in 0..th {
        let y0 = ty as f64 * y_ratio;
        let y1 = (ty + 1) as f64 * y_ratio;
        let sy_start = y0.floor() as usize;
        let sy_end = (y1.ceil() as usize).min(sh);
        for tx in 0..tw {
            let x0 = tx as f64 * x_ratio;
            let x1 = (tx + 1) as f64 * x_ratio;
            let sx_start = x0.floor() as usize;
            let sx_end = (x1.ceil() as usize).min(sw);

            let mut acc = [0f64; 4];
            let mut wsum = 0f64;
            for sy in sy_start..sy_end {
                let wy = (y1.min(sy as f64 + 1.0) - y0.max(sy as f64)).max(0.0);
                if wy <= 0.0 {
                    continue;
                }
                let row = sy * sw * 4;
                for sx in sx_start..sx_end {
                    let wx = (x1.min(sx as f64 + 1.0) - x0.max(sx as f64)).max(0.0);
                    if wx <= 0.0 {
                        continue;
                    }
                    let wgt = wx * wy;
                    let i = row + sx * 4;
                    acc[0] += src[i] as f64 * wgt;
                    acc[1] += src[i + 1] as f64 * wgt;
                    acc[2] += src[i + 2] as f64 * wgt;
                    acc[3] += src[i + 3] as f64 * wgt;
                    wsum += wgt;
                }
            }
            let o = (ty * tw + tx) * 4;
            if wsum > 0.0 {
                for c in 0..4 {
                    out[o + c] = (acc[c] / wsum).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
    out
}

/// Bilinear upscale for icons that are genuinely smaller than the target.
fn upscale(src: &[u8], sw: usize, sh: usize, tw: usize, th: usize) -> Vec<u8> {
    let mut out = vec![0u8; tw * th * 4];
    for ty in 0..th {
        let fy = ((ty as f64 + 0.5) * sh as f64 / th as f64 - 0.5).clamp(0.0, (sh - 1) as f64);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let wy = fy - y0 as f64;
        for tx in 0..tw {
            let fx =
                ((tx as f64 + 0.5) * sw as f64 / tw as f64 - 0.5).clamp(0.0, (sw - 1) as f64);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let wx = fx - x0 as f64;

            let mut acc = [0f64; 4];
            for (sy, ky) in [(y0, 1.0 - wy), (y1, wy)] {
                for (sx, kx) in [(x0, 1.0 - wx), (x1, wx)] {
                    let wgt = kx * ky;
                    let i = (sy * sw + sx) * 4;
                    for c in 0..4 {
                        acc[c] += src[i + c] as f64 * wgt;
                    }
                }
            }
            let o = (ty * tw + tx) * 4;
            for c in 0..4 {
                out[o + c] = acc[c].round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}
