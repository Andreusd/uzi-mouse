use crate::config::Config;
use crate::platform::windows::keyboard::WindowsKeyboardBackend;
use crate::platform::KeyboardBackend;
use anyhow::{bail, Context, Result};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Cursor;
use std::mem::size_of;
use std::ptr;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::thread::{self, JoinHandle};
use tracing::{debug, info, warn};
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
};
use windows_sys::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, GetSystemMetrics,
    InsertMenuItemW, PostMessageW, PostQuitMessage, RegisterClassExW, RegisterWindowMessageW,
    SetForegroundWindow, TrackPopupMenu, TranslateMessage, HICON, HMENU, ICONINFO, MENUITEMINFOW,
    MFS_DEFAULT, MFS_DISABLED, MFS_ENABLED, MFT_SEPARATOR, MFT_STRING, MIIM_BITMAP, MIIM_FTYPE,
    MIIM_ID, MIIM_STATE, MIIM_STRING, MSG, SM_CXSMICON, SW_SHOWNORMAL, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TPM_RIGHTBUTTON, WM_APP, WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONUP,
    WM_NULL, WM_RBUTTONUP, WNDCLASSEXW,
};

// Embed the exact 48x48 PNG tray icons from `icons/` directly into the Windows binary
const ICON_READY_PNG: &[u8] = include_bytes!("../../../icons/uzimouse-ready.png");
const ICON_GRID_PNG: &[u8] = include_bytes!("../../../icons/uzimouse-grid.png");
const ICON_FREE_PNG: &[u8] = include_bytes!("../../../icons/uzimouse-free.png");
const ICON_PAUSED_PNG: &[u8] = include_bytes!("../../../icons/uzimouse-paused.png");

const WM_TRAY_CALLBACK: u32 = WM_APP + 10;
const WM_TRAY_UPDATE: u32 = WM_APP + 11;
const TRAY_ICON_UID: u32 = 1;

const RUN_REG_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_REG_VALUE: &str = "UziMouse";

// Fixed menu item IDs
const ID_HEADER: u32 = 1001;
const ID_STATUS: u32 = 1002;
const ID_HINT: u32 = 1003;
const ID_TOGGLE_PAUSE: u32 = 1010;
const ID_TOGGLE_FOLLOW: u32 = 1014;
const ID_TOGGLE_REMOTE: u32 = 1011;
const ID_OPEN_WEB: u32 = 1015;
const ID_PIN_DISPLAY: u32 = 1012;
const ID_RESET_PIN: u32 = 1013;
const ID_VIEW_LOGS: u32 = 1019;
const ID_EDIT_CONFIG: u32 = 1020;
const ID_AUTOSTART: u32 = 1021;
const ID_RESTART: u32 = 1022;
const ID_STOP: u32 = 1030;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayState {
    Ready,
    Grid,
    Free,
    Paused,
}

