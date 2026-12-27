//! Windows 11 Virtual Desktop window-movement helper (`Win+Ctrl+Shift+Left/Right`).
//!
//! Uses `CImmersiveShell` -> `IApplicationViewCollection` + `IVirtualDesktopManagerInternal`
//! (supporting Windows 11 24H2/25H2/26H2 and 23H2 IIDs) so any normal foreground window can be
//! moved to the adjacent virtual desktop, optionally following it and preserving focus.

use anyhow::{bail, Result};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;
use tracing::{debug, info};
use windows_sys::core::{GUID, HRESULT};
use windows_sys::Win32::Foundation::{HWND, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetForegroundWindow, SetForegroundWindow, GA_ROOT,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopDirection {
    Left,
    Right,
}

impl DesktopDirection {
    /// Windows shell direction enum: `LeftDirection = 3`, `RightDirection = 4`.
    fn shell_code(self) -> i32 {
        match self {
            Self::Left => 3,
            Self::Right => 4,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

// Well-known Windows Shell COM GUIDs
const CLSID_IMMERSIVE_SHELL: GUID = GUID {
    data1: 0xC2F03A33,
    data2: 0x21F5,
    data3: 0x47FA,
    data4: [0xB4, 0xBB, 0x15, 0x63, 0x62, 0xA2, 0xF2, 0x39],
};

const IID_ISERVICE_PROVIDER: GUID = GUID {
    data1: 0x6D5140C1,
    data2: 0x7436,
    data3: 0x11CE,
    data4: [0x80, 0x34, 0x00, 0xAA, 0x00, 0x60, 0x09, 0xFA],
};

const CLSID_VIRTUAL_DESKTOP_MANAGER_INTERNAL: GUID = GUID {
    data1: 0xC5E0CDCA,
    data2: 0x7B6E,
    data3: 0x41B2,
    data4: [0x9F, 0xC4, 0xD9, 0x39, 0x75, 0xCC, 0x46, 0x7B],
};

const IID_IAPPLICATION_VIEW_COLLECTION: GUID = GUID {
    data1: 0x1841C6D7,
    data2: 0x4F9D,
    data3: 0x42C0,
    data4: [0xAF, 0x41, 0x87, 0x47, 0x53, 0x8F, 0x10, 0xE5],
};

/// `IVirtualDesktopManagerInternal` IID for Windows 11 24H2 / 25H2 / 26H2 (Build 26100+).
const IID_IVDMI_WIN11_24H2: GUID = GUID {
    data1: 0x53F5CA0B,
    data2: 0x158F,
    data3: 0x4124,
    data4: [0x90, 0x0C, 0x05, 0x71, 0x58, 0x06, 0x0B, 0x27],
};

/// `IVirtualDesktopManagerInternal` IID for Windows 11 23H2 (Build 22631, same vtable slots 3..9).
const IID_IVDMI_WIN11_23H2: GUID = GUID {
    data1: 0xA3175F2D,
    data2: 0x239C,
    data3: 0x4BD2,
    data4: [0x8A, 0xA0, 0xEE, 0xBA, 0x8B, 0x0B, 0x13, 0x8E],
};

/// Minimal RAII COM pointer that releases via `IUnknown::Release` (vtable slot 2).
struct ComPtr(*mut c_void);

impl ComPtr {
    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }

    #[inline]
    unsafe fn vtable_slot(&self, index: usize) -> *const c_void {
        let vtbl = *(self.0 as *const *const *const c_void);
        *vtbl.add(index)
    }
}

impl Drop for ComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;
                let release: ReleaseFn = std::mem::transmute(self.vtable_slot(2));
                let _ = release(self.0);
            }
            self.0 = ptr::null_mut();
        }
    }
}

struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init_sta() -> Result<Self> {
        let hr = unsafe { CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            // Thread already initialized COM in MTA mode — safe to proceed without uninitializing.
            Ok(Self {
                should_uninit: false,
            })
        } else {
            bail!("CoInitializeEx failed: 0x{:08X}", hr as u32);
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

struct ShellVirtualDesktops {
    avc: ComPtr,
    vdmi: ComPtr,
}

impl ShellVirtualDesktops {
    fn connect() -> Result<Self> {
        unsafe {
            let mut sp_raw: *mut c_void = ptr::null_mut();
            let hr = CoCreateInstance(
                &CLSID_IMMERSIVE_SHELL,
                ptr::null_mut(),
                CLSCTX_ALL,
                &IID_ISERVICE_PROVIDER,
                &mut sp_raw,
            );
            if hr != S_OK || sp_raw.is_null() {
                bail!("CoCreateInstance(CImmersiveShell) failed: 0x{:08X}", hr as u32);
            }
            let sp = ComPtr(sp_raw);

            type QueryServiceFn = unsafe extern "system" fn(
                *mut c_void,
                *const GUID,
                *const GUID,
                *mut *mut c_void,
            ) -> HRESULT;
            let query_service: QueryServiceFn = std::mem::transmute(sp.vtable_slot(3));

            let mut avc_raw: *mut c_void = ptr::null_mut();
            let hr = query_service(
                sp.as_ptr(),
                &IID_IAPPLICATION_VIEW_COLLECTION,
                &IID_IAPPLICATION_VIEW_COLLECTION,
                &mut avc_raw,
            );
            if hr != S_OK || avc_raw.is_null() {
                bail!(
                    "QueryService(IApplicationViewCollection) failed: 0x{:08X}",
                    hr as u32
                );
            }
            let avc = ComPtr(avc_raw);

            let mut vdmi_raw: *mut c_void = ptr::null_mut();
            let mut last_hr: HRESULT = 0;
            for iid in [&IID_IVDMI_WIN11_24H2, &IID_IVDMI_WIN11_23H2] {
                let hr = query_service(
                    sp.as_ptr(),
                    &CLSID_VIRTUAL_DESKTOP_MANAGER_INTERNAL,
                    iid,
                    &mut vdmi_raw,
                );
                if hr == S_OK && !vdmi_raw.is_null() {
                    break;
                }
                last_hr = hr;
                vdmi_raw = ptr::null_mut();
            }
            if vdmi_raw.is_null() {
                bail!(
                    "QueryService(IVirtualDesktopManagerInternal) unsupported on this Windows build: 0x{:08X}",
                    last_hr as u32
                );
            }

            Ok(Self {
                avc,
                vdmi: ComPtr(vdmi_raw),
            })
        }
    }

    #[cfg(test)]
    fn desktop_count(&self) -> Result<i32> {
        unsafe {
            type GetCountFn = unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT;
            let get_count: GetCountFn = std::mem::transmute(self.vdmi.vtable_slot(3));
            let mut count = 0i32;
            let hr = get_count(self.vdmi.as_ptr(), &mut count);
            if hr != S_OK {
                bail!("GetCount failed: 0x{:08X}", hr as u32);
            }
            Ok(count)
        }
    }

    fn view_for_hwnd(&self, hwnd: HWND) -> Result<ComPtr> {
        unsafe {
            type GetViewForHwndFn =
                unsafe extern "system" fn(*mut c_void, HWND, *mut *mut c_void) -> HRESULT;
            // IApplicationViewCollection: 0..2 IUnknown, 3 GetViews, 4 GetViewsByZOrder,
            // 5 GetViewsByAppUserModelId, 6 GetViewForHwnd
            let get_view: GetViewForHwndFn = std::mem::transmute(self.avc.vtable_slot(6));
            let mut view_raw: *mut c_void = ptr::null_mut();
            let hr = get_view(self.avc.as_ptr(), hwnd, &mut view_raw);
            if hr != S_OK || view_raw.is_null() {
                bail!("GetViewForHwnd(0x{:X}) failed: 0x{:08X}", hwnd as usize, hr as u32);
            }
            Ok(ComPtr(view_raw))
        }
    }

    fn can_view_move(&self, view: &ComPtr) -> bool {
        unsafe {
            type CanMoveFn =
                unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i32) -> HRESULT;
            let can_move_fn: CanMoveFn = std::mem::transmute(self.vdmi.vtable_slot(5));
            let mut can_move = 0i32;
            let hr = can_move_fn(self.vdmi.as_ptr(), view.as_ptr(), &mut can_move);
            hr == S_OK && can_move != 0
        }
    }

    fn current_desktop(&self) -> Result<ComPtr> {
        unsafe {
            type GetCurrentFn =
                unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT;
            let get_current: GetCurrentFn = std::mem::transmute(self.vdmi.vtable_slot(6));
            let mut desk_raw: *mut c_void = ptr::null_mut();
            let hr = get_current(self.vdmi.as_ptr(), &mut desk_raw);
            if hr != S_OK || desk_raw.is_null() {
                bail!("GetCurrentDesktop failed: 0x{:08X}", hr as u32);
            }
            Ok(ComPtr(desk_raw))
        }
    }

    fn adjacent_desktop(&self, from: &ComPtr, dir: DesktopDirection) -> Option<ComPtr> {
        unsafe {
            type GetAdjacentFn = unsafe extern "system" fn(
                *mut c_void,
                *mut c_void,
                i32,
                *mut *mut c_void,
            ) -> HRESULT;
            let get_adj: GetAdjacentFn = std::mem::transmute(self.vdmi.vtable_slot(8));
            let mut adj_raw: *mut c_void = ptr::null_mut();
            let hr = get_adj(self.vdmi.as_ptr(), from.as_ptr(), dir.shell_code(), &mut adj_raw);
            if hr == S_OK && !adj_raw.is_null() {
                Some(ComPtr(adj_raw))
            } else {
                None
            }
        }
    }

    fn move_view_to_desktop(&self, view: &ComPtr, desktop: &ComPtr) -> Result<()> {
        unsafe {
            type MoveViewFn =
                unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) -> HRESULT;
            let move_view: MoveViewFn = std::mem::transmute(self.vdmi.vtable_slot(4));
            let hr = move_view(self.vdmi.as_ptr(), view.as_ptr(), desktop.as_ptr());
            if hr != S_OK {
                bail!("MoveViewToDesktop failed: 0x{:08X}", hr as u32);
            }
            Ok(())
        }
    }

    fn switch_desktop(&self, desktop: &ComPtr) -> Result<()> {
        unsafe {
            type SwitchFn = unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT;
            let switch_fn: SwitchFn = std::mem::transmute(self.vdmi.vtable_slot(9));
            let hr = switch_fn(self.vdmi.as_ptr(), desktop.as_ptr());
            if hr != S_OK {
                bail!("SwitchDesktop failed: 0x{:08X}", hr as u32);
            }
            Ok(())
        }
    }
}

