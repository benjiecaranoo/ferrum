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
/// Posted when Win+A is pressed: opens our Quick Settings flyout.
pub const WM_WINKEY_QUICK: u32 = WM_APP + 0x65;
/// Posted when Win+N is pressed: opens our Notification Center flyout.
pub const WM_WINKEY_NOTIF: u32 = WM_APP + 0x66;
/// Posted when Win+Z is pressed: opens our Snap Layouts popup.
pub const WM_WINKEY_SNAP: u32 = WM_APP + 0x67;
/// Posted when Win+Left/Right/Up/Down is pressed: instant window snap.
pub const WM_WINKEY_SNAP_LEFT: u32 = WM_APP + 0x68;
pub const WM_WINKEY_SNAP_RIGHT: u32 = WM_APP + 0x69;
pub const WM_WINKEY_SNAP_UP: u32 = WM_APP + 0x6A;
pub const WM_WINKEY_SNAP_DOWN: u32 = WM_APP + 0x6B;
/// Posted when Win+I is pressed: opens Ferrum Settings.
pub const WM_WINKEY_SETTINGS: u32 = WM_APP + 0x6C;
/// Posted when Win+Tab is pressed: toggles Task View.
pub const WM_WINKEY_TASKVIEW: u32 = WM_APP + 0x6D;
/// Posted when Win+R is pressed: opens Ferrum Run dialog.
pub const WM_WINKEY_RUN: u32 = WM_APP + 0x6E;
/// Posted when Win+V is pressed: opens Ferrum Clipboard History.
pub const WM_WINKEY_CLIP: u32 = WM_APP + 0x6F;
/// Posted when Win+X is pressed: opens Windows 11 Power User menu.
pub const WM_WINKEY_WINX: u32 = WM_APP + 0x73;
/// Posted when Win+. is pressed: opens Ferrum Emoji Picker.
pub const WM_WINKEY_EMOJI: u32 = WM_APP + 0x74;
/// Posted on Win+Ctrl+D / Win+Ctrl+Left / Win+Ctrl+Right for Virtual Desktops.
pub const WM_WINKEY_VDESK_NEW: u32 = WM_APP + 0x75;
pub const WM_WINKEY_VDESK_PREV: u32 = WM_APP + 0x76;
pub const WM_WINKEY_VDESK_NEXT: u32 = WM_APP + 0x77;
pub const WM_WINKEY_QUAKE: u32 = WM_APP + 0x82;
pub const WM_WINKEY_SHELF: u32 = WM_APP + 0x83;
/// Posted on Alt+Tab / Alt+Shift+Tab / Alt release / Esc for custom switcher.
pub const WM_ALTTAB_STEP: u32 = WM_APP + 0x78;
pub const WM_ALTTAB_COMMIT: u32 = WM_APP + 0x79;
pub const WM_ALTTAB_CANCEL: u32 = WM_APP + 0x7A;
pub const WM_ALTTAB_JUMP: u32 = WM_APP + 0x84;
pub const WM_ALTTAB_CLOSE: u32 = WM_APP + 0x85;

