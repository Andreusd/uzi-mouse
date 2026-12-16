use crate::platform::KeyboardBackend;
use anyhow::{anyhow, Context, Result};
use evdev::uinput::{VirtualDevice, VirtualDeviceBuilder};
use evdev::{AttributeSet, EventType, InputEvent, Key};
use std::io::Write;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;
use tracing::debug;

/// Linux `/dev/uinput` virtual keyboard (`UziMouse-Virtual-Keyboard`) + `wl-copy` Unicode/clipboard helper.
///
/// Named with `UziMouse-` prefix so `evdev_input.rs` automatically ignores its own virtual events.
pub struct UinputKeyboardBackend {
    dev: VirtualDevice,
}

impl UinputKeyboardBackend {
    pub fn new() -> Result<Self> {
        let mut keys = AttributeSet::<Key>::new();
        // Register standard keyboard + media keys (KEY_ESC .. KEY_MAX subset)
        for code in 1..=248u16 {
            keys.insert(Key::new(code));
        }

        let dev = VirtualDeviceBuilder::new()
            .context("Failed to open /dev/uinput for virtual keyboard")?
            .name("UziMouse-Virtual-Keyboard")
            .with_keys(&keys)?
            .build()
            .context("Failed to build UziMouse-Virtual-Keyboard uinput device")?;

        Ok(Self { dev })
    }

    fn emit_key(&mut self, key: Key, down: bool) -> Result<()> {
        self.dev.emit(&[InputEvent::new(
            EventType::KEY,
            key.code(),
            if down { 1 } else { 0 },
        )])?;
        Ok(())
    }

    fn tap_key(&mut self, key: Key) -> Result<()> {
        self.emit_key(key, true)?;
        thread::sleep(Duration::from_millis(6));
        self.emit_key(key, false)?;
        Ok(())
    }

    fn tap_shifted(&mut self, key: Key) -> Result<()> {
        self.emit_key(Key::KEY_LEFTSHIFT, true)?;
        thread::sleep(Duration::from_millis(4));
        self.emit_key(key, true)?;
        thread::sleep(Duration::from_millis(6));
        self.emit_key(key, false)?;
        thread::sleep(Duration::from_millis(4));
        self.emit_key(Key::KEY_LEFTSHIFT, false)?;
        Ok(())
    }

    fn paste_text_via_clipboard(&mut self, text: &str) -> Result<()> {
        self.set_clipboard(text)?;
        thread::sleep(Duration::from_millis(20));
        self.key_combo(&["ctrl".to_string()], "v")
    }
}

impl KeyboardBackend for UinputKeyboardBackend {
    fn press_named_key(&mut self, name: &str) -> Result<()> {
        let key = map_named_key(name).ok_or_else(|| anyhow!("Unsupported key name: {name}"))?;
        self.tap_key(key)
    }

    fn key_combo(&mut self, modifiers: &[String], key_name: &str) -> Result<()> {
        let main_key =
            map_named_key(key_name).ok_or_else(|| anyhow!("Unsupported combo key: {key_name}"))?;
        let mut mod_keys = Vec::with_capacity(modifiers.len());
        for m in modifiers {
            if let Some(mk) = map_modifier_key(m) {
                if !mod_keys.contains(&mk) {
                    mod_keys.push(mk);
                }
            }
        }

        for &mk in &mod_keys {
            self.emit_key(mk, true)?;
        }
        if !mod_keys.is_empty() {
            thread::sleep(Duration::from_millis(8));
        }

        let res = self.tap_key(main_key);

        if !mod_keys.is_empty() {
            thread::sleep(Duration::from_millis(8));
        }
        for &mk in mod_keys.iter().rev() {
            let _ = self.emit_key(mk, false);
        }
        res
    }

    fn type_text(&mut self, text: &str) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        // If text contains any non-ASCII character (accents like á/ç/ã, emojis, etc.) or is long,
        // paste cleanly via Wayland clipboard so UTF-8 works identically across keyboard layouts.
        if text.chars().any(|c| map_ascii_char(c).is_none()) || text.len() > 48 {
            debug!("Typing {} chars via clipboard paste (UTF-8/long text)", text.chars().count());
            return self.paste_text_via_clipboard(text);
        }

