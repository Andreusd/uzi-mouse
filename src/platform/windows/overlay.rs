use crate::config::StyleConfig;
use crate::core::free_mode::FreeOverlayState;
use crate::core::geometry::{
    BarDock, DesktopLayout, Monitor, Point, Rect, BAR_FREE_ENTER_PAD_X, BAR_FREE_ENTER_PAD_Y,
    BAR_FREE_LEAVE_PAD_X, BAR_FREE_LEAVE_PAD_Y, BAR_GRID_DODGE_PAD_X, BAR_GRID_DODGE_PAD_Y,
};
use crate::core::grid::{GridAction, GridOverlayState, GridStage};
use crate::core::keys::KeyboardLayout;
use crate::platform::windows::input::detect_windows_keyboard_layout;
use crate::platform::OverlayBackend;
use anyhow::{bail, Result};
use std::cell::RefCell;
use std::collections::HashMap;
use std::mem::size_of;
use std::ptr;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::thread::{self, JoinHandle};
use tracing::{debug, warn};
use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW, GetDC,
    GetMonitorInfoW, GetTextExtentPoint32W, ReleaseDC, SelectObject, SetBkMode, SetTextColor,
    AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    BLENDFUNCTION, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DT_LEFT,
    DT_NOPREFIX, DT_SINGLELINE, DT_TOP, EnumDisplayMonitors, FF_SWISS, FW_BOLD, HBITMAP, HDC,
    HFONT, HGDIOBJ, HMONITOR, MONITORINFO, OUT_DEFAULT_PRECIS, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    KillTimer, PostMessageW, PostQuitMessage, RegisterClassExW, SetTimer, SetWindowPos, ShowWindow,
    TranslateMessage, UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST,
    MONITORINFOF_PRIMARY, MSG, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE,
    ULW_ALPHA, WM_APP, WM_DESTROY, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const WM_APP_OVERLAY: u32 = WM_APP + 1;
const TIMER_FREE_TRACK: usize = 1;
const FREE_TRACK_INTERVAL_MS: u32 = 33;

enum OverlayCmd {
    ShowGrid {
        state: GridOverlayState,
        style: StyleConfig,
        reply: SyncSender<Result<()>>,
    },
    ShowFree {
        state: FreeOverlayState,
        reply: SyncSender<Result<()>>,
    },
    Hide,
    Shutdown,
}

struct OverlayThreadState {
    rx: Receiver<OverlayCmd>,
    renderer: OverlayRenderer,
}

thread_local! {
    static OVERLAY_STATE: RefCell<Option<OverlayThreadState>> = const { RefCell::new(None) };
}

/// Win32 transparent click-through topmost layered overlay window (`WS_EX_LAYERED | WS_EX_TRANSPARENT
/// | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`) rendered per-monitor with Per-Monitor V2 DPI.
pub struct WindowsOverlayBackend {
    hwnd: isize,
    cmd_tx: Sender<OverlayCmd>,
    thread: Option<JoinHandle<()>>,
}

impl WindowsOverlayBackend {
    pub fn new() -> Result<Self> {
        super::ensure_dpi_awareness();
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<isize>>(1);

        let thread = thread::Builder::new()
            .name("uzimouse-win-overlay".to_string())
            .spawn(move || {
                run_overlay_thread(cmd_rx, ready_tx);
            })?;

        let hwnd = match ready_rx.recv() {
            Ok(Ok(h)) => h,
            Ok(Err(err)) => {
                let _ = thread.join();
                return Err(err);
            }
            Err(_) => {
                let _ = thread.join();
                bail!("Overlay window thread exited unexpectedly during startup");
            }
        };

        Ok(Self {
            hwnd,
            cmd_tx,
            thread: Some(thread),
        })
    }

    fn wake(&self) {
        if self.hwnd != 0 {
            unsafe {
                PostMessageW(self.hwnd as HWND, WM_APP_OVERLAY, 0, 0);
            }
        }
    }

    pub fn stop(&mut self) {
        let _ = self.cmd_tx.send(OverlayCmd::Shutdown);
        self.wake();
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
        self.hwnd = 0;
    }
}

impl Drop for WindowsOverlayBackend {
    fn drop(&mut self) {
        self.stop();
    }
}

impl OverlayBackend for WindowsOverlayBackend {
    fn query_layout(&mut self) -> Result<DesktopLayout> {
        query_monitors()
    }

    fn query_pointer(&mut self) -> Result<Point> {
        query_cursor_pos()
    }

    fn query_keyboard_layout(&mut self) -> KeyboardLayout {
        detect_windows_keyboard_layout()
    }

    fn show_grid(&mut self, state: &GridOverlayState, style: &StyleConfig) -> Result<()> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.cmd_tx
            .send(OverlayCmd::ShowGrid {
                state: state.clone(),
                style: style.clone(),
                reply: reply_tx,
            })
            .map_err(|_| anyhow::anyhow!("Overlay thread is not running"))?;
        self.wake();
        reply_rx
            .recv()
            .map_err(|_| anyhow::anyhow!("Overlay thread failed to reply to ShowGrid"))?
    }

    fn show_free(&mut self, state: &FreeOverlayState) -> Result<()> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.cmd_tx
            .send(OverlayCmd::ShowFree {
                state: state.clone(),
                reply: reply_tx,
            })
            .map_err(|_| anyhow::anyhow!("Overlay thread is not running"))?;
        self.wake();
        reply_rx
            .recv()
            .map_err(|_| anyhow::anyhow!("Overlay thread failed to reply to ShowFree"))?
    }

    fn hide(&mut self) -> Result<()> {
        let _ = self.cmd_tx.send(OverlayCmd::Hide);
        self.wake();
        Ok(())
    }
}

