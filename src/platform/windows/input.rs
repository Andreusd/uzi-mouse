use crate::core::keys::{KeyCode, KeyEvent, KeyState, KeyboardLayout};
use anyhow::{bail, Result};
use std::cell::RefCell;
use std::collections::HashSet;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Instant;
use tracing::{debug, info, warn};
use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayout, MapVirtualKeyExW, MAPVK_VK_TO_CHAR, MAPVK_VSC_TO_VK_EX, VK_BACK,
    VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_LCONTROL, VK_LEFT, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU,
    VK_NEXT, VK_OEM_1, VK_OEM_102, VK_OEM_2, VK_OEM_3, VK_OEM_4, VK_OEM_5, VK_OEM_6, VK_OEM_7,
    VK_OEM_COMMA, VK_OEM_MINUS, VK_OEM_PERIOD, VK_OEM_PLUS, VK_PRIOR, VK_RCONTROL, VK_RETURN,
    VK_RIGHT, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId,
    PostThreadMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, HHOOK,
    KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_INJECTED, LLKHF_LOWER_IL_INJECTED, MSG, WH_KEYBOARD_LL,
    WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

/// ABNT2 `/` key VK code (`VK_ABNT_C1`).
const VK_ABNT_C1: u32 = 0xC1;

struct HookThreadState {
    tx: Sender<KeyEvent>,
    grabbed: Arc<AtomicBool>,
    pressed_keys: HashSet<KeyCode>,
    swallowed_keys: HashSet<KeyCode>,
}

thread_local! {
    static HOOK_STATE: RefCell<Option<HookThreadState>> = const { RefCell::new(None) };
}

pub struct WinInputHandle {
    pub events: Receiver<KeyEvent>,
    grabbed: Arc<AtomicBool>,
    hook_thread_id: Arc<AtomicU32>,
    thread: Option<JoinHandle<()>>,
}

impl WinInputHandle {
    pub fn start() -> Result<Self> {
        let (ev_tx, ev_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<u32>>(1);
        let grabbed = Arc::new(AtomicBool::new(false));
        let grabbed_clone = Arc::clone(&grabbed);
        let hook_thread_id = Arc::new(AtomicU32::new(0));
        let tid_clone = Arc::clone(&hook_thread_id);

        let thread = thread::Builder::new()
            .name("uzimouse-win-hook".to_string())
            .spawn(move || {
                run_hook_thread(ev_tx, grabbed_clone, tid_clone, ready_tx);
            })?;

        match ready_rx.recv() {
            Ok(Ok(tid)) => {
                info!("Installed Win32 low-level keyboard hook (WH_KEYBOARD_LL, tid={tid})");
            }
            Ok(Err(err)) => {
                let _ = thread.join();
                return Err(err);
            }
            Err(_) => {
                let _ = thread.join();
                bail!("Keyboard hook thread exited unexpectedly during startup");
            }
        }

        Ok(Self {
            events: ev_rx,
            grabbed,
            hook_thread_id,
            thread: Some(thread),
        })
    }

    pub fn set_grab(&self, grab: bool) {
        let prev = self.grabbed.swap(grab, Ordering::SeqCst);
        if prev != grab {
            debug!("Keyboard swallow state -> {grab}");
        }
    }

    pub fn stop(&mut self) {
        self.grabbed.store(false, Ordering::SeqCst);
        let tid = self.hook_thread_id.load(Ordering::SeqCst);
        if tid != 0 {
            unsafe {
                PostThreadMessageW(tid, WM_QUIT, 0, 0);
            }
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for WinInputHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_hook_thread(
    tx: Sender<KeyEvent>,
    grabbed: Arc<AtomicBool>,
    tid_out: Arc<AtomicU32>,
    ready_tx: mpsc::SyncSender<Result<u32>>,
) {
    let tid = unsafe { GetCurrentThreadId() };
    tid_out.store(tid, Ordering::SeqCst);

    HOOK_STATE.with(|slot| {
        *slot.borrow_mut() = Some(HookThreadState {
            tx,
            grabbed,
            pressed_keys: HashSet::new(),
            swallowed_keys: HashSet::new(),
        });
    });

    let hook: HHOOK = unsafe {
        let hmod = GetModuleHandleW(ptr::null());
        SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook_proc), hmod, 0)
    };

    if hook.is_null() {
        let err = std::io::Error::last_os_error();
        HOOK_STATE.with(|slot| {
            *slot.borrow_mut() = None;
        });
        let _ = ready_tx.send(Err(anyhow::anyhow!(
            "SetWindowsHookExW(WH_KEYBOARD_LL) failed: {err}"
        )));
        return;
    }

    let _ = ready_tx.send(Ok(tid));

    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        UnhookWindowsHookEx(hook);
    }

    HOOK_STATE.with(|slot| {
        *slot.borrow_mut() = None;
    });
    debug!("Win32 low-level keyboard hook removed cleanly");
}

unsafe extern "system" fn keyboard_hook_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code < 0 {
        return CallNextHookEx(ptr::null_mut(), code, wparam, lparam);
    }

