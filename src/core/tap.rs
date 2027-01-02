use crate::config::GeneralConfig;
use crate::core::keys::{KeyCode, KeyEvent, KeyState};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tracing::warn;

/// If a key's `Release` event is missed (e.g. `Win+L` lock screen, UAC/Admin prompt,
/// sleep/Modern Standby, or keyboard disconnect), automatically evict it after this duration
/// so `TapDetector` can never become permanently stuck.
const STALE_HELD_KEY_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TapTrigger {
    OpenGrid,
    ToggleFreeMode,
}

/// Matches either an exact physical `KeyCode` (e.g. `ShiftLeft`, `KeyG`) or either side of a
/// modifier pair (e.g. `Shift`, `Ctrl`, `Alt`, `Win`/`Super`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyMatcher {
    Exact(KeyCode),
    AnyShift,
    AnyControl,
    AnyAlt,
    AnyMeta,
}

impl KeyMatcher {
    pub fn matches(self, code: KeyCode) -> bool {
        match self {
            Self::Exact(expected) => code == expected,
            Self::AnyShift => code.is_shift(),
            Self::AnyControl => code.is_ctrl(),
            Self::AnyAlt => code.is_alt(),
            Self::AnyMeta => matches!(code, KeyCode::MetaLeft | KeyCode::MetaRight),
        }
    }

    pub fn parse(token: &str) -> Option<Self> {
        let norm: String = token
            .trim()
            .chars()
            .filter(|c| !matches!(c, '_' | '-' | ' '))
            .map(|c| c.to_ascii_uppercase())
            .collect();

        match norm.as_str() {
            "SHIFTLEFT" | "LSHIFT" | "LEFTSHIFT" => Some(Self::Exact(KeyCode::ShiftLeft)),
            "SHIFTRIGHT" | "RSHIFT" | "RIGHTSHIFT" => Some(Self::Exact(KeyCode::ShiftRight)),
            "SHIFT" => Some(Self::AnyShift),

            "CONTROLLEFT" | "CTRLLEFT" | "LCTRL" | "LCONTROL" | "LEFTCTRL" | "LEFTCONTROL" => {
                Some(Self::Exact(KeyCode::ControlLeft))
            }
            "CONTROLRIGHT" | "CTRLRIGHT" | "RCTRL" | "RCONTROL" | "RIGHTCTRL" | "RIGHTCONTROL" => {
                Some(Self::Exact(KeyCode::ControlRight))
            }
            "CTRL" | "CONTROL" => Some(Self::AnyControl),

            "ALTLEFT" | "LALT" | "LEFTALT" => Some(Self::Exact(KeyCode::AltLeft)),
            "ALTRIGHT" | "RALT" | "RIGHTALT" | "ALTGR" => Some(Self::Exact(KeyCode::AltRight)),
            "ALT" => Some(Self::AnyAlt),

            "METALEFT" | "LMETA" | "LEFTMETA" | "SUPERLEFT" | "LSUPER" | "LEFTSUPER"
            | "WINLEFT" | "LWIN" | "LEFTWIN" => Some(Self::Exact(KeyCode::MetaLeft)),
            "METARIGHT" | "RMETA" | "RIGHTMETA" | "SUPERRIGHT" | "RSUPER" | "RIGHTSUPER"
            | "WINRIGHT" | "RWIN" | "RIGHTWIN" => Some(Self::Exact(KeyCode::MetaRight)),
            "META" | "SUPER" | "WIN" | "WINDOWS" => Some(Self::AnyMeta),

            _ => KeyCode::from_label(token).map(Self::Exact),
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::AnyShift => "Shift",
            Self::AnyControl => "Ctrl",
            Self::AnyAlt => "Alt",
            Self::AnyMeta => "Win",
            Self::Exact(code) => key_short_label(code),
        }
    }
}

