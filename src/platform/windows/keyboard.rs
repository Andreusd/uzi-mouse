use crate::platform::KeyboardBackend;
use anyhow::{anyhow, bail, Result};
use std::mem::size_of;
use std::ptr;
use std::thread;
use std::time::Duration;
use tracing::debug;
use windows_sys::Win32::Foundation::GlobalFree;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::System::Ole::CF_UNICODETEXT;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, VkKeyScanW, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, VIRTUAL_KEY, VK_BACK, VK_DELETE, VK_DOWN, VK_END,
    VK_ESCAPE, VK_F1, VK_F10, VK_F11, VK_F12, VK_F2, VK_F3, VK_F4, VK_F5, VK_F6, VK_F7, VK_F8,
    VK_F9, VK_HOME, VK_LCONTROL, VK_LEFT, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MEDIA_NEXT_TRACK,
    VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SPACE,
    VK_TAB, VK_UP, VK_VOLUME_DOWN, VK_VOLUME_MUTE, VK_VOLUME_UP,
};

/// Win32 `SendInput` + Clipboard keyboard backend for LAN Remote.
///
/// Uses `KEYEVENTF_UNICODE` for both `type_text` and `type_secret` so accents, symbols,
/// emojis, and passwords work natively across all keyboard layouts without ever touching clipboard!
pub struct WindowsKeyboardBackend;

impl WindowsKeyboardBackend {
    pub fn new() -> Result<Self> {
        Ok(Self)
    }

    fn send_inputs(&self, inputs: &[INPUT]) -> Result<()> {
        if inputs.is_empty() {
            return Ok(());
        }
        let sent = unsafe {
            SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                size_of::<INPUT>() as i32,
            )
        };
        if sent as usize != inputs.len() {
            let err = std::io::Error::last_os_error();
            bail!("SendInput(INPUT_KEYBOARD) sent {sent}/{} events: {err}", inputs.len());
        }
        Ok(())
    }

    fn emit_vk(&self, vk: VIRTUAL_KEY, down: bool) -> Result<()> {
        let mut flags = if is_extended_vk(vk) {
            KEYEVENTF_EXTENDEDKEY
        } else {
            0
        };
        if !down {
            flags |= KEYEVENTF_KEYUP;
        }
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        self.send_inputs(&[input])
    }

    fn tap_vk(&self, vk: VIRTUAL_KEY) -> Result<()> {
        self.emit_vk(vk, true)?;
        thread::sleep(Duration::from_millis(6));
        self.emit_vk(vk, false)
    }

    fn send_unicode_str(&self, text: &str) -> Result<()> {
        for ch in text.chars() {
            match ch {
                '\n' => {
                    self.tap_vk(VK_RETURN)?;
                }
                '\r' => {}
                '\t' => {
                    self.tap_vk(VK_TAB)?;
                }
                _ => {
                    let mut utf16 = [0u16; 2];
                    let units = ch.encode_utf16(&mut utf16);
                    let mut batch = Vec::with_capacity(units.len() * 2);
                    for &unit in units.iter() {
                        batch.push(INPUT {
                            r#type: INPUT_KEYBOARD,
                            Anonymous: INPUT_0 {
                                ki: KEYBDINPUT {
                                    wVk: 0,
                                    wScan: unit,
                                    dwFlags: KEYEVENTF_UNICODE,
                                    time: 0,
                                    dwExtraInfo: 0,
                                },
                            },
                        });
                        batch.push(INPUT {
                            r#type: INPUT_KEYBOARD,
                            Anonymous: INPUT_0 {
                                ki: KEYBDINPUT {
                                    wVk: 0,
                                    wScan: unit,
                                    dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                                    time: 0,
                                    dwExtraInfo: 0,
                                },
                            },
                        });
                    }
                    self.send_inputs(&batch)?;
                }
            }
            thread::sleep(Duration::from_millis(2));
        }
        Ok(())
    }
}

