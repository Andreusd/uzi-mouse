#![cfg_attr(all(target_os = "windows", not(test)), windows_subsystem = "windows")]

mod config;
mod core;
mod platform;
mod remote;
mod runtime;

use anyhow::Result;
use clap::{Parser, Subcommand};
use config::Config;
use core::engine::{AppEngine, AppMode, GrabTransition};
use core::geometry::{Point, Rect};
use core::grid::MouseButton;
use platform::MouseBackend;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::{info, warn};

#[derive(Parser)]
#[command(
    name = "uzimouse",
    version,
    about = "Fast, zero-cloud, keyboard-driven mouse control + LAN phone remote in Rust"
)]
struct Cli {
    /// Path to custom config.toml (defaults to ~/.config/uzimouse/config.toml)
    #[arg(short, long, global = true)]
    config: Option<PathBuf>,

    /// Optional startup delay in ms (used for self-restart without spawning PowerShell)
    #[arg(long, hide = true, global = true)]
    delay_ms: Option<u64>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Run the UziMouse daemon (default command)
    Run {
        /// Hide the console window on Windows (used for background / autostart launch)
        #[arg(long, hide = true)]
        hide_console: bool,
    },
    /// Check input hooks/permissions, overlay, LAN remote, and monitor layout
    Check,
    /// Write default configuration file
    InitConfig {
        /// Overwrite existing config file
        #[arg(long)]
        force: bool,
    },
}

/// Debounces persisting `[free_mode] base_speed_px_per_sec` to `config.toml` when adjusted via `[` / `]`.
#[cfg(any(target_os = "linux", target_os = "windows"))]
struct PendingSpeedSave {
    pending: Option<(f64, Instant)>,
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
impl PendingSpeedSave {
    fn new() -> Self {
        Self { pending: None }
    }

    fn observe(&mut self, engine: &mut AppEngine) {
        if let Some(speed) = engine.take_dirty_free_speed() {
            self.pending = Some((speed, Instant::now()));
        }
    }