fn key_short_label(code: KeyCode) -> &'static str {
    match code {
        KeyCode::ShiftLeft => "LShift",
        KeyCode::ShiftRight => "RShift",
        KeyCode::ControlLeft => "LCtrl",
        KeyCode::ControlRight => "RCtrl",
        KeyCode::AltLeft => "LAlt",
        KeyCode::AltRight => "RAlt",
        KeyCode::MetaLeft => "LWin",
        KeyCode::MetaRight => "RWin",
        KeyCode::Space => "Space",
        KeyCode::Enter => "Enter",
        KeyCode::Escape => "Esc",
        KeyCode::Backspace => "Bksp",
        KeyCode::Tab => "Tab",
        KeyCode::CapsLock => "CapsLock",
        KeyCode::ArrowUp => "Up",
        KeyCode::ArrowDown => "Down",
        KeyCode::ArrowLeft => "Left",
        KeyCode::ArrowRight => "Right",
        KeyCode::PageUp => "PgUp",
        KeyCode::PageDown => "PgDn",
        KeyCode::F1 => "F1",
        KeyCode::F2 => "F2",
        KeyCode::F3 => "F3",
        KeyCode::F4 => "F4",
        KeyCode::F5 => "F5",
        KeyCode::F6 => "F6",
        KeyCode::F7 => "F7",
        KeyCode::F8 => "F8",
        KeyCode::F9 => "F9",
        KeyCode::F10 => "F10",
        KeyCode::F11 => "F11",
        KeyCode::F12 => "F12",
        KeyCode::KeyA => "A",
        KeyCode::KeyB => "B",
        KeyCode::KeyC => "C",
        KeyCode::KeyD => "D",
        KeyCode::KeyE => "E",
        KeyCode::KeyF => "F",
        KeyCode::KeyG => "G",
        KeyCode::KeyH => "H",
        KeyCode::KeyI => "I",
        KeyCode::KeyJ => "J",
        KeyCode::KeyK => "K",
        KeyCode::KeyL => "L",
        KeyCode::KeyM => "M",
        KeyCode::KeyN => "N",
        KeyCode::KeyO => "O",
        KeyCode::KeyP => "P",
        KeyCode::KeyQ => "Q",
        KeyCode::KeyR => "R",
        KeyCode::KeyS => "S",
        KeyCode::KeyT => "T",
        KeyCode::KeyU => "U",
        KeyCode::KeyV => "V",
        KeyCode::KeyW => "W",
        KeyCode::KeyX => "X",
        KeyCode::KeyY => "Y",
        KeyCode::KeyZ => "Z",
        KeyCode::Digit0 => "0",
        KeyCode::Digit1 => "1",
        KeyCode::Digit2 => "2",
        KeyCode::Digit3 => "3",
        KeyCode::Digit4 => "4",
        KeyCode::Digit5 => "5",
        KeyCode::Digit6 => "6",
        KeyCode::Digit7 => "7",
        KeyCode::Digit8 => "8",
        KeyCode::Digit9 => "9",
        KeyCode::Semicolon => ";",
        KeyCode::Apostrophe => "'",
        KeyCode::Grave => "`",
        KeyCode::Comma => ",",
        KeyCode::Period => ".",
        KeyCode::Slash => "/",
        KeyCode::IntlRo => "/",
        KeyCode::IntlBackslash => "\\",
        KeyCode::Minus => "-",
        KeyCode::Equal => "=",
        KeyCode::BracketLeft => "[",
        KeyCode::BracketRight => "]",
        KeyCode::Backslash => "\\",
        KeyCode::Other(_) => "Key",
    }
}

/// An ordered sequence of 1 or more keys pressed together and released cleanly.
///
/// Order matters on `Press` (e.g. `ShiftLeft+ControlLeft` vs `ControlLeft+ShiftLeft`),
/// while `Release` can happen in any order. Triggers only once all keys are released cleanly
/// with no extra keys pressed in between.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriggerChord {
    keys: Vec<KeyMatcher>,
}