impl KeyboardBackend for WindowsKeyboardBackend {
    fn press_named_key(&mut self, name: &str) -> Result<()> {
        let vk = map_named_vk(name).ok_or_else(|| anyhow!("Unsupported key name: {name}"))?;
        self.tap_vk(vk)
    }

    fn key_combo(&mut self, modifiers: &[String], key_name: &str) -> Result<()> {
        let main_vk =
            map_named_vk(key_name).ok_or_else(|| anyhow!("Unsupported combo key: {key_name}"))?;
        let mut mod_vks = Vec::with_capacity(modifiers.len());
        for m in modifiers {
            if let Some(vk) = map_modifier_vk(m) {
                if !mod_vks.contains(&vk) {
                    mod_vks.push(vk);
                }
            }
        }

        for &vk in &mod_vks {
            self.emit_vk(vk, true)?;
        }
        if !mod_vks.is_empty() {
            thread::sleep(Duration::from_millis(8));
        }

        let res = self.tap_vk(main_vk);

        if !mod_vks.is_empty() {
            thread::sleep(Duration::from_millis(8));
        }
        for &vk in mod_vks.iter().rev() {
            let _ = self.emit_vk(vk, false);
        }
        res
    }

    fn type_text(&mut self, text: &str) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        debug!(
            "Typing {} chars via SendInput KEYEVENTF_UNICODE",
            text.chars().count()
        );
        self.send_unicode_str(text)
    }

    fn type_secret(&mut self, text: &str, _us_intl_dead_keys: bool) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        // SECURITY: Never log `text` and NEVER touch Windows clipboard / clipboard history.
        debug!(
            "Typing secret text via pure SendInput KEYEVENTF_UNICODE (redacted, {} chars)",
            text.chars().count()
        );
        self.send_unicode_str(text)
    }

    fn set_clipboard(&mut self, text: &str) -> Result<()> {
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        wide.push(0);
        let byte_len = wide.len() * size_of::<u16>();

        unsafe {
            let mut opened = false;
            for _ in 0..8 {
                if OpenClipboard(ptr::null_mut()) != 0 {
                    opened = true;
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            if !opened {
                bail!(
                    "OpenClipboard failed: {}",
                    std::io::Error::last_os_error()
                );
            }

            let result = (|| -> Result<()> {
                if EmptyClipboard() == 0 {
                    bail!(
                        "EmptyClipboard failed: {}",
                        std::io::Error::last_os_error()
                    );
                }
                let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
                if hmem.is_null() {
                    bail!("GlobalAlloc failed: {}", std::io::Error::last_os_error());
                }
                let dst = GlobalLock(hmem) as *mut u16;
                if dst.is_null() {
                    GlobalFree(hmem);
                    bail!("GlobalLock failed: {}", std::io::Error::last_os_error());
                }
                ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
                GlobalUnlock(hmem);

                if SetClipboardData(CF_UNICODETEXT as u32, hmem).is_null() {
                    GlobalFree(hmem);
                    bail!(
                        "SetClipboardData failed: {}",
                        std::io::Error::last_os_error()
                    );
                }
                // On success, the OS owns `hmem` — do not free it.
                Ok(())
            })();

            CloseClipboard();
            result
        }
    }
}

fn is_extended_vk(vk: VIRTUAL_KEY) -> bool {
    matches!(
        vk,
        VK_UP
            | VK_DOWN
            | VK_LEFT
            | VK_RIGHT
            | VK_HOME
            | VK_END
            | VK_PRIOR
            | VK_NEXT
            | VK_DELETE
            | VK_LWIN
            | VK_VOLUME_MUTE
            | VK_VOLUME_UP
            | VK_VOLUME_DOWN
            | VK_MEDIA_PLAY_PAUSE
            | VK_MEDIA_NEXT_TRACK
            | VK_MEDIA_PREV_TRACK
    )
}

fn map_modifier_vk(name: &str) -> Option<VIRTUAL_KEY> {
    match name.trim().to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Some(VK_LCONTROL),
        "shift" => Some(VK_LSHIFT),
        "alt" => Some(VK_LMENU),
        "super" | "meta" | "win" | "cmd" => Some(VK_LWIN),
        _ => None,
    }
}