/// Virtual-key code of the S key, a Win shortcut we claim.
const VK_S_CODE: u32 = 0x53;
/// Virtual-key code of the E key, claimed for Ferrum Files.
const VK_E_CODE: u32 = 0x45;
/// Virtual-key code of the D key, claimed for Show Desktop.
const VK_D_CODE: u32 = 0x44;
/// Virtual-key code of the A key, claimed for Quick Settings.
const VK_A_CODE: u32 = 0x41;
/// Virtual-key code of the N key, claimed for the Notification Center.
const VK_N_CODE: u32 = 0x4E;
/// Virtual-key code of the Z key, claimed for Snap Layouts.
const VK_Z_CODE: u32 = 0x5A;
/// Virtual-key code of the I key, claimed for Ferrum Settings.
const VK_I_CODE: u32 = 0x49;
/// Virtual-key code of the Tab key, claimed for Task View.
const VK_TAB_CODE: u32 = 0x09;
/// Virtual-key codes for Win+R (Run), Win+V (Clipboard), Win+X (Power User).
const VK_R_CODE: u32 = 0x52;
const VK_V_CODE: u32 = 0x56;
const VK_X_CODE: u32 = 0x58;
const VK_PERIOD_CODE: u32 = 0xBE;
/// Arrow virtual-key codes, claimed for Win+Arrow window tiling.
const VK_LEFT_CODE: u32 = 0x25;
const VK_UP_CODE: u32 = 0x26;
const VK_RIGHT_CODE: u32 = 0x27;
const VK_DOWN_CODE: u32 = 0x28;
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
/// Set while a plain Win+A gesture is in progress.
static WIN_A: AtomicBool = AtomicBool::new(false);
/// Set while a plain Win+N gesture is in progress.
static WIN_N: AtomicBool = AtomicBool::new(false);
/// Set while a plain Win+Z gesture is in progress.
static WIN_Z: AtomicBool = AtomicBool::new(false);
/// Set while a plain Win+I gesture is in progress.
static WIN_I: AtomicBool = AtomicBool::new(false);
/// Set while a plain Win+Tab gesture is in progress.
static WIN_TAB: AtomicBool = AtomicBool::new(false);
static WIN_R: AtomicBool = AtomicBool::new(false);
static WIN_V: AtomicBool = AtomicBool::new(false);
static WIN_X: AtomicBool = AtomicBool::new(false);
static WIN_PERIOD: AtomicBool = AtomicBool::new(false);
/// Tracked directly in the hook so `Win+Shift+S` works regardless of key order
/// or `GetAsyncKeyState` timing.
static SHIFT_HELD: AtomicBool = AtomicBool::new(false);
static ALTTAB_ACTIVE: AtomicBool = AtomicBool::new(false);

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

