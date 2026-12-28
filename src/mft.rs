//! Fast background file index for native Rust Search.
//!
//! When running elevated, scans NTFS volumes directly via `FSCTL_ENUM_USN_DATA`
//! (zero Windows Search service needed). When running unprivileged, performs a
//! fast breadth-first scan of the user's profile folders (Desktop, Documents,
//! Downloads, Pictures, Music, Videos, and top-level project directories) into
//! an in-memory lowercase-keyed index so queries return in < 1 ms.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

struct IndexEntry {
    name: String,
    key: String,
    path: String,
}

static INDEX: OnceLock<Mutex<Vec<IndexEntry>>> = OnceLock::new();
static BUILDING: AtomicBool = AtomicBool::new(false);
static READY: AtomicBool = AtomicBool::new(false);

const MAX_ENTRIES: usize = 25_000;

fn store() -> &'static Mutex<Vec<IndexEntry>> {
    INDEX.get_or_init(|| Mutex::new(Vec::new()))
}

/// Kick off the background index build once (non-blocking).
/// Tries direct NTFS `FSCTL_ENUM_USN_DATA` on `\\.\C:` when elevated,
/// falling back cleanly to the fast profile-folder breadth-first scan.
pub fn ensure_started() {
    if READY.load(Ordering::Relaxed) || BUILDING.swap(true, Ordering::Relaxed) {
        return;
    }
    std::thread::spawn(|| {
        let mut entries = scan_ntfs_usn("C");
        if entries.is_empty() {
            entries.reserve(2048);
            let mut roots: Vec<PathBuf> = Vec::new();
            if let Ok(profile) = std::env::var("USERPROFILE") {
                let p = PathBuf::from(&profile);
                for sub in [
                    "Desktop",
                    "Documents",
                    "Downloads",
                    "Pictures",
                    "Music",
                    "Videos",
                    "projects",
                    "source",
                ] {
                    let d = p.join(sub);
                    if d.is_dir() {
                        roots.push(d);
                    }
                }
            }
            for root in roots {
                if entries.len() >= MAX_ENTRIES {
                    break;
                }
                walk_dir(&root, 0, 5, &mut entries);
            }
        }
        if let Ok(mut g) = store().lock() {
            *g = entries;
        }
        READY.store(true, Ordering::Relaxed);
        BUILDING.store(false, Ordering::Relaxed);
    });
}

/// Fast direct NTFS USN enumeration (`FSCTL_ENUM_USN_DATA`) when running
/// elevated. Returns an empty Vec cleanly if access is denied.
fn scan_ntfs_usn(drive: &str) -> Vec<IndexEntry> {
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;

    #[repr(C)]
    struct MftEnumDataV0 {
        start_file_reference_number: u64,
        low_usn: i64,
        high_usn: i64,
    }

    const FSCTL_ENUM_USN_DATA: u32 = 0x0009_00B3;
    let vol: Vec<u16> = format!("\\\\.\\{}:", drive)
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut out = Vec::new();
    unsafe {
        let h = CreateFileW(
            vol.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        );
        if h == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut med = MftEnumDataV0 {
            start_file_reference_number: 0,
            low_usn: 0,
            high_usn: i64::MAX,
        };
        let mut buf = vec![0u8; 64 * 1024];
        while out.len() < MAX_ENTRIES {
            let mut returned = 0u32;
            let ok = DeviceIoControl(
                h,
                FSCTL_ENUM_USN_DATA,
                &med as *const _ as *const _,
                std::mem::size_of::<MftEnumDataV0>() as u32,
                buf.as_mut_ptr() as *mut _,
                buf.len() as u32,
                &mut returned,
                std::ptr::null_mut(),
            );
            if ok == 0 || returned <= 8 {
                break;
            }
            med.start_file_reference_number = u64::from_le_bytes(buf[0..8].try_into().unwrap());
            let mut off = 8usize;
            while off + 60 <= returned as usize && out.len() < MAX_ENTRIES {
                let rec_len = u32::from_le_bytes(buf[off..off + 4].try_into().unwrap()) as usize;
                if rec_len < 60 || off + rec_len > returned as usize {
                    break;
                }
                let attrs = u32::from_le_bytes(buf[off + 52..off + 56].try_into().unwrap());
                let name_len = u16::from_le_bytes(buf[off + 56..off + 58].try_into().unwrap()) as usize;
                let name_off = u16::from_le_bytes(buf[off + 58..off + 60].try_into().unwrap()) as usize;
                let is_dir = (attrs & 0x10) != 0;
                if !is_dir && name_len > 0 && off + name_off + name_len <= returned as usize {
                    let u16s: Vec<u16> = buf[off + name_off..off + name_off + name_len]
                        .chunks_exact(2)
                        .map(|c| u16::from_le_bytes([c[0], c[1]]))
                        .collect();
                    let name = String::from_utf16_lossy(&u16s);
                    if !name.starts_with('$') && !name.is_empty() {
                        out.push(IndexEntry {
                            key: name.to_lowercase(),
                            path: format!("{}:\\{}", drive, name),
                            name,
                        });
                    }
                }
                off += rec_len;
            }
        }
        CloseHandle(h);
    }
    out
}

fn should_skip_dir(name: &str) -> bool {
    matches!(
        name,
        "node_modules"
            | ".git"
            | "target"
            | "dist"
            | "build"
            | ".next"
            | "__pycache__"
            | ".venv"
            | "venv"
            | "AppData"
            | ".cargo"
            | ".rustup"
    )
}

fn walk_dir(dir: &Path, depth: usize, max_depth: usize, out: &mut Vec<IndexEntry>) {
    if depth > max_depth || out.len() >= MAX_ENTRIES {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for ent in rd.flatten() {
        if out.len() >= MAX_ENTRIES {
            return;
        }
        let path = ent.path();
        let name = ent.file_name().to_string_lossy().to_string();
        if name.starts_with('.') && name.len() > 1 {
            continue;
        }
        if let Ok(ft) = ent.file_type() {
            if ft.is_dir() {
                if !should_skip_dir(&name) {
                    walk_dir(&path, depth + 1, max_depth, out);
                }
            } else if ft.is_file() {
                out.push(IndexEntry {
                    key: name.to_lowercase(),
                    name,
                    path: path.to_string_lossy().to_string(),
                });
            }
        }
    }
}

/// Instant substring search over the in-memory index (< 1 ms).
/// Returns `(file_name, full_path)` tuples ordered prefix-first.
pub fn query(q: &str, limit: usize) -> Vec<(String, String)> {
    ensure_started();
    let needle = q.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let Ok(g) = store().lock() else {
        return Vec::new();
    };
    let mut prefix: Vec<(String, String)> = Vec::new();
    let mut substr: Vec<(String, String)> = Vec::new();
    for e in g.iter() {
        if e.key.starts_with(&needle) {
            prefix.push((e.name.clone(), e.path.clone()));
            if prefix.len() >= limit {
                return prefix;
            }
        } else if substr.len() < limit && e.key.contains(&needle) {
            substr.push((e.name.clone(), e.path.clone()));
        }
    }
    prefix.extend(substr.into_iter().take(limit - prefix.len()));
    prefix
}
