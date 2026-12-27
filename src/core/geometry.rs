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

    /// Returns a rectangle expanded symmetrically by `pad_x` horizontally and `pad_y` vertically.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn expanded(&self, pad_x: f64, pad_y: f64) -> Rect {
        Rect {
            x: self.x - pad_x,
            y: self.y - pad_y,
            width: (self.width + pad_x * 2.0).max(0.0),
            height: (self.height + pad_y * 2.0).max(0.0),
        }
    }

    /// Returns `true` if `self` and `other` have a non-empty area overlap.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn intersects(&self, other: Rect) -> bool {
        self.x < other.x + other.width
            && self.x + self.width > other.x
            && self.y < other.y + other.height
            && self.y + self.height > other.y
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

/// Default proximity margins (logical pixels at 1× scale) for auto-docking the overlay header bar.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub const BAR_GRID_DODGE_PAD_X: f64 = 64.0;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub const BAR_GRID_DODGE_PAD_Y: f64 = 56.0;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub const BAR_FREE_ENTER_PAD_X: f64 = 64.0;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub const BAR_FREE_ENTER_PAD_Y: f64 = 64.0;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub const BAR_FREE_LEAVE_PAD_X: f64 = 112.0;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub const BAR_FREE_LEAVE_PAD_Y: f64 = 112.0;

/// Vertical dock position of the overlay header/status bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub enum BarDock {
    Top,
    Bottom,
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
impl BarDock {
    /// Chooses `Bottom` when `target` (e.g., the Step-1 selected Grid cell) overlaps or lies
    /// within `(pad_x, pad_y)` of `top_bar`.
    pub fn for_target_rect(top_bar: Rect, target: Rect, pad_x: f64, pad_y: f64) -> Self {
        if top_bar.expanded(pad_x, pad_y).intersects(target) {
            Self::Bottom
        } else {
            Self::Top
        }
    }

    /// Updates dock position for a live Free-mode pointer with hysteresis so hovering near the
    /// boundary never flickers between `Top` and `Bottom`.
    pub fn for_pointer(
        current: Self,
        top_bar: Rect,
        pointer: Point,
        enter_pad_x: f64,
        enter_pad_y: f64,
        leave_pad_x: f64,
        leave_pad_y: f64,
    ) -> Self {
        match current {
            Self::Top => {
                if top_bar.expanded(enter_pad_x, enter_pad_y).contains(pointer) {
                    Self::Bottom
                } else {
                    Self::Top
                }
            }
            Self::Bottom => {
                if top_bar.expanded(leave_pad_x, leave_pad_y).contains(pointer) {
                    Self::Bottom
                } else {
                    Self::Top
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
    fn grid_bar_docks_bottom_when_selected_cell_is_near_top_bar() {
        let mon = Rect::new(0.0, 0.0, 1920.0, 1080.0);
        // Centered top bar (~640x32 at y=12)
        let top_bar = Rect::new(640.0, 12.0, 640.0, 32.0);

        // Center top cell (col 4, row 0) overlaps top bar -> Bottom
        let overlap_cell = mon.cell(10, 30, 4, 0);
        assert_eq!(
            BarDock::for_target_rect(top_bar, overlap_cell, BAR_GRID_DODGE_PAD_X, BAR_GRID_DODGE_PAD_Y),
            BarDock::Bottom
        );

        // Row 2 under bar (y = 72..108, within 56px below bar bottom y=44) -> Bottom
        let close_below = mon.cell(10, 30, 5, 2);
        assert_eq!(
            BarDock::for_target_rect(top_bar, close_below, BAR_GRID_DODGE_PAD_X, BAR_GRID_DODGE_PAD_Y),
            BarDock::Bottom
        );

        // Adjacent column to the left of bar (col 2: x=384..576 -> 64px from x=640) at row 0 ->
        // Wait: 576 is exactly on the boundary (640 - 64 = 576), col 3 (576..768) is clearly inside.
        let near_side = mon.cell(10, 30, 3, 1);
        assert_eq!(
            BarDock::for_target_rect(top_bar, near_side, BAR_GRID_DODGE_PAD_X, BAR_GRID_DODGE_PAD_Y),
            BarDock::Bottom
        );

        // Far top-left corner (col 0, row 0: x=0..192) -> stays Top
        let far_corner = mon.cell(10, 30, 0, 0);
        assert_eq!(
            BarDock::for_target_rect(top_bar, far_corner, BAR_GRID_DODGE_PAD_X, BAR_GRID_DODGE_PAD_Y),
            BarDock::Top
        );

        // Mid-screen cell directly under center (col 5, row 10: y=360..396) -> stays Top
        let mid_cell = mon.cell(10, 30, 5, 10);
        assert_eq!(
            BarDock::for_target_rect(top_bar, mid_cell, BAR_GRID_DODGE_PAD_X, BAR_GRID_DODGE_PAD_Y),
            BarDock::Top
        );
    }

    #[test]
    fn free_bar_docks_bottom_with_hysteresis() {
        let top_bar = Rect::new(640.0, 12.0, 640.0, 32.0);
        let eval = |cur, x, y| {
            BarDock::for_pointer(
                cur,
                top_bar,
                Point { x, y },
                BAR_FREE_ENTER_PAD_X,
                BAR_FREE_ENTER_PAD_Y,
                BAR_FREE_LEAVE_PAD_X,
                BAR_FREE_LEAVE_PAD_Y,
            )
        };

        // Far away -> stays Top
        assert_eq!(eval(BarDock::Top, 960.0, 500.0), BarDock::Top);
        // Top-left corner far from centered bar -> stays Top
        assert_eq!(eval(BarDock::Top, 20.0, 15.0), BarDock::Top);
        // Enters proximity zone (y=100 <= 44+64=108) -> moves to Bottom
        assert_eq!(eval(BarDock::Top, 960.0, 100.0), BarDock::Bottom);
        // Moves slightly down into hysteresis band (y=130, between 108 and 44+112=156) -> stays Bottom
        assert_eq!(eval(BarDock::Bottom, 960.0, 130.0), BarDock::Bottom);
        // Same point when approaching from Top -> stays Top (confirms hysteresis)
        assert_eq!(eval(BarDock::Top, 960.0, 130.0), BarDock::Top);
        // Moves clearly below hysteresis band (y=170 > 156) -> returns to Top
        assert_eq!(eval(BarDock::Bottom, 960.0, 170.0), BarDock::Top);
        // Moves horizontally out of leave zone while still near top edge -> returns to Top
        assert_eq!(eval(BarDock::Bottom, 400.0, 20.0), BarDock::Top);
    }
}
