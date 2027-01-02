//! Shell diagnostics: a small lifecycle log and a top-level unhandled
//! exception filter so a sudden disappearance of the taskbar leaves evidence
//! behind instead of vanishing silently.

use std::io::Write;
use std::path::PathBuf;

use windows_sys::Win32::Foundation::SYSTEMTIME;
use windows_sys::Win32::System::Diagnostics::Debug::{
    SetUnhandledExceptionFilter, EXCEPTION_POINTERS,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

/// Local wall-clock timestamp for log lines.
pub fn timestamp() -> String {
    stamp()
}

fn stamp() -> String {
    unsafe {
        let mut st: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut st);
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
            st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds
        )
    }
}

fn append(name: &str, line: &str) {
    let path: PathBuf = std::env::temp_dir().join(name);
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > 256 * 1024 {
            let _ = std::fs::write(&path, b"");
        }
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(f, "{} [pid {}] {}", stamp(), std::process::id(), line);
    }
}

/// Append one timestamped line to `%TEMP%\ferrum-life.log`.
pub fn log_line(tag: &str, msg: &str) {
    append("ferrum-life.log", &format!("[{}] {}", tag, msg));
}

/// Append one timestamped line to `%TEMP%\ferrum-fault.log`.
pub fn log_fault(msg: &str) {
    append("ferrum-fault.log", &format!("FAULT {}", msg));
}

/// Describe the module that contains `addr` as `name.dll+0xoffset`.
unsafe fn module_label(addr: usize) -> String {
    let mut hmod = std::ptr::null_mut();
    let ok = GetModuleHandleExW(
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        addr as *const u16,
        &mut hmod,
    );
    if ok == 0 || hmod.is_null() {
        return "unknown".to_string();
    }
    let mut buf = [0u16; 512];
    let len = GetModuleFileNameW(hmod, buf.as_mut_ptr(), buf.len() as u32) as usize;
    let full = String::from_utf16_lossy(&buf[..len.min(buf.len())]);
    let name = full
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(&full)
        .to_string();
    let offset = addr.wrapping_sub(hmod as usize);
    format!("{}+0x{:X}", name, offset)
}

unsafe extern "system" fn fault_filter(info: *const EXCEPTION_POINTERS) -> i32 {
    let mut detail = "unhandled exception".to_string();
    if !info.is_null() {
        let rec = (*info).ExceptionRecord;
        if !rec.is_null() {
            let code = (*rec).ExceptionCode as u32;
            let addr = (*rec).ExceptionAddress as usize;
            detail = format!(
                "code=0x{:08X} addr=0x{:016X} at {}",
                code,
                addr,
                module_label(addr)
            );
            let params = (*rec).NumberParameters.min(15) as usize;
            if params > 0 {
                let mut parts = Vec::new();
                for i in 0..params {
                    parts.push(format!("0x{:X}", (*rec).ExceptionInformation[i]));
                }
                detail.push_str(&format!(" info=[{}]", parts.join(", ")));
            }
        }
    }
    log_fault(&detail);
    0
}

/// Install the unhandled exception filter. Call once on the main thread.
pub fn install() {
    unsafe {
        SetUnhandledExceptionFilter(Some(fault_filter));
    }
}
