use crate::core::grid::MouseButton;
use crate::core::keys::{KeyCode, KeyEvent, KeyState};
use anyhow::Result;
use evdev::{Device, InputEventKind, Key, RelativeAxisType};
use nix::fcntl::{fcntl, FcntlArg, OFlag};
use nix::poll::{poll, PollFd, PollFlags, PollTimeout};
use nix::sys::eventfd::{EfdFlags, EventFd};
use std::collections::HashMap;
use std::fs;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};
use tracing::{debug, info, warn};

pub const VIRTUAL_DEVICE_PREFIX: &str = "UziMouse-";

#[derive(Debug, Clone, Copy)]
pub enum InputCommand {
    Grab,
    Ungrab,
    Shutdown,
}

#[derive(Debug, Clone, Copy)]
pub enum PassthroughMouseEvent {
    RelMove { dx: i32, dy: i32 },
    Scroll { dx: i32, dy: i32 },
    Button { button: MouseButton, down: bool },
}

#[derive(Debug, Clone, Copy)]
pub enum InputMessage {
    Key(KeyEvent),
    /// Mouse/touchpad events emitted by combo keyboard+mouse devices (e.g. Logitech K400 Plus)
    /// while grabbed, forwarded directly so physical mouse/touchpad input is never blocked.
    PassthroughMouse(PassthroughMouseEvent),
}

#[derive(Debug, Clone)]
pub struct KeyboardInfo {
    pub path: PathBuf,
    pub name: String,
    pub readable: bool,
}

/// Lists all candidate keyboard devices under `/dev/input/event*` for diagnostics (`uzimouse check`).
pub fn inspect_keyboards() -> Vec<KeyboardInfo> {
    let mut results = Vec::new();
    let Ok(entries) = fs::read_dir("/dev/input") else {
        return results;
    };

    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|s| s.starts_with("event"))
                .unwrap_or(false)
        })
        .collect();
    paths.sort();

    for path in paths {
        match Device::open(&path) {
            Ok(dev) => {
                let name = dev.name().unwrap_or("Unknown").to_string();
                if is_physical_keyboard(&dev, &name) {
                    results.push(KeyboardInfo {
                        path,
                        name,
                        readable: true,
                    });
                }
            }
            Err(_) => {
                if let Some(name) = read_sysfs_device_name(&path) {
                    if !name.starts_with(VIRTUAL_DEVICE_PREFIX) {
                        results.push(KeyboardInfo {
                            path,
                            name,
                            readable: false,
                        });
                    }
                }
            }
        }
    }
    results
}

fn read_sysfs_device_name(event_path: &Path) -> Option<String> {
    let fname = event_path.file_name()?.to_str()?;
    let sys_path = format!("/sys/class/input/{fname}/device/name");
    fs::read_to_string(sys_path)
        .ok()
        .map(|s| s.trim().to_string())
}

fn is_physical_keyboard(dev: &Device, name: &str) -> bool {
    if name.starts_with(VIRTUAL_DEVICE_PREFIX) || name.starts_with("Mouseless-") {
        return false;
    }
    let Some(keys) = dev.supported_keys() else {
        return false;
    };
    // Require standard alpha + shift + space keys to avoid power buttons, lid switches, mice, etc.
    keys.contains(Key::KEY_A)
        && keys.contains(Key::KEY_Z)
        && keys.contains(Key::KEY_LEFTSHIFT)
        && keys.contains(Key::KEY_SPACE)
}

fn set_nonblocking(dev: &Device) -> Result<()> {
    let fd = dev.as_raw_fd();
    let flags = fcntl(fd, FcntlArg::F_GETFL)?;
    let mut oflags = OFlag::from_bits_truncate(flags);
    oflags.insert(OFlag::O_NONBLOCK);
    fcntl(fd, FcntlArg::F_SETFL(oflags))?;
    Ok(())
}

