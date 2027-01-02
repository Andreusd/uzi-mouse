use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub general: GeneralConfig,
    pub grid: GridConfig,
    pub free_mode: FreeModeConfig,
    pub style: StyleConfig,
    pub remote: RemoteConfig,
    pub desktop: DesktopConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DesktopConfig {
    /// Bind Win+Ctrl+Shift+Left/Right (Windows) to move the focused window between virtual desktops.
    pub move_window_hotkeys: bool,
    /// Switch to the target virtual desktop after moving the focused window (like Fedora/GNOME).
    pub follow_moved_window: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteConfig {
    /// Enable the built-in LAN phone trackpad & keyboard webapp.
    pub enabled: bool,
    /// Bind address (default: 0.0.0.0 for LAN access; firewalld restricts to 192.168.0.0/24).
    pub bind: String,
    /// HTTPS + WSS port.
    pub port: u16,
    /// Encrypt all LAN HTTP/WebSocket traffic with an auto-generated local TLS certificate.
    pub tls: bool,
    /// Require one-time 6-digit PIN pairing before a device can control mouse/keyboard.
    pub require_pin: bool,
    /// When typing secrets (`🔒 Password` mode) on a US-Intl dead-keys layout, append Space
    /// after dead keys (`'`, `"`, `` ` ``, `~`, `^`) so they output literally without clipboard.
    pub us_intl_dead_keys: bool,
    /// Optional user-defined allowlisted custom macro actions exposed in the phone webapp.
    pub actions: Vec<RemoteActionDef>,
}

/// Generic user-defined command button exposed in the LAN phone webapp.
/// Kept completely outside UziMouse's core code so any device/script can be wired via `config.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteActionDef {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub group: String,
    pub command: Vec<String>,
    #[serde(default)]
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralConfig {
    /// Max press-to-release duration (ms) for a single-key trigger tap (e.g. "ShiftLeft").
    pub tap_threshold_ms: u64,
    /// Max press-to-release duration (ms) for a multi-key chord trigger (e.g. "ShiftLeft+ControlLeft").
    pub chord_threshold_ms: u64,
    /// Ordered key or chord to open 2-step Grid mode.
    /// Supports any key or ordered chord separated by `+` (e.g. "ShiftLeft+ControlLeft",
    /// "ShiftLeft", "Ctrl+Alt", "AltLeft+G", "CapsLock"). Set to "" or "none" to disable.
    pub grid_trigger: String,
    /// Ordered key or chord to toggle Free mode (e.g. "ControlLeft+ShiftLeft", "ControlLeft").
    /// Set to "" or "none" to disable.
    pub free_trigger: String,
    /// Fail-safe inactivity timeout (seconds) to automatically exit Grid/Free mode and ungrab.
    /// Set to 0 to disable.
    pub active_timeout_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GridConfig {
    /// Keyboard layout for grid labels & key mapping: "auto" (follows OS layout), "abnt2", or "us".
    pub layout: String,
    /// Optional custom column keys for Step 1 (leave empty to follow `layout` automatically).
    pub col_keys: Vec<String>,
    /// Optional custom row keys for Step 1 (leave empty to follow `layout` automatically).
    pub row_keys: Vec<String>,
    /// Subgrid columns for Step 2.
    pub subgrid_cols: usize,
    /// Subgrid rows for Step 2.
    pub subgrid_rows: usize,
    /// Optional custom subgrid keys for Step 2 (leave empty to follow `layout` automatically).
    pub subgrid_keys: Vec<String>,
    /// Immediately click after selecting a Step 2 subgrid cell.
    pub click_immediately: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FreeModeConfig {
    /// Base cursor speed in logical pixels per second.
    pub base_speed_px_per_sec: f64,
    /// Speed multiplier while holding Shift.
    pub fast_multiplier: f64,
    /// Speed multiplier while holding Alt.
    pub slow_multiplier: f64,
    /// Scroll notches emitted per scroll keypress/repeat.
    pub scroll_step: i32,
    /// Movement update frequency in Hz.
    pub tick_hz: u64,
    /// Whether pressing Space/R/M exits Free mode after clicking.
    pub exit_on_click: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StyleConfig {
    /// Background overlay RGBA [0.0..1.0].
    pub bg_rgba: [f64; 4],
    /// Main grid line RGBA.
    pub grid_line_rgba: [f64; 4],
    /// Highlighted column/cell fill RGBA.
    pub highlight_rgba: [f64; 4],
    /// Subgrid line RGBA.
    pub subgrid_line_rgba: [f64; 4],
    /// Label text RGBA.
    pub text_rgba: [f64; 4],
    /// Dimmed text RGBA (non-selected columns).
    pub dimmed_text_rgba: [f64; 4],
    /// Percentage of monitor height from the top (0..=100) where the floating header moves
    /// to the bottom (Y-axis only). Default: 25.0 (top 25%). Set to 0 to keep always at top.
    pub header_dodge_top_percent: f64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            general: GeneralConfig::default(),
            grid: GridConfig::default(),
            free_mode: FreeModeConfig::default(),
            style: StyleConfig::default(),
            remote: RemoteConfig::default(),
            desktop: DesktopConfig::default(),
        }
    }
}

impl Default for DesktopConfig {
    fn default() -> Self {
        Self {
            move_window_hotkeys: true,
            follow_moved_window: true,
        }
    }
}

impl Default for RemoteConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bind: "0.0.0.0".to_string(),
            port: 8003,
            tls: true,
            require_pin: true,
            us_intl_dead_keys: true,
            actions: Vec::new(),
        }
    }
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            tap_threshold_ms: 250,
            chord_threshold_ms: 400,
            grid_trigger: "ShiftLeft+ControlLeft".to_string(),
            free_trigger: "ControlLeft+ShiftLeft".to_string(),
            active_timeout_secs: 12,
        }
    }
}

