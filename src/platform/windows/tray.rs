use crate::config::Config;
use anyhow::{bail, Context, Result};
use std::cell::RefCell;
use std::io::Cursor;
use std::mem::size_of;
use std::ptr;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::thread::{self, JoinHandle};
use tracing::{debug, info, warn};
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
};
use windows_sys::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    PostMessageW, PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, SetForegroundWindow,
    TrackPopupMenu, TranslateMessage, HICON, ICONINFO, MF_CHECKED, MF_DISABLED, MF_GRAYED,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, SW_SHOWNORMAL, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    TPM_RIGHTBUTTON, WM_APP, WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONUP, WM_NULL,
    WM_RBUTTONUP, WNDCLASSEXW,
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
const ID_HEADER: usize = 1001;
const ID_STATUS: usize = 1002;
const ID_HINT: usize = 1003;
const ID_TOGGLE_PAUSE: usize = 1010;
const ID_TOGGLE_REMOTE: usize = 1011;
const ID_PIN_DISPLAY: usize = 1012;
const ID_RESET_PIN: usize = 1013;
const ID_OPEN_CONFIG: usize = 1020;
const ID_AUTOSTART: usize = 1021;
const ID_QUIT: usize = 1030;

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
            Self::Ready => "    Status: Ready",
            Self::Grid => "    Status: Grid Mode",
            Self::Free => "    Status: Free Mode",
            Self::Paused => "    Status: Paused",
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
    Remote {
        enabled: bool,
        url: String,
        pin: String,
    },
    Shutdown,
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
    remote_enabled: bool,
    remote_url: String,
    remote_pin: String,
    autostart_enabled: bool,
    icons: TrayIcons,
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

fn run_tray_thread(
    cmd_tx: Sender<TrayCommand>,
    update_rx: Receiver<TrayUpdate>,
    ready_tx: SyncSender<Result<isize>>,
) {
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
            remote_enabled: false,
            remote_url: String::new(),
            remote_pin: String::new(),
            autostart_enabled,
            icons,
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
            let id = (wparam & 0xFFFF) as usize;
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

        let disabled = MF_STRING | MF_GRAYED | MF_DISABLED;

        AppendMenuW(
            hmenu,
            disabled,
            ID_HEADER,
            to_wide("UziMouse - Keyboard & Remote Control").as_ptr(),
        );
        AppendMenuW(
            hmenu,
            disabled,
            ID_STATUS,
            to_wide(st.state.status_label()).as_ptr(),
        );
        AppendMenuW(
            hmenu,
            disabled,
            ID_HINT,
            to_wide("    Shift: Grid · Ctrl: Free").as_ptr(),
        );
        AppendMenuW(hmenu, MF_SEPARATOR, 0, ptr::null());

        let pause_label = if st.state == TrayState::Paused {
            "Resume UziMouse"
        } else {
            "Pause UziMouse"
        };
        AppendMenuW(hmenu, MF_STRING, ID_TOGGLE_PAUSE, to_wide(pause_label).as_ptr());

        let remote_label = if st.remote_url.is_empty() {
            "LAN Remote".to_string()
        } else {
            format!("LAN Remote ({})", st.remote_url)
        };
        let remote_flags = MF_STRING
            | if st.remote_enabled {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            };
        AppendMenuW(
            hmenu,
            remote_flags,
            ID_TOGGLE_REMOTE,
            to_wide(&remote_label).as_ptr(),
        );

        if !st.remote_pin.is_empty() {
            AppendMenuW(
                hmenu,
                disabled,
                ID_PIN_DISPLAY,
                to_wide(&format!("Pairing PIN: {}", st.remote_pin)).as_ptr(),
            );
            AppendMenuW(
                hmenu,
                MF_STRING,
                ID_RESET_PIN,
                to_wide("Reset Pairing PIN (Revoke Devices)").as_ptr(),
            );
        }

        AppendMenuW(hmenu, MF_SEPARATOR, 0, ptr::null());

        AppendMenuW(
            hmenu,
            MF_STRING,
            ID_OPEN_CONFIG,
            to_wide("Open Config (config.toml)").as_ptr(),
        );

        let autostart_flags = MF_STRING
            | if st.autostart_enabled {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            };
        AppendMenuW(
            hmenu,
            autostart_flags,
            ID_AUTOSTART,
            to_wide("Start with Windows").as_ptr(),
        );

        AppendMenuW(hmenu, MF_SEPARATOR, 0, ptr::null());
        AppendMenuW(hmenu, MF_STRING, ID_QUIT, to_wide("Quit").as_ptr());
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

fn handle_menu_command(id: usize) {
    match id {
        ID_TOGGLE_PAUSE => {
            TRAY_STATE.with(|slot| {
                if let Some(st) = slot.borrow().as_ref() {
                    let _ = st.cmd_tx.send(TrayCommand::TogglePause);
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
        ID_RESET_PIN => {
            TRAY_STATE.with(|slot| {
                if let Some(st) = slot.borrow().as_ref() {
                    let _ = st.cmd_tx.send(TrayCommand::ResetPin);
                }
            });
        }
        ID_OPEN_CONFIG => {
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
        ID_QUIT => {
            TRAY_STATE.with(|slot| {
                if let Some(st) = slot.borrow().as_ref() {
                    let _ = st.cmd_tx.send(TrayCommand::Quit);
                }
            });
        }
        _ => {}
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
                let cmd = format!("\"{}\" run --hide-console", exe.display());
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
