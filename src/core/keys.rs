use std::time::Instant;

/// Physical keyboard layout used to interpret grid labels and scancodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyboardLayout {
    Us,
    Abnt2,
}

impl KeyboardLayout {
    pub fn from_config_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "abnt" | "abnt2" | "br" | "pt-br" | "pt_br" => Some(Self::Abnt2),
            "us" | "us+intl" | "en" | "ansi" => Some(Self::Us),
            _ => None,
        }
    }

    /// Default 10 home-row column labels for this layout.
    pub fn default_col_labels(self) -> Vec<String> {
        match self {
            Self::Abnt2 => ["A", "S", "D", "F", "G", "H", "J", "K", "L", "Ç"],
            Self::Us => ["A", "S", "D", "F", "G", "H", "J", "K", "L", ";"],
        }
        .into_iter()
        .map(String::from)
        .collect()
    }

    /// Default 30 three-row labels (10x3 physical keyboard block) for rows & subgrid.
    pub fn default_three_row_labels(self) -> Vec<String> {
        match self {
            Self::Abnt2 => [
                "Q", "W", "E", "R", "T", "Y", "U", "I", "O", "P",
                "A", "S", "D", "F", "G", "H", "J", "K", "L", "Ç",
                "Z", "X", "C", "V", "B", "N", "M", ",", ".", ";",
            ],
            Self::Us => [
                "Q", "W", "E", "R", "T", "Y", "U", "I", "O", "P",
                "A", "S", "D", "F", "G", "H", "J", "K", "L", ";",
                "Z", "X", "C", "V", "B", "N", "M", ",", ".", "/",
            ],
        }
        .into_iter()
        .map(String::from)
        .collect()
    }
}

