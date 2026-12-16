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
}