pub struct EvdevInputHandle {
    pub events: Receiver<InputMessage>,
    cmd_tx: Sender<InputCommand>,
    wake_efd: Arc<EventFd>,
    running: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl EvdevInputHandle {
    pub fn start() -> Result<Self> {
        let (ev_tx, ev_rx) = mpsc::channel();
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let wake_efd = Arc::new(EventFd::from_value_and_flags(
            0,
            EfdFlags::EFD_NONBLOCK | EfdFlags::EFD_CLOEXEC,
        )?);
        let wake_clone = Arc::clone(&wake_efd);
        let running = Arc::new(AtomicBool::new(true));
        let running_clone = Arc::clone(&running);

        let thread = thread::Builder::new()
            .name("uzimouse-evdev".to_string())
            .spawn(move || {
                run_evdev_loop(ev_tx, cmd_rx, wake_clone, running_clone);
            })?;

        Ok(Self {
            events: ev_rx,
            cmd_tx,
            wake_efd,
            running,
            thread: Some(thread),
        })
    }

    pub fn set_grab(&self, grab: bool) {
        let cmd = if grab {
            InputCommand::Grab
        } else {
            InputCommand::Ungrab
        };
        let _ = self.cmd_tx.send(cmd);
        let _ = self.wake_efd.write(1);
    }

    pub fn stop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        let _ = self.cmd_tx.send(InputCommand::Shutdown);
        let _ = self.wake_efd.write(1);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for EvdevInputHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

struct ManagedKeyboard {
    name: String,
    device: Device,
    grabbed: bool,
}

const HOTPLUG_SCAN_INTERVAL: Duration = Duration::from_secs(2);

fn input_dir_mtime() -> Option<SystemTime> {
    fs::metadata("/dev/input").ok()?.modified().ok()
}

fn run_evdev_loop(
    ev_tx: Sender<InputMessage>,
    cmd_rx: Receiver<InputCommand>,
    wake_efd: Arc<EventFd>,
    running: Arc<AtomicBool>,
) {
    let mut devices: HashMap<PathBuf, ManagedKeyboard> = HashMap::new();
    let mut want_grab = false;
    let mut last_scan = Instant::now() - Duration::from_secs(10);
    let mut last_dir_mtime: Option<SystemTime> = None;

    while running.load(Ordering::SeqCst) {
        // 1. Process commands (Grab / Ungrab / Shutdown)
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                InputCommand::Grab => {
                    want_grab = true;
                    apply_grab_state(&mut devices, true);
                }
                InputCommand::Ungrab => {
                    want_grab = false;
                    apply_grab_state(&mut devices, false);
                }
                InputCommand::Shutdown => {
                    apply_grab_state(&mut devices, false);
                    return;
                }
            }
        }

        // 2. Scan `/dev/input/event*` for hotplugged keyboards only when /dev/input changes
        if last_scan.elapsed() >= HOTPLUG_SCAN_INTERVAL {
            let cur_mtime = input_dir_mtime();
            if devices.is_empty() || cur_mtime.is_none() || cur_mtime != last_dir_mtime {
                scan_and_attach(&mut devices, want_grab);
                last_dir_mtime = cur_mtime;
            }
            last_scan = Instant::now();
        }

        // 3. Event-driven poll over wake_efd + all open keyboard fds.
        // Wakes in <0.1ms on any keypress or Grab/Ungrab/Shutdown command;
        // sleeps cleanly up to HOTPLUG_SCAN_INTERVAL when idle.
        let remaining_ms = HOTPLUG_SCAN_INTERVAL
            .saturating_sub(last_scan.elapsed())
            .as_millis()
            .clamp(50, 2000) as u16;

        let paths: Vec<PathBuf> = devices.keys().cloned().collect();
        let (woke_by_cmd, ready_paths): (bool, Vec<PathBuf>) = {
            let mut poll_fds: Vec<PollFd<'_>> = Vec::with_capacity(paths.len() + 1);
            poll_fds.push(PollFd::new(wake_efd.as_fd(), PollFlags::POLLIN));
            for p in &paths {
                if let Some(mk) = devices.get(p) {
                    // SAFETY: `mk.device` lives in `devices` for the entire duration of `poll`.
                    let bfd = unsafe { BorrowedFd::borrow_raw(mk.device.as_raw_fd()) };
                    poll_fds.push(PollFd::new(bfd, PollFlags::POLLIN));
                }
            }

            match poll(&mut poll_fds, PollTimeout::from(remaining_ms)) {
                Ok(n) if n > 0 => {
                    let cmd_ready = poll_fds
                        .first()
                        .and_then(|pfd| pfd.revents())
                        .map(|rev| rev.intersects(PollFlags::POLLIN))
                        .unwrap_or(false);
                    let ready = poll_fds
                        .iter()
                        .skip(1)
                        .enumerate()
                        .filter_map(|(i, pfd)| {
                            let rev = pfd.revents()?;
                            if rev.intersects(
                                PollFlags::POLLIN | PollFlags::POLLERR | PollFlags::POLLHUP,
                            ) {
                                paths.get(i).cloned()
                            } else {
                                None
                            }
                        })
                        .collect();
                    (cmd_ready, ready)
                }
                _ => (false, Vec::new()),
            }
        };

        if woke_by_cmd {
            let _ = wake_efd.read();
        }

        if ready_paths.is_empty() {
            continue;
        }

        // 4. Read events from ready devices
        let mut dead_paths = Vec::new();
        let mut channel_closed = false;
        for path in ready_paths {
            let Some(mk) = devices.get_mut(&path) else {
                continue;
            };
            let is_grabbed = mk.grabbed;
            match mk.device.fetch_events() {
                Ok(iter) => {
                    let now = Instant::now();
                    let mut rel_dx = 0_i32;
                    let mut rel_dy = 0_i32;
                    let mut wheel_dx = 0_i32;
                    let mut wheel_dy = 0_i32;

                    for raw_ev in iter {
                        match raw_ev.kind() {
                            InputEventKind::Key(k) => {
                                // Check if this is a mouse button on a combo device (e.g., Logitech K400 Plus)
                                if let Some(btn) = map_mouse_button(k) {
                                    if is_grabbed && matches!(raw_ev.value(), 0 | 1) {
                                        let msg = InputMessage::PassthroughMouse(
                                            PassthroughMouseEvent::Button {
                                                button: btn,
                                                down: raw_ev.value() == 1,
                                            },
                                        );
                                        if ev_tx.send(msg).is_err() {
                                            channel_closed = true;
                                            break;
                                        }
                                    }
                                    // Never feed mouse buttons into keyboard tap detector
                                    continue;
                                }
                                if is_non_keyboard_btn(k) {
                                    continue;
                                }

                                let state = match raw_ev.value() {
                                    0 => KeyState::Release,
                                    1 => KeyState::Press,
                                    2 => KeyState::Repeat,
                                    _ => continue,
                                };
                                let ev = KeyEvent {
                                    code: map_evdev_key(k),
                                    state,
                                    timestamp: now,
                                };
                                if ev_tx.send(InputMessage::Key(ev)).is_err() {
                                    channel_closed = true;
                                    break;
                                }
                            }
                            InputEventKind::RelAxis(axis) if is_grabbed => match axis {
                                RelativeAxisType::REL_X => rel_dx += raw_ev.value(),
                                RelativeAxisType::REL_Y => rel_dy += raw_ev.value(),
                                RelativeAxisType::REL_WHEEL => wheel_dy += raw_ev.value(),
                                RelativeAxisType::REL_HWHEEL => wheel_dx += raw_ev.value(),
                                _ => {}
                            },
                            _ => {}
                        }
                    }

                    if !channel_closed && is_grabbed {
                        if rel_dx != 0 || rel_dy != 0 {
                            if ev_tx
                                .send(InputMessage::PassthroughMouse(
                                    PassthroughMouseEvent::RelMove {
                                        dx: rel_dx,
                                        dy: rel_dy,
                                    },
                                ))
                                .is_err()
                            {
                                channel_closed = true;
                            }
                        }
                        if !channel_closed && (wheel_dx != 0 || wheel_dy != 0) {
                            if ev_tx
                                .send(InputMessage::PassthroughMouse(
                                    PassthroughMouseEvent::Scroll {
                                        dx: wheel_dx,
                                        dy: wheel_dy,
                                    },
                                ))
                                .is_err()
                            {
                                channel_closed = true;
                            }
                        }
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(err) => {
                    info!(
                        "Keyboard disconnected ({}): {} ({err})",
                        path.display(),
                        mk.name
                    );
                    dead_paths.push(path);
                }
            }
            if channel_closed {
                break;
            }
        }

        if channel_closed {
            apply_grab_state(&mut devices, false);
            return;
        }

        for dead in dead_paths {
            devices.remove(&dead);
        }
    }

    // Always release all grabs on exit!
    apply_grab_state(&mut devices, false);
}

fn map_mouse_button(key: Key) -> Option<MouseButton> {
    match key {
        Key::BTN_LEFT => Some(MouseButton::Left),
        Key::BTN_RIGHT => Some(MouseButton::Right),
        Key::BTN_MIDDLE => Some(MouseButton::Middle),
        _ => None,
    }
}

fn is_non_keyboard_btn(key: Key) -> bool {
    let code = key.code();
    // Linux BTN_* range (mouse extra buttons, touchpad/stylus tool buttons, gamepad buttons)
    (0x100..=0x15f).contains(&code)
}

fn scan_and_attach(devices: &mut HashMap<PathBuf, ManagedKeyboard>, want_grab: bool) {
    let Ok(entries) = fs::read_dir("/dev/input") else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_event = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.starts_with("event"))
            .unwrap_or(false);
        if !is_event || devices.contains_key(&path) {
            continue;
        }
        let Ok(mut dev) = Device::open(&path) else {
            continue;
        };
        let name = dev.name().unwrap_or("Unknown").to_string();
        if !is_physical_keyboard(&dev, &name) {
            continue;
        }
        if let Err(err) = set_nonblocking(&dev) {
            warn!("Failed to set O_NONBLOCK on {}: {err}", path.display());
            continue;
        }
        let mut grabbed = false;
        if want_grab && dev.grab().is_ok() {
            grabbed = true;
        }
        info!("Attached keyboard: {} ({})", name, path.display());
        devices.insert(
            path,
            ManagedKeyboard {
                name,
                device: dev,
                grabbed,
            },
        );
    }
}

