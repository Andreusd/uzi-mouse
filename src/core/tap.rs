use crate::core::keys::{KeyCode, KeyEvent, KeyState};
use std::collections::HashSet;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TapTrigger {
    OpenGrid,
    ToggleFreeMode,
}

/// Detects standalone quick single-taps of Left Shift (Grid) and Left Control (Free mode).
///
/// Guarantees normal typing and shortcuts (`Shift+A`, `Ctrl+C`, `Ctrl+Shift+T`, long holds)
/// never accidentally trigger UziMouse.
#[derive(Debug)]
pub struct TapDetector {
    threshold: Duration,
    held_keys: HashSet<KeyCode>,
    candidate: Option<(KeyCode, Instant)>,
    tainted: bool,
}

impl TapDetector {
    pub fn new(threshold_ms: u64) -> Self {
        Self {
            threshold: Duration::from_millis(threshold_ms),
            held_keys: HashSet::new(),
            candidate: None,
            tainted: false,
        }
    }

    pub fn reset(&mut self) {
        self.held_keys.clear();
        self.candidate = None;
        self.tainted = false;
    }

    pub fn process(&mut self, ev: KeyEvent) -> Option<TapTrigger> {
        match ev.state {
            KeyState::Press => {
                let was_empty = self.held_keys.is_empty();
                self.held_keys.insert(ev.code);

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
            KeyState::Repeat => None,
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
}
