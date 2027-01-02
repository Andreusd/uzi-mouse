use crate::config::Config;
use crate::core::free_mode::{FreeAction, FreeModeEngine};
use crate::core::geometry::{DesktopLayout, Point};
use crate::core::grid::{GridEngine, GridOutcome, MouseButton};
use crate::core::keys::{KeyEvent, KeyboardLayout};
use crate::core::tap::{TapDetector, TapTrigger};
use crate::platform::{MouseBackend, OverlayBackend};
use std::time::{Duration, Instant};
use tracing::{debug, warn};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppMode {
    Idle,
    Grid,
    Free,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrabTransition {
    None,
    Grab,
    Ungrab,
}

pub struct AppEngine {
    cfg: Config,
    mode: AppMode,
    paused: bool,
    tap: TapDetector,
    layout: DesktopLayout,
    grid: Option<GridEngine>,
    free: Option<FreeModeEngine>,
    last_activity: Instant,
    free_speed_dirty: bool,
}

impl AppEngine {
    pub fn new(cfg: Config) -> Self {
        let tap = TapDetector::from_config(&cfg.general);
        Self {
            cfg,
            mode: AppMode::Idle,
            paused: false,
            tap,
            layout: DesktopLayout::fallback(),
            grid: None,
            free: None,
            last_activity: Instant::now(),
            free_speed_dirty: false,
        }
    }

    pub fn grid_trigger_label(&self) -> String {
        self.tap.grid_label()
    }

    pub fn free_trigger_label(&self) -> String {
        self.tap.free_label()
    }

    pub fn trigger_hint(&self) -> String {
        self.tap.hint_summary()
    }

    /// Returns the updated `free_mode.base_speed_px_per_sec` once after `[` / `]` changes it,
    /// so the daemon can persist it to `config.toml`.
    pub fn take_dirty_free_speed(&mut self) -> Option<f64> {
        if self.free_speed_dirty {
            self.free_speed_dirty = false;
            Some(self.cfg.free_mode.base_speed_px_per_sec)
        } else {
            None
        }
    }

    pub fn mode(&self) -> AppMode {
        self.mode
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Resets transient tap-detection state (used after OS sleep/resume or session lock/unlock).
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn reset_tap_state(&mut self) {
        self.tap.reset();
    }

    pub fn set_paused(
        &mut self,
        paused: bool,
        mouse: &mut dyn MouseBackend,
        overlay: &mut dyn OverlayBackend,
    ) -> GrabTransition {
        self.paused = paused;
        self.tap.reset();
        if paused && self.mode != AppMode::Idle {
            self.shutdown(mouse, overlay);
            return GrabTransition::Ungrab;
        }
        GrabTransition::None
    }

    pub fn handle_key_event(
        &mut self,
        ev: KeyEvent,
        mouse: &mut dyn MouseBackend,
        overlay: &mut dyn OverlayBackend,
    ) -> GrabTransition {
        match self.mode {
            AppMode::Idle => self.handle_idle(ev, overlay),
            AppMode::Grid => self.handle_grid(ev, mouse, overlay),
            AppMode::Free => self.handle_free(ev, mouse, overlay),
        }
    }

    pub fn tick_free_mode(&mut self, dt_secs: f64, mouse: &mut dyn MouseBackend) {
        if self.mode != AppMode::Free {
            return;
        }
        if let Some(free) = &mut self.free {
            if let Some((dx, dy)) = free.tick(dt_secs) {
                self.last_activity = Instant::now();
                if let Err(err) = mouse.move_relative(dx, dy) {
                    warn!("Failed to move mouse relatively: {err:#}");
                }
            }
        }
    }

    /// Fail-safe: automatically exits active mode and ungrabs input if no activity occurs
    /// within `cfg.general.active_timeout_secs`.
    pub fn check_timeout(
        &mut self,
        now: Instant,
        mouse: &mut dyn MouseBackend,
        overlay: &mut dyn OverlayBackend,
    ) -> GrabTransition {
        let secs = self.cfg.general.active_timeout_secs;
        if self.mode == AppMode::Idle || secs == 0 {
            return GrabTransition::None;
        }
        if now.saturating_duration_since(self.last_activity) >= Duration::from_secs(secs) {
            warn!(
                "Auto-exiting {:?} mode after {}s of inactivity (safety ungrab)",
                self.mode, secs
            );
            self.shutdown(mouse, overlay);
            return GrabTransition::Ungrab;
        }
        GrabTransition::None
    }

    pub fn shutdown(&mut self, mouse: &mut dyn MouseBackend, overlay: &mut dyn OverlayBackend) {
        if let Some(free) = &self.free {
            if free.is_dragging() {
                let _ = mouse.button_up(MouseButton::Left);
            }
        }
        self.grid = None;
        self.free = None;
        self.mode = AppMode::Idle;
        self.tap.reset();
        let _ = overlay.hide();
    }

    fn handle_idle(
        &mut self,
        ev: KeyEvent,
        overlay: &mut dyn OverlayBackend,
    ) -> GrabTransition {
        if self.paused {
            return GrabTransition::None;
        }
        match self.tap.process(ev) {
            Some(TapTrigger::OpenGrid) => {
                if self.enter_grid(ev.timestamp, overlay) {
                    GrabTransition::Grab
                } else {
                    GrabTransition::None
                }
            }
            Some(TapTrigger::ToggleFreeMode) => {
                self.enter_free(ev.timestamp, overlay);
                GrabTransition::Grab
            }
            None => GrabTransition::None,
        }
    }

    /// Attempts to enter Grid mode.
    ///
    /// SAFETY: If the visual overlay cannot be displayed (e.g., GNOME Shell extension is not
    /// loaded yet), refuses to enter Grid mode so the keyboard is NEVER grabbed invisibly.
    fn enter_grid(&mut self, now: Instant, overlay: &mut dyn OverlayBackend) -> bool {
        self.layout = overlay.query_layout().unwrap_or_else(|e| {
            warn!("Failed to query desktop layout, using fallback: {e:#}");
            DesktopLayout::fallback()
        });

        let pointer = overlay
            .query_pointer()
            .unwrap_or(Point { x: 0.0, y: 0.0 });
        let mon_idx = self.layout.monitor_for_point(pointer);
        let monitor = self
            .layout
            .get(mon_idx)
            .cloned()
            .unwrap_or_else(|| DesktopLayout::fallback().monitors.remove(0));

        let active_layout = overlay.query_keyboard_layout();
        let engine = GridEngine::new(&self.cfg.grid, monitor.clone(), active_layout);
        let state = engine.overlay_state();

        if let Err(err) = overlay.show_grid(&state, &self.cfg.style) {
            warn!(
                "Grid mode aborted (overlay unavailable: {err:#}). \
                 Keeping keyboard ungrabbed until GNOME extension uzimouse@andreusd is active."
            );
            self.tap.reset();
            return false;
        }

        debug!(
            "Entered Grid mode on monitor {} ({}x{} at {},{})",
            monitor.index, monitor.rect.width, monitor.rect.height, monitor.rect.x, monitor.rect.y
        );

        self.grid = Some(engine);
        self.mode = AppMode::Grid;
        self.last_activity = now;
        self.tap.reset();
        true
    }

    fn enter_free(&mut self, now: Instant, overlay: &mut dyn OverlayBackend) {
        debug!("Entering Free mode");
        let active_layout = KeyboardLayout::from_config_str(&self.cfg.grid.layout)
            .unwrap_or_else(|| overlay.query_keyboard_layout());
        let engine = FreeModeEngine::new(self.cfg.free_mode.clone(), active_layout);
        let mut state = engine.overlay_state();
        state.header_dodge_top_percent = self.cfg.style.header_dodge_top_percent;
        self.free = Some(engine);
        self.mode = AppMode::Free;
        self.last_activity = now;
        self.tap.reset();

        if let Err(err) = overlay.show_free(&state) {
            debug!("Free-mode HUD unavailable (continuing in Free mode): {err:#}");
        }
    }

    fn handle_grid(
        &mut self,
        ev: KeyEvent,
        mouse: &mut dyn MouseBackend,
        overlay: &mut dyn OverlayBackend,
    ) -> GrabTransition {
        let Some(grid) = &mut self.grid else {
            self.mode = AppMode::Idle;
            return GrabTransition::Ungrab;
        };

        match grid.handle_key(ev.code, ev.state) {
            GridOutcome::Ignored => GrabTransition::None,
            GridOutcome::Updated => {
                self.last_activity = ev.timestamp;
                let state = grid.overlay_state();
                if let Err(err) = overlay.show_grid(&state, &self.cfg.style) {
                    warn!("Overlay lost during Grid mode ({err:#}); aborting and ungrabbing.");
                    self.grid = None;
                    self.mode = AppMode::Idle;
                    self.tap.reset();
                    return GrabTransition::Ungrab;
                }
                GrabTransition::None
            }
            GridOutcome::SwitchMonitor => {
                self.last_activity = ev.timestamp;
                if self.layout.monitors.len() > 1 {
                    let current = grid.monitor_index();
                    let next_pos = self
                        .layout
                        .monitors
                        .iter()
                        .position(|m| m.index == current)
                        .map(|i| (i + 1) % self.layout.monitors.len())
                        .unwrap_or(0);
                    let next_mon = self.layout.monitors[next_pos].clone();
                    grid.set_monitor(next_mon);
                    let state = grid.overlay_state();
                    if let Err(err) = overlay.show_grid(&state, &self.cfg.style) {
                        warn!("Overlay lost switching monitor ({err:#}); aborting and ungrabbing.");
                        self.grid = None;
                        self.mode = AppMode::Idle;
                        self.tap.reset();
                        return GrabTransition::Ungrab;
                    }
                }
                GrabTransition::None
            }
            GridOutcome::Cancelled => {
                debug!("Grid mode cancelled");
                self.grid = None;
                self.mode = AppMode::Idle;
                self.tap.reset();
                let _ = overlay.hide();
                GrabTransition::Ungrab
            }
            GridOutcome::Complete { target, action } => {
                debug!(
                    "Grid complete -> ({:.1}, {:.1}) action={:?}",
                    target.x, target.y, action
                );
                let bbox = self.layout.bounding_box();
                self.grid = None;
                self.mode = AppMode::Idle;
                self.tap.reset();

                // Hide overlay before clicking so it never intercepts anything.
                let _ = overlay.hide();

                if let Err(err) = mouse.move_absolute(target, bbox) {
                    warn!("Failed to move mouse to grid target: {err:#}");
                }
                if let Some(btn) = action.button() {
                    // Brief settle delay helps Wayland compositors apply the warp before click.
                    std::thread::sleep(Duration::from_millis(8));
                    if let Err(err) = mouse.click(btn) {
                        warn!("Failed to click mouse button {:?}: {err:#}", btn);
                    }
                }
                GrabTransition::Ungrab
            }
        }
    }

    fn handle_free(
        &mut self,
        ev: KeyEvent,
        mouse: &mut dyn MouseBackend,
        overlay: &mut dyn OverlayBackend,
    ) -> GrabTransition {
        let header_dodge_top_percent = self.cfg.style.header_dodge_top_percent;
        let Some(free) = &mut self.free else {
            self.mode = AppMode::Idle;
            return GrabTransition::Ungrab;
        };

        let prev_dragging = free.is_dragging();
        let action = free.handle_key(ev.code, ev.state);
        let exit_on_click = free.exit_on_click();
        let still_dragging = free.is_dragging();

        let transition = match action {
            FreeAction::None => {
                if ev.code.is_shift() || ev.code.is_alt() {
                    self.last_activity = ev.timestamp;
                    let mut state = free.overlay_state();
                    state.header_dodge_top_percent = header_dodge_top_percent;
                    let _ = overlay.show_free(&state);
                }
                GrabTransition::None
            }
            FreeAction::Click(btn) => {
                self.last_activity = ev.timestamp;
                if let Err(err) = mouse.click(btn) {
                    warn!("Failed to click {:?}: {err:#}", btn);
                }
                if exit_on_click {
                    self.free = None;
                    self.mode = AppMode::Idle;
                    self.tap.reset();
                    let _ = overlay.hide();
                    return GrabTransition::Ungrab;
                }
                GrabTransition::None
            }
            FreeAction::ButtonDown(btn) => {
                self.last_activity = ev.timestamp;
                if let Err(err) = mouse.button_down(btn) {
                    warn!("Failed to press {:?}: {err:#}", btn);
                }
                if still_dragging != prev_dragging {
                    let mut state = free.overlay_state();
                    state.header_dodge_top_percent = header_dodge_top_percent;
                    let _ = overlay.show_free(&state);
                }
                GrabTransition::None
            }
            FreeAction::ButtonUp(btn) => {
                self.last_activity = ev.timestamp;
                if let Err(err) = mouse.button_up(btn) {
                    warn!("Failed to release {:?}: {err:#}", btn);
                }
                if exit_on_click && !still_dragging {
                    self.free = None;
                    self.mode = AppMode::Idle;
                    self.tap.reset();
                    let _ = overlay.hide();
                    return GrabTransition::Ungrab;
                }
                if still_dragging != prev_dragging {
                    let mut state = free.overlay_state();
                    state.header_dodge_top_percent = header_dodge_top_percent;
                    let _ = overlay.show_free(&state);
                }
                GrabTransition::None
            }
            FreeAction::Scroll { dx, dy } => {
                self.last_activity = ev.timestamp;
                if let Err(err) = mouse.scroll(dx, dy) {
                    warn!("Failed to scroll ({dx}, {dy}): {err:#}");
                }
                GrabTransition::None
            }
            FreeAction::SpeedChanged(new_speed) => {
                self.last_activity = ev.timestamp;
                self.cfg.free_mode.base_speed_px_per_sec = new_speed;
                self.free_speed_dirty = true;
                let mut state = free.overlay_state();
                state.header_dodge_top_percent = header_dodge_top_percent;
                let _ = overlay.show_free(&state);
                GrabTransition::None
            }
            FreeAction::Exit { release_drag } => {
                debug!("Exiting Free mode (release_drag={release_drag})");
                if release_drag {
                    let _ = mouse.button_up(MouseButton::Left);
                }
                self.free = None;
                self.mode = AppMode::Idle;
                self.tap.reset();
                let _ = overlay.hide();
                return GrabTransition::Ungrab;
            }
        };

        // Allow the configured Free trigger to toggle Free mode off, or the Grid trigger
        // to switch directly from Free mode into Grid mode.
        match self.tap.process(ev) {
            Some(TapTrigger::ToggleFreeMode) => {
                debug!("Exiting Free mode via configured trigger");
                if still_dragging {
                    let _ = mouse.button_up(MouseButton::Left);
                }
                self.free = None;
                self.mode = AppMode::Idle;
                self.tap.reset();
                let _ = overlay.hide();
                GrabTransition::Ungrab
            }
            Some(TapTrigger::OpenGrid) => {
                debug!("Switching from Free mode to Grid mode via configured trigger");
                if still_dragging {
                    let _ = mouse.button_up(MouseButton::Left);
                }
                self.free = None;
                self.mode = AppMode::Idle;
                if self.enter_grid(ev.timestamp, overlay) {
                    GrabTransition::None
                } else {
                    let _ = overlay.hide();
                    GrabTransition::Ungrab
                }
            }
            None => transition,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::StyleConfig;
    use crate::core::free_mode::FreeOverlayState;
    use crate::core::geometry::Rect;
    use crate::core::grid::GridOverlayState;
    use crate::core::keys::{KeyCode, KeyState};
    use anyhow::{bail, Result};

    #[derive(Default)]
    struct MockMouse {
        ups: Vec<MouseButton>,
        downs: Vec<MouseButton>,
    }

    impl MouseBackend for MockMouse {
        fn move_absolute(&mut self, _target: Point, _bbox: Rect) -> Result<()> {
            Ok(())
        }
        fn move_relative(&mut self, _dx: i32, _dy: i32) -> Result<()> {
            Ok(())
        }
        fn button_down(&mut self, button: MouseButton) -> Result<()> {
            self.downs.push(button);
            Ok(())
        }
        fn button_up(&mut self, button: MouseButton) -> Result<()> {
            self.ups.push(button);
            Ok(())
        }
        fn scroll(&mut self, _dx: i32, _dy: i32) -> Result<()> {
            Ok(())
        }
    }

    struct MockOverlay {
        fail_grid: bool,
        hidden_count: usize,
    }

    impl OverlayBackend for MockOverlay {
        fn query_layout(&mut self) -> Result<DesktopLayout> {
            Ok(DesktopLayout::fallback())
        }
        fn query_pointer(&mut self) -> Result<Point> {
            Ok(Point { x: 100.0, y: 100.0 })
        }
        fn show_grid(&mut self, _state: &GridOverlayState, _style: &StyleConfig) -> Result<()> {
            if self.fail_grid {
                bail!("GNOME extension not active")
            }
            Ok(())
        }
        fn show_free(&mut self, _state: &FreeOverlayState) -> Result<()> {
            Ok(())
        }
        fn hide(&mut self) -> Result<()> {
            self.hidden_count += 1;
            Ok(())
        }
    }

    fn key(code: KeyCode, state: KeyState, t: Instant) -> KeyEvent {
        KeyEvent {
            code,
            state,
            timestamp: t,
        }
    }

    fn trigger_chord(
        engine: &mut AppEngine,
        first: KeyCode,
        second: KeyCode,
        t0: Instant,
        mouse: &mut MockMouse,
        overlay: &mut MockOverlay,
    ) -> GrabTransition {
        assert_eq!(
            engine.handle_key_event(key(first, KeyState::Press, t0), mouse, overlay),
            GrabTransition::None
        );
        assert_eq!(
            engine.handle_key_event(
                key(second, KeyState::Press, t0 + Duration::from_millis(25)),
                mouse,
                overlay
            ),
            GrabTransition::None
        );
        assert_eq!(
            engine.handle_key_event(
                key(second, KeyState::Release, t0 + Duration::from_millis(60)),
                mouse,
                overlay
            ),
            GrabTransition::None
        );
        engine.handle_key_event(
            key(first, KeyState::Release, t0 + Duration::from_millis(90)),
            mouse,
            overlay,
        )
    }

    #[test]
    fn grid_never_grabs_when_overlay_is_unavailable() {
        let mut engine = AppEngine::new(Config::default());
        let mut mouse = MockMouse::default();
        let mut overlay = MockOverlay {
            fail_grid: true,
            hidden_count: 0,
        };
        let t0 = Instant::now();

        assert_eq!(
            trigger_chord(
                &mut engine,
                KeyCode::ShiftLeft,
                KeyCode::ControlLeft,
                t0,
                &mut mouse,
                &mut overlay
            ),
            GrabTransition::None
        );
        assert_eq!(engine.mode(), AppMode::Idle);
    }

    #[test]
    fn timeout_auto_ungrabs_and_releases_drag() {
        let mut cfg = Config::default();
        cfg.general.active_timeout_secs = 5;
        let mut engine = AppEngine::new(cfg);
        let mut mouse = MockMouse::default();
        let mut overlay = MockOverlay {
            fail_grid: false,
            hidden_count: 0,
        };
        let t0 = Instant::now();

        // Enter Free mode via Ctrl -> Shift
        assert_eq!(
            trigger_chord(
                &mut engine,
                KeyCode::ControlLeft,
                KeyCode::ShiftLeft,
                t0,
                &mut mouse,
                &mut overlay
            ),
            GrabTransition::Grab
        );
        assert_eq!(engine.mode(), AppMode::Free);

        // Start drag
        engine.handle_key_event(
            key(KeyCode::KeyD, KeyState::Press, t0 + Duration::from_millis(150)),
            &mut mouse,
            &mut overlay,
        );
        assert_eq!(mouse.downs, vec![MouseButton::Left]);

        // After 6s inactivity, check_timeout must exit, ungrab, and release Left button
        assert_eq!(
            engine.check_timeout(t0 + Duration::from_secs(6), &mut mouse, &mut overlay),
            GrabTransition::Ungrab
        );
        assert_eq!(engine.mode(), AppMode::Idle);
        assert_eq!(mouse.ups, vec![MouseButton::Left]);
    }

    #[test]
    fn super_key_emergency_exits_grid() {
        let mut engine = AppEngine::new(Config::default());
        let mut mouse = MockMouse::default();
        let mut overlay = MockOverlay {
            fail_grid: false,
            hidden_count: 0,
        };
        let t0 = Instant::now();

        assert_eq!(
            trigger_chord(
                &mut engine,
                KeyCode::ShiftLeft,
                KeyCode::ControlLeft,
                t0,
                &mut mouse,
                &mut overlay
            ),
            GrabTransition::Grab
        );
        assert_eq!(engine.mode(), AppMode::Grid);

        assert_eq!(
            engine.handle_key_event(
                key(KeyCode::MetaLeft, KeyState::Press, t0 + Duration::from_millis(160)),
                &mut mouse,
                &mut overlay
            ),
            GrabTransition::Ungrab
        );
        assert_eq!(engine.mode(), AppMode::Idle);
    }

    #[test]
    fn free_mode_speed_change_updates_config_and_marks_dirty() {
        let mut engine = AppEngine::new(Config::default());
        let mut mouse = MockMouse::default();
        let mut overlay = MockOverlay {
            fail_grid: false,
            hidden_count: 0,
        };
        let t0 = Instant::now();

        // Enter Free mode via Ctrl -> Shift
        assert_eq!(
            trigger_chord(
                &mut engine,
                KeyCode::ControlLeft,
                KeyCode::ShiftLeft,
                t0,
                &mut mouse,
                &mut overlay
            ),
            GrabTransition::Grab
        );
        assert_eq!(engine.mode(), AppMode::Free);

        // Increase speed via `]` (US layout default in MockOverlay)
        engine.handle_key_event(
            key(KeyCode::BracketRight, KeyState::Press, t0 + Duration::from_millis(150)),
            &mut mouse,
            &mut overlay,
        );
        assert_eq!(engine.take_dirty_free_speed(), Some(800.0));
        assert_eq!(engine.take_dirty_free_speed(), None);
    }

    #[test]
    fn free_mode_toggles_off_with_configured_chord_and_switches_to_grid() {
        let mut engine = AppEngine::new(Config::default());
        let mut mouse = MockMouse::default();
        let mut overlay = MockOverlay {
            fail_grid: false,
            hidden_count: 0,
        };
        let t0 = Instant::now();

        // Enter Free mode via Ctrl -> Shift
        assert_eq!(
            trigger_chord(
                &mut engine,
                KeyCode::ControlLeft,
                KeyCode::ShiftLeft,
                t0,
                &mut mouse,
                &mut overlay
            ),
            GrabTransition::Grab
        );
        assert_eq!(engine.mode(), AppMode::Free);

        // Solo Ctrl tap inside Free mode does NOT exit when chord trigger is configured
        let t1 = t0 + Duration::from_millis(200);
        engine.handle_key_event(key(KeyCode::ControlLeft, KeyState::Press, t1), &mut mouse, &mut overlay);
        assert_eq!(
            engine.handle_key_event(
                key(KeyCode::ControlLeft, KeyState::Release, t1 + Duration::from_millis(50)),
                &mut mouse,
                &mut overlay
            ),
            GrabTransition::None
        );
        assert_eq!(engine.mode(), AppMode::Free);

        // Ctrl -> Shift toggles Free mode off cleanly
        let t2 = t0 + Duration::from_millis(400);
        assert_eq!(
            trigger_chord(
                &mut engine,
                KeyCode::ControlLeft,
                KeyCode::ShiftLeft,
                t2,
                &mut mouse,
                &mut overlay
            ),
            GrabTransition::Ungrab
        );
        assert_eq!(engine.mode(), AppMode::Idle);

        // Re-enter Free mode, then Shift -> Ctrl switches directly to Grid mode
        let t3 = t0 + Duration::from_millis(700);
        assert_eq!(
            trigger_chord(
                &mut engine,
                KeyCode::ControlLeft,
                KeyCode::ShiftLeft,
                t3,
                &mut mouse,
                &mut overlay
            ),
            GrabTransition::Grab
        );
        assert_eq!(engine.mode(), AppMode::Free);

        let t4 = t0 + Duration::from_millis(1000);
        assert_eq!(
            trigger_chord(
                &mut engine,
                KeyCode::ShiftLeft,
                KeyCode::ControlLeft,
                t4,
                &mut mouse,
                &mut overlay
            ),
            GrabTransition::None
        );
        assert_eq!(engine.mode(), AppMode::Grid);
    }
}