impl TrayState {
    fn tooltip(self) -> &'static str {
        match self {
            Self::Ready => "UziMouse (Ready)",
            Self::Grid => "UziMouse (Grid Mode)",
            Self::Free => "UziMouse (Free Mode)",
            Self::Paused => "UziMouse (Paused)",
        }
    }

    fn status_label(self) -> &'static str {
        match self {
            Self::Ready => "Status: Ready",
            Self::Grid => "Status: Grid Mode",
            Self::Free => "Status: Free Mode",
            Self::Paused => "Status: Paused",
        }
    }

    fn status_icon_key(self) -> MenuIconKey {
        match self {
            Self::Ready => MenuIconKey::StatusReady,
            Self::Grid => MenuIconKey::StatusGrid,
            Self::Free => MenuIconKey::StatusFree,
            Self::Paused => MenuIconKey::StatusPaused,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    TogglePause,
    ToggleFollowWindow,
    ToggleRemote,
    ResetPin,
    Restart,
    Quit,
}

enum TrayUpdate {
    State(TrayState),
    Hint(String),
    FollowWindow(bool),
    Remote {
        enabled: bool,
        url: String,
        pin: String,
    },
    Shutdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum MenuIconKey {
    Header,
    StatusReady,
    StatusGrid,
    StatusFree,
    StatusPaused,
    Hint,
    Pause,
    Resume,
    FollowOn,
    FollowOff,
    RemoteOn,
    RemoteOff,
    OpenWeb,
    Pin,
    ResetPin,
    Logs,
    Config,
    AutostartOn,
    AutostartOff,
    Restart,
    Stop,
}

struct MenuIconCache {
    size: i32,
    bitmaps: HashMap<MenuIconKey, HBITMAP>,
}

impl MenuIconCache {
    fn new() -> Self {
        let sm = unsafe { GetSystemMetrics(SM_CXSMICON) };
        let size = if (16..=64).contains(&sm) { sm } else { 24 };
        Self {
            size,
            bitmaps: HashMap::new(),
        }
    }

    fn get(&mut self, key: MenuIconKey) -> HBITMAP {
        if let Some(&hbmp) = self.bitmaps.get(&key) {
            return hbmp;
        }
        let rgba = render_menu_icon_rgba(key, self.size);
        let hbmp = rgba_to_premultiplied_hbitmap(&rgba, self.size, self.size);
        if !hbmp.is_null() {
            self.bitmaps.insert(key, hbmp);
        }
        hbmp
    }
}

impl Drop for MenuIconCache {
    fn drop(&mut self) {
        unsafe {
            for (_, hbmp) in self.bitmaps.drain() {
                if !hbmp.is_null() {
                    DeleteObject(hbmp);
                }
            }
        }
    }
}

struct TrayIcons {
    ready: HICON,
    grid: HICON,
    free: HICON,
    paused: HICON,
}

impl TrayIcons {
    fn load_all() -> Result<Self> {
        Ok(Self {
            ready: create_hicon_from_png(ICON_READY_PNG)?,
            grid: create_hicon_from_png(ICON_GRID_PNG)?,
            free: create_hicon_from_png(ICON_FREE_PNG)?,
            paused: create_hicon_from_png(ICON_PAUSED_PNG)?,
        })
    }

    fn for_state(&self, state: TrayState) -> HICON {
        match state {
            TrayState::Ready => self.ready,
            TrayState::Grid => self.grid,
            TrayState::Free => self.free,
            TrayState::Paused => self.paused,
        }
    }
}

impl Drop for TrayIcons {
    fn drop(&mut self) {
        unsafe {
            for icon in [self.ready, self.grid, self.free, self.paused] {
                if !icon.is_null() {
                    DestroyIcon(icon);
                }
            }
        }
    }
}

struct TrayThreadState {
    state: TrayState,
    hint_label: String,
    follow_window: bool,
    remote_enabled: bool,
    remote_url: String,
    remote_pin: String,
    autostart_enabled: bool,
    icons: TrayIcons,
    menu_icons: MenuIconCache,
    taskbar_created_msg: u32,
    cmd_tx: Sender<TrayCommand>,
    update_rx: Receiver<TrayUpdate>,
}

thread_local! {
    static TRAY_STATE: RefCell<Option<TrayThreadState>> = const { RefCell::new(None) };
}

pub struct TrayHandle {
    pub commands: Receiver<TrayCommand>,
    hwnd: isize,
    update_tx: Sender<TrayUpdate>,
    last_state: TrayState,
    thread: Option<JoinHandle<()>>,
}

impl TrayHandle {
    pub fn start() -> Result<Self> {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (update_tx, update_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<isize>>(1);

        let thread = thread::Builder::new()
            .name("uzimouse-win-tray".to_string())
            .spawn(move || {
                run_tray_thread(cmd_tx, update_rx, ready_tx);
            })?;

        let hwnd = match ready_rx.recv() {
            Ok(Ok(h)) => h,
            Ok(Err(err)) => {
                let _ = thread.join();
                return Err(err);
            }
            Err(_) => {
                let _ = thread.join();
                bail!("Windows tray thread exited unexpectedly during startup");
            }
        };

        Ok(Self {
            commands: cmd_rx,
            hwnd,
            update_tx,
            last_state: TrayState::Ready,
            thread: Some(thread),
        })
    }

    fn wake(&self) {
        if self.hwnd != 0 {
            unsafe {
                PostMessageW(self.hwnd as HWND, WM_TRAY_UPDATE, 0, 0);
            }
        }
    }

    pub fn set_state(&mut self, state: TrayState) {
        if state != self.last_state {
            self.last_state = state;
            let _ = self.update_tx.send(TrayUpdate::State(state));
            self.wake();
        }
    }

    pub fn set_trigger_hint(&mut self, hint: String) {
        let _ = self.update_tx.send(TrayUpdate::Hint(hint));
        self.wake();
    }

    pub fn set_follow_window(&mut self, follow: bool) {
        let _ = self.update_tx.send(TrayUpdate::FollowWindow(follow));
        self.wake();
    }

    pub fn set_remote_status(&mut self, enabled: bool, url: String, pin: String) {
        let _ = self
            .update_tx
            .send(TrayUpdate::Remote { enabled, url, pin });
        self.wake();
    }

    pub fn stop(&mut self) {
        let _ = self.update_tx.send(TrayUpdate::Shutdown);
        self.wake();
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
        self.hwnd = 0;
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn fill_tip(buf: &mut [u16; 128], text: &str) {
    buf.fill(0);
    for (dst, src) in buf.iter_mut().take(127).zip(text.encode_utf16()) {
        *dst = src;
    }
}

fn make_nid(hwnd: HWND, icon: HICON, tip: &str) -> NOTIFYICONDATAW {
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_UID;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY_CALLBACK;
    nid.hIcon = icon;
    fill_tip(&mut nid.szTip, tip);
    nid
}

/// Opts native Win32 popup menus into Windows 10/11 system Dark/Light Mode (matching UziClaw).
fn enable_windows_dark_menus() {
    unsafe {
        let dll = to_wide("uxtheme.dll");
        let hmod = LoadLibraryW(dll.as_ptr());
        if hmod.is_null() {
            return;
        }
        // Ordinal 135: SetPreferredAppMode(AllowDark = 1)
        if let Some(proc) = GetProcAddress(hmod, 135usize as *const u8) {
            let set_mode: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(proc);
            let _ = set_mode(1);
        }
        // Ordinal 136: FlushMenuThemes()
        if let Some(proc) = GetProcAddress(hmod, 136usize as *const u8) {
            let flush: unsafe extern "system" fn() = std::mem::transmute(proc);
            flush();
        }
    }
}

fn run_tray_thread(
    cmd_tx: Sender<TrayCommand>,
    update_rx: Receiver<TrayUpdate>,
    ready_tx: SyncSender<Result<isize>>,
) {
    super::ensure_dpi_awareness();
    enable_windows_dark_menus();

    let icons = match TrayIcons::load_all() {
        Ok(i) => i,
        Err(err) => {
            let _ = ready_tx.send(Err(err));
            return;
        }
    };

    let class_name = to_wide("UziMouseTrayWindowClass");
    let hinstance = unsafe { GetModuleHandleW(ptr::null()) };

    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(tray_wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: ptr::null_mut(),
        hCursor: ptr::null_mut(),
        hbrBackground: ptr::null_mut(),
        lpszMenuName: ptr::null(),
        lpszClassName: class_name.as_ptr(),
        hIconSm: ptr::null_mut(),
    };
    unsafe {
        RegisterClassExW(&wc);
    }

    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            to_wide("UziMouse Tray").as_ptr(),
            0,
            0,
            0,
            0,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            hinstance,
            ptr::null(),
        )
    };

    if hwnd.is_null() {
        let err = std::io::Error::last_os_error();
        let _ = ready_tx.send(Err(anyhow::anyhow!(
            "Failed to create Win32 tray window: {err}"
        )));
        return;
    }

    let taskbar_created_msg = unsafe { RegisterWindowMessageW(to_wide("TaskbarCreated").as_ptr()) };

    let nid = make_nid(hwnd, icons.ready, TrayState::Ready.tooltip());
    if unsafe { Shell_NotifyIconW(NIM_ADD, &nid) } == 0 {
        let err = std::io::Error::last_os_error();
        unsafe { DestroyWindow(hwnd) };
        let _ = ready_tx.send(Err(anyhow::anyhow!(
            "Shell_NotifyIconW(NIM_ADD) failed: {err}"
        )));
        return;
    }

    let autostart_enabled = is_windows_autostart_enabled();

    TRAY_STATE.with(|slot| {
        *slot.borrow_mut() = Some(TrayThreadState {
            state: TrayState::Ready,
            hint_label: "LShift+LCtrl: Grid  •  LCtrl+LShift: Free".to_string(),
            follow_window: true,
            remote_enabled: false,
            remote_url: String::new(),
            remote_pin: String::new(),
            autostart_enabled,
            icons,
            menu_icons: MenuIconCache::new(),
            taskbar_created_msg,
            cmd_tx,
            update_rx,
        });
    });

    let _ = ready_tx.send(Ok(hwnd as isize));

    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let mut del_nid: NOTIFYICONDATAW = std::mem::zeroed();
        del_nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        del_nid.hWnd = hwnd;
        del_nid.uID = TRAY_ICON_UID;
        Shell_NotifyIconW(NIM_DELETE, &del_nid);
        DestroyWindow(hwnd);
    }

    TRAY_STATE.with(|slot| {
        *slot.borrow_mut() = None;
    });
    debug!("Win32 tray thread exited cleanly");
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // Re-add tray icon if Windows Explorer restarts
    let is_taskbar_recreated = TRAY_STATE.with(|slot| {
        slot.borrow()
            .as_ref()
            .map(|st| st.taskbar_created_msg != 0 && msg == st.taskbar_created_msg)
            .unwrap_or(false)
    });
    if is_taskbar_recreated {
        TRAY_STATE.with(|slot| {
            if let Some(st) = slot.borrow().as_ref() {
                let nid = make_nid(hwnd, st.icons.for_state(st.state), st.state.tooltip());
                Shell_NotifyIconW(NIM_ADD, &nid);
            }
        });
        return 0;
    }

    match msg {
        WM_TRAY_UPDATE => {
            let mut should_quit = false;
            TRAY_STATE.with(|slot| {
                let mut borrow = slot.borrow_mut();
                let Some(st) = borrow.as_mut() else {
                    return;
                };
                while let Ok(upd) = st.update_rx.try_recv() {
                    match upd {
                        TrayUpdate::State(new_state) => {
                            if st.state != new_state {
                                st.state = new_state;
                                let nid = make_nid(
                                    hwnd,
                                    st.icons.for_state(new_state),
                                    new_state.tooltip(),
                                );
                                Shell_NotifyIconW(NIM_MODIFY, &nid);
                            }
                        }
                        TrayUpdate::Hint(hint) => {
                            st.hint_label = hint;
                        }
                        TrayUpdate::FollowWindow(follow) => {
                            st.follow_window = follow;
                        }
                        TrayUpdate::Remote { enabled, url, pin } => {
                            st.remote_enabled = enabled;
                            st.remote_url = url;
                            st.remote_pin = pin;
                        }
                        TrayUpdate::Shutdown => {
                            should_quit = true;
                        }
                    }
                }
            });
            if should_quit {
                PostQuitMessage(0);
            }
            0
        }
        WM_TRAY_CALLBACK => {
            let mouse_msg = (lparam & 0xFFFF) as u32;
            if matches!(mouse_msg, WM_RBUTTONUP | WM_LBUTTONUP | WM_CONTEXTMENU) {
                show_context_menu(hwnd);
            }
            0
        }
        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as u32;
            handle_menu_command(id);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn insert_menu_item(
    hmenu: HMENU,
    pos: u32,
    id: u32,
    label: &str,
    state: u32,
    hbmp: HBITMAP,
) {
    let mut wide = to_wide(label);
    let mut mii: MENUITEMINFOW = std::mem::zeroed();
    mii.cbSize = size_of::<MENUITEMINFOW>() as u32;
    mii.fMask = MIIM_ID | MIIM_FTYPE | MIIM_STRING | MIIM_STATE;
    mii.fType = MFT_STRING;
    mii.fState = state;
    mii.wID = id;
    mii.dwTypeData = wide.as_mut_ptr();
    mii.cch = label.encode_utf16().count() as u32;
    if !hbmp.is_null() {
        mii.fMask |= MIIM_BITMAP;
        mii.hbmpItem = hbmp;
    }
    InsertMenuItemW(hmenu, pos, 1, &mii);
}

unsafe fn insert_separator(hmenu: HMENU, pos: u32) {
    let mut mii: MENUITEMINFOW = std::mem::zeroed();
    mii.cbSize = size_of::<MENUITEMINFOW>() as u32;
    mii.fMask = MIIM_FTYPE;
    mii.fType = MFT_SEPARATOR;
    InsertMenuItemW(hmenu, pos, 1, &mii);
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum MenuRow {
    Separator,
    Item {
        id: u32,
        label: String,
        state: u32,
        icon: MenuIconKey,
    },
}

fn build_menu_rows(
    state: TrayState,
    hint_label: &str,
    follow_window: bool,
    remote_enabled: bool,
    remote_url: &str,
    remote_pin: &str,
    autostart_enabled: bool,
) -> Vec<MenuRow> {
    let mut rows = Vec::with_capacity(18);

    // 1. Bold header with UziMouse icon (1:1 with Linux tray header)
    rows.push(MenuRow::Item {
        id: ID_HEADER,
        label: "UziMouse - Keyboard & Remote Control".to_string(),
        state: MFS_ENABLED | MFS_DEFAULT,
        icon: MenuIconKey::Header,
    });

    // 2. Live status indicator (MFS_ENABLED keeps Win32 colored icon from being desaturated)
    rows.push(MenuRow::Item {
        id: ID_STATUS,
        label: state.status_label().to_string(),
        state: MFS_ENABLED,
        icon: state.status_icon_key(),
    });

    // 3. Quick controls hint (MFS_ENABLED keeps indigo keyboard icon in full color)
    rows.push(MenuRow::Item {
        id: ID_HINT,
        label: hint_label.to_string(),
        state: MFS_ENABLED,
        icon: MenuIconKey::Hint,
    });

    rows.push(MenuRow::Separator);

    // 4. Pause / Resume + Virtual Desktop follow toggle
    let (pause_label, pause_icon) = if state == TrayState::Paused {
        ("Resume UziMouse", MenuIconKey::Resume)
    } else {
        ("Pause UziMouse", MenuIconKey::Pause)
    };
    rows.push(MenuRow::Item {
        id: ID_TOGGLE_PAUSE,
        label: pause_label.to_string(),
        state: MFS_ENABLED,
        icon: pause_icon,
    });
    rows.push(MenuRow::Item {
        id: ID_TOGGLE_FOLLOW,
        label: if follow_window {
            "Follow Moved Window: ON".to_string()
        } else {
            "Follow Moved Window: OFF".to_string()
        },
        state: MFS_ENABLED,
        icon: if follow_window {
            MenuIconKey::FollowOn
        } else {
            MenuIconKey::FollowOff
        },
    });

    rows.push(MenuRow::Separator);

    // 5. Web Interface section (1:1 with Linux & UziClaw)
    rows.push(MenuRow::Item {
        id: ID_TOGGLE_REMOTE,
        label: if remote_enabled {
            "Web Interface: ON".to_string()
        } else {
            "Web Interface: OFF".to_string()
        },
        state: MFS_ENABLED,
        icon: if remote_enabled {
            MenuIconKey::RemoteOn
        } else {
            MenuIconKey::RemoteOff
        },
    });

    if remote_enabled {
        rows.push(MenuRow::Item {
            id: ID_OPEN_WEB,
            label: "Open UziMouse Web".to_string(),
            state: if remote_url.is_empty() {
                MFS_DISABLED
            } else {
                MFS_ENABLED
            },
            icon: MenuIconKey::OpenWeb,
        });

        if !remote_pin.is_empty() {
            rows.push(MenuRow::Item {
                id: ID_PIN_DISPLAY,
                label: format!("Pairing PIN: {remote_pin} (Copy)"),
                state: MFS_ENABLED,
                icon: MenuIconKey::Pin,
            });

            rows.push(MenuRow::Item {
                id: ID_RESET_PIN,
                label: "Reset Pairing PIN".to_string(),
                state: MFS_ENABLED,
                icon: MenuIconKey::ResetPin,
            });
        }
    }

    rows.push(MenuRow::Separator);

    // 6. Utility & service actions (1:1 with Linux & UziClaw)
    rows.push(MenuRow::Item {
        id: ID_VIEW_LOGS,
        label: "View Live Logs (Terminal)".to_string(),
        state: MFS_ENABLED,
        icon: MenuIconKey::Logs,
    });
    rows.push(MenuRow::Item {
        id: ID_EDIT_CONFIG,
        label: "Edit Configuration".to_string(),
        state: MFS_ENABLED,
        icon: MenuIconKey::Config,
    });
    rows.push(MenuRow::Item {
        id: ID_AUTOSTART,
        label: "Start with Windows".to_string(),
        state: MFS_ENABLED,
        icon: if autostart_enabled {
            MenuIconKey::AutostartOn
        } else {
            MenuIconKey::AutostartOff
        },
    });
    rows.push(MenuRow::Item {
        id: ID_RESTART,
        label: "Restart Service".to_string(),
        state: MFS_ENABLED,
        icon: MenuIconKey::Restart,
    });
    rows.push(MenuRow::Item {
        id: ID_STOP,
        label: "Stop Service".to_string(),
        state: MFS_ENABLED,
        icon: MenuIconKey::Stop,
    });

    rows
}

unsafe fn show_context_menu(hwnd: HWND) {
    let hmenu = CreatePopupMenu();
    if hmenu.is_null() {
        return;
    }

    TRAY_STATE.with(|slot| {
        let mut borrow = slot.borrow_mut();
        let Some(st) = borrow.as_mut() else {
            return;
        };
        st.autostart_enabled = is_windows_autostart_enabled();

        let rows = build_menu_rows(
            st.state,
            &st.hint_label,
            st.follow_window,
            st.remote_enabled,
            &st.remote_url,
            &st.remote_pin,
            st.autostart_enabled,
        );

        for (pos, row) in rows.into_iter().enumerate() {
            match row {
                MenuRow::Separator => insert_separator(hmenu, pos as u32),
                MenuRow::Item {
                    id,
                    label,
                    state,
                    icon,
                } => {
                    let bmp = st.menu_icons.get(icon);
                    insert_menu_item(hmenu, pos as u32, id, &label, state, bmp);
                }
            }
        }
    });

    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    TrackPopupMenu(
        hmenu,
        TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        0,
        hwnd,
        ptr::null(),
    );
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(hmenu);
}

fn handle_menu_command(id: u32) {
    match id {
        ID_HEADER | ID_VIEW_LOGS => {
            open_live_logs();
        }
        ID_TOGGLE_PAUSE => {
            TRAY_STATE.with(|slot| {
                if let Some(st) = slot.borrow().as_ref() {
                    let _ = st.cmd_tx.send(TrayCommand::TogglePause);
                }
            });
        }
        ID_TOGGLE_FOLLOW => {
            TRAY_STATE.with(|slot| {
                if let Some(st) = slot.borrow().as_ref() {
                    let _ = st.cmd_tx.send(TrayCommand::ToggleFollowWindow);
                }
            });
        }
        ID_TOGGLE_REMOTE => {
            TRAY_STATE.with(|slot| {
                if let Some(st) = slot.borrow().as_ref() {
                    let _ = st.cmd_tx.send(TrayCommand::ToggleRemote);
                }
            });
        }
        ID_OPEN_WEB => {
            let url = TRAY_STATE.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .filter(|st| st.remote_enabled)
                    .map(|st| st.remote_url.clone())
                    .unwrap_or_default()
            });
            if !url.is_empty() {
                open_url(&url);
            }
        }
        ID_PIN_DISPLAY => {
            let pin = TRAY_STATE.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .map(|st| st.remote_pin.clone())
                    .unwrap_or_default()
            });
            if !pin.is_empty() {
                if let Ok(mut kbd) = WindowsKeyboardBackend::new() {
                    if let Err(err) = kbd.set_clipboard(&pin) {
                        warn!("Failed to copy Pairing PIN to clipboard: {err:#}");
                    } else {
                        info!("Copied LAN Remote Pairing PIN to clipboard.");
                    }
                }
            }
        }
        ID_RESET_PIN => {
            TRAY_STATE.with(|slot| {
                if let Some(st) = slot.borrow().as_ref() {
                    let _ = st.cmd_tx.send(TrayCommand::ResetPin);
                }
            });
        }
        ID_EDIT_CONFIG => {
            open_config_file();
        }
        ID_AUTOSTART => {
            TRAY_STATE.with(|slot| {
                if let Some(st) = slot.borrow_mut().as_mut() {
                    let target = !st.autostart_enabled;
                    st.autostart_enabled = set_windows_autostart(target);
                }
            });
        }
        ID_RESTART => {
            info!("Tray clicked: Restart Service");
            TRAY_STATE.with(|slot| {
                if let Some(st) = slot.borrow().as_ref() {
                    let _ = st.cmd_tx.send(TrayCommand::Restart);
                }
            });
        }
        ID_STOP => {
            info!("Tray clicked: Stop Service");
            TRAY_STATE.with(|slot| {
                if let Some(st) = slot.borrow().as_ref() {
                    let _ = st.cmd_tx.send(TrayCommand::Quit);
                }
            });
        }
        _ => {}
    }
}

/// Spawns a detached `uzimouse.exe --delay-ms 600` relaunch directly (no PowerShell needed).
pub fn spawn_windows_restart() {
    use std::process::Stdio;

    let Ok(exe) = std::env::current_exe() else {
        warn!("Failed to determine current executable path for restart");
        return;
    };

    // Preserve original user CLI arguments while stripping any previous `--delay-ms <n>`.
    let mut forwarded = Vec::new();
    let mut raw_args = std::env::args().skip(1);
    while let Some(arg) = raw_args.next() {
        if arg == "--delay-ms" {
            let _ = raw_args.next();
            continue;
        }
        if arg.starts_with("--delay-ms=") {
            continue;
        }
        forwarded.push(arg);
    }

    if let Err(err) = std::process::Command::new(&exe)
        .arg("--delay-ms")
        .arg("600")
        .args(&forwarded)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        warn!("Failed to relaunch UziMouse directly: {err}");
    }
}

