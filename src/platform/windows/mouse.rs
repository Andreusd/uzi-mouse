use crate::core::geometry::{Point, Rect};
use crate::core::grid::MouseButton;
use crate::platform::MouseBackend;
use anyhow::{bail, Result};
use std::mem::size_of;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEEVENTF_WHEEL, MOUSEINPUT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    WHEEL_DELTA,
};

/// Win32 `SendInput` mouse backend.
///
/// Supports DPI-aware multi-monitor virtual desktop absolute jumps (`MOUSEEVENTF_VIRTUALDESK`),
/// relative cursor motion (Free mode + LAN Remote), button presses/releases, and vertical/horizontal wheel.
pub struct WindowsMouseBackend;

impl WindowsMouseBackend {
    pub fn new() -> Result<Self> {
        super::ensure_dpi_awareness();
        Ok(Self)
    }

    fn send_mouse(&self, mi: MOUSEINPUT) -> Result<()> {
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 { mi },
        };
        let sent = unsafe { SendInput(1, &input, size_of::<INPUT>() as i32) };
        if sent != 1 {
            let err = std::io::Error::last_os_error();
            bail!("SendInput(INPUT_MOUSE) failed: {err}");
        }
        Ok(())
    }
}

/// Converts a virtual-desktop physical pixel coordinate into Win32 `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK`
/// normalized `[0..=65535]` coordinates.
pub(crate) fn normalize_virtual_desktop(target: Point, vscreen: Rect) -> (i32, i32) {
    let denom_x = (vscreen.width - 1.0).max(1.0);
    let denom_y = (vscreen.height - 1.0).max(1.0);
    let nx = ((target.x - vscreen.x) * 65535.0 / denom_x)
        .round()
        .clamp(0.0, 65535.0) as i32;
    let ny = ((target.y - vscreen.y) * 65535.0 / denom_y)
        .round()
        .clamp(0.0, 65535.0) as i32;
    (nx, ny)
}

impl MouseBackend for WindowsMouseBackend {
    fn move_absolute(&mut self, target: Point, desktop_bbox: Rect) -> Result<()> {
        let vx = unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) };
        let vy = unsafe { GetSystemMetrics(SM_YVIRTUALSCREEN) };
        let vw = unsafe { GetSystemMetrics(SM_CXVIRTUALSCREEN) };
        let vh = unsafe { GetSystemMetrics(SM_CYVIRTUALSCREEN) };

        let vscreen = if vw > 1 && vh > 1 {
            Rect::new(vx as f64, vy as f64, vw as f64, vh as f64)
        } else {
            desktop_bbox
        };

        let (dx, dy) = normalize_virtual_desktop(target, vscreen);
        self.send_mouse(MOUSEINPUT {
            dx,
            dy,
            mouseData: 0,
            dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            time: 0,
            dwExtraInfo: 0,
        })
    }

    fn move_relative(&mut self, dx: i32, dy: i32) -> Result<()> {
        if dx == 0 && dy == 0 {
            return Ok(());
        }
        self.send_mouse(MOUSEINPUT {
            dx,
            dy,
            mouseData: 0,
            dwFlags: MOUSEEVENTF_MOVE,
            time: 0,
            dwExtraInfo: 0,
        })
    }

    fn button_down(&mut self, button: MouseButton) -> Result<()> {
        let flag = match button {
            MouseButton::Left => MOUSEEVENTF_LEFTDOWN,
            MouseButton::Right => MOUSEEVENTF_RIGHTDOWN,
            MouseButton::Middle => MOUSEEVENTF_MIDDLEDOWN,
        };
        self.send_mouse(MOUSEINPUT {
            dx: 0,
            dy: 0,
            mouseData: 0,
            dwFlags: flag,
            time: 0,
            dwExtraInfo: 0,
        })
    }

    fn button_up(&mut self, button: MouseButton) -> Result<()> {
        let flag = match button {
            MouseButton::Left => MOUSEEVENTF_LEFTUP,
            MouseButton::Right => MOUSEEVENTF_RIGHTUP,
            MouseButton::Middle => MOUSEEVENTF_MIDDLEUP,
        };
        self.send_mouse(MOUSEINPUT {
            dx: 0,
            dy: 0,
            mouseData: 0,
            dwFlags: flag,
            time: 0,
            dwExtraInfo: 0,
        })
    }

    fn scroll(&mut self, dx: i32, dy: i32) -> Result<()> {
        if dy != 0 {
            let delta = dy.saturating_mul(WHEEL_DELTA as i32);
            self.send_mouse(MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: delta as u32,
                dwFlags: MOUSEEVENTF_WHEEL,
                time: 0,
                dwExtraInfo: 0,
            })?;
        }
        if dx != 0 {
            let delta = dx.saturating_mul(WHEEL_DELTA as i32);
            self.send_mouse(MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: delta as u32,
                dwFlags: MOUSEEVENTF_HWHEEL,
                time: 0,
                dwExtraInfo: 0,
            })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_multi_monitor_negative_origin() {
        // Secondary 1920x1080 left of primary 1920x1080 -> virtual rect (-1920, 0, 3840, 1080)
        let vscreen = Rect::new(-1920.0, 0.0, 3840.0, 1080.0);
        assert_eq!(normalize_virtual_desktop(Point { x: -1920.0, y: 0.0 }, vscreen), (0, 0));
        assert_eq!(
            normalize_virtual_desktop(Point { x: 1919.0, y: 1079.0 }, vscreen),
            (65535, 65535)
        );
        let (mid_x, mid_y) = normalize_virtual_desktop(Point { x: 0.0, y: 540.0 }, vscreen);
        assert!((mid_x - 32776).abs() <= 10);
        assert!((mid_y - 32798).abs() <= 20);
    }
}
