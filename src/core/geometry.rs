use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn center(&self) -> Point {
        Point {
            x: self.x + self.width * 0.5,
            y: self.y + self.height * 0.5,
        }
    }

    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x
            && p.x < self.x + self.width
            && p.y >= self.y
            && p.y < self.y + self.height
    }

    /// Returns the sub-rectangle at `(col, row)` when subdividing this rect into `cols x rows`.
    pub fn cell(&self, cols: usize, rows: usize, col: usize, row: usize) -> Rect {
        let cell_w = self.width / (cols.max(1) as f64);
        let cell_h = self.height / (rows.max(1) as f64);
        Rect {
            x: self.x + cell_w * (col as f64),
            y: self.y + cell_h * (row as f64),
            width: cell_w,
            height: cell_h,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Monitor {
    pub index: usize,
    pub rect: Rect,
    pub scale: f64,
    pub primary: bool,
}

#[derive(Debug, Clone)]
pub struct DesktopLayout {
    pub monitors: Vec<Monitor>,
}

impl DesktopLayout {
    pub fn new(monitors: Vec<Monitor>) -> Self {
        Self { monitors }
    }

    /// Fallback single 1920x1080 monitor if display query fails.
    pub fn fallback() -> Self {
        Self {
            monitors: vec![Monitor {
                index: 0,
                rect: Rect::new(0.0, 0.0, 1920.0, 1080.0),
                scale: 1.0,
                primary: true,
            }],
        }
    }

    /// Global logical bounding box covering all active monitors.
    pub fn bounding_box(&self) -> Rect {
        if self.monitors.is_empty() {
            return Rect::new(0.0, 0.0, 1920.0, 1080.0);
        }
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for m in &self.monitors {
            min_x = min_x.min(m.rect.x);
            min_y = min_y.min(m.rect.y);
            max_x = max_x.max(m.rect.x + m.rect.width);
            max_y = max_y.max(m.rect.y + m.rect.height);
        }
        Rect::new(min_x, min_y, (max_x - min_x).max(1.0), (max_y - min_y).max(1.0))
    }

    /// Finds the monitor containing `pointer`, falling back to primary or index 0.
    pub fn monitor_for_point(&self, pointer: Point) -> usize {
        if let Some((idx, _)) = self
            .monitors
            .iter()
            .enumerate()
            .find(|(_, m)| m.rect.contains(pointer))
        {
            return idx;
        }
        self.monitors
            .iter()
            .position(|m| m.primary)
            .unwrap_or(0)
    }

    pub fn get(&self, idx: usize) -> Option<&Monitor> {
        self.monitors.get(idx)
    }
}

/// Small vertical hysteresis margin (logical pixels at 1× scale) around the configured top-zone
/// threshold so hovering right on the boundary never flickers the Free-mode header.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub const BAR_DOCK_HYSTERESIS_Y: f64 = 20.0;

/// Vertical dock position of the overlay header/status bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub enum BarDock {
    Top,
    Bottom,
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
impl BarDock {
    /// Chooses `Bottom` when `target` (e.g., the Step-1 selected Grid cell) lies in the top
    /// `top_ratio` fraction (`0.0..=1.0`) of the monitor (Y-axis only; X position is ignored).
    pub fn for_target_rect(monitor_height: f64, target: Rect, top_ratio: f64) -> Self {
        let ratio = top_ratio.clamp(0.0, 1.0);
        if ratio <= 0.0 {
            return Self::Top;
        }
        if ratio >= 1.0 {
            return Self::Bottom;
        }
        if target.center().y < monitor_height * ratio {
            Self::Bottom
        } else {
            Self::Top
        }
    }

    /// Initial dock for a pointer in monitor-local coordinates: `Bottom` when in the top
    /// `top_ratio` fraction (`0.0..=1.0`) of the monitor, `Top` otherwise (Y-axis only).
    pub fn initial_for_pointer(monitor_height: f64, local_y: f64, top_ratio: f64) -> Self {
        let ratio = top_ratio.clamp(0.0, 1.0);
        if ratio <= 0.0 {
            return Self::Top;
        }
        if ratio >= 1.0 {
            return Self::Bottom;
        }
        if local_y < monitor_height * ratio {
            Self::Bottom
        } else {
            Self::Top
        }
    }

    /// Updates dock position for a live Free-mode pointer using only the Y axis relative to the
    /// configured top `top_ratio` fraction of the monitor, with a small vertical hysteresis band
    /// so hovering on the boundary never flickers between `Top` and `Bottom`.
    pub fn for_pointer(
        current: Self,
        monitor_height: f64,
        local_y: f64,
        top_ratio: f64,
        hysteresis_y: f64,
    ) -> Self {
        let ratio = top_ratio.clamp(0.0, 1.0);
        if ratio <= 0.0 {
            return Self::Top;
        }
        if ratio >= 1.0 {
            return Self::Bottom;
        }
        let threshold = monitor_height * ratio;
        let h = hysteresis_y
            .max(0.0)
            .min(threshold * 0.5)
            .min((monitor_height - threshold) * 0.5);
        match current {
            Self::Top => {
                if local_y < threshold - h {
                    Self::Bottom
                } else {
                    Self::Top
                }
            }
            Self::Bottom => {
                if local_y >= threshold + h {
                    Self::Top
                } else {
                    Self::Bottom
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_subdivide_and_monitor_lookup() {
        let layout = DesktopLayout::new(vec![
            Monitor {
                index: 0,
                rect: Rect::new(0.0, 0.0, 1920.0, 1080.0),
                scale: 1.0,
                primary: true,
            },
            Monitor {
                index: 1,
                rect: Rect::new(1920.0, 0.0, 2304.0, 1296.0),
                scale: 1.6667,
                primary: false,
            },
        ]);

        assert_eq!(layout.monitor_for_point(Point { x: 500.0, y: 500.0 }), 0);
        assert_eq!(layout.monitor_for_point(Point { x: 2500.0, y: 300.0 }), 1);

        let bb = layout.bounding_box();
        assert_eq!(bb, Rect::new(0.0, 0.0, 4224.0, 1296.0));

        let cell = layout.monitors[0].rect.cell(10, 30, 0, 0);
        assert!((cell.width - 192.0).abs() < 1e-6);
        assert!((cell.height - 36.0).abs() < 1e-6);
    }

    #[test]
    fn grid_bar_docks_bottom_when_selected_cell_is_in_top_zone() {
        let mon = Rect::new(0.0, 0.0, 1920.0, 1080.0);
        let ratio = 0.25; // top 25% = 270px

        // Top-left corner (col 0, row 0: center y=18 < 270) -> Bottom (X ignored)
        let top_left = mon.cell(10, 30, 0, 0);
        assert_eq!(BarDock::for_target_rect(mon.height, top_left, ratio), BarDock::Bottom);

        // Row 6 (y=216..252, center=234 < 270) -> Bottom
        let row6 = mon.cell(10, 30, 9, 6);
        assert_eq!(BarDock::for_target_rect(mon.height, row6, ratio), BarDock::Bottom);

        // Row 7 (y=252..288, center=270 >= 270) -> Top
        let row7 = mon.cell(10, 30, 5, 7);
        assert_eq!(BarDock::for_target_rect(mon.height, row7, ratio), BarDock::Top);

        // Ratio 0.0 -> always Top; ratio 1.0 -> always Bottom
        assert_eq!(BarDock::for_target_rect(mon.height, top_left, 0.0), BarDock::Top);
        assert_eq!(BarDock::for_target_rect(mon.height, row7, 1.0), BarDock::Bottom);
    }

    #[test]
    fn free_bar_docks_bottom_in_top_zone_with_y_only_hysteresis() {
        let mon_h = 1080.0;
        let ratio = 0.25; // threshold = 270.0, hysteresis = 20.0 -> enter < 250, leave >= 290

        // Initial dock depends strictly on top 25% threshold
        assert_eq!(BarDock::initial_for_pointer(mon_h, 100.0, ratio), BarDock::Bottom);
        assert_eq!(BarDock::initial_for_pointer(mon_h, 269.0, ratio), BarDock::Bottom);
        assert_eq!(BarDock::initial_for_pointer(mon_h, 270.0, ratio), BarDock::Top);
        assert_eq!(BarDock::initial_for_pointer(mon_h, 900.0, ratio), BarDock::Top);

        // Moving up across 25% boundary: stays Top in hysteresis band (255), flips Bottom at 245
        assert_eq!(
            BarDock::for_pointer(BarDock::Top, mon_h, 255.0, ratio, BAR_DOCK_HYSTERESIS_Y),
            BarDock::Top
        );
        assert_eq!(
            BarDock::for_pointer(BarDock::Top, mon_h, 245.0, ratio, BAR_DOCK_HYSTERESIS_Y),
            BarDock::Bottom
        );

        // Moving down across 25% boundary: stays Bottom in hysteresis band (285), flips Top at 295
        assert_eq!(
            BarDock::for_pointer(BarDock::Bottom, mon_h, 285.0, ratio, BAR_DOCK_HYSTERESIS_Y),
            BarDock::Bottom
        );
        assert_eq!(
            BarDock::for_pointer(BarDock::Bottom, mon_h, 295.0, ratio, BAR_DOCK_HYSTERESIS_Y),
            BarDock::Top
        );

        // Edge ratios: 0% always Top, 100% always Bottom
        assert_eq!(
            BarDock::for_pointer(BarDock::Bottom, mon_h, 10.0, 0.0, BAR_DOCK_HYSTERESIS_Y),
            BarDock::Top
        );
        assert_eq!(
            BarDock::for_pointer(BarDock::Top, mon_h, 1000.0, 1.0, BAR_DOCK_HYSTERESIS_Y),
            BarDock::Bottom
        );
    }
}
