use crate::config::Config;
use anyhow::Result;
use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use tracing::{debug, info, warn};
use crate::runtime::block_on;
use zbus::connection::Builder;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{ObjectPath, OwnedValue, Value};
use zbus::{interface, Connection, Proxy};

const SNI_PATH: &str = "/StatusNotifierItem";
const MENU_PATH: &str = "/MenuBar";
const SERVICE_NAME: &str = "uzimouse.service";

// Fixed non-overlapping menu item IDs (matches UziClaw / UziDrive / UziGamepad convention)
const ID_HEADER: i32 = 10;
const ID_STATUS: i32 = 11;
const ID_HINT: i32 = 12;
const ID_SEP_1: i32 = 20;
const ID_TOGGLE_PAUSE: i32 = 30;
const ID_SEP_WEB: i32 = 35;
const ID_TOGGLE_REMOTE: i32 = 31;
const ID_OPEN_WEB: i32 = 34;
const ID_PIN_DISPLAY: i32 = 32;
const ID_RESET_PIN: i32 = 33;
const ID_SEP_2: i32 = 40;
const ID_VIEW_LOGS: i32 = 50;
const ID_EDIT_CONFIG: i32 = 51;
const ID_AUTOSTART: i32 = 52;
const ID_RESTART: i32 = 53;
const ID_STOP: i32 = 54;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayState {
    Ready,
    Grid,
    Free,
    Paused,
}

impl TrayState {
    fn icon_name(self) -> &'static str {
        match self {
            Self::Ready => "uzimouse-ready",
            Self::Grid => "uzimouse-grid",
            Self::Free => "uzimouse-free",
            Self::Paused => "uzimouse-paused",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Ready => "UziMouse (Ready)",
            Self::Grid => "UziMouse (Grid Mode)",
            Self::Free => "UziMouse (Free Mode)",
            Self::Paused => "UziMouse (Paused)",
        }
    }

    fn status_label(self) -> &'static str {
        match self {
            Self::Ready => "    🟢 Status: Ready",
            Self::Grid => "    🔵 Status: Grid Mode",
            Self::Free => "    🟠 Status: Free Mode",
            Self::Paused => "    ⏸️ Status: Paused",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    TogglePause,
    ToggleRemote,
    ResetPin,
    Quit,
}

enum TrayUpdate {
    State(TrayState),
    Hint(String),
    Remote {
        enabled: bool,
        url: String,
        pin: String,
    },
    RefreshLayout,
    Shutdown,
}

struct SharedTrayState {
    state: TrayState,
    hint_label: String,
    autostart_enabled: bool,
    remote_enabled: bool,
    remote_url: String,
    remote_pin: String,
    revision: u32,
    icon_theme_path: String,
    cmd_tx: Sender<TrayCommand>,
    update_tx: Sender<TrayUpdate>,
}

struct StatusNotifierItem {
    shared: Arc<Mutex<SharedTrayState>>,
}

#[interface(name = "org.kde.StatusNotifierItem")]
impl StatusNotifierItem {
    #[zbus(property)]
    fn category(&self) -> &str {
        "ApplicationStatus"
    }

    #[zbus(property)]
    fn id(&self) -> &str {
        "uzimouse"
    }

    #[zbus(property)]
    fn title(&self) -> String {
        self.shared
            .lock()
            .map(|s| s.state.title().to_string())
            .unwrap_or_else(|_| "UziMouse".to_string())
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "Active"
    }

    #[zbus(property)]
    fn icon_name(&self) -> String {
        self.shared
            .lock()
            .map(|s| s.state.icon_name().to_string())
            .unwrap_or_else(|_| "uzimouse-ready".to_string())
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> String {
        self.shared
            .lock()
            .map(|s| s.icon_theme_path.clone())
            .unwrap_or_default()
    }

    #[zbus(property)]
    fn menu(&self) -> ObjectPath<'static> {
        ObjectPath::from_static_str_unchecked(MENU_PATH)
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        true
    }

    fn activate(&self, _x: i32, _y: i32) {}