fn open_url(url: &str) {
    let verb = to_wide("open");
    let target = to_wide(url);
    unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            ptr::null(),
            ptr::null(),
            SW_SHOWNORMAL,
        );
    }
}

fn open_live_logs() {
    let log_path = Config::log_path();
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if !log_path.exists() {
        let _ = std::fs::write(&log_path, b"");
    }

    let path_str = log_path.to_string_lossy();
    let escaped = path_str.replace('\'', "''");
    let ps_cmd = format!(
        "$Host.UI.RawUI.WindowTitle = 'UziMouse Live Logs'; \
         Write-Host '=== UziMouse Live Logs ({escaped}) ===' -ForegroundColor Cyan; \
         Get-Content -LiteralPath '{escaped}' -Tail 50 -Wait"
    );

    let params = format!("-NoLogo -NoExit -Command \"{ps_cmd}\"");
    let verb_w = to_wide("open");
    let exe_w = to_wide("powershell.exe");
    let params_w = to_wide(&params);
    let res = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            verb_w.as_ptr(),
            exe_w.as_ptr(),
            params_w.as_ptr(),
            ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if (res as usize) <= 32 {
        warn!(
            "Failed to open live logs terminal via ShellExecuteW (code={})",
            res as usize
        );
    }
}

fn open_config_file() {
    if let Ok(path) = Config::write_default(None, false) {
        let path_w = to_wide(&path.to_string_lossy());
        let verb_w = to_wide("open");
        let res = unsafe {
            ShellExecuteW(
                ptr::null_mut(),
                verb_w.as_ptr(),
                path_w.as_ptr(),
                ptr::null(),
                ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if (res as usize) <= 32 {
            // Fallback to Notepad if no .toml association is registered
            let _ = std::process::Command::new("notepad.exe").arg(&path).spawn();
        }
    }
}

/// Checks whether `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\UziMouse` is present.
pub fn is_windows_autostart_enabled() -> bool {
    let subkey = to_wide(RUN_REG_SUBKEY);
    let val_name = to_wide(RUN_REG_VALUE);
    let mut hkey: HKEY = ptr::null_mut();

    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey)
            != ERROR_SUCCESS
        {
            return false;
        }
        let mut reg_type: u32 = 0;
        let mut data_len: u32 = 0;
        let exists = RegQueryValueExW(
            hkey,
            val_name.as_ptr(),
            ptr::null(),
            &mut reg_type,
            ptr::null_mut(),
            &mut data_len,
        ) == ERROR_SUCCESS
            && data_len > 0;
        RegCloseKey(hkey);
        exists
    }
}

