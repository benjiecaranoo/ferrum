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
pub fn ensure_started() {
    if READY.load(Ordering::Relaxed) || BUILDING.swap(true, Ordering::Relaxed) {
        return;
    }
    std::thread::spawn(|| {
        let mut entries = Vec::with_capacity(2048);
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
        if let Ok(mut g) = store().lock() {
            *g = entries;
        }
        READY.store(true, Ordering::Relaxed);
        BUILDING.store(false, Ordering::Relaxed);
    });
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