        for ch in text.chars() {
            if let Some((key, shifted)) = map_ascii_char(ch) {
                if shifted {
                    self.tap_shifted(key)?;
                } else {
                    self.tap_key(key)?;
                }
                thread::sleep(Duration::from_millis(4));
            }
        }
        Ok(())
    }

    fn type_secret(&mut self, text: &str, us_intl_dead_keys: bool) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        // SECURITY: Never log `text` and NEVER touch wl-copy / clipboard history.
        debug!("Typing secret text via pure uinput (redacted, {} chars)", text.chars().count());
        for ch in text.chars() {
            if let Some((key, shifted)) = map_ascii_char(ch) {
                if shifted {
                    self.tap_shifted(key)?;
                } else {
                    self.tap_key(key)?;
                }
                thread::sleep(Duration::from_millis(5));
            } else if let Some((key, shifted)) = map_dead_key_char(ch) {
                if shifted {
                    self.tap_shifted(key)?;
                } else {
                    self.tap_key(key)?;
                }
                if us_intl_dead_keys {
                    thread::sleep(Duration::from_millis(4));
                    self.tap_key(Key::KEY_SPACE)?;
                }
                thread::sleep(Duration::from_millis(5));
            }
        }
        Ok(())
    }

    fn set_clipboard(&mut self, text: &str) -> Result<()> {
        let mut child = Command::new("wl-copy")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("Failed to spawn wl-copy (install wl-clipboard)")?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes())?;
        }
        // wl-copy forks into the background to serve Wayland selections, so wait briefly for parent exit
        let _ = child.wait();
        Ok(())
    }
}

fn map_modifier_key(name: &str) -> Option<Key> {
    match name.trim().to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Some(Key::KEY_LEFTCTRL),
        "shift" => Some(Key::KEY_LEFTSHIFT),
        "alt" => Some(Key::KEY_LEFTALT),
        "super" | "meta" | "win" | "cmd" => Some(Key::KEY_LEFTMETA),
        _ => None,
    }
}

fn map_named_key(name: &str) -> Option<Key> {
    if let Some(mk) = map_modifier_key(name) {
        return Some(mk);
    }
    match name.trim().to_ascii_lowercase().as_str() {
        "enter" | "return" => Some(Key::KEY_ENTER),
        "backspace" | "bs" => Some(Key::KEY_BACKSPACE),
        "delete" | "del" => Some(Key::KEY_DELETE),
        "tab" => Some(Key::KEY_TAB),
        "escape" | "esc" => Some(Key::KEY_ESC),
        "space" | " " => Some(Key::KEY_SPACE),
        "up" | "arrowup" => Some(Key::KEY_UP),
        "down" | "arrowdown" => Some(Key::KEY_DOWN),
        "left" | "arrowleft" => Some(Key::KEY_LEFT),
        "right" | "arrowright" => Some(Key::KEY_RIGHT),
        "home" => Some(Key::KEY_HOME),
        "end" => Some(Key::KEY_END),
        "pageup" | "pgup" => Some(Key::KEY_PAGEUP),
        "pagedown" | "pgdn" => Some(Key::KEY_PAGEDOWN),
        "f1" => Some(Key::KEY_F1),
        "f2" => Some(Key::KEY_F2),
        "f3" => Some(Key::KEY_F3),
        "f4" => Some(Key::KEY_F4),
        "f5" => Some(Key::KEY_F5),
        "f6" => Some(Key::KEY_F6),
        "f7" => Some(Key::KEY_F7),
        "f8" => Some(Key::KEY_F8),
        "f9" => Some(Key::KEY_F9),
        "f10" => Some(Key::KEY_F10),
        "f11" => Some(Key::KEY_F11),
        "f12" => Some(Key::KEY_F12),
        // Media & volume controls (ideal for TV couch setup!)
        "mute" | "volumemute" => Some(Key::KEY_MUTE),
        "volup" | "volumeup" => Some(Key::KEY_VOLUMEUP),
        "voldown" | "volumedown" => Some(Key::KEY_VOLUMEDOWN),
        "playpause" | "play" | "pause" => Some(Key::KEY_PLAYPAUSE),
        "next" | "nexttrack" => Some(Key::KEY_NEXTSONG),
        "prev" | "prevtrack" | "previous" => Some(Key::KEY_PREVIOUSSONG),
        other if other.len() == 1 => {
            let ch = other.chars().next()?;
            map_ascii_char(ch).map(|(k, _)| k)
        }
        _ => None,
    }
}