impl TriggerChord {
    /// Parses a trigger spec such as `"ShiftLeft+ControlLeft"`, `"ControlLeft"`, `"Alt+G"`,
    /// or `""` / `"none"` (disabled).
    pub fn parse(spec: &str) -> Result<Option<Self>, String> {
        let trimmed = spec.trim();
        if trimmed.is_empty()
            || matches!(
                trimmed.to_ascii_lowercase().as_str(),
                "none" | "off" | "disabled"
            )
        {
            return Ok(None);
        }

        let mut keys = Vec::new();
        for raw_part in trimmed.split('+') {
            let part = raw_part.trim();
            if part.is_empty() {
                return Err(format!("Empty key token in trigger '{spec}'"));
            }
            let matcher = KeyMatcher::parse(part)
                .ok_or_else(|| format!("Unknown key '{part}' in trigger '{spec}'"))?;
            if let KeyMatcher::Exact(code) = matcher {
                if keys.contains(&KeyMatcher::Exact(code)) {
                    return Err(format!(
                        "Duplicate physical key '{part}' in chord trigger '{spec}'"
                    ));
                }
            }
            keys.push(matcher);
        }

        if keys.is_empty() {
            Ok(None)
        } else {
            Ok(Some(Self { keys }))
        }
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn matches(&self, press_order: &[KeyCode]) -> bool {
        self.keys.len() == press_order.len()
            && self
                .keys
                .iter()
                .zip(press_order.iter())
                .all(|(matcher, &code)| matcher.matches(code))
    }

    pub fn short_label(&self) -> String {
        self.keys
            .iter()
            .map(|k| k.short_label())
            .collect::<Vec<_>>()
            .join("+")
    }
}

/// Detects standalone quick single-key taps or ordered multi-key chords for Grid & Free modes.
///
/// Default bindings:
/// - `ShiftLeft+ControlLeft` (press Left Shift, then Left Ctrl, release both) → **Grid Mode**
/// - `ControlLeft+ShiftLeft` (press Left Ctrl, then Left Shift, release both) → **Free Mode**
///
/// Guarantees normal typing, accidental solo `Ctrl`/`Shift` taps (in chord mode), shortcuts
/// (`Shift+A`, `Ctrl+C`, `Ctrl+Shift+T`, `Win+Ctrl+Shift+Left`), and long holds never
/// accidentally trigger UziMouse, while auto-evicting stale held keys if the OS ever drops a
/// `Release` event (lock screen, UAC, Modern Standby).
#[derive(Debug)]
pub struct TapDetector {
    tap_threshold: Duration,
    chord_threshold: Duration,
    grid_chord: Option<TriggerChord>,
    free_chord: Option<TriggerChord>,
    held_keys: HashMap<KeyCode, Instant>,
    gesture_started_at: Option<Instant>,
    press_order: Vec<KeyCode>,
    tainted: bool,
}

impl TapDetector {
    pub fn from_config(cfg: &GeneralConfig) -> Self {
        let defaults = GeneralConfig::default();

        let grid_chord = match TriggerChord::parse(&cfg.grid_trigger) {
            Ok(chord) => chord,
            Err(err) => {
                warn!(
                    "Invalid general.grid_trigger ({err}); falling back to '{}'",
                    defaults.grid_trigger
                );
                TriggerChord::parse(&defaults.grid_trigger)
                    .ok()
                    .flatten()
            }
        };

        let free_chord = match TriggerChord::parse(&cfg.free_trigger) {
            Ok(chord) => chord,
            Err(err) => {
                warn!(
                    "Invalid general.free_trigger ({err}); falling back to '{}'",
                    defaults.free_trigger
                );
                TriggerChord::parse(&defaults.free_trigger)
                    .ok()
                    .flatten()
            }
        };

        Self::with_chords(
            cfg.tap_threshold_ms,
            cfg.chord_threshold_ms,
            grid_chord,
            free_chord,
        )
    }

    pub fn with_chords(
        tap_threshold_ms: u64,
        chord_threshold_ms: u64,
        grid_chord: Option<TriggerChord>,
        free_chord: Option<TriggerChord>,
    ) -> Self {
        Self {
            tap_threshold: Duration::from_millis(tap_threshold_ms),
            chord_threshold: Duration::from_millis(chord_threshold_ms),
            grid_chord,
            free_chord,
            held_keys: HashMap::new(),
            gesture_started_at: None,
            press_order: Vec::new(),
            tainted: false,
        }
    }