/// Enables or disables UziMouse in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
pub fn set_windows_autostart(enable: bool) -> bool {
    let subkey = to_wide(RUN_REG_SUBKEY);
    let val_name = to_wide(RUN_REG_VALUE);
    let mut hkey: HKEY = ptr::null_mut();

    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_WRITE, &mut hkey)
            != ERROR_SUCCESS
        {
            warn!("Failed to open HKCU Run registry key for autostart");
            return is_windows_autostart_enabled();
        }

        if enable {
            if let Ok(exe) = std::env::current_exe() {
                let cmd = format!("\"{}\"", exe.display());
                let data = to_wide(&cmd);
                let byte_len = (data.len() * size_of::<u16>()) as u32;
                let rc = RegSetValueExW(
                    hkey,
                    val_name.as_ptr(),
                    0,
                    REG_SZ,
                    data.as_ptr() as *const u8,
                    byte_len,
                );
                if rc == ERROR_SUCCESS {
                    info!("Start with Windows enabled ({cmd})");
                } else {
                    warn!("RegSetValueExW failed with code {rc}");
                }
            }
        } else {
            let rc = RegDeleteValueW(hkey, val_name.as_ptr());
            if rc == ERROR_SUCCESS {
                info!("Start with Windows disabled");
            }
        }

        RegCloseKey(hkey);
    }

    is_windows_autostart_enabled()
}