    fn secondary_activate(&self, _x: i32, _y: i32) {
        if let Ok(s) = self.shared.lock() {
            let _ = s.cmd_tx.send(TrayCommand::TogglePause);
        }
    }

    fn scroll(&self, _delta: i32, _orientation: &str) {}

    #[zbus(signal)]
    async fn new_icon(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_title(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_status(emitter: &SignalEmitter<'_>, status: &str) -> zbus::Result<()>;
}

type MenuItemTuple = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

struct DBusMenu {
    shared: Arc<Mutex<SharedTrayState>>,
}

impl DBusMenu {
    fn build_root_layout(&self) -> (u32, MenuItemTuple) {
        let (state, hint_label, autostart, remote_on, remote_url, remote_pin, rev) = self
            .shared
            .lock()
            .map(|s| {
                (
                    s.state,
                    s.hint_label.clone(),
                    s.autostart_enabled,
                    s.remote_enabled,
                    s.remote_url.clone(),
                    s.remote_pin.clone(),
                    s.revision,
                )
            })
            .unwrap_or((
                TrayState::Ready,
                "LShift+LCtrl: Grid · LCtrl+LShift: Free".to_string(),
                false,
                false,
                String::new(),
                String::new(),
                1,
            ));

        let pause_label = if state == TrayState::Paused {
            "▶️ Resume UziMouse"
        } else {
            "⏸️ Pause UziMouse"
        };

        let hint_text = format!("    ⌨️ {hint_label}");
        let mut children = vec![
            menu_item(
                ID_HEADER,
                "🖱️ UziMouse - Keyboard & Remote Control",
                false,
                false,
            ),
            menu_item(ID_STATUS, state.status_label(), false, false),
            menu_item(ID_HINT, &hint_text, false, false),
            menu_item(ID_SEP_1, "", false, true),
            menu_item(ID_TOGGLE_PAUSE, pause_label, true, false),
            menu_item(ID_SEP_WEB, "", false, true),
            check_menu_item(ID_TOGGLE_REMOTE, "🌐 Web Interface", remote_on, true),
        ];

        if remote_on {
            children.push(menu_item(
                ID_OPEN_WEB,
                "↗️ Open UziMouse Web",
                !remote_url.is_empty(),
                false,
            ));
            if !remote_pin.is_empty() {
                children.push(menu_item(
                    ID_PIN_DISPLAY,
                    &format!("🔑 Pairing PIN: {remote_pin} (Copy)"),
                    true,
                    false,
                ));
                children.push(menu_item(
                    ID_RESET_PIN,
                    "♻️ Reset Pairing PIN",
                    true,
                    false,
                ));
            }
        }

        children.extend([
            menu_item(ID_SEP_2, "", false, true),
            menu_item(ID_VIEW_LOGS, "📋 View Live Logs (Terminal)", true, false),
            menu_item(
                ID_EDIT_CONFIG,
                "⚙️ Edit Configuration",
                true,
                false,
            ),
            check_menu_item(ID_AUTOSTART, "🚀 Start with Linux", autostart, true),
            menu_item(ID_RESTART, "🔄 Restart Service", true, false),
            menu_item(ID_STOP, "⏹️ Stop Service", true, false),
        ]);

        let mut root_props = HashMap::new();
        root_props.insert(
            "children-display".to_string(),
            OwnedValue::from(zbus::zvariant::Str::from("submenu")),
        );

        (rev, (0, root_props, children))
    }

    fn props_for_id(
        id: i32,
        state: TrayState,
        hint_label: &str,
        autostart: bool,
        remote_on: bool,
        remote_url: &str,
        remote_pin: &str,
    ) -> Option<HashMap<String, OwnedValue>> {
        let mut props = HashMap::new();
        match id {
            ID_HEADER => {
                props.insert(
                    "label".to_string(),
                    OwnedValue::from(zbus::zvariant::Str::from(
                        "🖱️ UziMouse - Keyboard & Remote Control",
                    )),
                );
                props.insert("enabled".to_string(), OwnedValue::from(false));
            }
            ID_STATUS => {
                props.insert(
                    "label".to_string(),
                    OwnedValue::from(zbus::zvariant::Str::from(state.status_label())),
                );
                props.insert("enabled".to_string(), OwnedValue::from(false));
            }
            ID_HINT => {
                props.insert(
                    "label".to_string(),
                    OwnedValue::from(zbus::zvariant::Str::from(format!(
                        "    ⌨️ {hint_label}"
                    ))),
                );
                props.insert("enabled".to_string(), OwnedValue::from(false));
            }
            ID_SEP_1 | ID_SEP_WEB | ID_SEP_2 => {
                props.insert(
                    "type".to_string(),
                    OwnedValue::from(zbus::zvariant::Str::from("separator")),
                );
            }
            ID_TOGGLE_PAUSE => {
                let lbl = if state == TrayState::Paused {
                    "▶️ Resume UziMouse"
                } else {
                    "⏸️ Pause UziMouse"
                };
                props.insert(
                    "label".to_string(),
                    OwnedValue::from(zbus::zvariant::Str::from(lbl)),
                );
                props.insert("enabled".to_string(), OwnedValue::from(true));
            }
            ID_TOGGLE_REMOTE => {
                props.insert(
                    "label".to_string(),
                    OwnedValue::from(zbus::zvariant::Str::from("🌐 Web Interface")),
                );
                props.insert("enabled".to_string(), OwnedValue::from(true));
                props.insert(
                    "toggle-type".to_string(),
                    OwnedValue::from(zbus::zvariant::Str::from("checkmark")),
                );
                props.insert(
                    "toggle-state".to_string(),
                    OwnedValue::from(if remote_on { 1_i32 } else { 0_i32 }),
                );
            }
            ID_OPEN_WEB => {
                props.insert(
                    "label".to_string(),
                    OwnedValue::from(zbus::zvariant::Str::from("↗️ Open UziMouse Web")),
                );
                props.insert(
                    "enabled".to_string(),
                    OwnedValue::from(!remote_url.is_empty()),
                );
            }
            ID_PIN_DISPLAY => {
                props.insert(
                    "label".to_string(),
                    OwnedValue::from(zbus::zvariant::Str::from(format!(
                        "🔑 Pairing PIN: {remote_pin} (Copy)"
                    ))),
                );
                props.insert("enabled".to_string(), OwnedValue::from(true));
            }
            ID_RESET_PIN => {
                props.insert(
                    "label".to_string(),
                    OwnedValue::from(zbus::zvariant::Str::from("♻️ Reset Pairing PIN")),
                );
                props.insert("enabled".to_string(), OwnedValue::from(true));
            }
            ID_VIEW_LOGS => {
                props.insert(
                    "label".to_string(),
                    OwnedValue::from(zbus::zvariant::Str::from("📋 View Live Logs (Terminal)")),
                );
                props.insert("enabled".to_string(), OwnedValue::from(true));
            }
            ID_EDIT_CONFIG => {
                props.insert(
                    "label".to_string(),
                    OwnedValue::from(zbus::zvariant::Str::from("⚙️ Edit Configuration")),
                );
                props.insert("enabled".to_string(), OwnedValue::from(true));
            }
            ID_AUTOSTART => {
                props.insert(
                    "label".to_string(),
                    OwnedValue::from(zbus::zvariant::Str::from("🚀 Start with Linux")),
                );
                props.insert("enabled".to_string(), OwnedValue::from(true));
                props.insert(
                    "toggle-type".to_string(),
                    OwnedValue::from(zbus::zvariant::Str::from("checkmark")),
                );
                props.insert(
                    "toggle-state".to_string(),
                    OwnedValue::from(if autostart { 1_i32 } else { 0_i32 }),
                );
            }
            ID_RESTART => {
                props.insert(
                    "label".to_string(),
                    OwnedValue::from(zbus::zvariant::Str::from("🔄 Restart Service")),
                );
                props.insert("enabled".to_string(), OwnedValue::from(true));
            }
            ID_STOP => {
                props.insert(
                    "label".to_string(),
                    OwnedValue::from(zbus::zvariant::Str::from("⏹️ Stop Service")),
                );
                props.insert("enabled".to_string(), OwnedValue::from(true));
            }
            _ => return None,
        }
        props.insert("visible".to_string(), OwnedValue::from(true));
        Some(props)
    }
}

fn menu_item(id: i32, label: &str, enabled: bool, separator: bool) -> OwnedValue {
    let mut props: HashMap<String, OwnedValue> = HashMap::new();
    if separator {
        props.insert(
            "type".to_string(),
            OwnedValue::from(zbus::zvariant::Str::from("separator")),
        );
    } else {
        props.insert(
            "label".to_string(),
            OwnedValue::from(zbus::zvariant::Str::from(label.to_string())),
        );
        props.insert("enabled".to_string(), OwnedValue::from(enabled));
    }
    props.insert("visible".to_string(), OwnedValue::from(true));

    let empty_children: Vec<OwnedValue> = Vec::new();
    let tuple: MenuItemTuple = (id, props, empty_children);
    OwnedValue::try_from(Value::from(tuple)).expect("valid dbusmenu item value")
}

fn check_menu_item(id: i32, label: &str, checked: bool, enabled: bool) -> OwnedValue {
    let mut props: HashMap<String, OwnedValue> = HashMap::new();
    props.insert(
        "label".to_string(),
        OwnedValue::from(zbus::zvariant::Str::from(label.to_string())),
    );
    props.insert("enabled".to_string(), OwnedValue::from(enabled));
    props.insert("visible".to_string(), OwnedValue::from(true));
    props.insert(
        "toggle-type".to_string(),
        OwnedValue::from(zbus::zvariant::Str::from("checkmark")),
    );
    props.insert(
        "toggle-state".to_string(),
        OwnedValue::from(if checked { 1_i32 } else { 0_i32 }),
    );

    let empty_children: Vec<OwnedValue> = Vec::new();
    let tuple: MenuItemTuple = (id, props, empty_children);
    OwnedValue::try_from(Value::from(tuple)).expect("valid dbusmenu check item value")
}

#[interface(name = "com.canonical.dbusmenu")]
impl DBusMenu {
    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "normal"
    }

    fn get_layout(
        &self,
        parent_id: i32,
        _recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> (u32, MenuItemTuple) {
        if parent_id == 0 {
            return self.build_root_layout();
        }
        let (state, hint_label, autostart, remote_on, remote_url, remote_pin, rev) = self
            .shared
            .lock()
            .map(|s| {
                (
                    s.state,
                    s.hint_label.clone(),
                    s.autostart_enabled,
                    s.remote_enabled,
                    s.remote_url.clone(),
                    s.remote_pin.clone(),
                    s.revision,
                )
            })
            .unwrap_or((
                TrayState::Ready,
                "LShift+LCtrl: Grid · LCtrl+LShift: Free".to_string(),
                false,
                false,
                String::new(),
                String::new(),
                1,
            ));
        let props = Self::props_for_id(
            parent_id,
            state,
            &hint_label,
            autostart,
            remote_on,
            &remote_url,
            &remote_pin,
        )
        .unwrap_or_default();
        (rev, (parent_id, props, Vec::new()))
    }

    fn get_group_properties(
        &self,
        ids: Vec<i32>,
        _property_names: Vec<String>,
    ) -> Vec<(i32, HashMap<String, OwnedValue>)> {
        let (state, hint_label, autostart, remote_on, remote_url, remote_pin) = self
            .shared
            .lock()
            .map(|s| {
                (
                    s.state,
                    s.hint_label.clone(),
                    s.autostart_enabled,
                    s.remote_enabled,
                    s.remote_url.clone(),
                    s.remote_pin.clone(),
                )
            })
            .unwrap_or((
                TrayState::Ready,
                "LShift+LCtrl: Grid · LCtrl+LShift: Free".to_string(),
                false,
                false,
                String::new(),
                String::new(),
            ));

        ids.into_iter()
            .filter_map(|id| {
                Self::props_for_id(
                    id,
                    state,
                    &hint_label,
                    autostart,
                    remote_on,
                    &remote_url,
                    &remote_pin,
                )
                .map(|p| (id, p))
            })
            .collect()
    }

    fn event(&self, id: i32, event_id: String, _data: OwnedValue, _timestamp: u32) {
        if event_id != "clicked" {
            return;
        }
        match id {
            ID_TOGGLE_PAUSE => {
                if let Ok(s) = self.shared.lock() {
                    let _ = s.cmd_tx.send(TrayCommand::TogglePause);
                }
            }
            ID_TOGGLE_REMOTE => {
                if let Ok(s) = self.shared.lock() {
                    let _ = s.cmd_tx.send(TrayCommand::ToggleRemote);
                }
            }
            ID_OPEN_WEB => {
                if let Ok(s) = self.shared.lock() {
                    if !s.remote_url.is_empty() {
                        let _ = Command::new("xdg-open").arg(&s.remote_url).spawn();
                    }
                }
            }
            ID_PIN_DISPLAY => {
                if let Ok(s) = self.shared.lock() {
                    if !s.remote_pin.is_empty() && copy_to_clipboard(&s.remote_pin) {
                        info!("Copied UziMouse Pairing PIN to clipboard");
                        notify_desktop(
                            "UziMouse Pairing PIN",
                            &format!("PIN {} copied to clipboard", s.remote_pin),
                        );
                    }
                }
            }
            ID_RESET_PIN => {
                if let Ok(s) = self.shared.lock() {
                    let _ = s.cmd_tx.send(TrayCommand::ResetPin);
                }
            }
            ID_VIEW_LOGS => open_live_logs(),
            ID_EDIT_CONFIG => open_config_file(),
            ID_AUTOSTART => {
                let target = self
                    .shared
                    .lock()
                    .map(|s| !s.autostart_enabled)
                    .unwrap_or(true);
                let new_val = set_linux_autostart(target);
                if let Ok(mut s) = self.shared.lock() {
                    s.autostart_enabled = new_val;
                    s.revision = s.revision.wrapping_add(1).max(1);
                    let _ = s.update_tx.send(TrayUpdate::RefreshLayout);
                }
            }
            ID_RESTART => {
                restart_service_async();
            }
            ID_STOP => {
                if let Ok(s) = self.shared.lock() {
                    let _ = s.cmd_tx.send(TrayCommand::Quit);
                }
            }
            _ => {}
        }
    }

    fn about_to_show(&self, id: i32) -> bool {
        if id == 0 {
            let live = is_linux_autostart_enabled();
            if let Ok(mut s) = self.shared.lock() {
                if s.autostart_enabled != live {
                    s.autostart_enabled = live;
                    s.revision = s.revision.wrapping_add(1).max(1);
                    return true;
                }
            }
        }
        false
    }

    #[zbus(signal)]
    async fn layout_updated(
        emitter: &SignalEmitter<'_>,
        revision: u32,
        parent: i32,
    ) -> zbus::Result<()>;
}

fn is_linux_autostart_enabled() -> bool {
    Command::new("systemctl")
        .args(["--user", "is-enabled", SERVICE_NAME])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn copy_to_clipboard(text: &str) -> bool {
    let candidates: &[(&str, &[&str])] = &[
        ("wl-copy", &[]),
        ("xclip", &["-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--input"]),
    ];
    for (bin, args) in candidates {
        if let Ok(mut child) = Command::new(bin)
            .args(*args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                if stdin.write_all(text.as_bytes()).is_ok() {
                    drop(stdin);
                    if child.wait().map(|s| s.success()).unwrap_or(false) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn notify_desktop(title: &str, body: &str) {
    let _ = Command::new("notify-send")
        .args(["-a", "UziMouse", "-i", "uzimouse-ready", title, body])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn set_linux_autostart(enable: bool) -> bool {
    let action = if enable { "enable" } else { "disable" };
    match Command::new("systemctl")
        .args(["--user", action, SERVICE_NAME])
        .status()
    {
        Ok(st) if st.success() => {
            info!("Start with Linux {}d ({SERVICE_NAME})", action);
        }
        Ok(st) => {
            warn!("systemctl --user {action} {SERVICE_NAME} exited with {st}");
        }
        Err(err) => {
            warn!("Failed to run systemctl --user {action} {SERVICE_NAME}: {err}");
        }
    }
    is_linux_autostart_enabled()
}

fn restart_service_async() {
    let _ = Command::new("systemctl")
        .args(["--user", "restart", SERVICE_NAME])
        .spawn();
}

fn resolve_icons_dir() -> String {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    let installed = PathBuf::from(&home)
        .join(".local")
        .join("share")
        .join("uzimouse")
        .join("icons");
    if installed.is_dir() {
        return installed.to_string_lossy().into_owned();
    }
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors().skip(1).take(4) {
            let candidate = anc.join("icons");
            if candidate.join("uzimouse-ready.png").exists() {
                return candidate.to_string_lossy().into_owned();
            }
        }
    }
    installed.to_string_lossy().into_owned()
}

fn open_config_file() {
    if let Ok(path) = Config::write_default(None, false) {
        let _ = Command::new("xdg-open").arg(path).spawn();
    }
}

fn open_live_logs() {
    let cmd = "journalctl --user -u uzimouse.service -n 50 -f";
    for (term, args) in [
        ("ptyxis", vec!["--", "bash", "-c", cmd]),
        ("gnome-terminal", vec!["--", "bash", "-c", cmd]),
        ("wezterm", vec!["start", "--", "bash", "-c", cmd]),
    ] {
        if Command::new(term).args(&args).spawn().is_ok() {
            return;
        }
    }
}

pub struct TrayHandle {
    pub commands: Receiver<TrayCommand>,
    update_tx: Sender<TrayUpdate>,
    last_state: TrayState,
    thread: Option<JoinHandle<()>>,
}

impl TrayHandle {
    pub fn start() -> Result<Self> {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (update_tx, update_rx) = mpsc::channel();
        let icons_dir = resolve_icons_dir();
        let autostart_enabled = is_linux_autostart_enabled();

        let shared = Arc::new(Mutex::new(SharedTrayState {
            state: TrayState::Ready,
            hint_label: "LShift+LCtrl: Grid · LCtrl+LShift: Free".to_string(),
            autostart_enabled,
            remote_enabled: false,
            remote_url: String::new(),
            remote_pin: String::new(),
            revision: 1,
            icon_theme_path: icons_dir,
            cmd_tx,
            update_tx: update_tx.clone(),
        }));

        let shared_clone = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("uzimouse-tray".to_string())
            .spawn(move || {
                if let Err(err) = run_tray_thread(shared_clone, update_rx) {
                    warn!("System tray unavailable: {err:#}");
                }
            })?;

        Ok(Self {
            commands: cmd_rx,
            update_tx,
            last_state: TrayState::Ready,
            thread: Some(thread),
        })
    }

    pub fn set_state(&mut self, state: TrayState) {
        if state != self.last_state {
            self.last_state = state;
            let _ = self.update_tx.send(TrayUpdate::State(state));
        }
    }

    pub fn set_trigger_hint(&mut self, hint: String) {
        let _ = self.update_tx.send(TrayUpdate::Hint(hint));
    }

    pub fn set_remote_status(&mut self, enabled: bool, url: String, pin: String) {
        let _ = self
            .update_tx
            .send(TrayUpdate::Remote { enabled, url, pin });
    }

    pub fn stop(&mut self) {
        let _ = self.update_tx.send(TrayUpdate::Shutdown);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_tray_thread(
    shared: Arc<Mutex<SharedTrayState>>,
    update_rx: Receiver<TrayUpdate>,
) -> Result<()> {
    let bus_name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
    let sni = StatusNotifierItem {
        shared: Arc::clone(&shared),
    };
    let menu = DBusMenu {
        shared: Arc::clone(&shared),
    };

    // Async zbus 5 connection on the shared Tokio runtime; this dedicated thread only blocks on
    // the std `update_rx` channel and drives short signal emissions with `block_on`.
    let (conn, sni_iface, menu_iface) = block_on(async {
        let conn: Connection = Builder::session()?
            .name(bus_name.as_str())?
            .serve_at(SNI_PATH, sni)?
            .serve_at(MENU_PATH, menu)?
            .build()
            .await?;

        register_with_watcher(&conn, &bus_name).await;

        let sni_iface = conn
            .object_server()
            .interface::<_, StatusNotifierItem>(SNI_PATH)
            .await?;
        let menu_iface = conn
            .object_server()
            .interface::<_, DBusMenu>(MENU_PATH)
            .await?;
        anyhow::Ok((conn, sni_iface, menu_iface))
    })?;

    while let Ok(msg) = update_rx.recv() {
        match msg {
            TrayUpdate::Shutdown => break,
            TrayUpdate::Hint(hint) => {
                let rev = {
                    let mut guard = match shared.lock() {
                        Ok(g) => g,
                        Err(_) => continue,
                    };
                    guard.hint_label = hint;
                    guard.revision = guard.revision.wrapping_add(1).max(1);
                    guard.revision
                };
                let menu_ctx = menu_iface.signal_emitter();
                block_on(async {
                    let _ = DBusMenu::layout_updated(menu_ctx, rev, 0).await;
                });
            }
            TrayUpdate::Remote { enabled, url, pin } => {
                let rev = {
                    let mut guard = match shared.lock() {
                        Ok(g) => g,
                        Err(_) => continue,
                    };
                    guard.remote_enabled = enabled;
                    guard.remote_url = url;
                    guard.remote_pin = pin;
                    guard.revision = guard.revision.wrapping_add(1).max(1);
                    guard.revision
                };
                let menu_ctx = menu_iface.signal_emitter();
                block_on(async {
                    let _ = DBusMenu::layout_updated(menu_ctx, rev, 0).await;
                });
            }
            TrayUpdate::RefreshLayout => {
                let rev = shared.lock().map(|g| g.revision).unwrap_or(1);
                let menu_ctx = menu_iface.signal_emitter();
                block_on(async {
                    let _ = DBusMenu::layout_updated(menu_ctx, rev, 0).await;
                });
            }
            TrayUpdate::State(new_state) => {
                let rev = {
                    let mut guard = match shared.lock() {
                        Ok(g) => g,
                        Err(_) => continue,
                    };
                    if guard.state == new_state {
                        continue;
                    }
                    guard.state = new_state;
                    guard.revision = guard.revision.wrapping_add(1).max(1);
                    guard.revision
                };

                let sni_ctx = sni_iface.signal_emitter();
                let menu_ctx = menu_iface.signal_emitter();
                block_on(async {
                    let _ = StatusNotifierItem::new_icon(sni_ctx).await;
                    let _ = StatusNotifierItem::new_title(sni_ctx).await;
                    let _ = DBusMenu::layout_updated(menu_ctx, rev, 0).await;
                });
                debug!("Tray updated -> {:?}", new_state);
            }
        }
    }

    drop(conn);
    Ok(())
}

async fn register_with_watcher(conn: &Connection, bus_name: &str) {
    match Proxy::new(
        conn,
        "org.kde.StatusNotifierWatcher",
        "/StatusNotifierWatcher",
        "org.kde.StatusNotifierWatcher",
    )
    .await
    {
        Ok(proxy) => {
            let res: zbus::Result<()> = proxy
                .call("RegisterStatusNotifierItem", &(bus_name,))
                .await;
            match res {
                Ok(()) => info!("Registered system tray icon ({bus_name})"),
                Err(e) => warn!("StatusNotifierWatcher registration failed: {e}"),
            }
        }
        Err(e) => warn!("Could not connect to StatusNotifierWatcher: {e}"),
    }
}