impl Default for GridConfig {
    fn default() -> Self {
        Self {
            layout: "auto".to_string(),
            col_keys: Vec::new(),
            row_keys: Vec::new(),
            subgrid_cols: 10,
            subgrid_rows: 3,
            subgrid_keys: Vec::new(),
            click_immediately: true,
        }
    }
}

impl Default for FreeModeConfig {
    fn default() -> Self {
        Self {
            base_speed_px_per_sec: 700.0,
            fast_multiplier: 2.6,
            slow_multiplier: 0.3,
            scroll_step: 1,
            tick_hz: 60,
            exit_on_click: false,
        }
    }
}

impl Default for StyleConfig {
    fn default() -> Self {
        Self {
            bg_rgba: [0.06, 0.08, 0.12, 0.36],
            grid_line_rgba: [1.0, 1.0, 1.0, 0.28],
            highlight_rgba: [0.20, 0.55, 0.98, 0.28],
            subgrid_line_rgba: [0.45, 0.80, 1.0, 0.72],
            text_rgba: [1.0, 1.0, 1.0, 0.95],
            dimmed_text_rgba: [1.0, 1.0, 1.0, 0.22],
            header_dodge_top_percent: 25.0,
        }
    }
}

impl StyleConfig {
    /// Returns `header_dodge_top_percent` normalized to `[0.0, 1.0]`.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn header_dodge_top_ratio(&self) -> f64 {
        (self.header_dodge_top_percent / 100.0).clamp(0.0, 1.0)
    }
}