/// Injects an unassigned virtual key (`0xE8`, the standard AutoHotkey `#MenuMaskKey`) so releasing
/// `Win` after swallowing `Win+Ctrl+Shift+Left/Right` never pops open the Windows Start Menu.
fn mask_win_key_release() {
    const VK_MASK: u16 = 0xE8;
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_MASK,
                    wScan: 0,
                    dwFlags: 0,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_MASK,
                    wScan: 0,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
    ];
    unsafe {
        SendInput(inputs.len() as u32, inputs.as_ptr(), size_of::<INPUT>() as i32);
    }
}

/// Moves the currently focused top-level window to the adjacent virtual desktop (`Left` or `Right`).
/// Does not create new virtual desktops when already at an edge.
/// When `follow` is `true`, switches to the target desktop and restores focus to the moved window.
pub fn move_foreground_window_to_adjacent_desktop(
    direction: DesktopDirection,
    follow: bool,
) -> Result<bool> {
    mask_win_key_release();

    let fg = unsafe { GetForegroundWindow() };
    if fg.is_null() {
        debug!("No foreground window to move across virtual desktops");
        return Ok(false);
    }

    let root = unsafe {
        let ancestor = GetAncestor(fg, GA_ROOT);
        if ancestor.is_null() { fg } else { ancestor }
    };

    let _com = ComGuard::init_sta()?;
    let shell = ShellVirtualDesktops::connect()?;

    let view = match shell.view_for_hwnd(root) {
        Ok(v) => v,
        Err(err) => {
            debug!("Foreground window 0x{:X} has no movable shell view: {err:#}", root as usize);
            return Ok(false);
        }
    };

    if !shell.can_view_move(&view) {
        debug!(
            "Foreground window 0x{:X} cannot be moved between virtual desktops",
            root as usize
        );
        return Ok(false);
    }

    let current = shell.current_desktop()?;
    let Some(target) = shell.adjacent_desktop(&current, direction) else {
        debug!("Already at {}most virtual desktop; not creating a new one", direction.label());
        return Ok(false);
    };

    shell.move_view_to_desktop(&view, &target)?;

    if follow {
        shell.switch_desktop(&target)?;
        unsafe {
            SetForegroundWindow(root);
        }
    }

    info!(
        "Moved foreground window 0x{:X} to {} virtual desktop (follow={follow})",
        root as usize,
        direction.label()
    );
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connects_to_windows_virtual_desktop_manager_and_reads_count() {
        if std::env::var_os("CI").is_some() {
            // Headless Windows CI runners do not run an interactive Explorer ImmersiveShell session.
            return;
        }
        let _com = ComGuard::init_sta().expect("init COM STA");
        let shell =
            ShellVirtualDesktops::connect().expect("connect to IVirtualDesktopManagerInternal");
        let count = shell.desktop_count().expect("read virtual desktop count");
        assert!(count >= 1, "expected at least 1 virtual desktop, got {count}");
    }
}
