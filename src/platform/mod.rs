use crate::config::StyleConfig;
use crate::core::free_mode::FreeOverlayState;
use crate::core::geometry::{DesktopLayout, Point, Rect};
use crate::core::grid::{GridOverlayState, MouseButton};
use crate::core::keys::KeyboardLayout;
use anyhow::Result;

/// Cross-platform mouse injection interface.
///
/// Linux implementation: `/dev/uinput` (absolute tablet + relative mouse).
/// Future Windows implementation: Win32 `SendInput`.
pub trait MouseBackend {
    fn move_absolute(&mut self, target: Point, desktop_bbox: Rect) -> Result<()>;
    fn move_relative(&mut self, dx: i32, dy: i32) -> Result<()>;
    fn button_down(&mut self, button: MouseButton) -> Result<()>;
    fn button_up(&mut self, button: MouseButton) -> Result<()>;
    fn click(&mut self, button: MouseButton) -> Result<()> {
        self.button_down(button)?;
        std::thread::sleep(std::time::Duration::from_millis(12));
        self.button_up(button)
    }
    fn scroll(&mut self, dx: i32, dy: i32) -> Result<()>;
}

/// Cross-platform keyboard + clipboard injection interface (used by LAN Remote).
///
/// Linux implementation: `/dev/uinput` virtual keyboard + `wl-copy` for Unicode/clipboard.
/// Future Windows implementation: Win32 `SendInput` (`KEYEVENTF_UNICODE`) + clipboard API.
pub trait KeyboardBackend {
    fn press_named_key(&mut self, name: &str) -> Result<()>;
    fn key_combo(&mut self, modifiers: &[String], key: &str) -> Result<()>;
    fn type_text(&mut self, text: &str) -> Result<()>;
    /// Strictly injects keystrokes without ever touching the system clipboard (safe for passwords).
    fn type_secret(&mut self, text: &str, us_intl_dead_keys: bool) -> Result<()>;
    fn set_clipboard(&mut self, text: &str) -> Result<()>;
}

/// Cross-platform overlay + display geometry interface.
///
/// Linux (GNOME Wayland) implementation: D-Bus client talking to `uzimouse@andreusd` GNOME Shell extension.
/// Future Windows implementation: Win32 transparent click-through layered window (`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST`).
pub trait OverlayBackend {
    fn query_layout(&mut self) -> Result<DesktopLayout>;
    fn query_pointer(&mut self) -> Result<Point>;
    fn query_keyboard_layout(&mut self) -> KeyboardLayout {
        KeyboardLayout::Us
    }
    fn show_grid(&mut self, state: &GridOverlayState, style: &StyleConfig) -> Result<()>;
    fn show_free(&mut self, state: &FreeOverlayState) -> Result<()>;
    fn hide(&mut self) -> Result<()>;
}

#[cfg(target_os = "linux")]
pub mod linux;

#[cfg(target_os = "windows")]
#[allow(unsafe_op_in_unsafe_fn)]
pub mod windows;