fn ctrl_only_held() -> bool {
    unsafe {
        let down = |vk: u16| (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0;
        let ctrl = down(VK_LCONTROL) || down(VK_RCONTROL) || down(VK_CONTROL);
        ctrl && !down(VK_SHIFT) && !down(VK_MENU)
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
        // Always ignore our own dummy mask key and injected keystrokes (such
        // as our synthetic Win+N when harvesting the shell's Notification
        // Center) so the hook never swallows them or toggles our own flyout.
        if vk == VK_DUMMY_MASK as u32 || (kb.flags & LLKHF_INJECTED) != 0 {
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

        // Custom Alt+Tab window switcher
        let is_alt = vk == VK_LMENU as u32 || vk == VK_RMENU as u32 || vk == VK_MENU as u32;
        if is_alt && up && ALTTAB_ACTIVE.swap(false, Ordering::Relaxed) {
            let target = TARGET.load(Ordering::Relaxed);
            if target != 0 {
                PostMessageW(target as HWND, WM_ALTTAB_COMMIT, 0, 0);
            }
        }
        if ALTTAB_ACTIVE.load(Ordering::Relaxed) && down && vk == VK_ESCAPE as u32 {
            ALTTAB_ACTIVE.store(false, Ordering::Relaxed);
            let target = TARGET.load(Ordering::Relaxed);
            if target != 0 {
                PostMessageW(target as HWND, WM_ALTTAB_CANCEL, 0, 0);
            }
            return 1;
        }
        // Quick-jump [1..9] and [Del] close while Alt+Tab switcher is active
        if ALTTAB_ACTIVE.load(Ordering::Relaxed) && down {
            if (b'1' as u32..=b'9' as u32).contains(&vk) {
                ALTTAB_ACTIVE.store(false, Ordering::Relaxed);
                let idx = (vk - b'1' as u32) as usize;
                let target = TARGET.load(Ordering::Relaxed);
                if target != 0 {
                    PostMessageW(target as HWND, WM_ALTTAB_JUMP, idx, 0);
                }
                return 1;
            }
            if vk == VK_DELETE as u32 {
                let target = TARGET.load(Ordering::Relaxed);
                if target != 0 {
                    PostMessageW(target as HWND, WM_ALTTAB_CLOSE, 0, 0);
                }
                return 1;
            }
            if vk == VK_RETURN as u32 {
                ALTTAB_ACTIVE.store(false, Ordering::Relaxed);
                let target = TARGET.load(Ordering::Relaxed);
                if target != 0 {
                    PostMessageW(target as HWND, WM_ALTTAB_COMMIT, 0, 0);
                }
                return 1;
            }
        }
        if down && vk == VK_TAB_CODE && WIN_VK.load(Ordering::Relaxed) == 0 {
            let alt_down = (kb.flags & LLKHF_ALTDOWN) != 0;
            let ctrl_down = (GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0;
            if alt_down && !ctrl_down {
                ALTTAB_ACTIVE.store(true, Ordering::Relaxed);
                let shift = SHIFT_HELD.load(Ordering::Relaxed)
                    || (GetAsyncKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0;
                let target = TARGET.load(Ordering::Relaxed);
                if target != 0 {
                    PostMessageW(target as HWND, WM_ALTTAB_STEP, if shift { 1 } else { 0 }, 0);
                }
                return 1;
            }
        }
        // Ctrl + ~ (VK_OEM_3 = 0xC0) toggles Lumina Quake Drop-Down Terminal
        if down && vk == 0xC0 && WIN_VK.load(Ordering::Relaxed) == 0 {
            let alt_down = (kb.flags & LLKHF_ALTDOWN) != 0;
            let ctrl_down = (GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0;
            if ctrl_down && !alt_down {
                let target = TARGET.load(Ordering::Relaxed);
                if target != 0 {
                    PostMessageW(target as HWND, WM_WINKEY_QUAKE, 0, 0);
                }
                return 1;
            }
        }
        // Ctrl + Shift + D toggles Lumina right-edge Drop Shelf
        if down && vk == VK_D_CODE && WIN_VK.load(Ordering::Relaxed) == 0 {
            let alt_down = (kb.flags & LLKHF_ALTDOWN) != 0;
            let ctrl_down = (GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0;
            let shift_down = SHIFT_HELD.load(Ordering::Relaxed)
                || (GetAsyncKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0;
            if ctrl_down && shift_down && !alt_down {
                let target = TARGET.load(Ordering::Relaxed);
                if target != 0 {
                    PostMessageW(target as HWND, WM_WINKEY_SHELF, 0, 0);
                }
                return 1;
            }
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
                WIN_A.store(false, Ordering::Relaxed);
                WIN_N.store(false, Ordering::Relaxed);
                WIN_Z.store(false, Ordering::Relaxed);
                WIN_I.store(false, Ordering::Relaxed);
                WIN_TAB.store(false, Ordering::Relaxed);
                WIN_R.store(false, Ordering::Relaxed);
                WIN_V.store(false, Ordering::Relaxed);
                WIN_X.store(false, Ordering::Relaxed);
                WIN_PERIOD.store(false, Ordering::Relaxed);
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
                let win_a = WIN_A.swap(false, Ordering::Relaxed);
                let win_n = WIN_N.swap(false, Ordering::Relaxed);
                let win_z = WIN_Z.swap(false, Ordering::Relaxed);
                let win_i = WIN_I.swap(false, Ordering::Relaxed);
                let win_tab = WIN_TAB.swap(false, Ordering::Relaxed);
                let win_r = WIN_R.swap(false, Ordering::Relaxed);
                let win_v = WIN_V.swap(false, Ordering::Relaxed);
                let win_x = WIN_X.swap(false, Ordering::Relaxed);
                let win_period = WIN_PERIOD.swap(false, Ordering::Relaxed);
                let target = TARGET.load(Ordering::Relaxed);
                if win_period {
                    release_win_masked(vk, kb.scanCode);
                    if target != 0 {
                        PostMessageW(target as HWND, WM_WINKEY_EMOJI, 0, 0);
                    }
                    return 1;
                }
                if win_r {
                    release_win_masked(vk, kb.scanCode);
                    if target != 0 {
                        PostMessageW(target as HWND, WM_WINKEY_RUN, 0, 0);
                    }
                    return 1;
                }
                if win_v {
                    release_win_masked(vk, kb.scanCode);
                    if target != 0 {
                        PostMessageW(target as HWND, WM_WINKEY_CLIP, 0, 0);
                    }
                    return 1;
                }
                if win_x {
                    release_win_masked(vk, kb.scanCode);
                    if target != 0 {
                        PostMessageW(target as HWND, WM_WINKEY_WINX, 0, 0);
                    }
                    return 1;
                }
                if win_tab {
                    release_win_masked(vk, kb.scanCode);
                    if target != 0 {
                        PostMessageW(target as HWND, WM_WINKEY_TASKVIEW, 0, 0);
                    }
                    return 1;
                }
                if win_i {
                    release_win_masked(vk, kb.scanCode);
                    if target != 0 {
                        PostMessageW(target as HWND, WM_WINKEY_SETTINGS, 0, 0);
                    }
                    return 1;
                }
                if win_z {
                    release_win_masked(vk, kb.scanCode);
                    if target != 0 {
                        PostMessageW(target as HWND, WM_WINKEY_SNAP, 0, 0);
                    }
                    return 1;
                }
                if win_a {
                    release_win_masked(vk, kb.scanCode);
                    if target != 0 {
                        PostMessageW(target as HWND, WM_WINKEY_QUICK, 0, 0);
                    }
                    return 1;
                }
                if win_n {
                    release_win_masked(vk, kb.scanCode);
                    if target != 0 {
                        PostMessageW(target as HWND, WM_WINKEY_NOTIF, 0, 0);
                    }
                    return 1;
                }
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
                    || (vk == VK_A_CODE && WIN_A.load(Ordering::Relaxed))
                    || (vk == VK_N_CODE && WIN_N.load(Ordering::Relaxed))
                    || (vk == VK_Z_CODE && WIN_Z.load(Ordering::Relaxed))
                    || (vk == VK_I_CODE && WIN_I.load(Ordering::Relaxed))
                    || (vk == VK_TAB_CODE && WIN_TAB.load(Ordering::Relaxed))
                    || (vk == VK_R_CODE && WIN_R.load(Ordering::Relaxed))
                    || (vk == VK_V_CODE && WIN_V.load(Ordering::Relaxed))
                    || (vk == VK_X_CODE && WIN_X.load(Ordering::Relaxed))
                    || (vk == VK_PERIOD_CODE && WIN_PERIOD.load(Ordering::Relaxed))
                {
                    return 1;
                }
                // Let Shift/Ctrl stay neutral so Win+Shift+S and Win+Ctrl+D/Arrows work cleanly.
                if vk == VK_LSHIFT as u32
                    || vk == VK_RSHIFT as u32
                    || vk == VK_SHIFT as u32
                    || vk == VK_LCONTROL as u32
                    || vk == VK_RCONTROL as u32
                    || vk == VK_CONTROL as u32
                {
                    return CallNextHookEx(null_mut(), code, wparam, lparam);
                }
                if ctrl_only_held() && matches!(vk, VK_D_CODE | VK_LEFT_CODE | VK_RIGHT_CODE) {
                    COMBO.store(true, Ordering::Relaxed);
                    let target = TARGET.load(Ordering::Relaxed);
                    if target != 0 {
                        let msg = match vk {
                            VK_D_CODE => WM_WINKEY_VDESK_NEW,
                            VK_LEFT_CODE => WM_WINKEY_VDESK_PREV,
                            _ => WM_WINKEY_VDESK_NEXT,
                        };
                        PostMessageW(target as HWND, msg, 0, 0);
                    }
                    return 1;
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
                if vk == VK_A_CODE && !COMBO.load(Ordering::Relaxed) && !modifier_held() {
                    WIN_A.store(true, Ordering::Relaxed);
                    COMBO.store(true, Ordering::Relaxed);
                    return 1;
                }
                if vk == VK_N_CODE && !COMBO.load(Ordering::Relaxed) && !modifier_held() {
                    WIN_N.store(true, Ordering::Relaxed);
                    COMBO.store(true, Ordering::Relaxed);
                    return 1;
                }
                if vk == VK_Z_CODE && !COMBO.load(Ordering::Relaxed) && !modifier_held() {
                    WIN_Z.store(true, Ordering::Relaxed);
                    COMBO.store(true, Ordering::Relaxed);
                    return 1;
                }
                if vk == VK_I_CODE && !COMBO.load(Ordering::Relaxed) && !modifier_held() {
                    WIN_I.store(true, Ordering::Relaxed);
                    COMBO.store(true, Ordering::Relaxed);
                    return 1;
                }
                if vk == VK_TAB_CODE && !COMBO.load(Ordering::Relaxed) && !modifier_held() {
                    WIN_TAB.store(true, Ordering::Relaxed);
                    COMBO.store(true, Ordering::Relaxed);
                    return 1;
                }
                if vk == VK_R_CODE && !COMBO.load(Ordering::Relaxed) && !modifier_held() {
                    WIN_R.store(true, Ordering::Relaxed);
                    COMBO.store(true, Ordering::Relaxed);
                    return 1;
                }
                if vk == VK_V_CODE && !COMBO.load(Ordering::Relaxed) && !modifier_held() {
                    WIN_V.store(true, Ordering::Relaxed);
                    COMBO.store(true, Ordering::Relaxed);
                    return 1;
                }
                if vk == VK_X_CODE && !COMBO.load(Ordering::Relaxed) && !modifier_held() {
                    WIN_X.store(true, Ordering::Relaxed);
                    COMBO.store(true, Ordering::Relaxed);
                    return 1;
                }
                if vk == VK_PERIOD_CODE && !COMBO.load(Ordering::Relaxed) && !modifier_held() {
                    WIN_PERIOD.store(true, Ordering::Relaxed);
                    COMBO.store(true, Ordering::Relaxed);
                    return 1;
                }
                if !modifier_held()
                    && matches!(vk, VK_LEFT_CODE | VK_RIGHT_CODE | VK_UP_CODE | VK_DOWN_CODE)
                {
                    COMBO.store(true, Ordering::Relaxed);
                    let target = TARGET.load(Ordering::Relaxed);
                    if target != 0 {
                        let msg = match vk {
                            VK_LEFT_CODE => WM_WINKEY_SNAP_LEFT,
                            VK_RIGHT_CODE => WM_WINKEY_SNAP_RIGHT,
                            VK_UP_CODE => WM_WINKEY_SNAP_UP,
                            _ => WM_WINKEY_SNAP_DOWN,
                        };
                        PostMessageW(target as HWND, msg, 0, 0);
                    }
                    return 1;
                }
                COMBO.store(true, Ordering::Relaxed);
            }
        } else if up {
            if ((vk == VK_S_CODE && (WIN_S.load(Ordering::Relaxed) || WIN_SNIP.load(Ordering::Relaxed)))
                || (vk == VK_E_CODE && WIN_E.load(Ordering::Relaxed))
                || (vk == VK_D_CODE && WIN_D.load(Ordering::Relaxed))
                || (vk == VK_A_CODE && WIN_A.load(Ordering::Relaxed))
                || (vk == VK_N_CODE && WIN_N.load(Ordering::Relaxed))
                || (vk == VK_Z_CODE && WIN_Z.load(Ordering::Relaxed))
                || (vk == VK_I_CODE && WIN_I.load(Ordering::Relaxed))
                || (vk == VK_TAB_CODE && WIN_TAB.load(Ordering::Relaxed))
                || (vk == VK_R_CODE && WIN_R.load(Ordering::Relaxed))
                || (vk == VK_V_CODE && WIN_V.load(Ordering::Relaxed))
                || (vk == VK_X_CODE && WIN_X.load(Ordering::Relaxed))
                || (vk == VK_PERIOD_CODE && WIN_PERIOD.load(Ordering::Relaxed)))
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
