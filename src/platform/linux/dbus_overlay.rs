use crate::config::StyleConfig;
use crate::core::free_mode::FreeOverlayState;
use crate::core::geometry::{DesktopLayout, Monitor, Point, Rect};
use crate::core::grid::GridOverlayState;
use crate::core::keys::KeyboardLayout;
use crate::platform::OverlayBackend;
use anyhow::{Context, Result};
use serde::Serialize;
use std::process::Command;
use crate::runtime::block_on;
use zbus::proxy::CacheProperties;
use zbus::{Connection, Proxy};

pub const BUS_NAME: &str = "org.uzimouse.Overlay";
pub const OBJECT_PATH: &str = "/org/uzimouse/Overlay";
pub const INTERFACE_NAME: &str = "org.uzimouse.Overlay";

#[derive(Serialize)]
struct GridPayload<'a> {
    state: &'a GridOverlayState,
    style: &'a StyleConfig,
}

/// GNOME Wayland overlay backend talking to the `uzimouse@andreusd` GNOME Shell extension over session D-Bus.
///
/// Uses the async zbus 5 API on the shared Tokio runtime; each call is driven to completion with
/// [`block_on`] from the (synchronous) engine thread, mirroring the old `zbus::blocking` semantics.
pub struct GnomeDbusOverlayBackend {
    conn: Connection,
    proxy: Proxy<'static>,
}

async fn build_proxy(
    conn: &Connection,
    destination: &'static str,
    path: &'static str,
    interface: &'static str,
) -> zbus::Result<Proxy<'static>> {
    zbus::proxy::Builder::<Proxy<'static>>::new(conn)
        .destination(destination)?
        .path(path)?
        .interface(interface)?
        .cache_properties(CacheProperties::No)
        .build()
        .await
}

impl GnomeDbusOverlayBackend {
    pub fn connect() -> Result<Self> {
        block_on(async {
            let conn = Connection::session()
                .await
                .context("Failed to connect to session D-Bus (is GNOME desktop running?)")?;
            let proxy = build_proxy(&conn, BUS_NAME, OBJECT_PATH, INTERFACE_NAME)
                .await
                .context("Failed to create D-Bus proxy for org.uzimouse.Overlay")?;
            Ok(Self { conn, proxy })
        })
    }

    fn call<B, R>(&self, method: &'static str, body: &B) -> zbus::Result<R>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
        R: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
    {
        block_on(self.proxy.call(method, body))
    }

    pub fn ping(&self) -> Result<u32> {
        let version: u32 = self.call("Ping", &())?;
        Ok(version)
    }

    /// Fallback monitor layout query via Mutter DisplayConfig when the GNOME extension isn't loaded yet.
    fn query_mutter_fallback(&self) -> Result<DesktopLayout> {
        // Call org.gnome.Mutter.DisplayConfig.GetCurrentState
        let proxy = block_on(build_proxy(
            &self.conn,
            "org.gnome.Mutter.DisplayConfig",
            "/org/gnome/Mutter/DisplayConfig",
            "org.gnome.Mutter.DisplayConfig",
        ))?;

        type MonitorInfo = (
            (String, String, String, String),
            Vec<(
                String,
                i32,
                i32,
                f64,
                f64,
                Vec<f64>,
                std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
            )>,
            std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
        );
        type LogicalMonitor = (
            i32,
            i32,
            f64,
            u32,
            bool,
            Vec<(String, String, String, String)>,
            std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
        );

        let (_serial, phys_monitors, logical_monitors, _props): (
            u32,
            Vec<MonitorInfo>,
            Vec<LogicalMonitor>,
            std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
        ) = block_on(proxy.call("GetCurrentState", &()))?;

        // Build map of connector -> current physical (w, h)
        let mut phys_dims: std::collections::HashMap<String, (f64, f64)> =
            std::collections::HashMap::new();
        for ((connector, _, _, _), modes, _) in phys_monitors {
            for (_id, w, h, _refresh, _pref_scale, _scales, mode_props) in modes {
                if mode_props.contains_key("is-current") {
                    phys_dims.insert(connector.clone(), (w as f64, h as f64));
                    break;
                }
            }
        }

        let mut monitors = Vec::new();
        for (idx, (x, y, scale, _transform, primary, specs, _props)) in
            logical_monitors.into_iter().enumerate()
        {
            let (pw, ph) = specs
                .first()
                .and_then(|(conn, _, _, _)| phys_dims.get(conn).copied())
                .unwrap_or((1920.0, 1080.0));
            let s = if scale > 0.0 { scale } else { 1.0 };
            monitors.push(Monitor {
                index: idx,
                rect: Rect::new(x as f64, y as f64, (pw / s).round(), (ph / s).round()),
                scale: s,
                primary,
            });
        }

        if monitors.is_empty() {
            Ok(DesktopLayout::fallback())
        } else {
            Ok(DesktopLayout::new(monitors))
        }
    }
}

impl OverlayBackend for GnomeDbusOverlayBackend {
    fn query_layout(&mut self) -> Result<DesktopLayout> {
        let res: zbus::Result<Vec<(u32, i32, i32, i32, i32, f64, bool)>> =
            self.call("Monitors", &());
        match res {
            Ok(raw) if !raw.is_empty() => {
                let monitors = raw
                    .into_iter()
                    .map(|(index, x, y, w, h, scale, primary)| Monitor {
                        index: index as usize,
                        rect: Rect::new(x as f64, y as f64, w as f64, h as f64),
                        scale,
                        primary,
                    })
                    .collect();
                Ok(DesktopLayout::new(monitors))
            }
            _ => self.query_mutter_fallback(),
        }
    }