    pub fn grid_label(&self) -> String {
        self.grid_chord
            .as_ref()
            .map(TriggerChord::short_label)
            .unwrap_or_else(|| "Off".to_string())
    }

    pub fn free_label(&self) -> String {
        self.free_chord
            .as_ref()
            .map(TriggerChord::short_label)
            .unwrap_or_else(|| "Off".to_string())
    }

    /// Compact summary string for tray menus and startup logs.
    pub fn hint_summary(&self) -> String {
        format!("{}: Grid  •  {}: Free", self.grid_label(), self.free_label())
    }

    pub fn reset(&mut self) {
        self.held_keys.clear();
        self.gesture_started_at = None;
        self.press_order.clear();
        self.tainted = false;
    }

    fn max_chord_len(&self) -> usize {
        self.grid_chord
            .as_ref()
            .map_or(0, TriggerChord::len)
            .max(self.free_chord.as_ref().map_or(0, TriggerChord::len))
    }

    fn threshold_for_len(&self, len: usize) -> Duration {
        if len <= 1 {
            self.tap_threshold
        } else {
            self.chord_threshold
        }
    }

    fn prune_stale_keys(&mut self, now: Instant) {
        if self.held_keys.is_empty() {
            return;
        }
        self.held_keys.retain(|_, last_seen| {
            now.saturating_duration_since(*last_seen) < STALE_HELD_KEY_TIMEOUT
        });
        if self.held_keys.is_empty() {
            self.gesture_started_at = None;
            self.press_order.clear();
            self.tainted = false;
        }
    }

