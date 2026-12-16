use crate::config::FreeModeConfig;
use crate::core::grid::MouseButton;
use crate::core::keys::{KeyCode, KeyState};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FreeOverlayState {
    pub active: bool,
    pub dragging: bool,
    pub speed_mode: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FreeAction {
    None,
    Click(MouseButton),
    ButtonDown(MouseButton),
    ButtonUp(MouseButton),
    Scroll { dx: i32, dy: i32 },
    /// Exit Free mode (includes whether a drag button must be released first).
    Exit { release_drag: bool },
}

#[derive(Debug)]
pub struct FreeModeEngine {
    cfg: FreeModeConfig,
    up: bool,
    down: bool,
    left: bool,
    right: bool,
    shift_held: bool,
    alt_held: bool,
    space_held: bool,
    drag_locked: bool,
    ctrl_pressed_clean: bool,
    acc_x: f64,
    acc_y: f64,
}

impl FreeModeEngine {
    pub fn new(cfg: FreeModeConfig) -> Self {
        Self {
            cfg,
            up: false,
            down: false,
            left: false,
            right: false,
            shift_held: false,
            alt_held: false,
            space_held: false,
            drag_locked: false,
            ctrl_pressed_clean: false,
            acc_x: 0.0,
            acc_y: 0.0,
        }
    }

    pub fn is_dragging(&self) -> bool {
        self.space_held || self.drag_locked
    }

    pub fn overlay_state(&self) -> FreeOverlayState {
        let speed_mode = if self.shift_held {
            "fast"
        } else if self.alt_held {
            "slow"
        } else {
            "normal"
        };
        FreeOverlayState {
            active: true,
            dragging: self.is_dragging(),
            speed_mode: speed_mode.to_string(),
        }
    }

    pub fn handle_key(&mut self, code: KeyCode, state: KeyState) -> FreeAction {
        let is_down = state != KeyState::Release;

        // Track CtrlLeft tap inside Free mode to toggle it off cleanly.
        if code == KeyCode::ControlLeft {
            match state {
                KeyState::Press => {
                    self.ctrl_pressed_clean = true;
                    return FreeAction::None;
                }
                KeyState::Release => {
                    if self.ctrl_pressed_clean {
                        self.ctrl_pressed_clean = false;
                        return self.exit();
                    }
                    return FreeAction::None;
                }
                KeyState::Repeat => return FreeAction::None,
            }
        } else if state == KeyState::Press {
            self.ctrl_pressed_clean = false;
        }

        // Spacebar: tap = left-click, hold + arrows = left-button drag!
        if code == KeyCode::Space {
            return match state {
                KeyState::Press => {
                    if self.drag_locked {
                        self.drag_locked = false;
                        FreeAction::ButtonUp(MouseButton::Left)
                    } else if !self.space_held {
                        self.space_held = true;
                        FreeAction::ButtonDown(MouseButton::Left)
                    } else {
                        FreeAction::None
                    }
                }
                KeyState::Release => {
                    if self.space_held {
                        self.space_held = false;
                        FreeAction::ButtonUp(MouseButton::Left)
                    } else {
                        FreeAction::None
                    }
                }
                KeyState::Repeat => FreeAction::None,
            };
        }

        // Direction keys (Arrow keys)
        match code {
            KeyCode::ArrowUp => {
                self.up = is_down;
                return FreeAction::None;
            }
            KeyCode::ArrowDown => {
                self.down = is_down;
                return FreeAction::None;
            }
            KeyCode::ArrowLeft => {
                self.left = is_down;
                return FreeAction::None;
            }
            KeyCode::ArrowRight => {
                self.right = is_down;
                return FreeAction::None;
            }
            _ => {}
        }

        // Speed modifiers
        if code.is_shift() {
            self.shift_held = is_down;
            return FreeAction::None;
        }
        if code.is_alt() {
            self.alt_held = is_down;
            return FreeAction::None;
        }

        // Scroll keys support Press + Repeat for smooth scrolling
        if matches!(state, KeyState::Press | KeyState::Repeat) {
            let step = self.cfg.scroll_step.max(1);
            match code {
                KeyCode::PageUp | KeyCode::KeyW => {
                    return FreeAction::Scroll { dx: 0, dy: step };
                }
                KeyCode::PageDown | KeyCode::KeyS => {
                    return FreeAction::Scroll { dx: 0, dy: -step };
                }
                KeyCode::KeyQ => {
                    return FreeAction::Scroll { dx: -step, dy: 0 };
                }
                KeyCode::KeyE => {
                    return FreeAction::Scroll { dx: step, dy: 0 };
                }
                _ => {}
            }
        }

        if state != KeyState::Press {
            return FreeAction::None;
        }

        match code {
            KeyCode::Escape | KeyCode::MetaLeft | KeyCode::MetaRight => self.exit(),
            KeyCode::KeyR => FreeAction::Click(MouseButton::Right),
            KeyCode::KeyM => FreeAction::Click(MouseButton::Middle),
            KeyCode::KeyD => {
                if self.drag_locked {
                    self.drag_locked = false;
                    if !self.space_held {
                        FreeAction::ButtonUp(MouseButton::Left)
                    } else {
                        FreeAction::None
                    }
                } else {
                    self.drag_locked = true;
                    if !self.space_held {
                        FreeAction::ButtonDown(MouseButton::Left)
                    } else {
                        FreeAction::None
                    }
                }
            }
            _ => FreeAction::None,
        }
    }

    /// Computes relative cursor delta `(dx, dy)` for a frame of duration `dt_secs`.
    pub fn tick(&mut self, dt_secs: f64) -> Option<(i32, i32)> {
        let mut vx = 0.0_f64;
        let mut vy = 0.0_f64;
        if self.left {
            vx -= 1.0;
        }
        if self.right {
            vx += 1.0;
        }
        if self.up {
            vy -= 1.0;
        }
        if self.down {
            vy += 1.0;
        }

        if vx == 0.0 && vy == 0.0 {
            self.acc_x = 0.0;
            self.acc_y = 0.0;
            return None;
        }

        // Normalize diagonal movement so moving diagonally isn't 1.41x faster.
        if vx != 0.0 && vy != 0.0 {
            let inv = std::f64::consts::FRAC_1_SQRT_2;
            vx *= inv;
            vy *= inv;
        }

        let mult = if self.shift_held {
            self.cfg.fast_multiplier
        } else if self.alt_held {
            self.cfg.slow_multiplier
        } else {
            1.0
        };

        let speed = self.cfg.base_speed_px_per_sec * mult;
        self.acc_x += vx * speed * dt_secs;
        self.acc_y += vy * speed * dt_secs;

        let dx = self.acc_x.trunc() as i32;
        let dy = self.acc_y.trunc() as i32;
        self.acc_x -= dx as f64;
        self.acc_y -= dy as f64;

        if dx == 0 && dy == 0 {
            None
        } else {
            Some((dx, dy))
        }
    }

    pub fn exit_on_click(&self) -> bool {
        self.cfg.exit_on_click
    }

    fn exit(&mut self) -> FreeAction {
        let release_drag = self.is_dragging();
        self.space_held = false;
        self.drag_locked = false;
        self.up = false;
        self.down = false;
        self.left = false;
        self.right = false;
        FreeAction::Exit { release_drag }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrow_keys_and_clicks_work() {
        let mut free = FreeModeEngine::new(FreeModeConfig::default());

        assert_eq!(free.handle_key(KeyCode::ArrowRight, KeyState::Press), FreeAction::None);
        let delta = free.tick(0.1).expect("should move right");
        assert!(delta.0 > 50);
        assert_eq!(delta.1, 0);

        // Tap Space = ButtonDown then ButtonUp (left click)
        assert_eq!(
            free.handle_key(KeyCode::Space, KeyState::Press),
            FreeAction::ButtonDown(MouseButton::Left)
        );
        assert!(free.is_dragging());
        assert_eq!(free.handle_key(KeyCode::Space, KeyState::Repeat), FreeAction::None);
        assert_eq!(
            free.handle_key(KeyCode::Space, KeyState::Release),
            FreeAction::ButtonUp(MouseButton::Left)
        );
        assert!(!free.is_dragging());

        assert_eq!(
            free.handle_key(KeyCode::KeyR, KeyState::Press),
            FreeAction::Click(MouseButton::Right)
        );
        assert_eq!(
            free.handle_key(KeyCode::KeyM, KeyState::Press),
            FreeAction::Click(MouseButton::Middle)
        );

        // Drag lock via D then Escape releases drag automatically
        assert_eq!(
            free.handle_key(KeyCode::KeyD, KeyState::Press),
            FreeAction::ButtonDown(MouseButton::Left)
        );
        assert_eq!(
            free.handle_key(KeyCode::Escape, KeyState::Press),
            FreeAction::Exit { release_drag: true }
        );
    }

    #[test]
    fn hold_space_drags_and_escape_releases() {
        let mut free = FreeModeEngine::new(FreeModeConfig::default());

        assert_eq!(
            free.handle_key(KeyCode::Space, KeyState::Press),
            FreeAction::ButtonDown(MouseButton::Left)
        );
        assert_eq!(free.handle_key(KeyCode::ArrowDown, KeyState::Press), FreeAction::None);
        assert!(free.tick(0.1).is_some());
        assert!(free.is_dragging());

        assert_eq!(
            free.handle_key(KeyCode::Escape, KeyState::Press),
            FreeAction::Exit { release_drag: true }
        );
        assert!(!free.is_dragging());
    }
}
