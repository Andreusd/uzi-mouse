//! Windows platform backend (`WH_KEYBOARD_LL` hook, `SendInput` mouse/keyboard,
//! Per-Monitor V2 DPI-aware layered overlay window, and native Win32 system tray).

pub mod desktop;
pub mod input;
pub mod keyboard;
pub mod mouse;
pub mod overlay;
pub mod tray;

use std::sync::Once;
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

static DPI_INIT: Once = Once::new();

/// Enables Per-Monitor V2 DPI awareness once per process so `EnumDisplayMonitors`, `GetCursorPos`,
/// layered overlay geometry, and `SendInput` virtual desktop coordinates all agree in physical pixels.
pub fn ensure_dpi_awareness() {
    DPI_INIT.call_once(|| unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    });
}
