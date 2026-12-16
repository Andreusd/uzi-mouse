use crate::config::GridConfig;
use crate::core::geometry::{Monitor, Point, Rect};
use crate::core::keys::{KeyCode, KeyState, KeyboardLayout};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GridAction {
    LeftClick,
    RightClick,
    MiddleClick,
    MoveOnly,
}

impl GridAction {
    pub fn button(self) -> Option<MouseButton> {
        match self {
            Self::LeftClick => Some(MouseButton::Left),
            Self::RightClick => Some(MouseButton::Right),
            Self::MiddleClick => Some(MouseButton::Middle),
            Self::MoveOnly => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum GridStage {
    Main {
        selected_col: Option<usize>,
    },
    Subgrid {
        col: usize,
        row: usize,
        cell_rect: Rect,
    },
}

/// Full visual state sent to the OverlayBackend (GNOME Shell extension / future Windows overlay).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GridOverlayState {
    pub monitor_index: usize,
    pub monitor_rect: Rect,
    pub col_labels: Vec<String>,
    pub row_labels: Vec<String>,
    pub subgrid_cols: usize,
    pub subgrid_rows: usize,
    pub subgrid_labels: Vec<String>,
    pub stage: GridStage,
    pub action: GridAction,
}

#[derive(Debug, Clone, PartialEq)]
pub enum GridOutcome {
    /// Grid visual state updated — redraw overlay.
    Updated,
    /// User wants to switch to another monitor (`Tab`).
    SwitchMonitor,
    /// User cancelled (`Escape`).
    Cancelled,
    /// Final target selected — move mouse, click (unless MoveOnly), and close overlay.
    Complete {
        target: Point,
        action: GridAction,
    },
    /// Key was ignored; no redraw needed.
    Ignored,
}

#[derive(Debug)]
pub struct GridEngine {
    col_keys: Vec<KeyCode>,
    col_labels: Vec<String>,
    row_keys: Vec<KeyCode>,
    row_labels: Vec<String>,
    subgrid_cols: usize,
    subgrid_rows: usize,
    subgrid_keys: Vec<KeyCode>,
    subgrid_labels: Vec<String>,
    click_immediately: bool,

    monitor: Monitor,
    stage: GridStage,
    action: GridAction,
    shift_held: bool,
    alt_held: bool,
    ctrl_held: bool,
}

impl GridEngine {
    pub fn new(cfg: &GridConfig, monitor: Monitor, active_layout: KeyboardLayout) -> Self {
        let layout = KeyboardLayout::from_config_str(&cfg.layout).unwrap_or(active_layout);

        let raw_cols = if cfg.col_keys.is_empty() {
            layout.default_col_labels()
        } else {
            cfg.col_keys.clone()
        };
        let raw_rows = if cfg.row_keys.is_empty() {
            layout.default_three_row_labels()
        } else {
            cfg.row_keys.clone()
        };
        let raw_sub = if cfg.subgrid_keys.is_empty() {
            layout.default_three_row_labels()
        } else {
            cfg.subgrid_keys.clone()
        };

        let (col_keys, col_labels) = parse_key_list(&raw_cols, layout);
        let (row_keys, row_labels) = parse_key_list(&raw_rows, layout);
        let (subgrid_keys, subgrid_labels) = parse_key_list(&raw_sub, layout);

        Self {
            col_keys,
            col_labels,
            row_keys,
            row_labels,
            subgrid_cols: cfg.subgrid_cols.max(1),
            subgrid_rows: cfg.subgrid_rows.max(1),
            subgrid_keys,
            subgrid_labels,
            click_immediately: cfg.click_immediately,
            monitor,
            stage: GridStage::Main { selected_col: None },
            action: if cfg.click_immediately {
                GridAction::LeftClick
            } else {
                GridAction::MoveOnly
            },
            shift_held: false,
            alt_held: false,
            ctrl_held: false,
        }
    }

    pub fn set_monitor(&mut self, monitor: Monitor) {
        self.monitor = monitor;
        self.stage = GridStage::Main { selected_col: None };
    }

    pub fn monitor_index(&self) -> usize {
        self.monitor.index
    }

    pub fn overlay_state(&self) -> GridOverlayState {
        GridOverlayState {
            monitor_index: self.monitor.index,
            monitor_rect: self.monitor.rect,
            col_labels: self.col_labels.clone(),
            row_labels: self.row_labels.clone(),
            subgrid_cols: self.subgrid_cols,
            subgrid_rows: self.subgrid_rows,
            subgrid_labels: self.subgrid_labels.clone(),
            stage: self.stage.clone(),
            action: self.effective_action(),
        }
    }

    fn effective_action(&self) -> GridAction {
        if self.shift_held {
            GridAction::RightClick
        } else if self.alt_held {
            GridAction::MiddleClick
        } else if self.ctrl_held {
            GridAction::MoveOnly
        } else {
            self.action
        }
    }

    pub fn handle_key(&mut self, code: KeyCode, state: KeyState) -> GridOutcome {
        // Track modifiers so holding Shift/Alt/Ctrl on final key overrides click type.
        if code.is_shift() {
            let prev = self.effective_action();
            self.shift_held = state != KeyState::Release;
            return if self.effective_action() != prev {
                GridOutcome::Updated
            } else {
                GridOutcome::Ignored
            };
        }
        if code.is_alt() {
            let prev = self.effective_action();
            self.alt_held = state != KeyState::Release;
            return if self.effective_action() != prev {
                GridOutcome::Updated
            } else {
                GridOutcome::Ignored
            };
        }
        if code.is_ctrl() {
            let prev = self.effective_action();
            self.ctrl_held = state != KeyState::Release;
            return if self.effective_action() != prev {
                GridOutcome::Updated
            } else {
                GridOutcome::Ignored
            };
        }

        if state != KeyState::Press {
            return GridOutcome::Ignored;
        }

        match code {
            KeyCode::Escape | KeyCode::MetaLeft | KeyCode::MetaRight => {
                return GridOutcome::Cancelled
            }
            KeyCode::Tab => return GridOutcome::SwitchMonitor,
            KeyCode::Digit1 => {
                self.action = GridAction::LeftClick;
                return GridOutcome::Updated;
            }
            KeyCode::Digit2 => {
                self.action = GridAction::RightClick;
                return GridOutcome::Updated;
            }
            KeyCode::Digit3 => {
                self.action = GridAction::MiddleClick;
                return GridOutcome::Updated;
            }
            KeyCode::Digit4 => {
                self.action = GridAction::MoveOnly;
                return GridOutcome::Updated;
            }
            KeyCode::Backspace => {
                return match self.stage {
                    GridStage::Subgrid { col, .. } => {
                        self.stage = GridStage::Main {
                            selected_col: Some(col),
                        };
                        GridOutcome::Updated
                    }
                    GridStage::Main {
                        selected_col: Some(_),
                    } => {
                        self.stage = GridStage::Main { selected_col: None };
                        GridOutcome::Updated
                    }
                    GridStage::Main { selected_col: None } => GridOutcome::Cancelled,
                };
            }
            _ => {}
        }

        match self.stage.clone() {
            GridStage::Main { selected_col: None } => {
                if let Some(col) = self.col_keys.iter().position(|&k| k == code) {
                    self.stage = GridStage::Main {
                        selected_col: Some(col),
                    };
                    GridOutcome::Updated
                } else {
                    GridOutcome::Ignored
                }
            }
            GridStage::Main {
                selected_col: Some(col),
            } => {
                if let Some(row) = self.row_keys.iter().position(|&k| k == code) {
                    let cell_rect = self.monitor.rect.cell(
                        self.col_keys.len(),
                        self.row_keys.len(),
                        col,
                        row,
                    );
                    self.stage = GridStage::Subgrid {
                        col,
                        row,
                        cell_rect,
                    };
                    GridOutcome::Updated
                } else {
                    GridOutcome::Ignored
                }
            }
            GridStage::Subgrid { cell_rect, .. } => {
                if code == KeyCode::Space || code == KeyCode::Enter {
                    let action = if self.click_immediately {
                        self.effective_action()
                    } else {
                        GridAction::LeftClick
                    };
                    return GridOutcome::Complete {
                        target: cell_rect.center(),
                        action,
                    };
                }

                if let Some(idx) = self.subgrid_keys.iter().position(|&k| k == code) {
                    let sub_col = idx % self.subgrid_cols;
                    let sub_row = idx / self.subgrid_cols;
                    if sub_row < self.subgrid_rows {
                        let sub_rect = cell_rect.cell(
                            self.subgrid_cols,
                            self.subgrid_rows,
                            sub_col,
                            sub_row,
                        );
                        return GridOutcome::Complete {
                            target: sub_rect.center(),
                            action: self.effective_action(),
                        };
                    }
                }
                GridOutcome::Ignored
            }
        }
    }
}

fn parse_key_list(labels: &[String], layout: KeyboardLayout) -> (Vec<KeyCode>, Vec<String>) {
    let mut keys = Vec::with_capacity(labels.len());
    let mut clean_labels = Vec::with_capacity(labels.len());
    for lbl in labels {
        if let Some(code) = KeyCode::from_label_for_layout(lbl, layout) {
            keys.push(code);
            clean_labels.push(lbl.trim().to_uppercase());
        }
    }
    (keys, clean_labels)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_monitor() -> Monitor {
        Monitor {
            index: 0,
            rect: Rect::new(0.0, 0.0, 1000.0, 300.0),
            scale: 1.0,
            primary: true,
        }
    }

    #[test]
    fn two_step_grid_selects_subcell_and_left_clicks() {
        let cfg = GridConfig::default();
        let mut grid = GridEngine::new(&cfg, test_monitor(), KeyboardLayout::Us);

        // Step 1a: Column 0 ('A') -> x in [0, 100]
        assert_eq!(grid.handle_key(KeyCode::KeyA, KeyState::Press), GridOutcome::Updated);
        // Step 1b: Row 0 ('Q') -> y in [0, 10]
        assert_eq!(grid.handle_key(KeyCode::KeyQ, KeyState::Press), GridOutcome::Updated);
        // Step 2: Subgrid key 0 ('Q', top-left of 10x3) -> x=5, y=1.6667
        match grid.handle_key(KeyCode::KeyQ, KeyState::Press) {
            GridOutcome::Complete { target, action } => {
                assert_eq!(action, GridAction::LeftClick);
                assert!((target.x - 5.0).abs() < 1e-6);
                assert!((target.y - (10.0 / 6.0)).abs() < 1e-6);
            }
            other => panic!("Expected Complete, got {other:?}"),
        }
    }

    #[test]
    fn abnt2_layout_maps_cedilla_and_semicolon_correctly() {
        let cfg = GridConfig::default();
        let mut grid = GridEngine::new(&cfg, test_monitor(), KeyboardLayout::Abnt2);
        let st = grid.overlay_state();
        assert_eq!(st.col_labels[9], "Ç");
        assert_eq!(st.subgrid_labels[19], "Ç");
        assert_eq!(st.subgrid_labels[29], ";");

        // Pressing physical KEY_SEMICOLON (Ç in ABNT2) picks column 9
        assert_eq!(
            grid.handle_key(KeyCode::Semicolon, KeyState::Press),
            GridOutcome::Updated
        );
        // Pressing physical KEY_SLASH (; in ABNT2) picks row 29 (bottom-most)
        assert_eq!(
            grid.handle_key(KeyCode::Slash, KeyState::Press),
            GridOutcome::Updated
        );
        // Pressing physical KEY_SEMICOLON (Ç in ABNT2) picks subgrid index 19 (right-most middle row)
        match grid.handle_key(KeyCode::Semicolon, KeyState::Press) {
            GridOutcome::Complete { target, action } => {
                assert_eq!(action, GridAction::LeftClick);
                assert!(target.x > 990.0);
                assert!(target.y > 290.0);
            }
            other => panic!("Expected Complete, got {other:?}"),
        }
    }

    #[test]
    fn shift_modifier_overrides_to_right_click() {
        let cfg = GridConfig::default();
        let mut grid = GridEngine::new(&cfg, test_monitor(), KeyboardLayout::Us);

        grid.handle_key(KeyCode::KeyA, KeyState::Press);
        grid.handle_key(KeyCode::KeyQ, KeyState::Press);
        grid.handle_key(KeyCode::ShiftLeft, KeyState::Press);
        match grid.handle_key(KeyCode::KeyA, KeyState::Press) {
            GridOutcome::Complete { action, .. } => assert_eq!(action, GridAction::RightClick),
            other => panic!("Expected Complete, got {other:?}"),
        }
    }

    #[test]
    fn backspace_undoes_stages() {
        let cfg = GridConfig::default();
        let mut grid = GridEngine::new(&cfg, test_monitor(), KeyboardLayout::Us);

        grid.handle_key(KeyCode::KeyF, KeyState::Press);
        grid.handle_key(KeyCode::KeyJ, KeyState::Press);
        assert!(matches!(grid.overlay_state().stage, GridStage::Subgrid { .. }));

        // Backspace -> back to column F selected
        assert_eq!(grid.handle_key(KeyCode::Backspace, KeyState::Press), GridOutcome::Updated);
        assert_eq!(
            grid.overlay_state().stage,
            GridStage::Main {
                selected_col: Some(3)
            }
        );

        // Backspace -> clears column selection
        assert_eq!(grid.handle_key(KeyCode::Backspace, KeyState::Press), GridOutcome::Updated);
        assert_eq!(
            grid.overlay_state().stage,
            GridStage::Main { selected_col: None }
        );

        // Backspace again -> cancels
        assert_eq!(grid.handle_key(KeyCode::Backspace, KeyState::Press), GridOutcome::Cancelled);
    }
}
