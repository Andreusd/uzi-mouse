//! Future Windows platform backend scaffold.
//!
//! Planned implementation:
//! - Input: Low-level keyboard hook (`SetWindowsHookExW(WH_KEYBOARD_LL, ...)`) that swallows
//!   keys when `AppEngine::mode() != AppMode::Idle` and passes them through when idle.
//! - Mouse: Win32 `SendInput` (`MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK`
//!   for grid jumps, relative `MOUSEEVENTF_MOVE` for Free mode, `MOUSEEVENTF_LEFT/RIGHT/MIDDLE`,
//!   `MOUSEEVENTF_WHEEL` / `MOUSEEVENTF_HWHEEL`).
//! - Overlay: Transparent click-through topmost layered window (`WS_EX_LAYERED | WS_EX_TRANSPARENT
//!   | WS_EX_TOPMOST | WS_EX_NOACTIVATE`) rendered with Direct2D / GDI+ per monitor via
//!   `EnumDisplayMonitors` + `GetCursorPos`.

use crate::config::StyleConfig;
use crate::core::free_mode::FreeOverlayState;
use crate::core::geometry::{DesktopLayout, Point, Rect};
use crate::core::grid::{GridOverlayState, MouseButton};
use crate::platform::{MouseBackend, OverlayBackend};
use anyhow::{bail, Result};

pub struct WindowsMouseBackend;

impl MouseBackend for WindowsMouseBackend {
    fn move_absolute(&mut self, _target: Point, _desktop_bbox: Rect) -> Result<()> {
        bail!("Windows MouseBackend not implemented yet")
    }
    fn move_relative(&mut self, _dx: i32, _dy: i32) -> Result<()> {
        bail!("Windows MouseBackend not implemented yet")
    }
    fn button_down(&mut self, _button: MouseButton) -> Result<()> {
        bail!("Windows MouseBackend not implemented yet")
    }
    fn button_up(&mut self, _button: MouseButton) -> Result<()> {
        bail!("Windows MouseBackend not implemented yet")
    }
    fn scroll(&mut self, _dx: i32, _dy: i32) -> Result<()> {
        bail!("Windows MouseBackend not implemented yet")
    }
}

pub struct WindowsOverlayBackend;

impl OverlayBackend for WindowsOverlayBackend {
    fn query_layout(&mut self) -> Result<DesktopLayout> {
        bail!("Windows OverlayBackend not implemented yet")
    }
    fn query_pointer(&mut self) -> Result<Point> {
        bail!("Windows OverlayBackend not implemented yet")
    }
    fn show_grid(&mut self, _state: &GridOverlayState, _style: &StyleConfig) -> Result<()> {
        bail!("Windows OverlayBackend not implemented yet")
    }
    fn show_free(&mut self, _state: &FreeOverlayState) -> Result<()> {
        bail!("Windows OverlayBackend not implemented yet")
    }
    fn hide(&mut self) -> Result<()> {
        bail!("Windows OverlayBackend not implemented yet")
    }
}