/// Queries all connected monitors in physical virtual-desktop pixel coordinates (Per-Monitor V2 DPI-aware).
pub fn query_monitors() -> Result<DesktopLayout> {
    super::ensure_dpi_awareness();
    let mut raw: Vec<(Rect, f64, bool)> = Vec::new();

    unsafe extern "system" fn enum_proc(
        hmon: HMONITOR,
        _hdc: HDC,
        _lprect: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        let list = &mut *(lparam as *mut Vec<(Rect, f64, bool)>);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hmon, &mut info) != 0 {
            let r = info.rcMonitor;
            let w = (r.right - r.left).max(1) as f64;
            let h = (r.bottom - r.top).max(1) as f64;
            let primary = (info.dwFlags & MONITORINFOF_PRIMARY) != 0;

            let mut dpi_x: u32 = 96;
            let mut dpi_y: u32 = 96;
            let scale = if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) == 0
                && dpi_x > 0
            {
                dpi_x as f64 / 96.0
            } else {
                1.0
            };

            list.push((Rect::new(r.left as f64, r.top as f64, w, h), scale, primary));
        }
        1
    }

    let ok = unsafe {
        EnumDisplayMonitors(
            ptr::null_mut(),
            ptr::null(),
            Some(enum_proc),
            (&mut raw as *mut Vec<(Rect, f64, bool)>) as LPARAM,
        )
    };
    if ok == 0 || raw.is_empty() {
        bail!("EnumDisplayMonitors returned no monitors");
    }

    let monitors = raw
        .into_iter()
        .enumerate()
        .map(|(index, (rect, scale, primary))| Monitor {
            index,
            rect,
            scale,
            primary,
        })
        .collect();

    Ok(DesktopLayout::new(monitors))
}