fn apply_grab_state(devices: &mut HashMap<PathBuf, ManagedKeyboard>, grab: bool) {
    for (path, mk) in devices.iter_mut() {
        if grab && !mk.grabbed {
            match mk.device.grab() {
                Ok(()) => {
                    mk.grabbed = true;
                    debug!("Grabbed {}", mk.name);
                }
                Err(err) => warn!("Failed to grab {} ({}): {err}", mk.name, path.display()),
            }
        } else if !grab && mk.grabbed {
            match mk.device.ungrab() {
                Ok(()) => {
                    mk.grabbed = false;
                    debug!("Ungrabbed {}", mk.name);
                }
                Err(err) => warn!("Failed to ungrab {} ({}): {err}", mk.name, path.display()),
            }
        }
    }
}

fn map_evdev_key(key: Key) -> KeyCode {
    match key {
        Key::KEY_A => KeyCode::KeyA,
        Key::KEY_B => KeyCode::KeyB,
        Key::KEY_C => KeyCode::KeyC,
        Key::KEY_D => KeyCode::KeyD,
        Key::KEY_E => KeyCode::KeyE,
        Key::KEY_F => KeyCode::KeyF,
        Key::KEY_G => KeyCode::KeyG,
        Key::KEY_H => KeyCode::KeyH,
        Key::KEY_I => KeyCode::KeyI,
        Key::KEY_J => KeyCode::KeyJ,
        Key::KEY_K => KeyCode::KeyK,
        Key::KEY_L => KeyCode::KeyL,
        Key::KEY_M => KeyCode::KeyM,
        Key::KEY_N => KeyCode::KeyN,
        Key::KEY_O => KeyCode::KeyO,
        Key::KEY_P => KeyCode::KeyP,
        Key::KEY_Q => KeyCode::KeyQ,
        Key::KEY_R => KeyCode::KeyR,
        Key::KEY_S => KeyCode::KeyS,
        Key::KEY_T => KeyCode::KeyT,
        Key::KEY_U => KeyCode::KeyU,
        Key::KEY_V => KeyCode::KeyV,
        Key::KEY_W => KeyCode::KeyW,
        Key::KEY_X => KeyCode::KeyX,
        Key::KEY_Y => KeyCode::KeyY,
        Key::KEY_Z => KeyCode::KeyZ,

        Key::KEY_0 => KeyCode::Digit0,
        Key::KEY_1 => KeyCode::Digit1,
        Key::KEY_2 => KeyCode::Digit2,
        Key::KEY_3 => KeyCode::Digit3,
        Key::KEY_4 => KeyCode::Digit4,
        Key::KEY_5 => KeyCode::Digit5,
        Key::KEY_6 => KeyCode::Digit6,
        Key::KEY_7 => KeyCode::Digit7,
        Key::KEY_8 => KeyCode::Digit8,
        Key::KEY_9 => KeyCode::Digit9,

        Key::KEY_SEMICOLON => KeyCode::Semicolon,
        Key::KEY_APOSTROPHE => KeyCode::Apostrophe,
        Key::KEY_GRAVE => KeyCode::Grave,
        Key::KEY_COMMA => KeyCode::Comma,
        Key::KEY_DOT => KeyCode::Period,
        Key::KEY_SLASH => KeyCode::Slash,
        Key::KEY_RO => KeyCode::IntlRo,
        Key::KEY_102ND => KeyCode::IntlBackslash,
        Key::KEY_MINUS => KeyCode::Minus,
        Key::KEY_EQUAL => KeyCode::Equal,
        Key::KEY_LEFTBRACE => KeyCode::BracketLeft,
        Key::KEY_RIGHTBRACE => KeyCode::BracketRight,
        Key::KEY_BACKSLASH => KeyCode::Backslash,

        Key::KEY_UP => KeyCode::ArrowUp,
        Key::KEY_DOWN => KeyCode::ArrowDown,
        Key::KEY_LEFT => KeyCode::ArrowLeft,
        Key::KEY_RIGHT => KeyCode::ArrowRight,
        Key::KEY_PAGEUP => KeyCode::PageUp,
        Key::KEY_PAGEDOWN => KeyCode::PageDown,

        Key::KEY_SPACE => KeyCode::Space,
        Key::KEY_ENTER | Key::KEY_KPENTER => KeyCode::Enter,
        Key::KEY_ESC => KeyCode::Escape,
        Key::KEY_BACKSPACE => KeyCode::Backspace,
        Key::KEY_TAB => KeyCode::Tab,
        Key::KEY_CAPSLOCK => KeyCode::CapsLock,
        Key::KEY_F1 => KeyCode::F1,
        Key::KEY_F2 => KeyCode::F2,
        Key::KEY_F3 => KeyCode::F3,
        Key::KEY_F4 => KeyCode::F4,
        Key::KEY_F5 => KeyCode::F5,
        Key::KEY_F6 => KeyCode::F6,
        Key::KEY_F7 => KeyCode::F7,
        Key::KEY_F8 => KeyCode::F8,
        Key::KEY_F9 => KeyCode::F9,
        Key::KEY_F10 => KeyCode::F10,
        Key::KEY_F11 => KeyCode::F11,
        Key::KEY_F12 => KeyCode::F12,

        Key::KEY_LEFTSHIFT => KeyCode::ShiftLeft,
        Key::KEY_RIGHTSHIFT => KeyCode::ShiftRight,
        Key::KEY_LEFTCTRL => KeyCode::ControlLeft,
        Key::KEY_RIGHTCTRL => KeyCode::ControlRight,
        Key::KEY_LEFTALT => KeyCode::AltLeft,
        Key::KEY_RIGHTALT => KeyCode::AltRight,
        Key::KEY_LEFTMETA => KeyCode::MetaLeft,
        Key::KEY_RIGHTMETA => KeyCode::MetaRight,

        other => KeyCode::Other(other.code() as u32),
    }
}