/// Maps US-layout ASCII characters to `(Key, shift_required)`.
/// Note: Dead-key characters (`'`, `"`, `` ` ``, `~`, `^`) return `None` so on US-Intl layouts
/// they cleanly fall back to clipboard paste instead of stalling as dead keys!
fn map_ascii_char(c: char) -> Option<(Key, bool)> {
    match c {
        'a' => Some((Key::KEY_A, false)),
        'b' => Some((Key::KEY_B, false)),
        'c' => Some((Key::KEY_C, false)),
        'd' => Some((Key::KEY_D, false)),
        'e' => Some((Key::KEY_E, false)),
        'f' => Some((Key::KEY_F, false)),
        'g' => Some((Key::KEY_G, false)),
        'h' => Some((Key::KEY_H, false)),
        'i' => Some((Key::KEY_I, false)),
        'j' => Some((Key::KEY_J, false)),
        'k' => Some((Key::KEY_K, false)),
        'l' => Some((Key::KEY_L, false)),
        'm' => Some((Key::KEY_M, false)),
        'n' => Some((Key::KEY_N, false)),
        'o' => Some((Key::KEY_O, false)),
        'p' => Some((Key::KEY_P, false)),
        'q' => Some((Key::KEY_Q, false)),
        'r' => Some((Key::KEY_R, false)),
        's' => Some((Key::KEY_S, false)),
        't' => Some((Key::KEY_T, false)),
        'u' => Some((Key::KEY_U, false)),
        'v' => Some((Key::KEY_V, false)),
        'w' => Some((Key::KEY_W, false)),
        'x' => Some((Key::KEY_X, false)),
        'y' => Some((Key::KEY_Y, false)),
        'z' => Some((Key::KEY_Z, false)),

        'A' => Some((Key::KEY_A, true)),
        'B' => Some((Key::KEY_B, true)),
        'C' => Some((Key::KEY_C, true)),
        'D' => Some((Key::KEY_D, true)),
        'E' => Some((Key::KEY_E, true)),
        'F' => Some((Key::KEY_F, true)),
        'G' => Some((Key::KEY_G, true)),
        'H' => Some((Key::KEY_H, true)),
        'I' => Some((Key::KEY_I, true)),
        'J' => Some((Key::KEY_J, true)),
        'K' => Some((Key::KEY_K, true)),
        'L' => Some((Key::KEY_L, true)),
        'M' => Some((Key::KEY_M, true)),
        'N' => Some((Key::KEY_N, true)),
        'O' => Some((Key::KEY_O, true)),
        'P' => Some((Key::KEY_P, true)),
        'Q' => Some((Key::KEY_Q, true)),
        'R' => Some((Key::KEY_R, true)),
        'S' => Some((Key::KEY_S, true)),
        'T' => Some((Key::KEY_T, true)),
        'U' => Some((Key::KEY_U, true)),
        'V' => Some((Key::KEY_V, true)),
        'W' => Some((Key::KEY_W, true)),
        'X' => Some((Key::KEY_X, true)),
        'Y' => Some((Key::KEY_Y, true)),
        'Z' => Some((Key::KEY_Z, true)),

        '0' => Some((Key::KEY_0, false)),
        '1' => Some((Key::KEY_1, false)),
        '2' => Some((Key::KEY_2, false)),
        '3' => Some((Key::KEY_3, false)),
        '4' => Some((Key::KEY_4, false)),
        '5' => Some((Key::KEY_5, false)),
        '6' => Some((Key::KEY_6, false)),
        '7' => Some((Key::KEY_7, false)),
        '8' => Some((Key::KEY_8, false)),
        '9' => Some((Key::KEY_9, false)),

        '!' => Some((Key::KEY_1, true)),
        '@' => Some((Key::KEY_2, true)),
        '#' => Some((Key::KEY_3, true)),
        '$' => Some((Key::KEY_4, true)),
        '%' => Some((Key::KEY_5, true)),
        '&' => Some((Key::KEY_7, true)),
        '*' => Some((Key::KEY_8, true)),
        '(' => Some((Key::KEY_9, true)),
        ')' => Some((Key::KEY_0, true)),

        ' ' => Some((Key::KEY_SPACE, false)),
        '\n' => Some((Key::KEY_ENTER, false)),
        '\t' => Some((Key::KEY_TAB, false)),
        '-' => Some((Key::KEY_MINUS, false)),
        '_' => Some((Key::KEY_MINUS, true)),
        '=' => Some((Key::KEY_EQUAL, false)),
        '+' => Some((Key::KEY_EQUAL, true)),
        '[' => Some((Key::KEY_LEFTBRACE, false)),
        '{' => Some((Key::KEY_LEFTBRACE, true)),
        ']' => Some((Key::KEY_RIGHTBRACE, false)),
        '}' => Some((Key::KEY_RIGHTBRACE, true)),
        '\\' => Some((Key::KEY_BACKSLASH, false)),
        '|' => Some((Key::KEY_BACKSLASH, true)),
        ';' => Some((Key::KEY_SEMICOLON, false)),
        ':' => Some((Key::KEY_SEMICOLON, true)),
        ',' => Some((Key::KEY_COMMA, false)),
        '<' => Some((Key::KEY_COMMA, true)),
        '.' => Some((Key::KEY_DOT, false)),
        '>' => Some((Key::KEY_DOT, true)),
        '/' => Some((Key::KEY_SLASH, false)),
        '?' => Some((Key::KEY_SLASH, true)),

        // Dead keys (`'`, `"`, `` ` ``, `~`, `^`) and non-ASCII Unicode return None -> clipboard paste
        _ => None,
    }
}

/// Maps US-Intl dead-key punctuation for strict uinput-only `type_secret` (no clipboard).
fn map_dead_key_char(c: char) -> Option<(Key, bool)> {
    match c {
        '\'' => Some((Key::KEY_APOSTROPHE, false)),
        '"' => Some((Key::KEY_APOSTROPHE, true)),
        '`' => Some((Key::KEY_GRAVE, false)),
        '~' => Some((Key::KEY_GRAVE, true)),
        '^' => Some((Key::KEY_6, true)),
        _ => None,
    }
}