/// Platform-agnostic physical key codes used by the UziMouse core engine.
/// Linux (`evdev`) and future Windows (`VK_*` / scan codes) backends translate native codes into this enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyCode {
    KeyA, KeyB, KeyC, KeyD, KeyE, KeyF, KeyG, KeyH, KeyI, KeyJ,
    KeyK, KeyL, KeyM, KeyN, KeyO, KeyP, KeyQ, KeyR, KeyS, KeyT,
    KeyU, KeyV, KeyW, KeyX, KeyY, KeyZ,

    Digit0, Digit1, Digit2, Digit3, Digit4,
    Digit5, Digit6, Digit7, Digit8, Digit9,

    /// Physical key right of `L` (`;` on US, `Ç` on ABNT2).
    Semicolon,
    /// Physical key right of `Semicolon` (`'` on US, `~` on ABNT2).
    Apostrophe,
    /// Physical key left of `1` (`` ` `` on US, `'` on ABNT2).
    Grave,
    Comma,
    Period,
    /// Physical key right of `.` (`/` on US, `;` on ABNT2).
    Slash,
    /// Physical ABNT2 extra key right of `;` (`/` on ABNT2, `KEY_RO`).
    IntlRo,
    /// Physical ABNT2/ISO extra key left of `Z` (`\` on ABNT2, `KEY_102ND`).
    IntlBackslash,
    Minus,
    Equal,
    /// Physical key right of `P` (`[` on US, `´` on ABNT2).
    BracketLeft,
    /// Physical key right of `BracketLeft` (`]` on US, `[` on ABNT2).
    BracketRight,
    /// Physical key right of `Apostrophe`/`BracketRight` (`\` on US, `]` on ABNT2).
    Backslash,

    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    PageUp,
    PageDown,

    Space,
    Enter,
    Escape,
    Backspace,
    Tab,
    CapsLock,

    F1, F2, F3, F4, F5, F6,
    F7, F8, F9, F10, F11, F12,

    ShiftLeft,
    ShiftRight,
    ControlLeft,
    ControlRight,
    AltLeft,
    AltRight,
    MetaLeft,
    MetaRight,

    /// Any other physical key not explicitly bound (still tracked so combos taint taps).
    Other(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyState {
    Press,
    Release,
    Repeat,
}

#[derive(Debug, Clone, Copy)]
pub struct KeyEvent {
    pub code: KeyCode,
    pub state: KeyState,
    pub timestamp: Instant,
}

impl KeyCode {
    pub fn from_label_for_layout(label: &str, layout: KeyboardLayout) -> Option<Self> {
        let trimmed = label.trim();
        let upper = trimmed.to_uppercase();

        // Layout-specific physical key mappings first
        if layout == KeyboardLayout::Abnt2 {
            match upper.as_str() {
                "Ç" | "CEDILLA" => return Some(Self::Semicolon),
                ";" | "SEMICOLON" => return Some(Self::Slash),
                "/" | "SLASH" => return Some(Self::IntlRo),
                "\\" | "BACKSLASH" => return Some(Self::IntlBackslash),
                "´" | "ACUTE" => return Some(Self::BracketLeft),
                "[" => return Some(Self::BracketRight),
                "~" | "TILDE" => return Some(Self::Apostrophe),
                "]" => return Some(Self::Backslash),
                "'" => return Some(Self::Grave),
                _ => {}
            }
        }

        Self::from_label(&upper)
    }

    pub fn from_label(label: &str) -> Option<Self> {
        match label.trim().to_uppercase().as_str() {
            "A" => Some(Self::KeyA),
            "B" => Some(Self::KeyB),
            "C" => Some(Self::KeyC),
            "D" => Some(Self::KeyD),
            "E" => Some(Self::KeyE),
            "F" => Some(Self::KeyF),
            "G" => Some(Self::KeyG),
            "H" => Some(Self::KeyH),
            "I" => Some(Self::KeyI),
            "J" => Some(Self::KeyJ),
            "K" => Some(Self::KeyK),
            "L" => Some(Self::KeyL),
            "M" => Some(Self::KeyM),
            "N" => Some(Self::KeyN),
            "O" => Some(Self::KeyO),
            "P" => Some(Self::KeyP),
            "Q" => Some(Self::KeyQ),
            "R" => Some(Self::KeyR),
            "S" => Some(Self::KeyS),
            "T" => Some(Self::KeyT),
            "U" => Some(Self::KeyU),
            "V" => Some(Self::KeyV),
            "W" => Some(Self::KeyW),
            "X" => Some(Self::KeyX),
            "Y" => Some(Self::KeyY),
            "Z" => Some(Self::KeyZ),
            "0" => Some(Self::Digit0),
            "1" => Some(Self::Digit1),
            "2" => Some(Self::Digit2),
            "3" => Some(Self::Digit3),
            "4" => Some(Self::Digit4),
            "5" => Some(Self::Digit5),
            "6" => Some(Self::Digit6),
            "7" => Some(Self::Digit7),
            "8" => Some(Self::Digit8),
            "9" => Some(Self::Digit9),
            "Ç" | "CEDILLA" => Some(Self::Semicolon),
            ";" | "SEMICOLON" => Some(Self::Semicolon),
            "'" | "APOSTROPHE" => Some(Self::Apostrophe),
            "`" | "GRAVE" => Some(Self::Grave),
            "," | "COMMA" => Some(Self::Comma),
            "." | "PERIOD" => Some(Self::Period),
            "/" | "SLASH" => Some(Self::Slash),
            "\\" | "BACKSLASH" => Some(Self::Backslash),
            "-" | "MINUS" => Some(Self::Minus),
            "=" | "EQUAL" => Some(Self::Equal),
            "[" => Some(Self::BracketLeft),
            "]" => Some(Self::BracketRight),
            "UP" | "ARROWUP" => Some(Self::ArrowUp),
            "DOWN" | "ARROWDOWN" => Some(Self::ArrowDown),
            "LEFT" | "ARROWLEFT" => Some(Self::ArrowLeft),
            "RIGHT" | "ARROWRIGHT" => Some(Self::ArrowRight),
            "SPACE" => Some(Self::Space),
            "ENTER" | "RETURN" => Some(Self::Enter),
            "ESC" | "ESCAPE" => Some(Self::Escape),
            "BACKSPACE" | "BKSP" => Some(Self::Backspace),
            "TAB" => Some(Self::Tab),
            "CAPSLOCK" | "CAPS" | "CAPS_LOCK" => Some(Self::CapsLock),
            "PGUP" | "PAGEUP" | "PAGE_UP" => Some(Self::PageUp),
            "PGDN" | "PAGEDOWN" | "PAGE_DOWN" => Some(Self::PageDown),
            "F1" => Some(Self::F1),
            "F2" => Some(Self::F2),
            "F3" => Some(Self::F3),
            "F4" => Some(Self::F4),
            "F5" => Some(Self::F5),
            "F6" => Some(Self::F6),
            "F7" => Some(Self::F7),
            "F8" => Some(Self::F8),
            "F9" => Some(Self::F9),
            "F10" => Some(Self::F10),
            "F11" => Some(Self::F11),
            "F12" => Some(Self::F12),
            _ => None,
        }
    }

    pub fn is_shift(self) -> bool {
        matches!(self, Self::ShiftLeft | Self::ShiftRight)
    }

    pub fn is_ctrl(self) -> bool {
        matches!(self, Self::ControlLeft | Self::ControlRight)
    }

    pub fn is_alt(self) -> bool {
        matches!(self, Self::AltLeft | Self::AltRight)
    }
}
