//! Global Windows-key handling.
//!
//! A standalone press of the Windows key toggles our own Start menu instead
//! of the shell's, and plain Win+S opens our Search panel.
//!
//! To prevent Windows from ever getting `VK_LWIN`/`VK_RWIN` stuck held down
//! (which turns every subsequent keystroke into a Win+<key> shortcut like
//! Win+E opening File Explorer), we **never swallow the Windows key-up**:
//! instead, we inject a harmless unassigned key (`0xE8`) down+up right before
//! letting the real Windows key-up pass through. That cancels Windows' own
//! Start menu activation while guaranteeing the OS sees the Windows key
//! release cleanly.

use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Posted to the controller window when a standalone Windows-key press ends.
pub const WM_WINKEY: u32 = WM_APP + 0x60;
/// Posted when Win+S (with no other modifier) is pressed: opens our Search.
pub const WM_WINKEY_SEARCH: u32 = WM_APP + 0x61;

/// Virtual-key code of the S key, the one Win shortcut we claim.
const VK_S_CODE: u32 = 0x53;
/// Unassigned virtual key used to suppress the shell's Start activation
/// without swallowing the Windows key-up event.
const VK_DUMMY_MASK: u8 = 0xE8;
/// `KBDLLHOOKSTRUCT::flags` bit indicating a synthetic/injected keystroke.
const LLKHF_INJECTED_FLAG: u32 = 0x10;

static HOOK: AtomicUsize = AtomicUsize::new(0);
static TARGET: AtomicUsize = AtomicUsize::new(0);
/// Virtual-key code of the Windows key currently held, or 0.
static WIN_VK: AtomicU32 = AtomicU32::new(0);
/// Set once another key goes down while the Windows key is held: the press
/// is a Win+<key> shortcut and must be left alone.
static COMBO: AtomicBool = AtomicBool::new(false);
/// Set while a plain Win+S gesture is in progress.
static WIN_S: AtomicBool = AtomicBool::new(false);

fn modifier_held() -> bool {
    unsafe {
        let down = |vk: u16| (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0;
        down(VK_SHIFT) || down(VK_CONTROL) || down(VK_MENU)
    }
}

/// Tap a harmless unassigned key so Windows treats the current Windows-key
/// chord as handled and does NOT open its built-in Start menu on key-up.
unsafe fn mask_win_key() {
    keybd_event(VK_DUMMY_MASK, 0, 0, 0);
    keybd_event(VK_DUMMY_MASK, 0, KEYEVENTF_KEYUP, 0);
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let kb = &*(lparam as *const KBDLLHOOKSTRUCT);
        // Never intercept our own dummy mask key or synthetic key events.
        if (kb.flags & LLKHF_INJECTED_FLAG) != 0 {
            return CallNextHookEx(null_mut(), code, wparam, lparam);
        }

        let msg = wparam as u32;
        let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
        let vk = kb.vkCode;
        let is_win = vk == VK_LWIN as u32 || vk == VK_RWIN as u32;

        if is_win && down {
            // A fresh press starts a new gesture; auto-repeat keeps it.
            if WIN_VK.load(Ordering::Relaxed) == 0 {
                WIN_VK.store(vk, Ordering::Relaxed);
                COMBO.store(false, Ordering::Relaxed);
                WIN_S.store(false, Ordering::Relaxed);
            }
        } else if is_win && up {
            if WIN_VK.load(Ordering::Relaxed) == vk {
                WIN_VK.store(0, Ordering::Relaxed);
                let combo = COMBO.swap(false, Ordering::Relaxed);
                let win_s = WIN_S.swap(false, Ordering::Relaxed);
                let target = TARGET.load(Ordering::Relaxed);
                if win_s {
                    mask_win_key();
                    if target != 0 {
                        PostMessageW(target as HWND, WM_WINKEY_SEARCH, 0, 0);
                    }
                    // Let the real Win key-up pass through so it never sticks.
                    return CallNextHookEx(null_mut(), code, wparam, lparam);
                }
                if !combo && target != 0 {
                    mask_win_key();
                    PostMessageW(target as HWND, WM_WINKEY, 0, 0);
                    // Let the real Win key-up pass through so it never sticks.
                    return CallNextHookEx(null_mut(), code, wparam, lparam);
                }
            }
        } else if down {
            if WIN_VK.load(Ordering::Relaxed) != 0 {
                if vk == VK_S_CODE && WIN_S.load(Ordering::Relaxed) {
                    return 1;
                }
                if vk == VK_S_CODE && !COMBO.load(Ordering::Relaxed) && !modifier_held() {
                    WIN_S.store(true, Ordering::Relaxed);
                    COMBO.store(true, Ordering::Relaxed);
                    return 1;
                }
                COMBO.store(true, Ordering::Relaxed);
            }
        } else if up {
            if vk == VK_S_CODE
                && WIN_S.load(Ordering::Relaxed)
                && WIN_VK.load(Ordering::Relaxed) != 0
            {
                return 1;
            }
        }
    }
    CallNextHookEx(null_mut(), code, wparam, lparam)
}

/// Install the low-level keyboard hook. Must run on the thread that pumps
/// messages, because that is where Windows delivers the hook callbacks.
pub unsafe fn install(controller: HWND) -> bool {
    TARGET.store(controller as usize, Ordering::Relaxed);
    let hook = SetWindowsHookExW(
        WH_KEYBOARD_LL,
        Some(hook_proc),
        GetModuleHandleW(null_mut()),
        0,
    );
    if hook.is_null() {
        return false;
    }
    HOOK.store(hook as usize, Ordering::Relaxed);
    true
}

pub unsafe fn uninstall() {
    TARGET.store(0, Ordering::Relaxed);
    let held = WIN_VK.swap(0, Ordering::Relaxed);
    if held != 0 {
        keybd_event(held as u8, 0, KEYEVENTF_KEYUP, 0);
    }
    let hook = HOOK.swap(0, Ordering::Relaxed);
    if hook != 0 {
        UnhookWindowsHookEx(hook as HHOOK);
    }
}
