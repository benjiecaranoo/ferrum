//! Global Windows-key handling.
//!
//! A standalone press of the Windows key toggles our own Start menu instead
//! of the shell's, and plain Win+S opens our Search panel.
//!
//! Physical `VK_LWIN` / `VK_RWIN` keys are **extended** keys on Windows. To
//! cancel the built-in Start menu without ever leaving the Windows key stuck
//! held down:
//! 1. Clear `WIN_VK` to 0 so the hook lets the synthetic release pass through.
//! 2. Inject a harmless unassigned key (`0xE8`) down+up followed by the
//!    matching `KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP` release for `vk`
//!    (using the real hardware scan code).
//! 3. Swallow the raw `vk` key-up (`return 1`) so it cannot race `0xE8`.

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
/// Posted when Win+E (with no other modifier) is pressed: opens WinRust Explorer.
pub const WM_WINKEY_EXPLORER: u32 = WM_APP + 0x62;
/// Posted when Win+D (with no other modifier) is pressed: shows Desktop.
pub const WM_WINKEY_DESKTOP: u32 = WM_APP + 0x63;
/// Posted when Win+Shift+S is pressed: opens native Ferrum Snip overlay.
pub const WM_WINKEY_SNIP: u32 = WM_APP + 0x64;

/// Virtual-key code of the S key, a Win shortcut we claim.
const VK_S_CODE: u32 = 0x53;
/// Virtual-key code of the E key, claimed for Ferrum Files.
const VK_E_CODE: u32 = 0x45;
/// Virtual-key code of the D key, claimed for Show Desktop.
const VK_D_CODE: u32 = 0x44;
/// Unassigned virtual key used to suppress the shell's Start activation.
const VK_DUMMY_MASK: u8 = 0xE8;

static HOOK: AtomicUsize = AtomicUsize::new(0);
static TARGET: AtomicUsize = AtomicUsize::new(0);
/// Virtual-key code of the Windows key currently held, or 0.
static WIN_VK: AtomicU32 = AtomicU32::new(0);
/// Set once another key goes down while the Windows key is held: the press
/// is a Win+<key> shortcut and must be left alone.
static COMBO: AtomicBool = AtomicBool::new(false);
/// Set while a plain Win+S gesture is in progress.
static WIN_S: AtomicBool = AtomicBool::new(false);
/// Set while a plain Win+E gesture is in progress.
static WIN_E: AtomicBool = AtomicBool::new(false);
/// Set while a plain Win+D gesture is in progress.
static WIN_D: AtomicBool = AtomicBool::new(false);
/// Set while a Win+Shift+S gesture is in progress.
static WIN_SNIP: AtomicBool = AtomicBool::new(false);
/// Tracked directly in the hook so `Win+Shift+S` works regardless of key order
/// or `GetAsyncKeyState` timing.
static SHIFT_HELD: AtomicBool = AtomicBool::new(false);