    pub fn process(&mut self, ev: KeyEvent) -> Option<TapTrigger> {
        self.prune_stale_keys(ev.timestamp);

        match ev.state {
            KeyState::Press => {
                let was_empty = self.held_keys.is_empty();
                self.held_keys.insert(ev.code, ev.timestamp);

                if was_empty {
                    self.gesture_started_at = Some(ev.timestamp);
                    self.press_order.clear();
                    self.press_order.push(ev.code);
                    self.tainted = false;
                } else if self.gesture_started_at.is_none()
                    || self.press_order.contains(&ev.code)
                    || self.press_order.len() >= self.max_chord_len()
                {
                    self.tainted = true;
                } else {
                    self.press_order.push(ev.code);
                }
                None
            }
            KeyState::Repeat => {
                // Refresh timestamp while physically held so genuinely held keys aren't pruned
                if self.held_keys.contains_key(&ev.code) {
                    self.held_keys.insert(ev.code, ev.timestamp);
                }
                None
            }
            KeyState::Release => {
                let was_tracked = self.held_keys.remove(&ev.code).is_some();
                if !was_tracked && self.gesture_started_at.is_some() {
                    // A key that was already held before `reset()` was just released mid-gesture.
                    self.tainted = true;
                }

                if self.held_keys.is_empty() {
                    let started_at = self.gesture_started_at.take();
                    let tainted = self.tainted;
                    self.tainted = false;

                    let result = if !tainted {
                        started_at.and_then(|t0| {
                            let elapsed = ev.timestamp.saturating_duration_since(t0);
                            if elapsed > self.threshold_for_len(self.press_order.len()) {
                                return None;
                            }
                            if self
                                .grid_chord
                                .as_ref()
                                .is_some_and(|c| c.matches(&self.press_order))
                            {
                                Some(TapTrigger::OpenGrid)
                            } else if self
                                .free_chord
                                .as_ref()
                                .is_some_and(|c| c.matches(&self.press_order))
                            {
                                Some(TapTrigger::ToggleFreeMode)
                            } else {
                                None
                            }
                        })
                    } else {
                        None
                    };

                    self.press_order.clear();
                    return result;
                }
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(code: KeyCode, state: KeyState, t: Instant) -> KeyEvent {
        KeyEvent {
            code,
            state,
            timestamp: t,
        }
    }

    fn default_detector() -> TapDetector {
        TapDetector::from_config(&GeneralConfig::default())
    }

    fn legacy_single_tap_detector() -> TapDetector {
        let mut cfg = GeneralConfig::default();
        cfg.grid_trigger = "ShiftLeft".to_string();
        cfg.free_trigger = "ControlLeft".to_string();
        TapDetector::from_config(&cfg)
    }

    #[test]
    fn default_shift_then_ctrl_opens_grid() {
        let mut td = default_detector();
        let t0 = Instant::now();
        assert_eq!(td.process(ev(KeyCode::ShiftLeft, KeyState::Press, t0)), None);
        assert_eq!(
            td.process(ev(
                KeyCode::ControlLeft,
                KeyState::Press,
                t0 + Duration::from_millis(40)
            )),
            None
        );
        assert_eq!(
            td.process(ev(
                KeyCode::ShiftLeft,
                KeyState::Release,
                t0 + Duration::from_millis(100)
            )),
            None
        );
        assert_eq!(
            td.process(ev(
                KeyCode::ControlLeft,
                KeyState::Release,
                t0 + Duration::from_millis(140)
            )),
            Some(TapTrigger::OpenGrid)
        );
    }

    #[test]
    fn default_shift_then_ctrl_works_with_reverse_release_order() {
        let mut td = default_detector();
        let t0 = Instant::now();
        assert_eq!(td.process(ev(KeyCode::ShiftLeft, KeyState::Press, t0)), None);
        assert_eq!(
            td.process(ev(
                KeyCode::ControlLeft,
                KeyState::Press,
                t0 + Duration::from_millis(30)
            )),
            None
        );
        // Release ControlLeft first, then ShiftLeft
        assert_eq!(
            td.process(ev(
                KeyCode::ControlLeft,
                KeyState::Release,
                t0 + Duration::from_millis(90)
            )),
            None
        );
        assert_eq!(
            td.process(ev(
                KeyCode::ShiftLeft,
                KeyState::Release,
                t0 + Duration::from_millis(150)
            )),
            Some(TapTrigger::OpenGrid)
        );
    }

    #[test]
    fn default_ctrl_then_shift_toggles_free_mode() {
        let mut td = default_detector();
        let t0 = Instant::now();
        assert_eq!(
            td.process(ev(KeyCode::ControlLeft, KeyState::Press, t0)),
            None
        );
        assert_eq!(
            td.process(ev(
                KeyCode::ShiftLeft,
                KeyState::Press,
                t0 + Duration::from_millis(35)
            )),
            None
        );
        assert_eq!(
            td.process(ev(
                KeyCode::ShiftLeft,
                KeyState::Release,
                t0 + Duration::from_millis(100)
            )),
            None
        );
        assert_eq!(
            td.process(ev(
                KeyCode::ControlLeft,
                KeyState::Release,
                t0 + Duration::from_millis(140)
            )),
            Some(TapTrigger::ToggleFreeMode)
        );
    }

    #[test]
    fn default_solo_ctrl_or_shift_never_triggers() {
        let mut td = default_detector();
        let t0 = Instant::now();

        // Accidental solo Left Ctrl tap
        assert_eq!(
            td.process(ev(KeyCode::ControlLeft, KeyState::Press, t0)),
            None
        );
        assert_eq!(
            td.process(ev(
                KeyCode::ControlLeft,
                KeyState::Release,
                t0 + Duration::from_millis(70)
            )),
            None
        );

        // Accidental solo Left Shift tap
        let t1 = t0 + Duration::from_millis(200);
        assert_eq!(td.process(ev(KeyCode::ShiftLeft, KeyState::Press, t1)), None);
        assert_eq!(
            td.process(ev(
                KeyCode::ShiftLeft,
                KeyState::Release,
                t1 + Duration::from_millis(70)
            )),
            None
        );
    }

    #[test]
    fn default_ctrl_shift_t_shortcut_does_not_trigger() {
        let mut td = default_detector();
        let t0 = Instant::now();
        assert_eq!(
            td.process(ev(KeyCode::ControlLeft, KeyState::Press, t0)),
            None
        );
        assert_eq!(
            td.process(ev(
                KeyCode::ShiftLeft,
                KeyState::Press,
                t0 + Duration::from_millis(25)
            )),
            None
        );
        assert_eq!(
            td.process(ev(
                KeyCode::KeyT,
                KeyState::Press,
                t0 + Duration::from_millis(55)
            )),
            None
        );
        assert_eq!(
            td.process(ev(
                KeyCode::KeyT,
                KeyState::Release,
                t0 + Duration::from_millis(90)
            )),
            None
        );
        assert_eq!(
            td.process(ev(
                KeyCode::ShiftLeft,
                KeyState::Release,
                t0 + Duration::from_millis(120)
            )),
            None
        );
        assert_eq!(
            td.process(ev(
                KeyCode::ControlLeft,
                KeyState::Release,
                t0 + Duration::from_millis(150)
            )),
            None
        );
    }

    #[test]
    fn default_slow_chord_hold_does_not_trigger() {
        let mut td = default_detector();
        let t0 = Instant::now();
        assert_eq!(td.process(ev(KeyCode::ShiftLeft, KeyState::Press, t0)), None);
        assert_eq!(
            td.process(ev(
                KeyCode::ControlLeft,
                KeyState::Press,
                t0 + Duration::from_millis(100)
            )),
            None
        );
        assert_eq!(
            td.process(ev(
                KeyCode::ShiftLeft,
                KeyState::Release,
                t0 + Duration::from_millis(450)
            )),
            None
        );
        assert_eq!(
            td.process(ev(
                KeyCode::ControlLeft,
                KeyState::Release,
                t0 + Duration::from_millis(500)
            )),
            None
        );
    }

    #[test]
    fn repressing_second_key_mid_chord_taints_gesture() {
        let mut td = default_detector();
        let t0 = Instant::now();
        td.process(ev(KeyCode::ControlLeft, KeyState::Press, t0));
        td.process(ev(
            KeyCode::ShiftLeft,
            KeyState::Press,
            t0 + Duration::from_millis(30),
        ));
        td.process(ev(
            KeyCode::ShiftLeft,
            KeyState::Release,
            t0 + Duration::from_millis(70),
        ));
        td.process(ev(
            KeyCode::ShiftLeft,
            KeyState::Press,
            t0 + Duration::from_millis(100),
        ));
        td.process(ev(
            KeyCode::ShiftLeft,
            KeyState::Release,
            t0 + Duration::from_millis(130),
        ));
        assert_eq!(
            td.process(ev(
                KeyCode::ControlLeft,
                KeyState::Release,
                t0 + Duration::from_millis(160)
            )),
            None
        );
    }

    #[test]
    fn legacy_single_tap_config_still_works() {
        let mut td = legacy_single_tap_detector();
        let t0 = Instant::now();

        assert_eq!(td.process(ev(KeyCode::ShiftLeft, KeyState::Press, t0)), None);
        assert_eq!(
            td.process(ev(
                KeyCode::ShiftLeft,
                KeyState::Release,
                t0 + Duration::from_millis(80)
            )),
            Some(TapTrigger::OpenGrid)
        );

        let t1 = t0 + Duration::from_millis(300);
        assert_eq!(
            td.process(ev(KeyCode::ControlLeft, KeyState::Press, t1)),
            None
        );
        assert_eq!(
            td.process(ev(
                KeyCode::ControlLeft,
                KeyState::Release,
                t1 + Duration::from_millis(90)
            )),
            Some(TapTrigger::ToggleFreeMode)
        );

        // Shift+A must not trigger
        let t2 = t1 + Duration::from_millis(300);
        td.process(ev(KeyCode::ShiftLeft, KeyState::Press, t2));
        td.process(ev(KeyCode::KeyA, KeyState::Press, t2 + Duration::from_millis(20)));
        td.process(ev(
            KeyCode::KeyA,
            KeyState::Release,
            t2 + Duration::from_millis(50),
        ));
        assert_eq!(
            td.process(ev(
                KeyCode::ShiftLeft,
                KeyState::Release,
                t2 + Duration::from_millis(80)
            )),
            None
        );
    }

    #[test]
    fn custom_arbitrary_combinations_and_generic_modifiers_work() {
        let mut cfg = GeneralConfig::default();
        cfg.grid_trigger = "Alt+G".to_string();
        cfg.free_trigger = "Ctrl+Alt+Space".to_string();
        let mut td = TapDetector::from_config(&cfg);
        assert_eq!(td.hint_summary(), "Alt+G: Grid  •  Ctrl+Alt+Space: Free");

        let t0 = Instant::now();
        // Right Alt + G works because `Alt` matches either side
        td.process(ev(KeyCode::AltRight, KeyState::Press, t0));
        td.process(ev(KeyCode::KeyG, KeyState::Press, t0 + Duration::from_millis(30)));
        td.process(ev(
            KeyCode::KeyG,
            KeyState::Release,
            t0 + Duration::from_millis(80),
        ));
        assert_eq!(
            td.process(ev(
                KeyCode::AltRight,
                KeyState::Release,
                t0 + Duration::from_millis(120)
            )),
            Some(TapTrigger::OpenGrid)
        );

        // 3-key chord: Right Ctrl + Left Alt + Space
        let t1 = t0 + Duration::from_millis(500);
        td.process(ev(KeyCode::ControlRight, KeyState::Press, t1));
        td.process(ev(
            KeyCode::AltLeft,
            KeyState::Press,
            t1 + Duration::from_millis(30),
        ));
        td.process(ev(
            KeyCode::Space,
            KeyState::Press,
            t1 + Duration::from_millis(60),
        ));
        td.process(ev(
            KeyCode::Space,
            KeyState::Release,
            t1 + Duration::from_millis(100),
        ));
        td.process(ev(
            KeyCode::AltLeft,
            KeyState::Release,
            t1 + Duration::from_millis(130),
        ));
        assert_eq!(
            td.process(ev(
                KeyCode::ControlRight,
                KeyState::Release,
                t1 + Duration::from_millis(160)
            )),
            Some(TapTrigger::ToggleFreeMode)
        );
    }

    #[test]
    fn disabled_trigger_and_capslock_or_fn_keys_work() {
        let mut cfg = GeneralConfig::default();
        cfg.grid_trigger = "CapsLock".to_string();
        cfg.free_trigger = "none".to_string();
        let mut td = TapDetector::from_config(&cfg);
        assert_eq!(td.hint_summary(), "CapsLock: Grid  •  Off: Free");

        let t0 = Instant::now();
        td.process(ev(KeyCode::CapsLock, KeyState::Press, t0));
        assert_eq!(
            td.process(ev(
                KeyCode::CapsLock,
                KeyState::Release,
                t0 + Duration::from_millis(60)
            )),
            Some(TapTrigger::OpenGrid)
        );
    }

    #[test]
    fn missed_release_from_lock_screen_does_not_permanently_block_chords() {
        let mut td = default_detector();
        let t0 = Instant::now();
        // Simulate Win+L where Secure Desktop swallows both Release events
        assert_eq!(td.process(ev(KeyCode::MetaLeft, KeyState::Press, t0)), None);
        assert_eq!(
            td.process(ev(KeyCode::KeyL, KeyState::Press, t0 + Duration::from_millis(30))),
            None
        );

        // User unlocks 4 seconds later and presses ShiftLeft+ControlLeft -> stale keys pruned!
        let t_unlock = t0 + Duration::from_secs(4);
        assert_eq!(
            td.process(ev(KeyCode::ShiftLeft, KeyState::Press, t_unlock)),
            None
        );
        assert_eq!(
            td.process(ev(
                KeyCode::ControlLeft,
                KeyState::Press,
                t_unlock + Duration::from_millis(30)
            )),
            None
        );
        assert_eq!(
            td.process(ev(
                KeyCode::ControlLeft,
                KeyState::Release,
                t_unlock + Duration::from_millis(90)
            )),
            None
        );
        assert_eq!(
            td.process(ev(
                KeyCode::ShiftLeft,
                KeyState::Release,
                t_unlock + Duration::from_millis(130)
            )),
            Some(TapTrigger::OpenGrid)
        );
    }
}