// ============================================================================
// 4x Supersampled Full-Color Win32 Menu Icon Renderer (matches UziClaw style)
// ============================================================================

struct Canvas {
    size: i32,
    /// Straight-alpha RGBA bytes
    data: Vec<u8>,
}

impl Canvas {
    fn new(size: i32) -> Self {
        Self {
            size,
            data: vec![0u8; (size * size * 4) as usize],
        }
    }

    #[inline]
    fn blend_px(&mut self, x: i32, y: i32, rgba: [u8; 4]) {
        if x < 0 || y < 0 || x >= self.size || y >= self.size || rgba[3] == 0 {
            return;
        }
        let idx = ((y * self.size + x) * 4) as usize;
        let sa = rgba[3] as f32 / 255.0;
        let da = self.data[idx + 3] as f32 / 255.0;
        let out_a = sa + da * (1.0 - sa);
        if out_a <= 0.0 {
            return;
        }
        for c in 0..3 {
            let sc = rgba[c] as f32;
            let dc = self.data[idx + c] as f32;
            let oc = (sc * sa + dc * da * (1.0 - sa)) / out_a;
            self.data[idx + c] = oc.round().clamp(0.0, 255.0) as u8;
        }
        self.data[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
    }

    fn fill_circle(&mut self, cx: f32, cy: f32, r: f32, rgba: [u8; 4]) {
        let r2 = r * r;
        let x0 = (cx - r - 1.0).floor().max(0.0) as i32;
        let y0 = (cy - r - 1.0).floor().max(0.0) as i32;
        let x1 = (cx + r + 1.0).ceil().min((self.size - 1) as f32) as i32;
        let y1 = (cy + r + 1.0).ceil().min((self.size - 1) as f32) as i32;
        for y in y0..=y1 {
            let dy = y as f32 + 0.5 - cy;
            for x in x0..=x1 {
                let dx = x as f32 + 0.5 - cx;
                if dx * dx + dy * dy <= r2 {
                    self.blend_px(x, y, rgba);
                }
            }
        }
    }

    fn stroke_arc(
        &mut self,
        cx: f32,
        cy: f32,
        r: f32,
        thickness: f32,
        start_deg: f32,
        end_deg: f32,
        rgba: [u8; 4],
    ) {
        let half = thickness * 0.5;
        let r_in = (r - half).max(0.0);
        let r_out = r + half;
        let r_in2 = r_in * r_in;
        let r_out2 = r_out * r_out;
        let x0 = (cx - r_out - 1.0).floor().max(0.0) as i32;
        let y0 = (cy - r_out - 1.0).floor().max(0.0) as i32;
        let x1 = (cx + r_out + 1.0).ceil().min((self.size - 1) as f32) as i32;
        let y1 = (cy + r_out + 1.0).ceil().min((self.size - 1) as f32) as i32;

        for y in y0..=y1 {
            let dy = y as f32 + 0.5 - cy;
            for x in x0..=x1 {
                let dx = x as f32 + 0.5 - cx;
                let d2 = dx * dx + dy * dy;
                if d2 < r_in2 || d2 > r_out2 {
                    continue;
                }
                // Angle in degrees [0..360), 0 = right, 90 = down
                let mut deg = dy.atan2(dx).to_degrees();
                while deg < start_deg {
                    deg += 360.0;
                }
                if deg <= end_deg {
                    self.blend_px(x, y, rgba);
                }
            }
        }
        // Round endcaps
        for deg in [start_deg, end_deg] {
            let rad = deg.to_radians();
            self.fill_circle(cx + r * rad.cos(), cy + r * rad.sin(), half, rgba);
        }
    }

    fn fill_rounded_rect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        rgba: [u8; 4],
    ) {
        let r = radius.min(w * 0.5).min(h * 0.5);
        let x0 = x.floor().max(0.0) as i32;
        let y0 = y.floor().max(0.0) as i32;
        let x1 = (x + w).ceil().min(self.size as f32) as i32;
        let y1 = (y + h).ceil().min(self.size as f32) as i32;
        for py in y0..y1 {
            let ly = py as f32 + 0.5 - y;
            for px in x0..x1 {
                let lx = px as f32 + 0.5 - x;
                if inside_rrect(lx, ly, w, h, r) {
                    self.blend_px(px, py, rgba);
                }
            }
        }
    }