/// Queries current physical cursor position in virtual-desktop coordinates.
pub fn query_cursor_pos() -> Result<Point> {
    super::ensure_dpi_awareness();
    let mut pt = POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut pt) } == 0 {
        bail!("GetCursorPos failed: {}", std::io::Error::last_os_error());
    }
    Ok(Point {
        x: pt.x as f64,
        y: pt.y as f64,
    })
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn run_overlay_thread(rx: Receiver<OverlayCmd>, ready_tx: SyncSender<Result<isize>>) {
    let class_name = to_wide("UziMouseOverlayWindowClass");
    let hinstance = unsafe { GetModuleHandleW(ptr::null()) };

    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(overlay_wnd_proc),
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

    let ex_style = WS_EX_LAYERED
        | WS_EX_TRANSPARENT
        | WS_EX_TOPMOST
        | WS_EX_NOACTIVATE
        | WS_EX_TOOLWINDOW;

    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            class_name.as_ptr(),
            to_wide("UziMouse Overlay").as_ptr(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            ptr::null_mut(),
            ptr::null_mut(),
            hinstance,
            ptr::null(),
        )
    };

    if hwnd.is_null() {
        let err = std::io::Error::last_os_error();
        let _ = ready_tx.send(Err(anyhow::anyhow!(
            "Failed to create Win32 layered overlay window: {err}"
        )));
        return;
    }

    OVERLAY_STATE.with(|slot| {
        *slot.borrow_mut() = Some(OverlayThreadState {
            rx,
            renderer: OverlayRenderer::new(),
        });
    });

    let _ = ready_tx.send(Ok(hwnd as isize));

    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        DestroyWindow(hwnd);
    }

    OVERLAY_STATE.with(|slot| {
        *slot.borrow_mut() = None;
    });
    debug!("Win32 overlay thread exited cleanly");
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_APP_OVERLAY => {
            let mut should_quit = false;
            OVERLAY_STATE.with(|slot| {
                let mut borrow = slot.borrow_mut();
                let Some(st) = borrow.as_mut() else {
                    return;
                };
                while let Ok(cmd) = st.rx.try_recv() {
                    match cmd {
                        OverlayCmd::ShowGrid {
                            state,
                            style,
                            reply,
                        } => {
                            let res = st.renderer.render_grid(hwnd, &state, &style);
                            let _ = reply.send(res);
                        }
                        OverlayCmd::ShowFree { state, reply } => {
                            let res = st.renderer.render_free(hwnd, &state);
                            let _ = reply.send(res);
                        }
                        OverlayCmd::Hide => {
                            st.renderer.stop_free_tracking(hwnd);
                            ShowWindow(hwnd, SW_HIDE);
                        }
                        OverlayCmd::Shutdown => {
                            st.renderer.stop_free_tracking(hwnd);
                            ShowWindow(hwnd, SW_HIDE);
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
        WM_TIMER => {
            if wparam == TIMER_FREE_TRACK {
                OVERLAY_STATE.with(|slot| {
                    let mut borrow = slot.borrow_mut();
                    if let Some(st) = borrow.as_mut() {
                        st.renderer.tick_free_position(hwnd);
                    }
                });
            }
            0
        }
        WM_DESTROY => {
            OVERLAY_STATE.with(|slot| {
                let mut borrow = slot.borrow_mut();
                if let Some(st) = borrow.as_mut() {
                    st.renderer.stop_free_tracking(hwnd);
                }
            });
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ============================================================================
// Pure Win32 Premultiplied-BGRA Surface + Grayscale Antialiased Text Renderer
// ============================================================================

struct DibSurface {
    hdc: HDC,
    hbmp: HBITMAP,
    old_obj: HGDIOBJ,
    bits: *mut u32,
    width: i32,
    height: i32,
}

impl DibSurface {
    fn create(width: i32, height: i32) -> Result<Self> {
        let w = width.max(1);
        let h = height.max(1);
        unsafe {
            let screen_dc = GetDC(ptr::null_mut());
            let hdc = CreateCompatibleDC(screen_dc);
            ReleaseDC(ptr::null_mut(), screen_dc);
            if hdc.is_null() {
                bail!("CreateCompatibleDC failed");
            }

            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = w;
            bmi.bmiHeader.biHeight = -h; // Top-down DIB
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB;

            let mut bits: *mut std::ffi::c_void = ptr::null_mut();
            let hbmp = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
            if hbmp.is_null() || bits.is_null() {
                DeleteDC(hdc);
                bail!("CreateDIBSection({w}x{h}) failed");
            }

            let old_obj = SelectObject(hdc, hbmp);
            Ok(Self {
                hdc,
                hbmp,
                old_obj,
                bits: bits as *mut u32,
                width: w,
                height: h,
            })
        }
    }

    fn pixels_mut(&mut self) -> &mut [u32] {
        let len = (self.width as usize) * (self.height as usize);
        unsafe { std::slice::from_raw_parts_mut(self.bits, len) }
    }

    fn pixels(&self) -> &[u32] {
        let len = (self.width as usize) * (self.height as usize);
        unsafe { std::slice::from_raw_parts(self.bits, len) }
    }

    fn clear(&mut self) {
        self.pixels_mut().fill(0);
    }
}

impl Drop for DibSurface {
    fn drop(&mut self) {
        unsafe {
            if !self.hdc.is_null() {
                if !self.old_obj.is_null() {
                    SelectObject(self.hdc, self.old_obj);
                }
                if !self.hbmp.is_null() {
                    DeleteObject(self.hbmp);
                }
                DeleteDC(self.hdc);
            }
        }
    }
}

struct FreeOverlayCache {
    state: FreeOverlayState,
    monitor_index: usize,
    monitor_rect: Rect,
    scale: f64,
    box_w: i32,
    box_h: i32,
    dock: BarDock,
    last_pos: (i32, i32),
}

struct OverlayRenderer {
    main_dib: Option<DibSurface>,
    text_dib: Option<DibSurface>,
    fonts: HashMap<i32, HFONT>,
    free_cache: Option<FreeOverlayCache>,
    free_timer_active: bool,
}

impl OverlayRenderer {
    fn new() -> Self {
        Self {
            main_dib: None,
            text_dib: None,
            fonts: HashMap::new(),
            free_cache: None,
            free_timer_active: false,
        }
    }

    fn start_free_tracking(&mut self, hwnd: HWND) {
        if !self.free_timer_active && !hwnd.is_null() {
            unsafe {
                SetTimer(hwnd, TIMER_FREE_TRACK, FREE_TRACK_INTERVAL_MS, None);
            }
            self.free_timer_active = true;
        }
    }

    fn stop_free_tracking(&mut self, hwnd: HWND) {
        if self.free_timer_active && !hwnd.is_null() {
            unsafe {
                KillTimer(hwnd, TIMER_FREE_TRACK);
            }
            self.free_timer_active = false;
        }
        self.free_cache = None;
    }

    fn ensure_main_dib(&mut self, w: i32, h: i32) -> Result<&mut DibSurface> {
        let needs_new = match &self.main_dib {
            Some(d) => d.width != w || d.height != h,
            None => true,
        };
        if needs_new {
            self.main_dib = Some(DibSurface::create(w, h)?);
        }
        Ok(self.main_dib.as_mut().unwrap())
    }

    fn ensure_text_dib(&mut self, min_w: i32, min_h: i32) -> Result<()> {
        let needs_new = match &self.text_dib {
            Some(d) => d.width < min_w || d.height < min_h,
            None => true,
        };
        if needs_new {
            let w = min_w.max(256);
            let h = min_h.max(64);
            self.text_dib = Some(DibSurface::create(w, h)?);
        }
        Ok(())
    }

    fn font_for_px(&mut self, px: i32) -> HFONT {
        let size = px.clamp(8, 72);
        if let Some(&f) = self.fonts.get(&size) {
            return f;
        }
        let face = to_wide("Segoe UI");
        let hfont = unsafe {
            CreateFontW(
                -size,
                0,
                0,
                0,
                FW_BOLD as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                ANTIALIASED_QUALITY as u32, // Pure grayscale AA -> exact alpha coverage mask!
                (DEFAULT_PITCH | FF_SWISS) as u32,
                face.as_ptr(),
            )
        };
        self.fonts.insert(size, hfont);
        hfont
    }

    fn measure_text(&mut self, text: &str, font_px: i32) -> (i32, i32) {
        let _ = self.ensure_text_dib(64, 64);
        let hfont = self.font_for_px(font_px);
        let Some(tdib) = &self.text_dib else {
            return (text.len() as i32 * font_px / 2, font_px);
        };
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut sz = SIZE { cx: 0, cy: 0 };
        unsafe {
            let old = SelectObject(tdib.hdc, hfont);
            GetTextExtentPoint32W(tdib.hdc, wide.as_ptr(), wide.len() as i32, &mut sz);
            SelectObject(tdib.hdc, old);
        }
        (sz.cx.max(1), sz.cy.max(1))
    }

    /// Renders grayscale anti-aliased text with optional 1px dark drop shadow directly onto `main_dib`
    /// with proper premultiplied alpha compositing.
    fn draw_text_at(
        &mut self,
        text: &str,
        x: i32,
        y: i32,
        font_px: i32,
        rgba: [f64; 4],
        shadow: bool,
    ) {
        if text.is_empty() || rgba[3] <= 0.0 {
            return;
        }
        let (tw, th) = self.measure_text(text, font_px);
        let box_w = tw + 6;
        let box_h = th + 4;
        if self.ensure_text_dib(box_w, box_h).is_err() {
            return;
        }
        let hfont = self.font_for_px(font_px);
        let wide: Vec<u16> = text.encode_utf16().collect();

        // Render white-on-black into only the small (box_w x box_h) top-left region of text_dib
        let (td_w, td_h) = {
            let td = self.text_dib.as_mut().unwrap();
            let stride = td.width as usize;
            let td_height = td.height as usize;
            let px = td.pixels_mut();
            let cw = (box_w as usize).min(stride);
            let ch = (box_h as usize).min(td_height);
            for row in 0..ch {
                let start = row * stride;
                px[start..start + cw].fill(0);
            }
            unsafe {
                let old = SelectObject(td.hdc, hfont);
                SetBkMode(td.hdc, TRANSPARENT as i32);
                SetTextColor(td.hdc, 0x00FF_FFFF); // Pure white
                let mut rc = RECT {
                    left: 1,
                    top: 1,
                    right: box_w,
                    bottom: box_h,
                };
                DrawTextW(
                    td.hdc,
                    wide.as_ptr(),
                    wide.len() as i32,
                    &mut rc,
                    DT_LEFT | DT_TOP | DT_SINGLELINE | DT_NOPREFIX,
                );
                SelectObject(td.hdc, old);
            }
            (td.width, td.height)
        };

        let Some(main) = self.main_dib.as_mut() else {
            return;
        };
        let Some(td) = self.text_dib.as_ref() else {
            return;
        };

        let cw = box_w.min(td_w);
        let ch = box_h.min(td_h);
        let mw = main.width;
        let mh = main.height;
        let m_px = main.pixels_mut();
        let t_px = td.pixels();

        let fg_r = (rgba[0].clamp(0.0, 1.0) * 255.0).round() as u32;
        let fg_g = (rgba[1].clamp(0.0, 1.0) * 255.0).round() as u32;
        let fg_b = (rgba[2].clamp(0.0, 1.0) * 255.0).round() as u32;
        let fg_a = (rgba[3].clamp(0.0, 1.0) * 255.0).round() as u32;

        // Pass 1: Drop shadow (+1, +1)
        if shadow {
            for sy in 0..ch {
                let dy = y + sy; // +1 offset cancels the 1px padding in DrawTextW
                if dy < 0 || dy >= mh {
                    continue;
                }
                let src_row = (sy as usize) * (td_w as usize);
                let dst_row = (dy as usize) * (mw as usize);
                for sx in 0..cw {
                    let dx = x + sx;
                    if dx < 0 || dx >= mw {
                        continue;
                    }
                    let cov = (t_px[src_row + sx as usize] >> 8) & 0xFF;
                    if cov == 0 {
                        continue;
                    }
                    let sa = (cov * 217 + 127) / 255; // 0.85 * cov
                    let idx = dst_row + dx as usize;
                    m_px[idx] = blend_pm_over(m_px[idx], 0, 0, 0, sa);
                }
            }
        }

        // Pass 2: Foreground glyph
        for sy in 0..ch {
            let dy = y + sy - 1;
            if dy < 0 || dy >= mh {
                continue;
            }
            let src_row = (sy as usize) * (td_w as usize);
            let dst_row = (dy as usize) * (mw as usize);
            for sx in 0..cw {
                let dx = x + sx - 1;
                if dx < 0 || dx >= mw {
                    continue;
                }
                let cov = (t_px[src_row + sx as usize] >> 8) & 0xFF;
                if cov == 0 {
                    continue;
                }
                let sa = (fg_a * cov + 127) / 255;
                if sa == 0 {
                    continue;
                }
                let sr = (fg_r * sa + 127) / 255;
                let sg = (fg_g * sa + 127) / 255;
                let sb = (fg_b * sa + 127) / 255;
                let idx = dst_row + dx as usize;
                m_px[idx] = blend_pm_over(m_px[idx], sr, sg, sb, sa);
            }
        }
    }

    fn draw_centered_text(
        &mut self,
        text: &str,
        cx: f64,
        cy: f64,
        font_px: i32,
        rgba: [f64; 4],
        shadow: bool,
    ) {
        let (tw, th) = self.measure_text(text, font_px);
        let x = (cx - tw as f64 * 0.5).round() as i32;
        let y = (cy - th as f64 * 0.5).round() as i32;
        self.draw_text_at(text, x, y, font_px, rgba, shadow);
    }

    fn render_grid(
        &mut self,
        hwnd: HWND,
        state: &GridOverlayState,
        style: &StyleConfig,
    ) -> Result<()> {
        self.stop_free_tracking(hwnd);
        let x0 = state.monitor_rect.x.round() as i32;
        let y0 = state.monitor_rect.y.round() as i32;
        let w = state.monitor_rect.width.round().max(1.0) as i32;
        let h = state.monitor_rect.height.round().max(1.0) as i32;

        let cols = state.col_labels.len();
        let rows = state.row_labels.len();
        if cols == 0 || rows == 0 {
            bail!("Empty grid dimensions");
        }

        let cell_w = w as f64 / cols as f64;
        let cell_h = h as f64 / rows as f64;
        let is_subgrid = matches!(state.stage, GridStage::Subgrid { .. });
        let selected_col = match state.stage {
            GridStage::Main { selected_col } => selected_col,
            GridStage::Subgrid { col, .. } => Some(col),
        };

        // Estimate monitor DPI scale factor relative to 1080p for crisp badge scaling
        let dpi_scale = (h as f64 / 1080.0).clamp(0.85, 2.5);

        {
            let dib = self.ensure_main_dib(w, h)?;
            dib.clear();

            // 1. Backdrop fill
            fill_rect(dib, 0, 0, w, h, style.bg_rgba);

            // 2. Highlight selected column in Main stage
            if !is_subgrid {
                if let Some(sc) = selected_col {
                    let rx = (sc as f64 * cell_w).round() as i32;
                    let rw = (((sc + 1) as f64 * cell_w).round() as i32) - rx;
                    fill_rect(dib, rx, 0, rw, h, style.highlight_rgba);
                }
            }

            // 3. Main grid lines
            let mut gl = style.grid_line_rgba;
            if is_subgrid {
                gl[3] *= 0.45;
            }
            for c in 1..cols {
                let lx = (c as f64 * cell_w).round() as i32;
                fill_rect(dib, lx, 0, 1, h, gl);
            }
            for r in 1..rows {
                let ly = (r as f64 * cell_h).round() as i32;
                fill_rect(dib, 0, ly, w, 1, gl);
            }
        }

        // 4. Main cell labels
        let main_font = (cell_h * 0.58)
            .min(cell_w * 0.24)
            .min(22.0 * dpi_scale)
            .max(11.0)
            .round() as i32;

        for c in 0..cols {
            let col_active = !is_subgrid && (selected_col.is_none() || selected_col == Some(c));
            let color = if col_active {
                style.text_rgba
            } else {
                style.dimmed_text_rgba
            };
            for r in 0..rows {
                if let GridStage::Subgrid { col, row, .. } = state.stage {
                    if c == col && r == row {
                        continue;
                    }
                }
                let label = format!("{}{}", state.col_labels[c], state.row_labels[r]);
                let cx = (c as f64 + 0.5) * cell_w;
                let cy = (r as f64 + 0.5) * cell_h;
                self.draw_centered_text(&label, cx, cy, main_font, color, col_active);
            }
        }

        // 5. Subgrid inside selected cell (Step 2)
        if let GridStage::Subgrid { col, row, .. } = state.stage {
            let cx0 = col as f64 * cell_w;
            let cy0 = row as f64 * cell_h;
            let ix0 = cx0.round() as i32;
            let iy0 = cy0.round() as i32;
            let icw = ((col + 1) as f64 * cell_w).round() as i32 - ix0;
            let ich = ((row + 1) as f64 * cell_h).round() as i32 - iy0;

            let s_cols = state.subgrid_cols.max(1);
            let s_rows = state.subgrid_rows.max(1);
            let sub_w = cell_w / s_cols as f64;
            let sub_h = cell_h / s_rows as f64;

            {
                let dib = self.main_dib.as_mut().unwrap();
                // Stronger dark backing for crisp readability
                fill_rect(dib, ix0, iy0, icw, ich, [0.05, 0.10, 0.20, 0.84]);

                // Internal subgrid lines
                let mut sl = style.subgrid_line_rgba;
                sl[3] *= 0.65;
                for sc in 1..s_cols {
                    let sx = (cx0 + sc as f64 * sub_w).round() as i32;
                    fill_rect(dib, sx, iy0, 1, ich, sl);
                }
                for sr in 1..s_rows {
                    let sy = (cy0 + sr as f64 * sub_h).round() as i32;
                    fill_rect(dib, ix0, sy, icw, 1, sl);
                }

                // Bright 2px border around selected cell
                let border = [
                    style.subgrid_line_rgba[0],
                    style.subgrid_line_rgba[1],
                    style.subgrid_line_rgba[2],
                    0.95,
                ];
                stroke_rect(dib, ix0, iy0, icw, ich, 2, border);
            }

            // Subgrid labels
            let sub_font = (sub_h * 0.80)
                .min(sub_w * 0.72)
                .min(18.0 * dpi_scale)
                .max(9.0)
                .round() as i32;

            for (idx, lbl) in state.subgrid_labels.iter().enumerate() {
                let sc = idx % s_cols;
                let sr = idx / s_cols;
                if sr >= s_rows {
                    break;
                }
                let tx = cx0 + (sc as f64 + 0.5) * sub_w;
                let ty = cy0 + (sr as f64 + 0.5) * sub_h;
                self.draw_centered_text(lbl, tx, ty, sub_font, [1.0, 1.0, 1.0, 1.0], true);
            }
        }

        // 6. Action badge centered at top (or bottom if selected Step-1 cell is close to it)
        let selected_cell = match state.stage {
            GridStage::Subgrid { col, row, .. } => Some(Rect::new(
                col as f64 * cell_w,
                row as f64 * cell_h,
                cell_w,
                cell_h,
            )),
            GridStage::Main { .. } => None,
        };
        self.draw_action_badge(w, h, state.action, is_subgrid, dpi_scale, selected_cell);

        let dib = self.main_dib.as_ref().unwrap();
        present_layered(hwnd, x0, y0, dib)
    }

    fn draw_action_badge(
        &mut self,
        surface_w: i32,
        surface_h: i32,
        action: GridAction,
        is_subgrid: bool,
        scale: f64,
        selected_cell: Option<Rect>,
    ) {
        let (action_text, border_col) = match action {
            GridAction::LeftClick => ("LEFT CLICK", [0.25, 0.62, 1.0, 0.92]),
            GridAction::RightClick => ("RIGHT CLICK", [0.95, 0.35, 0.35, 0.92]),
            GridAction::MiddleClick => ("MIDDLE CLICK", [0.85, 0.65, 0.20, 0.92]),
            GridAction::MoveOnly => ("MOVE ONLY", [0.68, 0.45, 0.95, 0.92]),
        };

        let step_hint = if is_subgrid {
            "Subgrid key: Click  •  Space: Center  •  Shift: Right  •  Alt: Middle"
        } else {
            "Col + Row  •  1:Left 2:Right 3:Middle  •  Tab: Monitor  •  Esc: Cancel"
        };
        let badge = format!("UziMouse  [{action_text}]  •  {step_hint}");

        let font_px = (14.0 * scale).round().clamp(12.0, 28.0) as i32;
        let (tw, th) = self.measure_text(&badge, font_px);
        let pad_x = (14.0 * scale).round() as i32;
        let pad_y = (7.0 * scale).round() as i32;
        let box_w = tw + pad_x * 2;
        let box_h = th + pad_y * 2;
        let edge_margin = (14.0 * scale).round() as i32;
        let bx = (surface_w - box_w) / 2;
        let top_bar = Rect::new(bx as f64, edge_margin as f64, box_w as f64, box_h as f64);
        let dock = match selected_cell {
            Some(cell) => BarDock::for_target_rect(
                top_bar,
                cell,
                BAR_GRID_DODGE_PAD_X * scale,
                BAR_GRID_DODGE_PAD_Y * scale,
            ),
            None => BarDock::Top,
        };
        let by = match dock {
            BarDock::Top => edge_margin,
            BarDock::Bottom => (surface_h - box_h - edge_margin).max(edge_margin),
        };
        let radius = (8.0 * scale).round() as i32;
        let border_w = (1.5 * scale).round().max(1.0) as i32;

        if let Some(dib) = self.main_dib.as_mut() {
            fill_rounded_rect(dib, bx, by, box_w, box_h, radius, [0.05, 0.07, 0.12, 0.88]);
            stroke_rounded_rect(dib, bx, by, box_w, box_h, radius, border_w, border_col);
        }

        self.draw_text_at(
            &badge,
            bx + pad_x,
            by + pad_y,
            font_px,
            [1.0, 1.0, 1.0, 0.96],
            false,
        );
    }

    fn render_free(&mut self, hwnd: HWND, state: &FreeOverlayState) -> Result<()> {
        let layout = query_monitors().unwrap_or_else(|_| DesktopLayout::fallback());
        let ptr = query_cursor_pos().unwrap_or(Point { x: 0.0, y: 0.0 });
        let mon_idx = layout.monitor_for_point(ptr);
        let mon = layout
            .get(mon_idx)
            .cloned()
            .unwrap_or_else(|| DesktopLayout::fallback().monitors.remove(0));

        // Match Grid's action badge scale, typography, padding, border, and top offset identically
        let scale = (mon.rect.height / 1080.0).clamp(0.85, 2.5);
        let speed_px = state.base_speed_px_per_sec.round() as i32;
        let speed_tag = match state.speed_mode.as_str() {
            "fast" => " [FAST]",
            "slow" => " [PRECISE]",
            _ => "",
        };
        let drag_tag = if state.dragging { " [DRAGGING]" } else { "" };
        let text = format!(
            "UziMouse  [{speed_px} px/s]{speed_tag}{drag_tag}  •  Arrows: Move  •  [/]: Speed  •  Space: Click/Drag  •  R/M: Click  •  Esc: Exit"
        );

        let font_px = (14.0 * scale).round().clamp(12.0, 28.0) as i32;
        let (tw, th) = self.measure_text(&text, font_px);
        let pad_x = (14.0 * scale).round() as i32;
        let pad_y = (7.0 * scale).round() as i32;
        let box_w = tw + pad_x * 2;
        let box_h = th + pad_y * 2;
        let radius = (8.0 * scale).round() as i32;
        let border_w = (1.5 * scale).round().max(1.0) as i32;

        let border_col = if state.dragging {
            [1.0, 0.63, 0.16, 0.95]
        } else {
            [0.25, 0.62, 1.0, 0.92]
        };

        {
            let dib = self.ensure_main_dib(box_w, box_h)?;
            dib.clear();
            fill_rounded_rect(dib, 0, 0, box_w, box_h, radius, [0.05, 0.07, 0.12, 0.88]);
            stroke_rounded_rect(dib, 0, 0, box_w, box_h, radius, border_w, border_col);
        }

        self.draw_text_at(
            &text,
            pad_x,
            pad_y,
            font_px,
            [1.0, 1.0, 1.0, 0.96],
            false,
        );

        let edge_margin = (14.0 * scale).round();
        let top_bar = Rect::new(
            (mon.rect.width - box_w as f64) * 0.5,
            edge_margin,
            box_w as f64,
            box_h as f64,
        );
        let prev_dock = match &self.free_cache {
            Some(cache) if cache.monitor_index == mon.index => cache.dock,
            _ => BarDock::Top,
        };
        let local_ptr = Point {
            x: ptr.x - mon.rect.x,
            y: ptr.y - mon.rect.y,
        };
        let dock = BarDock::for_pointer(
            prev_dock,
            top_bar,
            local_ptr,
            BAR_FREE_ENTER_PAD_X * scale,
            BAR_FREE_ENTER_PAD_Y * scale,
            BAR_FREE_LEAVE_PAD_X * scale,
            BAR_FREE_LEAVE_PAD_Y * scale,
        );

        let px = (mon.rect.x + (mon.rect.width - box_w as f64) * 0.5).round() as i32;
        let local_y = match dock {
            BarDock::Top => edge_margin,
            BarDock::Bottom => (mon.rect.height - box_h as f64 - edge_margin).max(edge_margin),
        };
        let py = (mon.rect.y + local_y).round() as i32;
        let dib = self.main_dib.as_ref().unwrap();
        present_layered(hwnd, px, py, dib)?;

        self.free_cache = Some(FreeOverlayCache {
            state: state.clone(),
            monitor_index: mon.index,
            monitor_rect: mon.rect,
            scale,
            box_w,
            box_h,
            dock,
            last_pos: (px, py),
        });
        self.start_free_tracking(hwnd);
        Ok(())
    }

    fn tick_free_position(&mut self, hwnd: HWND) {
        let Some(cache) = self.free_cache.as_ref() else {
            return;
        };
        let Ok(ptr) = query_cursor_pos() else {
            return;
        };

        let (mon_index, mon_rect, scale, monitor_changed) = if cache.monitor_rect.contains(ptr) {
            (cache.monitor_index, cache.monitor_rect, cache.scale, false)
        } else {
            let layout = query_monitors().unwrap_or_else(|_| DesktopLayout::fallback());
            let mon_idx = layout.monitor_for_point(ptr);
            let mon = layout
                .get(mon_idx)
                .cloned()
                .unwrap_or_else(|| DesktopLayout::fallback().monitors.remove(0));
            let new_scale = (mon.rect.height / 1080.0).clamp(0.85, 2.5);
            let changed = mon.index != cache.monitor_index;
            if changed && (new_scale - cache.scale).abs() > 0.01 {
                let state = cache.state.clone();
                let _ = self.render_free(hwnd, &state);
                return;
            }
            (mon.index, mon.rect, new_scale, changed)
        };

        let cache = self.free_cache.as_mut().unwrap();
        let current_dock = if monitor_changed {
            BarDock::Top
        } else {
            cache.dock
        };
        let edge_margin = (14.0 * scale).round();
        let top_bar = Rect::new(
            (mon_rect.width - cache.box_w as f64) * 0.5,
            edge_margin,
            cache.box_w as f64,
            cache.box_h as f64,
        );
        let local_ptr = Point {
            x: ptr.x - mon_rect.x,
            y: ptr.y - mon_rect.y,
        };
        let next_dock = BarDock::for_pointer(
            current_dock,
            top_bar,
            local_ptr,
            BAR_FREE_ENTER_PAD_X * scale,
            BAR_FREE_ENTER_PAD_Y * scale,
            BAR_FREE_LEAVE_PAD_X * scale,
            BAR_FREE_LEAVE_PAD_Y * scale,
        );

        let px = (mon_rect.x + (mon_rect.width - cache.box_w as f64) * 0.5).round() as i32;
        let local_y = match next_dock {
            BarDock::Top => edge_margin,
            BarDock::Bottom => (mon_rect.height - cache.box_h as f64 - edge_margin).max(edge_margin),
        };
        let py = (mon_rect.y + local_y).round() as i32;

        cache.monitor_index = mon_index;
        cache.monitor_rect = mon_rect;
        cache.scale = scale;
        cache.dock = next_dock;

        if (px, py) != cache.last_pos {
            cache.last_pos = (px, py);
            unsafe {
                SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    px,
                    py,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOSIZE,
                );
            }
        }
    }
}

impl Drop for OverlayRenderer {
    fn drop(&mut self) {
        unsafe {
            for (_, hfont) in self.fonts.drain() {
                if !hfont.is_null() {
                    DeleteObject(hfont);
                }
            }
        }
    }
}

fn present_layered(hwnd: HWND, x: i32, y: i32, dib: &DibSurface) -> Result<()> {
    unsafe {
        let pt_dst = POINT { x, y };
        let size = SIZE {
            cx: dib.width,
            cy: dib.height,
        };
        let pt_src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };

        let ok = UpdateLayeredWindow(
            hwnd,
            ptr::null_mut(),
            &pt_dst,
            &size,
            dib.hdc,
            &pt_src,
            0,
            &blend,
            ULW_ALPHA,
        );
        if ok == 0 {
            let err = std::io::Error::last_os_error();
            warn!("UpdateLayeredWindow failed: {err}");
            bail!("UpdateLayeredWindow failed: {err}");
        }

        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE,
        );
    }
    Ok(())
}

#[inline]
fn rgba_to_pm(rgba: [f64; 4]) -> (u32, u32, u32, u32) {
    let a = (rgba[3].clamp(0.0, 1.0) * 255.0).round() as u32;
    let r = (rgba[0].clamp(0.0, 1.0) * a as f64).round() as u32;
    let g = (rgba[1].clamp(0.0, 1.0) * a as f64).round() as u32;
    let b = (rgba[2].clamp(0.0, 1.0) * a as f64).round() as u32;
    (r, g, b, a)
}

/// Porter-Duff `SRC_OVER` for premultiplied BGRA pixels (`0xAARRGGBB`).
#[inline]
fn blend_pm_over(dst: u32, sr: u32, sg: u32, sb: u32, sa: u32) -> u32 {
    if sa == 255 || dst == 0 {
        return (sa << 24) | (sr << 16) | (sg << 8) | sb;
    }
    if sa == 0 {
        return dst;
    }
    let da = (dst >> 24) & 0xFF;
    let dr = (dst >> 16) & 0xFF;
    let dg = (dst >> 8) & 0xFF;
    let db = dst & 0xFF;
    let inv = 255 - sa;
    let oa = (sa + (da * inv + 127) / 255).min(255);
    let or = (sr + (dr * inv + 127) / 255).min(255);
    let og = (sg + (dg * inv + 127) / 255).min(255);
    let ob = (sb + (db * inv + 127) / 255).min(255);
    (oa << 24) | (or << 16) | (og << 8) | ob
}

fn fill_rect(dib: &mut DibSurface, x: i32, y: i32, w: i32, h: i32, rgba: [f64; 4]) {
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(dib.width);
    let y1 = (y + h).min(dib.height);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let (sr, sg, sb, sa) = rgba_to_pm(rgba);
    if sa == 0 {
        return;
    }
    let stride = dib.width as usize;
    let px = dib.pixels_mut();
    for py in y0..y1 {
        let row = (py as usize) * stride;
        for px_i in x0..x1 {
            let idx = row + px_i as usize;
            px[idx] = blend_pm_over(px[idx], sr, sg, sb, sa);
        }
    }
}

fn stroke_rect(dib: &mut DibSurface, x: i32, y: i32, w: i32, h: i32, thick: i32, rgba: [f64; 4]) {
    let t = thick.max(1);
    fill_rect(dib, x, y, w, t, rgba);
    fill_rect(dib, x, y + h - t, w, t, rgba);
    fill_rect(dib, x, y + t, t, (h - 2 * t).max(0), rgba);
    fill_rect(dib, x + w - t, y + t, t, (h - 2 * t).max(0), rgba);
}

fn in_rounded_rect(lx: f64, ly: f64, w: f64, h: f64, r: f64) -> bool {
    if lx < 0.0 || ly < 0.0 || lx >= w || ly >= h {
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

fn fill_rounded_rect(
    dib: &mut DibSurface,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    radius: i32,
    rgba: [f64; 4],
) {
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(dib.width);
    let y1 = (y + h).min(dib.height);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let (sr, sg, sb, sa) = rgba_to_pm(rgba);
    if sa == 0 {
        return;
    }
    let r = (radius as f64).min(w as f64 * 0.5).min(h as f64 * 0.5);
    let wf = w as f64;
    let hf = h as f64;
    let stride = dib.width as usize;
    let px = dib.pixels_mut();
    for py in y0..y1 {
        let ly = (py - y) as f64 + 0.5;
        let row = (py as usize) * stride;
        for px_i in x0..x1 {
            let lx = (px_i - x) as f64 + 0.5;
            if in_rounded_rect(lx, ly, wf, hf, r) {
                let idx = row + px_i as usize;
                px[idx] = blend_pm_over(px[idx], sr, sg, sb, sa);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_rounded_rect(
    dib: &mut DibSurface,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    radius: i32,
    thick: i32,
    rgba: [f64; 4],
) {
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(dib.width);
    let y1 = (y + h).min(dib.height);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let (sr, sg, sb, sa) = rgba_to_pm(rgba);
    if sa == 0 {
        return;
    }
    let t = thick.max(1) as f64;
    let r_out = (radius as f64).min(w as f64 * 0.5).min(h as f64 * 0.5);
    let r_in = (r_out - t).max(0.0);
    let wf = w as f64;
    let hf = h as f64;
    let inner_w = (wf - 2.0 * t).max(0.0);
    let inner_h = (hf - 2.0 * t).max(0.0);
    let stride = dib.width as usize;
    let px = dib.pixels_mut();
    for py in y0..y1 {
        let ly = (py - y) as f64 + 0.5;
        let row = (py as usize) * stride;
        for px_i in x0..x1 {
            let lx = (px_i - x) as f64 + 0.5;
            if in_rounded_rect(lx, ly, wf, hf, r_out)
                && !in_rounded_rect(lx - t, ly - t, inner_w, inner_h, r_in)
            {
                let idx = row + px_i as usize;
                px[idx] = blend_pm_over(px[idx], sr, sg, sb, sa);
            }
        }
    }
}