fn shift_only_held() -> bool {
    unsafe {
        let down = |vk: u16| (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0;
        let shift = SHIFT_HELD.load(Ordering::Relaxed)
            || down(VK_LSHIFT)
            || down(VK_RSHIFT)
            || down(VK_SHIFT);
        shift && !down(VK_CONTROL) && !down(VK_MENU)
    }
}

fn modifier_held() -> bool {
    unsafe {
        let down = |vk: u16| (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0;
        down(VK_SHIFT) || down(VK_CONTROL) || down(VK_MENU)
    }
}

/// Cancel built-in Start and release the extended Windows key cleanly.
unsafe fn release_win_masked(vk: u32, scan: u32) {
    keybd_event(VK_DUMMY_MASK, 0, 0, 0);
    keybd_event(VK_DUMMY_MASK, 0, KEYEVENTF_KEYUP, 0);
    keybd_event(
        vk as u8,
        scan as u8,
        KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP,
        0,
    );
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let kb = &*(lparam as *const KBDLLHOOKSTRUCT);
        let vk = kb.vkCode;
        // Always ignore our own dummy mask key so it never triggers COMBO.
        if vk == VK_DUMMY_MASK as u32 {
            return CallNextHookEx(null_mut(), code, wparam, lparam);
        }

        let msg = wparam as u32;
        let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
        let is_win = vk == VK_LWIN as u32 || vk == VK_RWIN as u32;
        let is_shift = vk == VK_LSHIFT as u32 || vk == VK_RSHIFT as u32 || vk == VK_SHIFT as u32;

        if is_shift {
            SHIFT_HELD.store(down, Ordering::Relaxed);
        }

        if is_win && down {
            // Only keep the gesture if the same Win key is auto-repeating.
            if WIN_VK.load(Ordering::Relaxed) != vk {
                WIN_VK.store(vk, Ordering::Relaxed);
                COMBO.store(false, Ordering::Relaxed);
                WIN_S.store(false, Ordering::Relaxed);
                WIN_E.store(false, Ordering::Relaxed);
                WIN_D.store(false, Ordering::Relaxed);
                WIN_SNIP.store(false, Ordering::Relaxed);
            }
        } else if is_win && up {
            if WIN_VK.load(Ordering::Relaxed) == vk {
                // Clear WIN_VK first so the synthetic key-up passes through.
                WIN_VK.store(0, Ordering::Relaxed);
                let combo = COMBO.swap(false, Ordering::Relaxed);
                let win_s = WIN_S.swap(false, Ordering::Relaxed);
                let win_e = WIN_E.swap(false, Ordering::Relaxed);
                let win_d = WIN_D.swap(false, Ordering::Relaxed);
                let win_snip = WIN_SNIP.swap(false, Ordering::Relaxed);
                let target = TARGET.load(Ordering::Relaxed);
                if win_snip {
                    release_win_masked(vk, kb.scanCode);
                    return 1;
                }
                if win_s {
                    release_win_masked(vk, kb.scanCode);
                    if target != 0 {
                        PostMessageW(target as HWND, WM_WINKEY_SEARCH, 0, 0);
                    }
                    return 1;
                }
                if win_e {
                    release_win_masked(vk, kb.scanCode);
                    if target != 0 {
                        PostMessageW(target as HWND, WM_WINKEY_EXPLORER, 0, 0);
                    }
                    return 1;
                }
                if win_d {
                    release_win_masked(vk, kb.scanCode);
                    if target != 0 {
                        PostMessageW(target as HWND, WM_WINKEY_DESKTOP, 0, 0);
                    }
                    return 1;
                }
                if !combo && target != 0 {
                    release_win_masked(vk, kb.scanCode);
                    PostMessageW(target as HWND, WM_WINKEY, 0, 0);
                    return 1;
                }
            }
        } else if down {
            if WIN_VK.load(Ordering::Relaxed) != 0 {
                if (vk == VK_S_CODE && (WIN_S.load(Ordering::Relaxed) || WIN_SNIP.load(Ordering::Relaxed)))
                    || (vk == VK_E_CODE && WIN_E.load(Ordering::Relaxed))
                    || (vk == VK_D_CODE && WIN_D.load(Ordering::Relaxed))
                {
                    return 1;
                }
                // Let Shift stay neutral so Win+Shift+S isn't poisoned before S arrives.
                if vk == VK_LSHIFT as u32 || vk == VK_RSHIFT as u32 || vk == VK_SHIFT as u32 {
                    return CallNextHookEx(null_mut(), code, wparam, lparam);
                }
                if vk == VK_S_CODE && !COMBO.load(Ordering::Relaxed) && shift_only_held() {
                    WIN_SNIP.store(true, Ordering::Relaxed);
                    COMBO.store(true, Ordering::Relaxed);
                    let target = TARGET.load(Ordering::Relaxed);
                    if target != 0 {
                        PostMessageW(target as HWND, WM_WINKEY_SNIP, 0, 0);
                    }
                    return 1;
                }
                if vk == VK_S_CODE && !COMBO.load(Ordering::Relaxed) && !modifier_held() {
                    WIN_S.store(true, Ordering::Relaxed);
                    COMBO.store(true, Ordering::Relaxed);
                    return 1;
                }
                if vk == VK_E_CODE && !COMBO.load(Ordering::Relaxed) && !modifier_held() {
                    WIN_E.store(true, Ordering::Relaxed);
                    COMBO.store(true, Ordering::Relaxed);
                    return 1;
                }
                if vk == VK_D_CODE && !COMBO.load(Ordering::Relaxed) && !modifier_held() {
                    WIN_D.store(true, Ordering::Relaxed);
                    COMBO.store(true, Ordering::Relaxed);
                    return 1;
                }
                COMBO.store(true, Ordering::Relaxed);
            }
        } else if up {
            if ((vk == VK_S_CODE && (WIN_S.load(Ordering::Relaxed) || WIN_SNIP.load(Ordering::Relaxed)))
                || (vk == VK_E_CODE && WIN_E.load(Ordering::Relaxed))
                || (vk == VK_D_CODE && WIN_D.load(Ordering::Relaxed)))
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
        keybd_event(held as u8, 0, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP, 0);
    }
    let hook = HOOK.swap(0, Ordering::Relaxed);
    if hook != 0 {
        UnhookWindowsHookEx(hook as HHOOK);
    }
}