    let kb = &*(lparam as *const KBDLLHOOKSTRUCT);

    // Ignore all injected events (including our own SendInput from LAN Remote!)
    if (kb.flags & (LLKHF_INJECTED | LLKHF_LOWER_IL_INJECTED)) != 0 {
        return CallNextHookEx(ptr::null_mut(), code, wparam, lparam);
    }

    let is_down = matches!(wparam as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
    let is_up = matches!(wparam as u32, WM_KEYUP | WM_SYSKEYUP);
    if !is_down && !is_up {
        return CallNextHookEx(ptr::null_mut(), code, wparam, lparam);
    }

    // Windows synthesizes a fake VK_LCONTROL (scanCode 0x21D or extended 0x1D) on AltGr press/release.
    // Ignore it so tapping AltGr never falsely triggers Free mode or taints combos.
    let extended = (kb.flags & LLKHF_EXTENDED) != 0;
    if kb.vkCode == VK_LCONTROL as u32 && (kb.scanCode == 0x21D || extended) {
        return CallNextHookEx(ptr::null_mut(), code, wparam, lparam);
    }

    let key_code = map_win32_key(kb.scanCode, kb.vkCode, extended);

    let swallow = HOOK_STATE.with(|slot| {
        let mut borrow = slot.borrow_mut();
        let Some(state) = borrow.as_mut() else {
            return false;
        };

        let key_state = if is_down {
            if state.pressed_keys.insert(key_code) {
                KeyState::Press
            } else {
                KeyState::Repeat
            }
        } else {
            state.pressed_keys.remove(&key_code);
            KeyState::Release
        };

        let is_grabbed = state.grabbed.load(Ordering::SeqCst);

        let should_swallow = if is_down {
            if is_grabbed {
                state.swallowed_keys.insert(key_code);
                true
            } else {
                false
            }
        } else {
            // Keep key press/release pairs strictly balanced for Windows applications:
            // swallow release if its press was swallowed; pass release through if its press passed through.
            state.swallowed_keys.remove(&key_code)
        };

        let ev = KeyEvent {
            code: key_code,
            state: key_state,
            timestamp: Instant::now(),
        };
        if state.tx.send(ev).is_err() {
            warn!("UziMouse main loop disconnected from keyboard hook");
        }

        should_swallow
    });

    if swallow {
        1
    } else {
        CallNextHookEx(ptr::null_mut(), code, wparam, lparam)
    }
}

/// Translates a Win32 hardware scan code (PS/2 Set 1) + extended flag + virtual-key code into
/// UziMouse's layout-independent physical `KeyCode`.
pub fn map_win32_key(scan_code: u32, vk_code: u32, extended: bool) -> KeyCode {
    // Strip any E0/E1 high-byte prefix if present (Windows sometimes puts 0xE0xx in scanCode)
    let sc = scan_code & 0xFF;

    // Navigation & extended keys first (distinguish arrows/PgUp/PgDn from numpad digits)
    if extended {
        match sc {
            0x1C => return KeyCode::Enter,
            0x1D => return KeyCode::ControlRight,
            0x38 => return KeyCode::AltRight,
            0x48 => return KeyCode::ArrowUp,
            0x50 => return KeyCode::ArrowDown,
            0x4B => return KeyCode::ArrowLeft,
            0x4D => return KeyCode::ArrowRight,
            0x49 => return KeyCode::PageUp,
            0x51 => return KeyCode::PageDown,
            0x5B => return KeyCode::MetaLeft,
            0x5C => return KeyCode::MetaRight,
            _ => {}
        }
    }

    // Physical non-extended PS/2 Set 1 scan codes (matches Linux evdev physical key positions!)
    if !extended {
        match sc {
            0x01 => return KeyCode::Escape,
            0x02 => return KeyCode::Digit1,
            0x03 => return KeyCode::Digit2,
            0x04 => return KeyCode::Digit3,
            0x05 => return KeyCode::Digit4,
            0x06 => return KeyCode::Digit5,
            0x07 => return KeyCode::Digit6,
            0x08 => return KeyCode::Digit7,
            0x09 => return KeyCode::Digit8,
            0x0A => return KeyCode::Digit9,
            0x0B => return KeyCode::Digit0,
            0x0C => return KeyCode::Minus,
            0x0D => return KeyCode::Equal,
            0x0E => return KeyCode::Backspace,
            0x0F => return KeyCode::Tab,

            0x10 => return KeyCode::KeyQ,
            0x11 => return KeyCode::KeyW,
            0x12 => return KeyCode::KeyE,
            0x13 => return KeyCode::KeyR,
            0x14 => return KeyCode::KeyT,
            0x15 => return KeyCode::KeyY,
            0x16 => return KeyCode::KeyU,
            0x17 => return KeyCode::KeyI,
            0x18 => return KeyCode::KeyO,
            0x19 => return KeyCode::KeyP,
            0x1A => return KeyCode::BracketLeft,  // `[` on US, `´` on ABNT2
            0x1B => return KeyCode::BracketRight, // `]` on US, `[` on ABNT2
            0x1C => return KeyCode::Enter,
            0x1D => return KeyCode::ControlLeft,

            0x1E => return KeyCode::KeyA,
            0x1F => return KeyCode::KeyS,
            0x20 => return KeyCode::KeyD,
            0x21 => return KeyCode::KeyF,
            0x22 => return KeyCode::KeyG,
            0x23 => return KeyCode::KeyH,
            0x24 => return KeyCode::KeyJ,
            0x25 => return KeyCode::KeyK,
            0x26 => return KeyCode::KeyL,
            0x27 => return KeyCode::Semicolon,  // `;` on US, `Ç` on ABNT2
            0x28 => return KeyCode::Apostrophe, // `'` on US, `~` on ABNT2
            0x29 => return KeyCode::Grave,      // `` ` `` on US, `'` on ABNT2
            0x2A => return KeyCode::ShiftLeft,
            0x2B => return KeyCode::Backslash,  // `\` on US, `]` on ABNT2

            0x2C => return KeyCode::KeyZ,
            0x2D => return KeyCode::KeyX,
            0x2E => return KeyCode::KeyC,
            0x2F => return KeyCode::KeyV,
            0x30 => return KeyCode::KeyB,
            0x31 => return KeyCode::KeyN,
            0x32 => return KeyCode::KeyM,
            0x33 => return KeyCode::Comma,
            0x34 => return KeyCode::Period,
            0x35 => return KeyCode::Slash,      // `/` on US, `;` on ABNT2
            0x36 => return KeyCode::ShiftRight,
            0x38 => return KeyCode::AltLeft,
            0x39 => return KeyCode::Space,

            // ISO / ABNT2 extra physical keys
            0x56 => return KeyCode::IntlBackslash, // `\` left of Z on ABNT2 (KEY_102ND)
            0x73 => return KeyCode::IntlRo,        // `/` right of `;` on ABNT2 (KEY_RO)
            _ => {}
        }
    }

    // Fallback to VK codes (covers synthetic/RDP keyboards that pass scanCode == 0)
    match vk_code {
        0x41 => KeyCode::KeyA,
        0x42 => KeyCode::KeyB,
        0x43 => KeyCode::KeyC,
        0x44 => KeyCode::KeyD,
        0x45 => KeyCode::KeyE,
        0x46 => KeyCode::KeyF,
        0x47 => KeyCode::KeyG,
        0x48 => KeyCode::KeyH,
        0x49 => KeyCode::KeyI,
        0x4A => KeyCode::KeyJ,
        0x4B => KeyCode::KeyK,
        0x4C => KeyCode::KeyL,
        0x4D => KeyCode::KeyM,
        0x4E => KeyCode::KeyN,
        0x4F => KeyCode::KeyO,
        0x50 => KeyCode::KeyP,
        0x51 => KeyCode::KeyQ,
        0x52 => KeyCode::KeyR,
        0x53 => KeyCode::KeyS,
        0x54 => KeyCode::KeyT,
        0x55 => KeyCode::KeyU,
        0x56 => KeyCode::KeyV,
        0x57 => KeyCode::KeyW,
        0x58 => KeyCode::KeyX,
        0x59 => KeyCode::KeyY,
        0x5A => KeyCode::KeyZ,

        0x30 => KeyCode::Digit0,
        0x31 => KeyCode::Digit1,
        0x32 => KeyCode::Digit2,
        0x33 => KeyCode::Digit3,
        0x34 => KeyCode::Digit4,
        0x35 => KeyCode::Digit5,
        0x36 => KeyCode::Digit6,
        0x37 => KeyCode::Digit7,
        0x38 => KeyCode::Digit8,
        0x39 => KeyCode::Digit9,

        x if x == VK_OEM_1 as u32 => KeyCode::Semicolon,
        x if x == VK_OEM_7 as u32 => KeyCode::Apostrophe,
        x if x == VK_OEM_3 as u32 => KeyCode::Grave,
        x if x == VK_OEM_COMMA as u32 => KeyCode::Comma,
        x if x == VK_OEM_PERIOD as u32 => KeyCode::Period,
        x if x == VK_OEM_2 as u32 => KeyCode::Slash,
        x if x == VK_ABNT_C1 => KeyCode::IntlRo,
        x if x == VK_OEM_102 as u32 => KeyCode::IntlBackslash,
        x if x == VK_OEM_MINUS as u32 => KeyCode::Minus,
        x if x == VK_OEM_PLUS as u32 => KeyCode::Equal,
        x if x == VK_OEM_4 as u32 => KeyCode::BracketLeft,
        x if x == VK_OEM_6 as u32 => KeyCode::BracketRight,
        x if x == VK_OEM_5 as u32 => KeyCode::Backslash,

        x if x == VK_UP as u32 => KeyCode::ArrowUp,
        x if x == VK_DOWN as u32 => KeyCode::ArrowDown,
        x if x == VK_LEFT as u32 => KeyCode::ArrowLeft,
        x if x == VK_RIGHT as u32 => KeyCode::ArrowRight,
        x if x == VK_PRIOR as u32 => KeyCode::PageUp,
        x if x == VK_NEXT as u32 => KeyCode::PageDown,

        x if x == VK_SPACE as u32 => KeyCode::Space,
        x if x == VK_RETURN as u32 => KeyCode::Enter,
        x if x == VK_ESCAPE as u32 => KeyCode::Escape,
        x if x == VK_BACK as u32 => KeyCode::Backspace,
        x if x == VK_TAB as u32 => KeyCode::Tab,

        x if x == VK_LSHIFT as u32 || x == VK_SHIFT as u32 => KeyCode::ShiftLeft,
        x if x == VK_RSHIFT as u32 => KeyCode::ShiftRight,
        x if x == VK_LCONTROL as u32 || x == VK_CONTROL as u32 => KeyCode::ControlLeft,
        x if x == VK_RCONTROL as u32 => KeyCode::ControlRight,
        x if x == VK_LMENU as u32 || x == VK_MENU as u32 => KeyCode::AltLeft,
        x if x == VK_RMENU as u32 => KeyCode::AltRight,
        x if x == VK_LWIN as u32 => KeyCode::MetaLeft,
        x if x == VK_RWIN as u32 => KeyCode::MetaRight,

        other => KeyCode::Other(other),
    }
}

/// Detects the active Windows keyboard layout (ABNT2 vs US) for the currently focused window.
///
/// Inspects the actual character produced by physical scan code `0x27` (the key right of `L`,
/// which produces `Ç` on ABNT/ABNT2 and `;` on US/US-Intl) via `GetKeyboardLayout` + `MapVirtualKeyExW`,
/// so Brazilian users running US-International on a `pt-BR` Windows session are classified accurately!
pub fn detect_windows_keyboard_layout() -> KeyboardLayout {
    unsafe {
        let fg = GetForegroundWindow();
        let tid = if !fg.is_null() {
            GetWindowThreadProcessId(fg, ptr::null_mut())
        } else {
            0
        };
        let mut hkl = GetKeyboardLayout(tid);
        if hkl.is_null() {
            hkl = GetKeyboardLayout(0);
        }
        if hkl.is_null() {
            return KeyboardLayout::Us;
        }

        // Probe physical scan code 0x27 (right of `L`): `Ç` (0x00C7/0x00E7) on ABNT/ABNT2, `;` on US.
        let vk = MapVirtualKeyExW(0x27, MAPVK_VSC_TO_VK_EX, hkl);
        if vk != 0 {
            let ch = MapVirtualKeyExW(vk, MAPVK_VK_TO_CHAR, hkl) & 0xFFFF;
            if ch == 'ç' as u32 || ch == 'Ç' as u32 {
                return KeyboardLayout::Abnt2;
            }
            if ch == ';' as u32 {
                return KeyboardLayout::Us;
            }
        }

        // Fallback: check HKL device identifier (high word) and language identifier (low word)
        let raw = hkl as usize;
        let lang_id = (raw & 0xFFFF) as u16;
        let device_id = ((raw >> 16) & 0xFFFF) as u16;
        if device_id == 0x0416 || device_id == 0xF01D || (lang_id == 0x0416 && device_id == 0) {
            KeyboardLayout::Abnt2
        } else {
            KeyboardLayout::Us
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_abnt2_and_standard_scancodes() {
        // Right of L: physical 0x27 -> Semicolon (Ç on ABNT2, ; on US)
        assert_eq!(map_win32_key(0x27, VK_OEM_1 as u32, false), KeyCode::Semicolon);
        // Right of . : physical 0x35 -> Slash (; on ABNT2, / on US)
        assert_eq!(map_win32_key(0x35, VK_OEM_2 as u32, false), KeyCode::Slash);
        // ABNT2 `/` key (KEY_RO): physical 0x73 -> IntlRo
        assert_eq!(map_win32_key(0x73, VK_ABNT_C1, false), KeyCode::IntlRo);
        // ABNT2 `\` key left of Z (KEY_102ND): physical 0x56 -> IntlBackslash
        assert_eq!(map_win32_key(0x56, VK_OEM_102 as u32, false), KeyCode::IntlBackslash);
        // Modifiers & extended keys
        assert_eq!(map_win32_key(0x2A, VK_LSHIFT as u32, false), KeyCode::ShiftLeft);
        assert_eq!(map_win32_key(0x1D, VK_LCONTROL as u32, false), KeyCode::ControlLeft);
        assert_eq!(map_win32_key(0x1D, VK_RCONTROL as u32, true), KeyCode::ControlRight);
        assert_eq!(map_win32_key(0x48, VK_UP as u32, true), KeyCode::ArrowUp);
        // Fallback when scanCode == 0
        assert_eq!(map_win32_key(0, VK_ABNT_C1, false), KeyCode::IntlRo);
        assert_eq!(map_win32_key(0, 0x41, false), KeyCode::KeyA);
    }
}