    fn stroke_rounded_rect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        thick: f32,
        rgba: [u8; 4],
    ) {
        let r_out = radius.min(w * 0.5).min(h * 0.5);
        let r_in = (r_out - thick).max(0.0);
        let iw = (w - 2.0 * thick).max(0.0);
        let ih = (h - 2.0 * thick).max(0.0);
        let x0 = x.floor().max(0.0) as i32;
        let y0 = y.floor().max(0.0) as i32;
        let x1 = (x + w).ceil().min(self.size as f32) as i32;
        let y1 = (y + h).ceil().min(self.size as f32) as i32;
        for py in y0..y1 {
            let ly = py as f32 + 0.5 - y;
            for px in x0..x1 {
                let lx = px as f32 + 0.5 - x;
                if inside_rrect(lx, ly, w, h, r_out)
                    && !inside_rrect(lx - thick, ly - thick, iw, ih, r_in)
                {
                    self.blend_px(px, py, rgba);
                }
            }
        }
    }

    fn draw_capsule(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, rgba: [u8; 4]) {
        let r = width * 0.5;
        let r2 = r * r;
        let min_x = (x0.min(x1) - r - 1.0).floor().max(0.0) as i32;
        let min_y = (y0.min(y1) - r - 1.0).floor().max(0.0) as i32;
        let max_x = (x0.max(x1) + r + 1.0).ceil().min((self.size - 1) as f32) as i32;
        let max_y = (y0.max(y1) + r + 1.0).ceil().min((self.size - 1) as f32) as i32;
        let vx = x1 - x0;
        let vy = y1 - y0;
        let len2 = (vx * vx + vy * vy).max(1e-6);
        for py in min_y..=max_y {
            let fy = py as f32 + 0.5;
            for px in min_x..=max_x {
                let fx = px as f32 + 0.5;
                let t = (((fx - x0) * vx + (fy - y0) * vy) / len2).clamp(0.0, 1.0);
                let cx = x0 + t * vx;
                let cy = y0 + t * vy;
                let dx = fx - cx;
                let dy = fy - cy;
                if dx * dx + dy * dy <= r2 {
                    self.blend_px(px, py, rgba);
                }
            }
        }
    }

    fn fill_triangle(&mut self, p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), rgba: [u8; 4]) {
        let min_x = p0.0.min(p1.0).min(p2.0).floor().max(0.0) as i32;
        let min_y = p0.1.min(p1.1).min(p2.1).floor().max(0.0) as i32;
        let max_x = p0
            .0
            .max(p1.0)
            .max(p2.0)
            .ceil()
            .min((self.size - 1) as f32) as i32;
        let max_y = p0
            .1
            .max(p1.1)
            .max(p2.1)
            .ceil()
            .min((self.size - 1) as f32) as i32;
        let area = edge_fn(p0, p1, p2);
        if area.abs() < 1e-5 {
            return;
        }
        let sign = area.signum();
        for py in min_y..=max_y {
            let p = (0.0, py as f32 + 0.5);
            for px in min_x..=max_x {
                let pt = (px as f32 + 0.5, p.1);
                if edge_fn(p0, p1, pt) * sign >= 0.0
                    && edge_fn(p1, p2, pt) * sign >= 0.0
                    && edge_fn(p2, p0, pt) * sign >= 0.0
                {
                    self.blend_px(px, py, rgba);
                }
            }
        }
    }

    fn downsample(&self, target: i32) -> Vec<u8> {
        let factor = (self.size / target).max(1);
        let mut out = vec![0u8; (target * target * 4) as usize];
        let area = (factor * factor) as f32;
        for ty in 0..target {
            for tx in 0..target {
                let mut r_acc = 0.0f32;
                let mut g_acc = 0.0f32;
                let mut b_acc = 0.0f32;
                let mut a_acc = 0.0f32;
                for sy in 0..factor {
                    let y = ty * factor + sy;
                    for sx in 0..factor {
                        let x = tx * factor + sx;
                        let idx = ((y * self.size + x) * 4) as usize;
                        let a = self.data[idx + 3] as f32 / 255.0;
                        r_acc += self.data[idx] as f32 * a;
                        g_acc += self.data[idx + 1] as f32 * a;
                        b_acc += self.data[idx + 2] as f32 * a;
                        a_acc += a;
                    }
                }
                let oidx = ((ty * target + tx) * 4) as usize;
                let avg_a = a_acc / area;
                if a_acc > 1e-5 {
                    out[oidx] = (r_acc / a_acc).round().clamp(0.0, 255.0) as u8;
                    out[oidx + 1] = (g_acc / a_acc).round().clamp(0.0, 255.0) as u8;
                    out[oidx + 2] = (b_acc / a_acc).round().clamp(0.0, 255.0) as u8;
                    out[oidx + 3] = (avg_a * 255.0).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
        out
    }
}

#[inline]
fn inside_rrect(lx: f32, ly: f32, w: f32, h: f32, r: f32) -> bool {
    if lx < 0.0 || ly < 0.0 || lx > w || ly > h {
        return false;
    }
    let cx = if lx < r {
        r
    } else if lx > w - r {
        w - r
    } else {
        return true;
    };
    let cy = if ly < r {
        r
    } else if ly > h - r {
        h - r
    } else {
        return true;
    };
    let dx = lx - cx;
    let dy = ly - cy;
    dx * dx + dy * dy <= r * r
}

#[inline]
fn edge_fn(a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> f32 {
    (c.0 - a.0) * (b.1 - a.1) - (c.1 - a.1) * (b.0 - a.0)
}

fn render_menu_icon_rgba(key: MenuIconKey, target_size: i32) -> Vec<u8> {
    let scale = 4;
    let s = target_size * scale;
    let sf = s as f32;
    let cx = sf * 0.5;
    let cy = sf * 0.5;
    let pad = sf * 0.10;
    let stroke = (sf * 0.095).max(3.5);
    let mut c = Canvas::new(s);

    const WHITE: [u8; 4] = [255, 255, 255, 255];

    match key {
        MenuIconKey::Header => {
            // Crisp UziMouse app badge (matches icons/uzimouse.ico & web/icon.svg)
            let p = sf * 0.04;
            c.fill_rounded_rect(p, p, sf - 2.0 * p, sf - 2.0 * p, sf * 0.22, [13, 17, 24, 255]);
            c.stroke_rounded_rect(
                p,
                p,
                sf - 2.0 * p,
                sf - 2.0 * p,
                sf * 0.22,
                sf * 0.04,
                [43, 132, 255, 160],
            );
            let mw = sf * 0.46;
            let mh = sf * 0.72;
            c.fill_rounded_rect(
                cx - mw * 0.5,
                cy - mh * 0.5,
                mw,
                mh,
                mw * 0.48,
                [216, 225, 240, 255],
            );
            // Horizontal button divider + vertical split
            let div_y = cy - mh * 0.05;
            c.draw_capsule(
                cx - mw * 0.44,
                div_y,
                cx + mw * 0.44,
                div_y,
                sf * 0.045,
                [24, 32, 48, 255],
            );
            c.draw_capsule(cx, cy - mh * 0.46, cx, div_y, sf * 0.045, [24, 32, 48, 255]);
            // Vivid blue scroll wheel
            c.draw_capsule(
                cx,
                cy - mh * 0.30,
                cx,
                cy - mh * 0.16,
                sf * 0.10,
                [43, 132, 255, 255],
            );
        }
        MenuIconKey::StatusReady => {
            // Glowing emerald dot (exact UziClaw status_idle)
            c.fill_circle(cx, cy, sf * 0.36, [34, 197, 94, 75]);
            c.fill_circle(cx, cy, sf * 0.25, [34, 197, 94, 255]);
        }
        MenuIconKey::StatusGrid => {
            // Glowing vivid blue dot
            c.fill_circle(cx, cy, sf * 0.36, [59, 130, 246, 85]);
            c.fill_circle(cx, cy, sf * 0.25, [59, 130, 246, 255]);
        }
        MenuIconKey::StatusFree => {
            // Glowing vivid amber dot
            c.fill_circle(cx, cy, sf * 0.36, [245, 158, 11, 85]);
            c.fill_circle(cx, cy, sf * 0.25, [245, 158, 11, 255]);
        }
        MenuIconKey::StatusPaused => {
            c.fill_circle(cx, cy, sf * 0.38, [148, 163, 184, 255]);
            let bw = sf * 0.11;
            let bh = sf * 0.34;
            c.fill_rounded_rect(cx - sf * 0.14, cy - bh * 0.5, bw, bh, bw * 0.4, WHITE);
            c.fill_rounded_rect(cx + sf * 0.03, cy - bh * 0.5, bw, bh, bw * 0.4, WHITE);
        }
        MenuIconKey::Hint => {
            // Indigo keyboard badge with keycaps
            c.fill_rounded_rect(
                pad,
                sf * 0.18,
                sf - 2.0 * pad,
                sf * 0.64,
                sf * 0.14,
                [99, 102, 241, 255],
            );
            let kw = sf * 0.11;
            let kh = sf * 0.11;
            for col in 0..4 {
                let kx = sf * (0.21 + col as f32 * 0.16);
                c.fill_rounded_rect(kx, sf * 0.31, kw, kh, sf * 0.025, WHITE);
            }
            c.fill_rounded_rect(sf * 0.26, sf * 0.54, sf * 0.48, sf * 0.11, sf * 0.035, WHITE);
        }
        MenuIconKey::Pause => {
            // Amber circle with crisp white pause bars
            c.fill_circle(cx, cy, sf * 0.40, [245, 158, 11, 255]);
            let bw = sf * 0.12;
            let bh = sf * 0.38;
            c.fill_rounded_rect(cx - sf * 0.16, cy - bh * 0.5, bw, bh, bw * 0.4, WHITE);
            c.fill_rounded_rect(cx + sf * 0.04, cy - bh * 0.5, bw, bh, bw * 0.4, WHITE);
        }
        MenuIconKey::Resume => {
            // Emerald circle with white play triangle
            c.fill_circle(cx, cy, sf * 0.40, [34, 197, 94, 255]);
            c.fill_triangle(
                (sf * 0.40, sf * 0.30),
                (sf * 0.40, sf * 0.70),
                (sf * 0.72, sf * 0.50),
                WHITE,
            );
        }
        MenuIconKey::FollowOn => {
            // Emerald rounded badge with white right-arrow (follow window across desktops)
            c.fill_rounded_rect(
                pad,
                pad,
                sf - 2.0 * pad,
                sf - 2.0 * pad,
                sf * 0.20,
                [34, 197, 94, 255],
            );
            let lw = (sf * 0.095).max(3.2);
            c.draw_capsule(sf * 0.26, cy, sf * 0.66, cy, lw, WHITE);
            c.draw_capsule(sf * 0.52, sf * 0.32, sf * 0.72, cy, lw, WHITE);
            c.draw_capsule(sf * 0.52, sf * 0.68, sf * 0.72, cy, lw, WHITE);
        }
        MenuIconKey::FollowOff => {
            // Muted slate outline badge with right-arrow
            let slate = [148, 163, 184, 235];
            c.fill_rounded_rect(
                pad,
                pad,
                sf - 2.0 * pad,
                sf - 2.0 * pad,
                sf * 0.20,
                [148, 163, 184, 30],
            );
            c.stroke_rounded_rect(
                pad,
                pad,
                sf - 2.0 * pad,
                sf - 2.0 * pad,
                sf * 0.20,
                (sf * 0.08).max(3.0),
                slate,
            );
            let lw = (sf * 0.085).max(3.0);
            c.draw_capsule(sf * 0.28, cy, sf * 0.64, cy, lw, slate);
            c.draw_capsule(sf * 0.52, sf * 0.34, sf * 0.70, cy, lw, slate);
            c.draw_capsule(sf * 0.52, sf * 0.66, sf * 0.70, cy, lw, slate);
        }
        MenuIconKey::RemoteOn => {
            // Vivid sky-blue circle with crisp white Wi-Fi signal waves
            c.fill_circle(cx, cy, sf * 0.41, [14, 165, 233, 255]);
            let wy = sf * 0.67;
            c.fill_circle(cx, wy, sf * 0.065, WHITE);
            c.stroke_arc(cx, wy, sf * 0.17, sf * 0.065, 225.0, 315.0, WHITE);
            c.stroke_arc(cx, wy, sf * 0.30, sf * 0.065, 225.0, 315.0, WHITE);
        }
        MenuIconKey::RemoteOff => {
            // Muted slate ring with subtle Wi-Fi signal
            let slate = [148, 163, 184, 235];
            c.stroke_rounded_rect(
                pad,
                pad,
                sf - 2.0 * pad,
                sf - 2.0 * pad,
                sf * 0.40,
                sf * 0.075,
                slate,
            );
            let wy = sf * 0.66;
            c.fill_circle(cx, wy, sf * 0.055, slate);
            c.stroke_arc(cx, wy, sf * 0.16, sf * 0.06, 225.0, 315.0, slate);
            c.stroke_arc(cx, wy, sf * 0.27, sf * 0.06, 225.0, 315.0, slate);
        }
        MenuIconKey::OpenWeb => {
            // Vivid sky-blue globe with white meridians (matches UziClaw Open Web icon)
            let blue = [14, 165, 233, 255];
            c.fill_circle(cx, cy, sf * 0.41, blue);
            let lw = (sf * 0.065).max(2.6);
            c.stroke_arc(cx, cy, sf * 0.28, lw, 0.0, 359.0, WHITE);
            c.draw_capsule(cx - sf * 0.28, cy, cx + sf * 0.28, cy, lw, WHITE);
            c.draw_capsule(cx, cy - sf * 0.28, cx, cy + sf * 0.28, lw, WHITE);
        }
        MenuIconKey::Pin => {
            // Warm gold rounded badge with crisp white key silhouette
            c.fill_rounded_rect(
                pad,
                pad,
                sf - 2.0 * pad,
                sf - 2.0 * pad,
                sf * 0.22,
                [234, 179, 8, 255],
            );
            // Key ring + shaft + teeth
            c.stroke_arc(sf * 0.36, cy, sf * 0.12, sf * 0.07, 0.0, 359.0, WHITE);
            c.draw_capsule(sf * 0.48, cy, sf * 0.74, cy, sf * 0.08, WHITE);
            c.draw_capsule(sf * 0.63, cy, sf * 0.63, sf * 0.62, sf * 0.07, WHITE);
            c.draw_capsule(sf * 0.73, cy, sf * 0.73, sf * 0.60, sf * 0.07, WHITE);
        }
        MenuIconKey::ResetPin => {
            // Amber/orange circular refresh arrow (matches UziClaw; blue is reserved for Restart)
            let amber = [245, 158, 11, 255];
            c.stroke_arc(cx, cy, sf * 0.33, stroke, 35.0, 315.0, amber);
            c.fill_triangle(
                (sf * 0.82, sf * 0.15),
                (sf * 0.84, sf * 0.41),
                (sf * 0.58, sf * 0.34),
                amber,
            );
        }
        MenuIconKey::Logs => {
            // Sky-blue terminal with white ">_" prompt (exact UziClaw logs icon)
            c.fill_rounded_rect(
                pad,
                sf * 0.14,
                sf - 2.0 * pad,
                sf * 0.72,
                sf * 0.15,
                [14, 165, 233, 255],
            );
            let lw = (sf * 0.08).max(3.0);
            c.draw_capsule(sf * 0.27, sf * 0.36, sf * 0.44, sf * 0.50, lw, WHITE);
            c.draw_capsule(sf * 0.44, sf * 0.50, sf * 0.27, sf * 0.64, lw, WHITE);
            c.draw_capsule(sf * 0.52, sf * 0.64, sf * 0.74, sf * 0.64, lw, WHITE);
        }
        MenuIconKey::Config => {
            // Vivid orange rounded square with white sliders (exact UziClaw config icon)
            c.fill_rounded_rect(
                pad,
                pad,
                sf - 2.0 * pad,
                sf - 2.0 * pad,
                sf * 0.20,
                [249, 115, 22, 255],
            );
            let lw = (sf * 0.07).max(2.8);
            let track = [255, 255, 255, 220];
            for (yf, kf) in [(0.35f32, 0.40f32), (0.65f32, 0.62f32)] {
                let y = sf * yf;
                c.draw_capsule(sf * 0.26, y, sf * 0.74, y, lw, track);
                c.fill_circle(sf * kf, y, sf * 0.095, WHITE);
            }
        }
        MenuIconKey::AutostartOn => {
            // Emerald rounded square with white checkmark (exact UziClaw autostart_on)
            c.fill_rounded_rect(
                pad,
                pad,
                sf - 2.0 * pad,
                sf - 2.0 * pad,
                sf * 0.20,
                [34, 197, 94, 255],
            );
            let cw = (sf * 0.11).max(3.5);
            c.draw_capsule(sf * 0.27, sf * 0.53, sf * 0.43, sf * 0.69, cw, WHITE);
            c.draw_capsule(sf * 0.43, sf * 0.69, sf * 0.74, sf * 0.34, cw, WHITE);
        }
        MenuIconKey::AutostartOff => {
            // Muted slate rounded outline (exact UziClaw autostart_off)
            c.fill_rounded_rect(
                pad,
                pad,
                sf - 2.0 * pad,
                sf - 2.0 * pad,
                sf * 0.20,
                [148, 163, 184, 30],
            );
            c.stroke_rounded_rect(
                pad,
                pad,
                sf - 2.0 * pad,
                sf - 2.0 * pad,
                sf * 0.20,
                (sf * 0.08).max(3.0),
                [148, 163, 184, 225],
            );
        }
        MenuIconKey::Restart => {
            // Vivid blue circular refresh arrow (exact UziClaw restart icon)
            let blue = [59, 130, 246, 255];
            c.stroke_arc(cx, cy, sf * 0.33, stroke, 35.0, 315.0, blue);
            c.fill_triangle(
                (sf * 0.82, sf * 0.15),
                (sf * 0.84, sf * 0.41),
                (sf * 0.58, sf * 0.34),
                blue,
            );
        }
        MenuIconKey::Stop => {
            // Vibrant red power symbol (exact UziClaw stop icon)
            let red = [239, 68, 68, 255];
            c.stroke_arc(cx, sf * 0.52, sf * 0.31, stroke, -55.0, 235.0, red);
            c.draw_capsule(cx, sf * 0.14, cx, sf * 0.49, stroke, red);
        }
    }

    c.downsample(target_size)
}

/// Converts straight-alpha RGBA bytes into a 32-bit premultiplied BGRA top-down Win32 `HBITMAP`
/// (required for smooth alpha transparency in native Win32 `HMENU` items).
fn rgba_to_premultiplied_hbitmap(rgba: &[u8], w: i32, h: i32) -> HBITMAP {
    unsafe {
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h; // Top-down DIB
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;

        let mut bits: *mut std::ffi::c_void = ptr::null_mut();
        let hbmp = CreateDIBSection(
            ptr::null_mut(),
            &bmi,
            DIB_RGB_COLORS,
            &mut bits,
            ptr::null_mut(),
            0,
        );
        if hbmp.is_null() || bits.is_null() {
            return ptr::null_mut();
        }

        let dst = std::slice::from_raw_parts_mut(bits as *mut u8, (w * h * 4) as usize);
        for (src, d) in rgba.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
            let a = src[3] as u32;
            d[0] = ((src[2] as u32 * a + 127) / 255) as u8; // Premultiplied B
            d[1] = ((src[1] as u32 * a + 127) / 255) as u8; // Premultiplied G
            d[2] = ((src[0] as u32 * a + 127) / 255) as u8; // Premultiplied R
            d[3] = a as u8; // A
        }
        hbmp
    }
}

/// Decodes a 32-bit RGBA PNG (e.g., 48x48 tray icon from `icons/`) into a Win32 ARGB `HICON`.
fn create_hicon_from_png(png_bytes: &[u8]) -> Result<HICON> {
    let mut decoder = png::Decoder::new(Cursor::new(png_bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .context("Failed to decode embedded PNG tray icon")?;

    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf)?;
    let w = info.width as i32;
    let h = info.height as i32;

    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => buf[..info.buffer_size()].to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((w * h * 4) as usize);
            for chunk in buf[..info.buffer_size()].chunks_exact(3) {
                out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
            out
        }
        other => bail!("Unsupported PNG color type for tray icon: {other:?}"),
    };

    unsafe {
        let screen_dc = GetDC(ptr::null_mut());
        let mem_dc = CreateCompatibleDC(screen_dc);
        ReleaseDC(ptr::null_mut(), screen_dc);
        if mem_dc.is_null() {
            bail!("CreateCompatibleDC failed while creating tray icon");
        }

        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h; // Top-down DIB
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;

        let mut bits: *mut std::ffi::c_void = ptr::null_mut();
        let hbm_color =
            CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
        DeleteDC(mem_dc);
        if hbm_color.is_null() || bits.is_null() {
            bail!("CreateDIBSection failed while creating tray icon");
        }

        // Convert RGBA -> BGRA for 32-bit Win32 icon DIB
        let dst = std::slice::from_raw_parts_mut(bits as *mut u8, (w * h * 4) as usize);
        for (src, d) in rgba.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
            d[0] = src[2]; // B
            d[1] = src[1]; // G
            d[2] = src[0]; // R
            d[3] = src[3]; // A
        }

        let hbm_mask = CreateBitmap(w, h, 1, 1, ptr::null());
        if hbm_mask.is_null() {
            DeleteObject(hbm_color);
            bail!("CreateBitmap mask failed while creating tray icon");
        }

        let icon_info = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let hicon = CreateIconIndirect(&icon_info);
        DeleteObject(hbm_color);
        DeleteObject(hbm_mask);

        if hicon.is_null() {
            bail!(
                "CreateIconIndirect failed: {}",
                std::io::Error::last_os_error()
            );
        }
        Ok(hicon)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_matches_linux_and_uziclaw_standard() {
        let rows = build_menu_rows(
            TrayState::Ready,
            "LShift+LCtrl: Grid  •  LCtrl+LShift: Free",
            true,
            true,
            "https://andreusd-yoga.local:8003",
            "821957",
            true,
        );

        let has_item = |target_id: u32, expected_label: &str| {
            rows.iter().any(|r| {
                matches!(r, MenuRow::Item { id, label, .. } if *id == target_id && label == expected_label)
            })
        };

        assert!(has_item(ID_HEADER, "UziMouse - Keyboard & Remote Control"));
        assert!(has_item(ID_STATUS, "Status: Ready"));
        assert!(has_item(ID_HINT, "LShift+LCtrl: Grid  •  LCtrl+LShift: Free"));
        assert!(has_item(ID_TOGGLE_PAUSE, "Pause UziMouse"));
        assert!(has_item(ID_TOGGLE_FOLLOW, "Follow Moved Window: ON"));
        assert!(has_item(ID_TOGGLE_REMOTE, "Web Interface: ON"));
        assert!(has_item(ID_OPEN_WEB, "Open UziMouse Web"));
        assert!(has_item(ID_PIN_DISPLAY, "Pairing PIN: 821957 (Copy)"));
        assert!(has_item(ID_RESET_PIN, "Reset Pairing PIN"));
        assert!(has_item(ID_VIEW_LOGS, "View Live Logs (Terminal)"));
        assert!(has_item(ID_EDIT_CONFIG, "Edit Configuration"));
        assert!(has_item(ID_AUTOSTART, "Start with Windows"));
        assert!(has_item(ID_RESTART, "Restart Service"));
        assert!(has_item(ID_STOP, "Stop Service"));

        let rows_off = build_menu_rows(
            TrayState::Paused,
            "LShift+LCtrl: Grid  •  LCtrl+LShift: Free",
            false,
            false,
            "https://andreusd-yoga.local:8003",
            "821957",
            false,
        );
        assert!(rows_off.iter().any(|r| matches!(
            r,
            MenuRow::Item { id, label, .. } if *id == ID_TOGGLE_PAUSE && label == "Resume UziMouse"
        )));
        assert!(rows_off.iter().any(|r| matches!(
            r,
            MenuRow::Item { id, label, icon, .. }
            if *id == ID_TOGGLE_FOLLOW && label == "Follow Moved Window: OFF" && *icon == MenuIconKey::FollowOff
        )));
        assert!(rows_off.iter().any(|r| matches!(
            r,
            MenuRow::Item { id, label, icon, .. }
            if *id == ID_TOGGLE_REMOTE && label == "Web Interface: OFF" && *icon == MenuIconKey::RemoteOff
        )));
        assert!(!rows_off.iter().any(|r| matches!(r, MenuRow::Item { id, .. } if *id == ID_OPEN_WEB)));
        assert!(!rows_off.iter().any(|r| matches!(r, MenuRow::Item { id, .. } if *id == ID_PIN_DISPLAY)));
        assert!(!rows_off.iter().any(|r| matches!(r, MenuRow::Item { id, .. } if *id == ID_RESET_PIN)));
    }
}