fn map_named_vk(name: &str) -> Option<VIRTUAL_KEY> {
    if let Some(mk) = map_modifier_vk(name) {
        return Some(mk);
    }
    match name.trim().to_ascii_lowercase().as_str() {
        "enter" | "return" => Some(VK_RETURN),
        "backspace" | "bs" => Some(VK_BACK),
        "delete" | "del" => Some(VK_DELETE),
        "tab" => Some(VK_TAB),
        "escape" | "esc" => Some(VK_ESCAPE),
        "space" | " " => Some(VK_SPACE),
        "up" | "arrowup" => Some(VK_UP),
        "down" | "arrowdown" => Some(VK_DOWN),
        "left" | "arrowleft" => Some(VK_LEFT),
        "right" | "arrowright" => Some(VK_RIGHT),
        "home" => Some(VK_HOME),
        "end" => Some(VK_END),
        "pageup" | "pgup" => Some(VK_PRIOR),
        "pagedown" | "pgdn" => Some(VK_NEXT),
        "f1" => Some(VK_F1),
        "f2" => Some(VK_F2),
        "f3" => Some(VK_F3),
        "f4" => Some(VK_F4),
        "f5" => Some(VK_F5),
        "f6" => Some(VK_F6),
        "f7" => Some(VK_F7),
        "f8" => Some(VK_F8),
        "f9" => Some(VK_F9),
        "f10" => Some(VK_F10),
        "f11" => Some(VK_F11),
        "f12" => Some(VK_F12),
        // Media & volume controls
        "mute" | "volumemute" => Some(VK_VOLUME_MUTE),
        "volup" | "volumeup" => Some(VK_VOLUME_UP),
        "voldown" | "volumedown" => Some(VK_VOLUME_DOWN),
        "playpause" | "play" | "pause" => Some(VK_MEDIA_PLAY_PAUSE),
        "next" | "nexttrack" => Some(VK_MEDIA_NEXT_TRACK),
        "prev" | "prevtrack" | "previous" => Some(VK_MEDIA_PREV_TRACK),
        other if other.chars().count() == 1 => {
            let ch = other.chars().next()?;
            match ch {
                'a'..='z' => Some((b'A' + (ch as u8 - b'a')) as VIRTUAL_KEY),
                '0'..='9' => Some(ch as u16),
                _ => {
                    let mut buf = [0u16; 2];
                    let encoded = ch.encode_utf16(&mut buf);
                    if encoded.len() == 1 {
                        let scan = unsafe { VkKeyScanW(encoded[0]) };
                        if scan != -1 {
                            return Some((scan & 0xFF) as VIRTUAL_KEY);
                        }
                    }
                    None
                }
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_named_and_media_keys() {
        assert_eq!(map_named_vk("enter"), Some(VK_RETURN));
        assert_eq!(map_named_vk("volup"), Some(VK_VOLUME_UP));
        assert_eq!(map_named_vk("mute"), Some(VK_VOLUME_MUTE));
        assert_eq!(map_named_vk("playpause"), Some(VK_MEDIA_PLAY_PAUSE));
        assert_eq!(map_named_vk("next"), Some(VK_MEDIA_NEXT_TRACK));
        assert_eq!(map_named_vk("prev"), Some(VK_MEDIA_PREV_TRACK));
        assert_eq!(map_named_vk("v"), Some(b'V' as VIRTUAL_KEY));
        assert_eq!(map_modifier_vk("ctrl"), Some(VK_LCONTROL));
        assert_eq!(map_modifier_vk("super"), Some(VK_LWIN));
    }
}
