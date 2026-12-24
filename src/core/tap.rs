use crate::core::keys::{KeyCode, KeyEvent, KeyState};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// If a key's `Release` event is missed (e.g. `Win+L` lock screen, UAC/Admin prompt,
/// sleep/Modern Standby, or keyboard disconnect), automatically evict it after this duration
/// so `TapDetector` can never become permanently stuck.
const STALE_HELD_KEY_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TapTrigger {
    OpenGrid,
    ToggleFreeMode,
}

/// Detects standalone quick single-taps of Left Shift (Grid) and Left Control (Free mode).
///
/// Guarantees normal typing and shortcuts (`Shift+A`, `Ctrl+C`, `Ctrl+Shift+T`, long holds)
/// never accidentally trigger UziMouse, while auto-evicting stale held keys if the OS ever
/// drops a `Release` event (lock screen, UAC, Modern Standby).
#[derive(Debug)]
pub struct TapDetector {
    threshold: Duration,
    held_keys: HashMap<KeyCode, Instant>,
    candidate: Option<(KeyCode, Instant)>,
    tainted: bool,
}

impl TapDetector {
    pub fn new(threshold_ms: u64) -> Self {
        Self {
            threshold: Duration::from_millis(threshold_ms),
            held_keys: HashMap::new(),
            candidate: None,
            tainted: false,
        }
    }

    pub fn reset(&mut self) {
        self.held_keys.clear();
        self.candidate = None;
        self.tainted = false;
    }

    fn prune_stale_keys(&mut self, now: Instant) {
        self.held_keys
            .retain(|_, last_seen| now.saturating_duration_since(*last_seen) < STALE_HELD_KEY_TIMEOUT);
        if let Some((_, pressed_at)) = self.candidate {
            if now.saturating_duration_since(pressed_at) >= STALE_HELD_KEY_TIMEOUT {
                self.candidate = None;
                self.tainted = false;
            }
        }
    }

    pub fn process(&mut self, ev: KeyEvent) -> Option<TapTrigger> {
        self.prune_stale_keys(ev.timestamp);

        match ev.state {
            KeyState::Press => {
                let was_empty = self.held_keys.is_empty();
                self.held_keys.insert(ev.code, ev.timestamp);

                if Self::is_trigger_key(ev.code) && was_empty && self.candidate.is_none() {
                    self.candidate = Some((ev.code, ev.timestamp));
                    self.tainted = false;
                } else {
                    // Another key was pressed (or modifier was pressed while another key is held):
                    // taint any active candidate so shortcuts never trigger.
                    self.tainted = true;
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
                self.held_keys.remove(&ev.code);

                if let Some((cand_code, pressed_at)) = self.candidate {
                    if cand_code == ev.code {
                        self.candidate = None;
                        let elapsed = ev.timestamp.saturating_duration_since(pressed_at);
                        let clean_tap = !self.tainted
                            && self.held_keys.is_empty()
                            && elapsed <= self.threshold;
                        self.tainted = false;

                        if clean_tap {
                            return match cand_code {
                                KeyCode::ShiftLeft => Some(TapTrigger::OpenGrid),
                                KeyCode::ControlLeft => Some(TapTrigger::ToggleFreeMode),
                                _ => None,
                            };
                        }
                    } else {
                        self.tainted = true;
                    }
                }
                None
            }
        }
    }

    fn is_trigger_key(code: KeyCode) -> bool {
        matches!(code, KeyCode::ShiftLeft | KeyCode::ControlLeft)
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

    #[test]
    fn quick_shift_tap_triggers_grid() {
        let mut td = TapDetector::new(250);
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
    }

    #[test]
    fn quick_ctrl_tap_triggers_free_mode() {
        let mut td = TapDetector::new(250);
        let t0 = Instant::now();
        assert_eq!(td.process(ev(KeyCode::ControlLeft, KeyState::Press, t0)), None);
        assert_eq!(
            td.process(ev(
                KeyCode::ControlLeft,
                KeyState::Release,
                t0 + Duration::from_millis(90)
            )),
            Some(TapTrigger::ToggleFreeMode)
        );
    }

    #[test]
    fn shift_plus_letter_does_not_trigger() {
        let mut td = TapDetector::new(250);
        let t0 = Instant::now();
        assert_eq!(td.process(ev(KeyCode::ShiftLeft, KeyState::Press, t0)), None);
        assert_eq!(
            td.process(ev(KeyCode::KeyA, KeyState::Press, t0 + Duration::from_millis(20))),
            None
        );
        assert_eq!(
            td.process(ev(KeyCode::KeyA, KeyState::Release, t0 + Duration::from_millis(50))),
            None
        );
        assert_eq!(
            td.process(ev(
                KeyCode::ShiftLeft,
                KeyState::Release,
                t0 + Duration::from_millis(80)
            )),
            None
        );
    }

    #[test]
    fn long_hold_does_not_trigger() {
        let mut td = TapDetector::new(250);
        let t0 = Instant::now();
        assert_eq!(td.process(ev(KeyCode::ShiftLeft, KeyState::Press, t0)), None);
        assert_eq!(
            td.process(ev(
                KeyCode::ShiftLeft,
                KeyState::Release,
                t0 + Duration::from_millis(400)
            )),
            None
        );
    }

    #[test]
    fn ctrl_shift_combo_does_not_trigger() {
        let mut td = TapDetector::new(250);
        let t0 = Instant::now();
        assert_eq!(td.process(ev(KeyCode::ControlLeft, KeyState::Press, t0)), None);
        assert_eq!(
            td.process(ev(KeyCode::ShiftLeft, KeyState::Press, t0 + Duration::from_millis(20))),
            None
        );
        assert_eq!(
            td.process(ev(
                KeyCode::ShiftLeft,
                KeyState::Release,
                t0 + Duration::from_millis(40)
            )),
            None
        );
        assert_eq!(
            td.process(ev(
                KeyCode::ControlLeft,
                KeyState::Release,
                t0 + Duration::from_millis(60)
            )),
            None
        );
    }

    #[test]
    fn missed_release_from_lock_screen_does_not_permanently_block_taps() {
        let mut td = TapDetector::new(250);
        let t0 = Instant::now();
        // Simulate Win+L where Secure Desktop swallows both Release events
        assert_eq!(td.process(ev(KeyCode::MetaLeft, KeyState::Press, t0)), None);
        assert_eq!(
            td.process(ev(KeyCode::KeyL, KeyState::Press, t0 + Duration::from_millis(30))),
            None
        );

        // User unlocks 4 seconds later and taps Left Shift -> stale keys pruned, triggers cleanly!
        let t_unlock = t0 + Duration::from_secs(4);
        assert_eq!(
            td.process(ev(KeyCode::ShiftLeft, KeyState::Press, t_unlock)),
            None
        );
        assert_eq!(
            td.process(ev(
                KeyCode::ShiftLeft,
                KeyState::Release,
                t_unlock + Duration::from_millis(70)
            )),
            Some(TapTrigger::OpenGrid)
        );
    }
}