    fn query_pointer(&mut self) -> Result<Point> {
        let (x, y, _mon): (i32, i32, i32) = self.call("Pointer", &())?;
        Ok(Point {
            x: x as f64,
            y: y as f64,
        })
    }

    fn query_keyboard_layout(&mut self) -> KeyboardLayout {
        detect_gnome_keyboard_layout()
    }

    fn show_grid(&mut self, state: &GridOverlayState, style: &StyleConfig) -> Result<()> {
        let payload = serde_json::to_string(&GridPayload { state, style })?;
        let (): () = self.call("ShowGrid", &(payload,))?;
        Ok(())
    }

    fn show_free(&mut self, state: &FreeOverlayState) -> Result<()> {
        let payload = serde_json::to_string(state)?;
        let (): () = self.call("ShowFree", &(payload,))?;
        Ok(())
    }

    fn hide(&mut self) -> Result<()> {
        let (): () = self.call("Hide", &())?;
        Ok(())
    }
}

/// Reads GNOME's currently active keyboard layout from `org.gnome.desktop.input-sources`
/// (`mru-sources`, falling back to `sources`). Recognizes `br` / `abnt2` layouts automatically.
pub fn detect_gnome_keyboard_layout() -> KeyboardLayout {
    for key in ["mru-sources", "sources"] {
        if let Ok(out) = Command::new("gsettings")
            .args(["get", "org.gnome.desktop.input-sources", key])
            .output()
        {
            if out.status.success() {
                let raw = String::from_utf8_lossy(&out.stdout);
                if let Some(layout) = parse_gnome_input_sources(&raw) {
                    return layout;
                }
            }
        }
    }
    KeyboardLayout::Us
}

fn parse_gnome_input_sources(raw: &str) -> Option<KeyboardLayout> {
    // Format: "[('xkb', 'br'), ('xkb', 'us+intl')]" — first tuple is the active source.
    let first_tuple_start = raw.find('(')?;
    let first_tuple_end = raw[first_tuple_start..].find(')')? + first_tuple_start;
    let first = &raw[first_tuple_start..first_tuple_end];
    // Extract the second single-quoted value in ('xkb', '<id>')
    let parts: Vec<&str> = first.split('\'').collect();
    let source_id = parts.get(3)?.trim().to_ascii_lowercase();
    if source_id == "br" || source_id.starts_with("br+") || source_id.contains("abnt") {
        Some(KeyboardLayout::Abnt2)
    } else if !source_id.is_empty() {
        Some(KeyboardLayout::Us)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gnome_active_layout() {
        assert_eq!(
            parse_gnome_input_sources("[('xkb', 'br'), ('xkb', 'us+intl')]"),
            Some(KeyboardLayout::Abnt2)
        );
        assert_eq!(
            parse_gnome_input_sources("[('xkb', 'us+intl'), ('xkb', 'br')]"),
            Some(KeyboardLayout::Us)
        );
        assert_eq!(parse_gnome_input_sources("@a(ss) []"), None);
    }
}