impl Config {
    /// Returns the OS-appropriate UziMouse configuration directory:
    /// - Windows: `%APPDATA%\uzimouse` (fallback: `%USERPROFILE%\.config\uzimouse`)
    /// - Linux/Unix: `$XDG_CONFIG_HOME/uzimouse` (fallback: `$HOME/.config/uzimouse`)
    pub fn config_dir() -> PathBuf {
        #[cfg(target_os = "windows")]
        {
            if let Ok(appdata) = std::env::var("APPDATA") {
                if !appdata.is_empty() {
                    return PathBuf::from(appdata).join("uzimouse");
                }
            }
            if let Ok(profile) = std::env::var("USERPROFILE") {
                if !profile.is_empty() {
                    return PathBuf::from(profile).join(".config").join("uzimouse");
                }
            }
            return PathBuf::from(".").join("uzimouse");
        }

        #[cfg(not(target_os = "windows"))]
        {
            if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
                if !xdg.is_empty() {
                    return PathBuf::from(xdg).join("uzimouse");
                }
            }
            let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
            PathBuf::from(home).join(".config").join("uzimouse")
        }
    }

    pub fn default_path() -> PathBuf {
        Self::config_dir().join("config.toml")
    }

    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn log_path() -> PathBuf {
        Self::config_dir().join("uzimouse.log")
    }

    pub fn load_or_default(path: Option<&Path>) -> Result<Self> {
        let target = path
            .map(PathBuf::from)
            .unwrap_or_else(Self::default_path);
        if !target.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(&target)
            .with_context(|| format!("Failed to read config file {}", target.display()))?;
        let cfg: Config = toml::from_str(&raw)
            .with_context(|| format!("Failed to parse TOML in {}", target.display()))?;
        Ok(cfg)
    }

    pub fn write_default(path: Option<&Path>, overwrite: bool) -> Result<PathBuf> {
        let target = path
            .map(PathBuf::from)
            .unwrap_or_else(Self::default_path);
        if target.exists() && !overwrite {
            return Ok(target);
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("Failed to create {}", parent.display()))?;
        }
        let content = toml::to_string_pretty(&Self::default())?;
        fs::write(&target, content)
            .with_context(|| format!("Failed to write {}", target.display()))?;
        Ok(target)
    }

    /// Persists `[remote] enabled = <bool>` into `config.toml` so tray toggles survive restarts.
    pub fn save_remote_enabled(path: Option<&Path>, enabled: bool) -> Result<PathBuf> {
        let target = path
            .map(PathBuf::from)
            .unwrap_or_else(Self::default_path);
        let mut cfg = Self::load_or_default(Some(&target))?;
        cfg.remote.enabled = enabled;
        Self::write_config(&target, &cfg)?;
        Ok(target)
    }

    /// Persists `[free_mode] base_speed_px_per_sec` into `config.toml` when adjusted with `[` / `]`.
    pub fn save_free_base_speed(path: Option<&Path>, base_speed_px_per_sec: f64) -> Result<PathBuf> {
        let target = path
            .map(PathBuf::from)
            .unwrap_or_else(Self::default_path);
        let mut cfg = Self::load_or_default(Some(&target))?;
        cfg.free_mode.base_speed_px_per_sec = base_speed_px_per_sec;
        Self::write_config(&target, &cfg)?;
        Ok(target)
    }

    /// Persists `[desktop] follow_moved_window = <bool>` into `config.toml` so tray toggles survive restarts.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn save_follow_moved_window(path: Option<&Path>, follow: bool) -> Result<PathBuf> {
        let target = path
            .map(PathBuf::from)
            .unwrap_or_else(Self::default_path);
        let mut cfg = Self::load_or_default(Some(&target))?;
        cfg.desktop.follow_moved_window = follow;
        Self::write_config(&target, &cfg)?;
        Ok(target)
    }

    fn write_config(target: &Path, cfg: &Config) -> Result<()> {
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("Failed to create {}", parent.display()))?;
        }
        let content = toml::to_string_pretty(cfg)?;
        fs::write(target, content)
            .with_context(|| format!("Failed to write {}", target.display()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_remote_enabled_in_config_file() {
        let path = std::env::temp_dir().join(format!(
            "uzimouse_cfg_test_{}.toml",
            std::process::id()
        ));
        let _ = fs::remove_file(&path);

        Config::save_remote_enabled(Some(&path), false).expect("save disabled");
        let loaded = Config::load_or_default(Some(&path)).expect("reload");
        assert!(!loaded.remote.enabled);

        Config::save_remote_enabled(Some(&path), true).expect("save enabled");
        let loaded = Config::load_or_default(Some(&path)).expect("reload");
        assert!(loaded.remote.enabled);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn persists_free_base_speed_in_config_file() {
        let path = std::env::temp_dir().join(format!(
            "uzimouse_speed_test_{}.toml",
            std::process::id()
        ));
        let _ = fs::remove_file(&path);

        Config::save_free_base_speed(Some(&path), 1100.0).expect("save speed");
        let loaded = Config::load_or_default(Some(&path)).expect("reload");
        assert!((loaded.free_mode.base_speed_px_per_sec - 1100.0).abs() < 1e-6);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn persists_follow_moved_window_in_config_file() {
        let path = std::env::temp_dir().join(format!(
            "uzimouse_desktop_test_{}.toml",
            std::process::id()
        ));
        let _ = fs::remove_file(&path);

        Config::save_follow_moved_window(Some(&path), false).expect("save follow=false");
        let loaded = Config::load_or_default(Some(&path)).expect("reload");
        assert!(!loaded.desktop.follow_moved_window);
        assert!(loaded.desktop.move_window_hotkeys);

        Config::save_follow_moved_window(Some(&path), true).expect("save follow=true");
        let loaded = Config::load_or_default(Some(&path)).expect("reload");
        assert!(loaded.desktop.follow_moved_window);

        let _ = fs::remove_file(&path);
    }
}