    fn flush_if_ready(&mut self, cfg_path: Option<&std::path::Path>, force: bool) {
        if let Some((speed, at)) = self.pending {
            if force || at.elapsed() >= Duration::from_millis(400) {
                self.pending = None;
                match Config::save_free_base_speed(cfg_path, speed) {
                    Ok(_) => info!("Saved Free mode base speed: {:.0} px/s", speed),
                    Err(err) => {
                        warn!("Failed to persist free_mode.base_speed_px_per_sec: {err:#}")
                    }
                }
            }
        }
    }
}

/// Thin shared wrapper so both the keyboard engine and LAN remote executor can drive the same virtual mouse cleanly.
struct SharedMouse<M>(Arc<Mutex<M>>);

impl<M: MouseBackend> MouseBackend for SharedMouse<M> {
    fn move_absolute(&mut self, target: Point, desktop_bbox: Rect) -> Result<()> {
        self.0.lock().unwrap().move_absolute(target, desktop_bbox)
    }
    fn move_relative(&mut self, dx: i32, dy: i32) -> Result<()> {
        self.0.lock().unwrap().move_relative(dx, dy)
    }
    fn button_down(&mut self, button: MouseButton) -> Result<()> {
        self.0.lock().unwrap().button_down(button)
    }
    fn button_up(&mut self, button: MouseButton) -> Result<()> {
        self.0.lock().unwrap().button_up(button)
    }
    fn scroll(&mut self, dx: i32, dy: i32) -> Result<()> {
        self.0.lock().unwrap().scroll(dx, dy)
    }
}

fn main() -> Result<()> {
    #[cfg(target_os = "windows")]
    attach_parent_console_if_needed();

    let cli = Cli::parse();
    if let Some(ms) = cli.delay_ms {
        std::thread::sleep(Duration::from_millis(ms.min(5_000)));
    }
    let cfg_path = cli.config.as_deref();

    match cli.command.unwrap_or(Commands::Run { hide_console: false }) {
        Commands::Run { hide_console } => {
            let _ = hide_console;
            init_logging(true);
            run_daemon(cfg_path)
        }
        Commands::Check => {
            init_logging(false);
            run_check(cfg_path)
        }
        Commands::InitConfig { force } => {
            init_logging(false);
            let path = Config::write_default(cfg_path, force)?;
            println!("Config ready at: {}", path.display());
            Ok(())
        }
    }
}

#[cfg(target_os = "windows")]
fn attach_parent_console_if_needed() {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::{
        AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE,
    };
    unsafe {
        // Only attach when stdout isn't already redirected to a pipe/file.
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        if out.is_null() || out == INVALID_HANDLE_VALUE {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

#[cfg(target_os = "windows")]
struct FileAndStderrWriter {
    file: Arc<Mutex<std::fs::File>>,
}

#[cfg(target_os = "windows")]
struct FileAndStderrGuard {
    file: Arc<Mutex<std::fs::File>>,
}

#[cfg(target_os = "windows")]
impl std::io::Write for FileAndStderrGuard {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if let Ok(mut f) = self.file.lock() {
            let _ = f.write_all(buf);
            let _ = f.flush();
        }
        let _ = std::io::stderr().write_all(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if let Ok(mut f) = self.file.lock() {
            let _ = f.flush();
        }
        let _ = std::io::stderr().flush();
        Ok(())
    }
}

#[cfg(target_os = "windows")]
impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for FileAndStderrWriter {
    type Writer = FileAndStderrGuard;

    fn make_writer(&'a self) -> Self::Writer {
        FileAndStderrGuard {
            file: Arc::clone(&self.file),
        }
    }
}

fn init_logging(daemon_mode: bool) {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));

    #[cfg(target_os = "windows")]
    if daemon_mode {
        let log_path = Config::log_path();
        if let Some(parent) = log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        // Keep log file bounded (reset on startup if > 1 MB)
        if let Ok(meta) = std::fs::metadata(&log_path) {
            if meta.len() > 1_048_576 {
                let _ = std::fs::write(&log_path, b"");
            }
        }
        if let Ok(file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
        {
            let writer = FileAndStderrWriter {
                file: Arc::new(Mutex::new(file)),
            };
            tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_ansi(false)
                .with_writer(writer)
                .init();
            return;
        }
    }

    #[cfg(not(target_os = "windows"))]
    let _ = daemon_mode;

    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .without_time()
        .init();
}

#[cfg(target_os = "linux")]
fn run_daemon(cfg_path: Option<&std::path::Path>) -> Result<()> {
    use platform::linux::dbus_overlay::GnomeDbusOverlayBackend;
    use platform::linux::evdev_input::{EvdevInputHandle, InputMessage, PassthroughMouseEvent};
    use platform::linux::tray::{TrayCommand, TrayHandle, TrayState};
    use platform::linux::uinput_keyboard::UinputKeyboardBackend;
    use platform::linux::uinput_mouse::UinputMouseBackend;
    use platform::KeyboardBackend;
    use remote::auth::RemoteAuth;
    use remote::protocol::RemoteAction;
    use remote::server::{detect_lan_ip, RemoteServerHandle};

    let cfg = Config::load_or_default(cfg_path)?;
    let remote_cfg = cfg.remote.clone();
    let us_intl_dead_keys = remote_cfg.us_intl_dead_keys;
    let tick_interval = Duration::from_secs_f64(1.0 / (cfg.free_mode.tick_hz.max(15) as f64));
    let remote_auth = Arc::new(RemoteAuth::load_or_create()?);

    info!("Starting UziMouse v{}", env!("CARGO_PKG_VERSION"));
    let mouse_inner = Arc::new(Mutex::new(UinputMouseBackend::new()?));
    let mut mouse = SharedMouse(Arc::clone(&mouse_inner));
    let mut overlay = GnomeDbusOverlayBackend::connect()?;

    match overlay.ping() {
        Ok(ver) => info!("Connected to GNOME Shell extension org.uzimouse.Overlay (v{ver})"),
        Err(_) => warn!(
            "GNOME Shell extension org.uzimouse.Overlay is not responding yet. \
             Install & enable uzimouse@andreusd (and log out/in once) for the visual grid."
        ),
    }

    // Dedicated sub-millisecond executor thread for LAN Remote mouse/keyboard events
    let (remote_tx, remote_rx) = std::sync::mpsc::channel::<RemoteAction>();
    let remote_mouse = Arc::clone(&mouse_inner);
    let _remote_exec_thread = std::thread::Builder::new()
        .name("uzimouse-remote-exec".to_string())
        .spawn(move || {
            let mut kbd = match UinputKeyboardBackend::new() {
                Ok(k) => Some(k),
                Err(err) => {
                    warn!("Virtual keyboard unavailable for LAN Remote: {err:#}");
                    None
                }
            };
            while let Ok(action) = remote_rx.recv() {
                match action {
                    RemoteAction::Move { dx, dy } => {
                        if let Ok(mut m) = remote_mouse.lock() {
                            let _ = m.move_relative(dx, dy);
                        }
                    }
                    RemoteAction::Click { button } => {
                        if let Ok(mut m) = remote_mouse.lock() {
                            let _ = m.click(button);
                        }
                    }
                    RemoteAction::ButtonDown { button } => {
                        if let Ok(mut m) = remote_mouse.lock() {
                            let _ = m.button_down(button);
                        }
                    }
                    RemoteAction::ButtonUp { button } => {
                        if let Ok(mut m) = remote_mouse.lock() {
                            let _ = m.button_up(button);
                        }
                    }
                    RemoteAction::Scroll { dx, dy } => {
                        if let Ok(mut m) = remote_mouse.lock() {
                            let _ = m.scroll(dx, dy);
                        }
                    }
                    RemoteAction::Type { text } => {
                        if let Some(k) = &mut kbd {
                            if let Err(err) = k.type_text(&text) {
                                warn!("LAN Remote type_text error: {err:#}");
                            }
                        }
                    }
                    RemoteAction::TypeSecret { text } => {
                        if let Some(k) = &mut kbd {
                            if let Err(err) = k.type_secret(&text, us_intl_dead_keys) {
                                warn!("LAN Remote type_secret error: {err:#}");
                            }
                        }
                    }
                    RemoteAction::Key { key } => {
                        if let Some(k) = &mut kbd {
                            if let Err(err) = k.press_named_key(&key) {
                                warn!("LAN Remote key error ({key}): {err:#}");
                            }
                        }
                    }
                    RemoteAction::Combo { modifiers, key } => {
                        if let Some(k) = &mut kbd {
                            if let Err(err) = k.key_combo(&modifiers, &key) {
                                warn!("LAN Remote combo error ({modifiers:?}+{key}): {err:#}");
                            }
                        }
                    }
                    RemoteAction::Clipboard { text } => {
                        if let Some(k) = &mut kbd {
                            if let Err(err) = k.set_clipboard(&text) {
                                warn!("LAN Remote clipboard error: {err:#}");
                            }
                        }
                    }
                    RemoteAction::RunAction { .. } | RemoteAction::Ping => {}
                }
            }
        })?;

    let scheme = if remote_cfg.tls { "https" } else { "http" };
    let resolve_lan_label = || -> String {
        let host = remote::tls::mdns_host()
            .or_else(detect_lan_ip)
            .unwrap_or_else(|| "127.0.0.1".to_string());
        format!("{scheme}://{host}:{}", remote_cfg.port)
    };
    let current_pin_display = || -> String {
        if remote_cfg.require_pin {
            remote_auth.pin()
        } else {
            String::new()
        }
    };

    let mut remote_server: Option<RemoteServerHandle> = if remote_cfg.enabled {
        match RemoteServerHandle::start(&remote_cfg, Arc::clone(&remote_auth), remote_tx.clone()) {
            Ok(srv) => Some(srv),
            Err(err) => {
                warn!("Failed to start LAN Remote server: {err:#}");
                None
            }
        }
    } else {
        None
    };
    // Avoid touching any UDP/TCP sockets at startup when LAN Remote is disabled.
    let mut lan_label = if remote_server.is_some() {
        resolve_lan_label()
    } else {
        String::new()
    };

    let mut tray = match TrayHandle::start() {
        Ok(mut t) => {
            t.set_remote_status(
                remote_server.is_some(),
                lan_label.clone(),
                current_pin_display(),
            );
            Some(t)
        }
        Err(err) => {
            warn!("Failed to start system tray: {err:#}");
            None
        }
    };

    let mut input = EvdevInputHandle::start()?;
    let mut engine = AppEngine::new(cfg);

    if let Some(t) = &mut tray {
        t.set_trigger_hint(engine.trigger_hint());
    }

    let running = Arc::new(AtomicBool::new(true));
    let r = Arc::clone(&running);
    crate::runtime::runtime().spawn(async move {
        let mut sigterm =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                if let Some(ref mut s) = sigterm {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
        r.store(false, Ordering::SeqCst);
    });

    info!(
        "Ready! {} for 2-step Grid, {} for Free mode.",
        engine.grid_trigger_label(),
        engine.free_trigger_label()
    );

    let mut last_tick = Instant::now();
    let mut speed_save = PendingSpeedSave::new();

    while running.load(Ordering::SeqCst) {
        // Process tray menu actions (Pause/Resume, LAN Remote toggle, Quit)
        if let Some(t) = &mut tray {
            while let Ok(cmd) = t.commands.try_recv() {
                match cmd {
                    TrayCommand::TogglePause => {
                        let next_paused = !engine.is_paused();
                        info!(
                            "UziMouse {}",
                            if next_paused { "paused" } else { "resumed" }
                        );
                        if engine.set_paused(next_paused, &mut mouse, &mut overlay)
                            == GrabTransition::Ungrab
                        {
                            input.set_grab(false);
                        }
                    }
                    TrayCommand::ToggleRemote => {
                        if let Some(mut srv) = remote_server.take() {
                            srv.stop();
                            if let Err(err) = Config::save_remote_enabled(cfg_path, false) {
                                warn!("Failed to persist remote.enabled=false: {err:#}");
                            }
                            t.set_remote_status(false, lan_label.clone(), current_pin_display());
                        } else {
                            match RemoteServerHandle::start(
                                &remote_cfg,
                                Arc::clone(&remote_auth),
                                remote_tx.clone(),
                            ) {
                                Ok(srv) => {
                                    let _ = srv.url();
                                    remote_server = Some(srv);
                                    lan_label = resolve_lan_label();
                                    if let Err(err) = Config::save_remote_enabled(cfg_path, true) {
                                        warn!("Failed to persist remote.enabled=true: {err:#}");
                                    }
                                    t.set_remote_status(
                                        true,
                                        lan_label.clone(),
                                        current_pin_display(),
                                    );
                                }
                                Err(err) => {
                                    warn!("Could not enable LAN Remote: {err:#}");
                                    t.set_remote_status(
                                        false,
                                        lan_label.clone(),
                                        current_pin_display(),
                                    );
                                }
                            }
                        }
                    }
                    TrayCommand::ResetPin => match remote_auth.rotate() {
                        Ok(new_pin) => {
                            info!("Pairing PIN rotated (all previous devices revoked).");
                            t.set_remote_status(
                                remote_server.is_some(),
                                lan_label.clone(),
                                if remote_cfg.require_pin {
                                    new_pin
                                } else {
                                    String::new()
                                },
                            );
                        }
                        Err(err) => warn!("Failed to rotate pairing PIN: {err:#}"),
                    },
                    TrayCommand::Quit => {
                        info!("Quit requested from system tray.");
                        running.store(false, Ordering::SeqCst);
                    }
                }
            }
        }

        if !running.load(Ordering::SeqCst) {
            break;
        }

        let timeout = match engine.mode() {
            AppMode::Free => tick_interval,
            AppMode::Grid => Duration::from_millis(50),
            AppMode::Idle => Duration::from_millis(200),
        };

        match input.events.recv_timeout(timeout) {
            Ok(InputMessage::Key(ev)) => {
                match engine.handle_key_event(ev, &mut mouse, &mut overlay) {
                    GrabTransition::Grab => {
                        input.set_grab(true);
                        last_tick = Instant::now();
                    }
                    GrabTransition::Ungrab => {
                        input.set_grab(false);
                    }
                    GrabTransition::None => {}
                }
            }
            Ok(InputMessage::PassthroughMouse(mev)) => match mev {
                PassthroughMouseEvent::RelMove { dx, dy } => {
                    let _ = mouse.move_relative(dx, dy);
                }
                PassthroughMouseEvent::Scroll { dx, dy } => {
                    let _ = mouse.scroll(dx, dy);
                }
                PassthroughMouseEvent::Button { button, down } => {
                    if down {
                        let _ = mouse.button_down(button);
                    } else {
                        let _ = mouse.button_up(button);
                    }
                }
            },
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                warn!("Input thread disconnected, exiting.");
                break;
            }
        }

        // Fail-safe inactivity auto-ungrab
        if engine.check_timeout(Instant::now(), &mut mouse, &mut overlay)
            == GrabTransition::Ungrab
        {
            input.set_grab(false);
        }

        if engine.mode() == AppMode::Free {
            let now = Instant::now();
            let dt = now.saturating_duration_since(last_tick).as_secs_f64();
            if dt >= tick_interval.as_secs_f64() * 0.5 {
                last_tick = now;
                engine.tick_free_mode(dt, &mut mouse);
            }
        }

        speed_save.observe(&mut engine);
        speed_save.flush_if_ready(cfg_path, engine.mode() != AppMode::Free);

        if let Some(t) = &mut tray {
            let tray_state = if engine.is_paused() {
                TrayState::Paused
            } else {
                match engine.mode() {
                    AppMode::Idle => TrayState::Ready,
                    AppMode::Grid => TrayState::Grid,
                    AppMode::Free => TrayState::Free,
                }
            };
            t.set_state(tray_state);
        }
    }

    info!("Shutting down UziMouse cleanly...");
    speed_save.observe(&mut engine);
    speed_save.flush_if_ready(cfg_path, true);
    if let Some(mut srv) = remote_server.take() {
        srv.stop();
    }
    input.set_grab(false);
    engine.shutdown(&mut mouse, &mut overlay);
    input.stop();
    if let Some(mut t) = tray {
        t.stop();
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn run_check(cfg_path: Option<&std::path::Path>) -> Result<()> {
    use platform::linux::dbus_overlay::GnomeDbusOverlayBackend;
    use platform::linux::evdev_input::inspect_keyboards;
    use platform::linux::uinput_keyboard::UinputKeyboardBackend;
    use platform::linux::uinput_mouse::UinputMouseBackend;
    use platform::OverlayBackend;
    use remote::auth::RemoteAuth;
    use remote::server::detect_lan_ip;

    println!("=== UziMouse Diagnostics ===");

    let path = cfg_path
        .map(PathBuf::from)
        .unwrap_or_else(Config::default_path);
    let cfg = match Config::load_or_default(cfg_path) {
        Ok(c) => {
            println!(
                "[OK] Config: {} ({})",
                path.display(),
                if path.exists() { "file" } else { "defaults" }
            );
            c
        }
        Err(e) => {
            println!("[ERR] Config: {e:#}");
            Config::default()
        }
    };

    let detector = core::tap::TapDetector::from_config(&cfg.general);
    println!(
        "[OK] Triggers: {} (tap={}ms, chord={}ms)",
        detector.hint_summary(),
        cfg.general.tap_threshold_ms,
        cfg.general.chord_threshold_ms
    );

    let kbds = inspect_keyboards();
    let readable_count = kbds.iter().filter(|k| k.readable).count();
    println!(
        "\nKeyboards detected ({readable_count} readable / {} total):",
        kbds.len()
    );
    for k in &kbds {
        let tag = if k.readable { "OK" } else { "NO ACCESS" };
        println!("  [{tag}] {} ({})", k.name, k.path.display());
    }
    if readable_count == 0 {
        println!("  -> Ensure your user is in the 'input' group: sudo usermod -aG input $USER");
    }

    println!();
    match UinputMouseBackend::new() {
        Ok(_) => println!("[OK] /dev/uinput mouse: virtual mouse devices ready"),
        Err(e) => println!("[ERR] /dev/uinput mouse: {e:#}"),
    }
    match UinputKeyboardBackend::new() {
        Ok(_) => println!("[OK] /dev/uinput keyboard: virtual keyboard ready (LAN Remote)"),
        Err(e) => println!("[ERR] /dev/uinput keyboard: {e:#}"),
    }

    let ip = detect_lan_ip().unwrap_or_else(|| "127.0.0.1".to_string());
    let scheme = if cfg.remote.tls { "https" } else { "http" };
    println!(
        "[OK] LAN Remote: {} -> {scheme}://{ip}:{} (TLS={}, PIN={})",
        if cfg.remote.enabled { "enabled" } else { "disabled" },
        cfg.remote.port,
        cfg.remote.tls,
        cfg.remote.require_pin
    );
    if cfg.remote.require_pin {
        if let Ok(auth) = RemoteAuth::load_or_create() {
            println!("[OK] Pairing PIN: {}", auth.pin());
        }
    }

    println!();
    match GnomeDbusOverlayBackend::connect() {
        Ok(mut overlay) => {
            match overlay.ping() {
                Ok(ver) => {
                    println!("[OK] GNOME extension (org.uzimouse.Overlay): active (v{ver})")
                }
                Err(_) => println!(
                    "[WARN] GNOME extension (org.uzimouse.Overlay): NOT active yet.\n       \
                     Log out and log back in once so GNOME Shell loads uzimouse@andreusd."
                ),
            }
            match overlay.query_layout() {
                Ok(layout) => {
                    println!("[OK] Monitors detected ({}):", layout.monitors.len());
                    for m in &layout.monitors {
                        println!(
                            "  Monitor {}: {}x{} at ({}, {}) scale={:.2}{}",
                            m.index,
                            m.rect.width,
                            m.rect.height,
                            m.rect.x,
                            m.rect.y,
                            m.scale,
                            if m.primary { " [primary]" } else { "" }
                        );
                    }
                }
                Err(e) => println!("[WARN] Monitor layout query failed: {e:#}"),
            }
            if let Ok(p) = overlay.query_pointer() {
                println!("[OK] Current pointer: ({:.0}, {:.0})", p.x, p.y);
            }
            println!(
                "[OK] Active keyboard layout: {:?} (config: {})",
                overlay.query_keyboard_layout(),
                cfg.grid.layout
            );
        }
        Err(e) => println!("[ERR] Session D-Bus: {e:#}"),
    }

    Ok(())
}

#[cfg(target_os = "windows")]
fn run_daemon(cfg_path: Option<&std::path::Path>) -> Result<()> {
    use platform::windows::ensure_dpi_awareness;
    use platform::windows::input::{WinInputEvent, WinInputHandle};
    use platform::windows::keyboard::WindowsKeyboardBackend;
    use platform::windows::mouse::WindowsMouseBackend;
    use platform::windows::overlay::WindowsOverlayBackend;
    use platform::windows::tray::{TrayCommand, TrayHandle, TrayState};
    use platform::KeyboardBackend;
    use remote::auth::RemoteAuth;
    use remote::protocol::RemoteAction;
    use remote::server::{detect_lan_ip, RemoteServerHandle};

    ensure_dpi_awareness();

    let cfg = Config::load_or_default(cfg_path)?;
    let remote_cfg = cfg.remote.clone();
    let us_intl_dead_keys = remote_cfg.us_intl_dead_keys;
    let tick_interval = Duration::from_secs_f64(1.0 / (cfg.free_mode.tick_hz.max(15) as f64));
    let remote_auth = Arc::new(RemoteAuth::load_or_create()?);

    info!("Starting UziMouse v{} (Windows)", env!("CARGO_PKG_VERSION"));
    let mouse_inner = Arc::new(Mutex::new(WindowsMouseBackend::new()?));
    let mut mouse = SharedMouse(Arc::clone(&mouse_inner));
    let mut overlay = WindowsOverlayBackend::new()?;

    // Dedicated sub-millisecond executor thread for LAN Remote mouse/keyboard events
    let (remote_tx, remote_rx) = std::sync::mpsc::channel::<RemoteAction>();
    let remote_mouse = Arc::clone(&mouse_inner);
    let _remote_exec_thread = std::thread::Builder::new()
        .name("uzimouse-remote-exec".to_string())
        .spawn(move || {
            let mut kbd = match WindowsKeyboardBackend::new() {
                Ok(k) => Some(k),
                Err(err) => {
                    warn!("Keyboard injection unavailable for LAN Remote: {err:#}");
                    None
                }
            };
            while let Ok(action) = remote_rx.recv() {
                match action {
                    RemoteAction::Move { dx, dy } => {
                        if let Ok(mut m) = remote_mouse.lock() {
                            let _ = m.move_relative(dx, dy);
                        }
                    }
                    RemoteAction::Click { button } => {
                        if let Ok(mut m) = remote_mouse.lock() {
                            let _ = m.click(button);
                        }
                    }
                    RemoteAction::ButtonDown { button } => {
                        if let Ok(mut m) = remote_mouse.lock() {
                            let _ = m.button_down(button);
                        }
                    }
                    RemoteAction::ButtonUp { button } => {
                        if let Ok(mut m) = remote_mouse.lock() {
                            let _ = m.button_up(button);
                        }
                    }
                    RemoteAction::Scroll { dx, dy } => {
                        if let Ok(mut m) = remote_mouse.lock() {
                            let _ = m.scroll(dx, dy);
                        }
                    }
                    RemoteAction::Type { text } => {
                        if let Some(k) = &mut kbd {
                            if let Err(err) = k.type_text(&text) {
                                warn!("LAN Remote type_text error: {err:#}");
                            }
                        }
                    }
                    RemoteAction::TypeSecret { text } => {
                        if let Some(k) = &mut kbd {
                            if let Err(err) = k.type_secret(&text, us_intl_dead_keys) {
                                warn!("LAN Remote type_secret error: {err:#}");
                            }
                        }
                    }
                    RemoteAction::Key { key } => {
                        if let Some(k) = &mut kbd {
                            if let Err(err) = k.press_named_key(&key) {
                                warn!("LAN Remote key error ({key}): {err:#}");
                            }
                        }
                    }
                    RemoteAction::Combo { modifiers, key } => {
                        if let Some(k) = &mut kbd {
                            if let Err(err) = k.key_combo(&modifiers, &key) {
                                warn!("LAN Remote combo error ({modifiers:?}+{key}): {err:#}");
                            }
                        }
                    }
                    RemoteAction::Clipboard { text } => {
                        if let Some(k) = &mut kbd {
                            if let Err(err) = k.set_clipboard(&text) {
                                warn!("LAN Remote clipboard error: {err:#}");
                            }
                        }
                    }
                    RemoteAction::RunAction { .. } | RemoteAction::Ping => {}
                }
            }
        })?;

    let scheme = if remote_cfg.tls { "https" } else { "http" };
    let resolve_lan_label = || -> String {
        let host = remote::tls::mdns_host()
            .or_else(detect_lan_ip)
            .unwrap_or_else(|| "127.0.0.1".to_string());
        format!("{scheme}://{host}:{}", remote_cfg.port)
    };
    let current_pin_display = || -> String {
        if remote_cfg.require_pin {
            remote_auth.pin()
        } else {
            String::new()
        }
    };

    let mut remote_server: Option<RemoteServerHandle> = if remote_cfg.enabled {
        match RemoteServerHandle::start(&remote_cfg, Arc::clone(&remote_auth), remote_tx.clone()) {
            Ok(srv) => Some(srv),
            Err(err) => {
                warn!("Failed to start LAN Remote server: {err:#}");
                None
            }
        }
    } else {
        None
    };
    // Avoid touching any UDP/TCP sockets at startup when LAN Remote is disabled.
    let mut lan_label = if remote_server.is_some() {
        resolve_lan_label()
    } else {
        String::new()
    };

    let move_window_hotkeys = cfg.desktop.move_window_hotkeys;
    let mut follow_moved_window = cfg.desktop.follow_moved_window;

    let mut tray = match TrayHandle::start() {
        Ok(mut t) => {
            t.set_follow_window(follow_moved_window);
            t.set_remote_status(
                remote_server.is_some(),
                lan_label.clone(),
                current_pin_display(),
            );
            Some(t)
        }
        Err(err) => {
            warn!("Failed to start Windows system tray: {err:#}");
            None
        }
    };

    let mut input = WinInputHandle::start(move_window_hotkeys)?;
    let mut engine = AppEngine::new(cfg);

    if let Some(t) = &mut tray {
        t.set_trigger_hint(engine.trigger_hint());
    }

    let running = Arc::new(AtomicBool::new(true));
    let r = Arc::clone(&running);
    crate::runtime::runtime().spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        r.store(false, Ordering::SeqCst);
    });

    if move_window_hotkeys {
        info!(
            "Ready! {} for 2-step Grid, {} for Free mode, Win+Ctrl+Shift+Left/Right to move windows across desktops (follow={follow_moved_window}).",
            engine.grid_trigger_label(),
            engine.free_trigger_label()
        );
    } else {
        info!(
            "Ready! {} for 2-step Grid, {} for Free mode.",
            engine.grid_trigger_label(),
            engine.free_trigger_label()
        );
    }

    let mut last_tick = Instant::now();
    let mut speed_save = PendingSpeedSave::new();
    let mut restart_requested = false;

    while running.load(Ordering::SeqCst) {
        // Process tray menu actions
        if let Some(t) = &mut tray {
            while let Ok(cmd) = t.commands.try_recv() {
                match cmd {
                    TrayCommand::TogglePause => {
                        let next_paused = !engine.is_paused();
                        info!(
                            "UziMouse {}",
                            if next_paused { "paused" } else { "resumed" }
                        );
                        if engine.set_paused(next_paused, &mut mouse, &mut overlay)
                            == GrabTransition::Ungrab
                        {
                            input.set_grab(false);
                        }
                    }
                    TrayCommand::ToggleFollowWindow => {
                        follow_moved_window = !follow_moved_window;
                        info!("Follow moved window across desktops -> {follow_moved_window}");
                        if let Err(err) =
                            Config::save_follow_moved_window(cfg_path, follow_moved_window)
                        {
                            warn!("Failed to persist desktop.follow_moved_window: {err:#}");
                        }
                        t.set_follow_window(follow_moved_window);
                    }
                    TrayCommand::ToggleRemote => {
                        if let Some(mut srv) = remote_server.take() {
                            srv.stop();
                            if let Err(err) = Config::save_remote_enabled(cfg_path, false) {
                                warn!("Failed to persist remote.enabled=false: {err:#}");
                            }
                            t.set_remote_status(false, lan_label.clone(), current_pin_display());
                        } else {
                            match RemoteServerHandle::start(
                                &remote_cfg,
                                Arc::clone(&remote_auth),
                                remote_tx.clone(),
                            ) {
                                Ok(srv) => {
                                    let _ = srv.url();
                                    remote_server = Some(srv);
                                    lan_label = resolve_lan_label();
                                    if let Err(err) = Config::save_remote_enabled(cfg_path, true) {
                                        warn!("Failed to persist remote.enabled=true: {err:#}");
                                    }
                                    t.set_remote_status(
                                        true,
                                        lan_label.clone(),
                                        current_pin_display(),
                                    );
                                }
                                Err(err) => {
                                    warn!("Could not enable LAN Remote: {err:#}");
                                    t.set_remote_status(
                                        false,
                                        lan_label.clone(),
                                        current_pin_display(),
                                    );
                                }
                            }
                        }
                    }
                    TrayCommand::ResetPin => match remote_auth.rotate() {
                        Ok(new_pin) => {
                            info!("Pairing PIN rotated (all previous devices revoked).");
                            t.set_remote_status(
                                remote_server.is_some(),
                                lan_label.clone(),
                                if remote_cfg.require_pin {
                                    new_pin
                                } else {
                                    String::new()
                                },
                            );
                        }
                        Err(err) => warn!("Failed to rotate pairing PIN: {err:#}"),
                    },
                    TrayCommand::Restart => {
                        info!("Restart requested from system tray.");
                        restart_requested = true;
                        running.store(false, Ordering::SeqCst);
                    }
                    TrayCommand::Quit => {
                        info!("Quit requested from system tray.");
                        running.store(false, Ordering::SeqCst);
                    }
                }
            }
        }

        if !running.load(Ordering::SeqCst) {
            break;
        }

        let timeout = match engine.mode() {
            AppMode::Free => tick_interval,
            AppMode::Grid => Duration::from_millis(50),
            AppMode::Idle => Duration::from_millis(200),
        };

        match input.events.recv_timeout(timeout) {
            Ok(WinInputEvent::Key(ev)) => {
                match engine.handle_key_event(ev, &mut mouse, &mut overlay) {
                    GrabTransition::Grab => {
                        input.set_grab(true);
                        last_tick = Instant::now();
                    }
                    GrabTransition::Ungrab => {
                        input.set_grab(false);
                    }
                    GrabTransition::None => {}
                }
            }
            Ok(WinInputEvent::MoveWindowDesktop(dir)) => {
                if let Err(err) =
                    platform::windows::desktop::move_foreground_window_to_adjacent_desktop(
                        dir,
                        follow_moved_window,
                    )
                {
                    warn!(
                        "Failed to move foreground window to {} virtual desktop: {err:#}",
                        dir.label()
                    );
                }
            }
            Ok(WinInputEvent::ResetState) => {
                engine.reset_tap_state();
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                warn!("Keyboard hook thread disconnected, exiting.");
                break;
            }
        }

        // Fail-safe inactivity auto-ungrab
        if engine.check_timeout(Instant::now(), &mut mouse, &mut overlay)
            == GrabTransition::Ungrab
        {
            input.set_grab(false);
        }

        if engine.mode() == AppMode::Free {
            let now = Instant::now();
            let dt = now.saturating_duration_since(last_tick).as_secs_f64();
            if dt >= tick_interval.as_secs_f64() * 0.5 {
                last_tick = now;
                engine.tick_free_mode(dt, &mut mouse);
            }
        }

        speed_save.observe(&mut engine);
        speed_save.flush_if_ready(cfg_path, engine.mode() != AppMode::Free);

        if let Some(t) = &mut tray {
            let tray_state = if engine.is_paused() {
                TrayState::Paused
            } else {
                match engine.mode() {
                    AppMode::Idle => TrayState::Ready,
                    AppMode::Grid => TrayState::Grid,
                    AppMode::Free => TrayState::Free,
                }
            };
            t.set_state(tray_state);
        }
    }

    info!("Shutting down UziMouse cleanly...");
    speed_save.observe(&mut engine);
    speed_save.flush_if_ready(cfg_path, true);
    if let Some(mut srv) = remote_server.take() {
        srv.stop();
    }
    input.set_grab(false);
    engine.shutdown(&mut mouse, &mut overlay);
    input.stop();
    overlay.stop();
    if let Some(mut t) = tray {
        t.stop();
    }
    if restart_requested {
        info!("Spawning detached UziMouse restart...");
        platform::windows::tray::spawn_windows_restart();
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn run_check(cfg_path: Option<&std::path::Path>) -> Result<()> {
    use platform::windows::ensure_dpi_awareness;
    use platform::windows::input::detect_windows_keyboard_layout;
    use platform::windows::keyboard::WindowsKeyboardBackend;
    use platform::windows::mouse::WindowsMouseBackend;
    use platform::windows::overlay::{query_cursor_pos, query_monitors, WindowsOverlayBackend};
    use platform::windows::tray::is_windows_autostart_enabled;
    use remote::auth::RemoteAuth;
    use remote::server::detect_lan_ip;
    use remote::tls::tls_dir;

    ensure_dpi_awareness();
    println!("=== UziMouse Diagnostics (Windows) ===");

    let path = cfg_path
        .map(PathBuf::from)
        .unwrap_or_else(Config::default_path);
    let cfg = match Config::load_or_default(cfg_path) {
        Ok(c) => {
            println!(
                "[OK] Config: {} ({})",
                path.display(),
                if path.exists() { "file" } else { "defaults" }
            );
            c
        }
        Err(e) => {
            println!("[ERR] Config: {e:#}");
            Config::default()
        }
    };

    let detector = core::tap::TapDetector::from_config(&cfg.general);
    println!(
        "[OK] Triggers: {} (tap={}ms, chord={}ms)",
        detector.hint_summary(),
        cfg.general.tap_threshold_ms,
        cfg.general.chord_threshold_ms
    );

    println!();
    match WindowsMouseBackend::new() {
        Ok(_) => println!("[OK] Win32 SendInput mouse: ready (DPI-aware virtual desktop)"),
        Err(e) => println!("[ERR] Win32 SendInput mouse: {e:#}"),
    }
    match WindowsKeyboardBackend::new() {
        Ok(_) => println!("[OK] Win32 SendInput keyboard: ready (KEYEVENTF_UNICODE + clipboard)"),
        Err(e) => println!("[ERR] Win32 SendInput keyboard: {e:#}"),
    }
    match WindowsOverlayBackend::new() {
        Ok(mut ov) => {
            println!("[OK] Win32 layered overlay: ready (click-through topmost Per-Monitor V2)");
            ov.stop();
        }
        Err(e) => println!("[ERR] Win32 layered overlay: {e:#}"),
    }

    println!();
    match query_monitors() {
        Ok(layout) => {
            println!("[OK] Monitors detected ({}):", layout.monitors.len());
            for m in &layout.monitors {
                println!(
                    "  Monitor {}: {}x{} at ({}, {}) scale={:.2}{}",
                    m.index,
                    m.rect.width,
                    m.rect.height,
                    m.rect.x,
                    m.rect.y,
                    m.scale,
                    if m.primary { " [primary]" } else { "" }
                );
            }
        }
        Err(e) => println!("[WARN] Monitor layout query failed: {e:#}"),
    }
    if let Ok(p) = query_cursor_pos() {
        println!("[OK] Current pointer: ({:.0}, {:.0})", p.x, p.y);
    }
    println!(
        "[OK] Active keyboard layout: {:?} (config: {})",
        detect_windows_keyboard_layout(),
        cfg.grid.layout
    );
    println!(
        "[OK] Start with Windows (HKCU Run): {}",
        if is_windows_autostart_enabled() {
            "enabled"
        } else {
            "disabled"
        }
    );

    println!();
    let ip = detect_lan_ip().unwrap_or_else(|| "127.0.0.1".to_string());
    let scheme = if cfg.remote.tls { "https" } else { "http" };
    println!(
        "[OK] LAN Remote: {} -> {scheme}://{ip}:{} (TLS={}, PIN={})",
        if cfg.remote.enabled {
            "enabled"
        } else {
            "disabled"
        },
        cfg.remote.port,
        cfg.remote.tls,
        cfg.remote.require_pin
    );
    println!("[OK] TLS directory: {}", tls_dir().display());
    if cfg.remote.require_pin {
        if let Ok(auth) = RemoteAuth::load_or_create() {
            println!("[OK] Pairing PIN: {}", auth.pin());
        }
    }
    if cfg.remote.enabled {
        println!(
            "     Note: To reach LAN Remote from your phone, allow TCP port {} in Windows Firewall (Private network):",
            cfg.remote.port
        );
        println!(
            "     New-NetFirewallRule -DisplayName \"UziMouse LAN Remote\" -Direction Inbound -Protocol TCP -LocalPort {} -Profile Private -Action Allow",
            cfg.remote.port
        );
    }

    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn run_daemon(_cfg_path: Option<&std::path::Path>) -> Result<()> {
    anyhow::bail!("Platform backend not implemented for this OS yet")
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn run_check(_cfg_path: Option<&std::path::Path>) -> Result<()> {
    anyhow::bail!("Platform diagnostics not implemented for this OS yet")
}
