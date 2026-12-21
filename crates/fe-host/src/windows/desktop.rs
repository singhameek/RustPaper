//! Desktop host window placement behind the icons.
//!
//! Discovery order:
//! 1. `WorkerW` behind the icon host (`SHELLDLL_DefView`) after asking Progman
//!    to spawn it with the undocumented `0x052C` message.
//! 2. `Progman` itself, when its client area covers the monitor.
//! 3. A bottom-most layered tool window covering the monitor (fallback for
//!    Windows 11 builds whose desktop hierarchy differs).
//!
//! One host window is created per monitor by its worker thread, and the
//! monitor's engine runs on that same thread so the window is always pumped
//! and resized on its owning thread.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use fe_core::MonitorInfo;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    BOOL, COLORREF, ERROR_CLASS_ALREADY_EXISTS, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT,
    WPARAM,
};
use windows::Win32::Graphics::Gdi::{ClientToScreen, HBRUSH};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, EnumWindows, FindWindowExW, FindWindowW, GetClassNameW,
    GetClientRect, GetParent, IsWindow, LoadCursorW, RegisterClassExW, SendMessageTimeoutW,
    SetLayeredWindowAttributes, SetWindowPos, ShowWindow, CS_HREDRAW, CS_VREDRAW, HWND_BOTTOM, HTTRANSPARENT,
    IDC_ARROW, LWA_ALPHA, SMTO_ABORTIFHUNG, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_SHOWNOACTIVATE,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_ERASEBKGND, WM_NCHITTEST, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN,
    WS_CLIPSIBLINGS, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
};

use crate::HostError;

#[allow(dead_code)]
pub const HOST_CLASS_NAME: &str = "RustPaperHostWindow";
const WND_CLASS: PCWSTR = w!("RustPaperHostWindow");
const WND_TITLE: PCWSTR = w!("RustPaper desktop host");
/// Undocumented Progman message that asks Explorer to create a WorkerW.
const WM_SPAWN_WORKERW: u32 = 0x052C;

static CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);
/// Serializes class registration when several monitor workers start at once.
static CLASS_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostMode {
    WorkerW,
    Progman,
    LayeredFallback,
}

/// A cheap, `Copy` snapshot of what a running engine needs to verify that its
/// host window is still attached to the desktop. Used by the monitor worker's
/// controller thread, which may not touch the window itself.
#[derive(Debug, Clone, Copy)]
pub struct DesktopCheck {
    hwnd: isize,
    parent: isize,
    /// WorkerW parents must never host `SHELLDLL_DefView` themselves: if
    /// Explorer moves the icon host into our parent, the wallpaper would end
    /// up in front of the icons and must be rebuilt elsewhere.
    workerw: bool,
}

impl DesktopCheck {
    /// True while the host window exists and is still a child of the desktop
    /// parent it was created for. Cheap enough to call every couple of seconds.
    pub fn alive(&self) -> bool {
        if self.hwnd == 0 {
            return false;
        }
        // SAFETY: IsWindow/GetParent/FindWindowExW accept any handle and do
        // not dereference user pointers.
        unsafe {
            let hwnd = HWND(self.hwnd as *mut c_void);
            if !IsWindow(hwnd).as_bool() {
                return false;
            }
            if self.parent != 0 {
                let parent = HWND(self.parent as *mut c_void);
                if !IsWindow(parent).as_bool() {
                    return false;
                }
                match GetParent(hwnd) {
                    Ok(actual) if actual == parent => {}
                    _ => return false,
                }
                if self.workerw
                    && FindWindowExW(Some(&parent), None, w!("SHELLDLL_DefView"), PCWSTR::null()).is_ok()
                {
                    return false;
                }
            }
        }
        true
    }
}

/// A host window covering one monitor, parented behind the desktop icons.
pub struct DesktopWindow {
    hwnd: HWND,
    parent: Option<HWND>,
    mode: HostMode,
}

// The window is created, used and destroyed on its worker thread. Raw handles
// are only ever passed to other threads as `isize` values for read-only
// Win32 validity queries.
impl DesktopWindow {
    pub fn hwnd(&self) -> isize {
        self.hwnd.0 as isize
    }

    #[allow(dead_code)]
    pub fn raw_hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn mode(&self) -> HostMode {
        self.mode
    }

    /// Snapshot for the controller thread to verify the window attachment.
    pub fn controller_check(&self) -> DesktopCheck {
        DesktopCheck {
            hwnd: self.hwnd(),
            parent: self.parent.map(|p| p.0 as isize).unwrap_or(0),
            workerw: self.mode == HostMode::WorkerW,
        }
    }

    pub fn is_valid(&self) -> bool {
        // SAFETY: IsWindow accepts any handle and does not dereference it.
        unsafe { IsWindow(self.hwnd).as_bool() }
    }

    /// True while the host window still exists and is attached to the desktop
    /// parent it was created for. Returns false after an Explorer restart or
    /// change in the desktop hierarchy, which triggers a rebuild.
    pub fn parent_is_current(&self) -> bool {
        self.controller_check().alive()
    }

    /// Creates the desktop host window for `monitor` on the calling thread.
    pub fn create(monitor: &MonitorInfo) -> Result<Self, HostError> {
        ensure_class_registered()?;
        let hinstance = module_instance()?;
        let width = monitor.width.max(1) as i32;
        let height = monitor.height.max(1) as i32;

        if let Some((parent, mode)) = discover_for_create(monitor) {
            let (x, y) = child_position_in_parent(parent, monitor);
            let style = WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN | WS_CLIPSIBLINGS;
            let ex_style = WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
            // SAFETY: class is registered, strings are static null-terminated
            // wide literals, and `parent` is a live desktop window.
            let created = unsafe {
                CreateWindowExW(
                    ex_style,
                    WND_CLASS,
                    WND_TITLE,
                    style,
                    x,
                    y,
                    width,
                    height,
                    Some(&parent),
                    None,
                    Some(&hinstance),
                    None,
                )
            };
            match created {
                Ok(hwnd) => {
                    // SAFETY: fresh valid HWND, shown without activation.
                    unsafe {
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            x,
                            y,
                            width,
                            height,
                            SWP_NOACTIVATE | SWP_SHOWWINDOW,
                        );
                        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    }
                    return Ok(Self {
                        hwnd,
                        parent: Some(parent),
                        mode,
                    });
                }
                Err(err) => {
                    log::warn!(
                        "could not parent host window to {:?} ({err}); using layered fallback",
                        mode
                    );
                }
            }
        }

        // Fallback: bottom-most layered tool popup on the monitor. Layered
        // windows can be composed by DWM beneath the desktop icons, and
        // WS_EX_TRANSPARENT keeps mouse input going to the desktop.
        let ex_style = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT;
        let style = WS_POPUP | WS_VISIBLE;
        // SAFETY: class is registered and strings are valid.
        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                WND_CLASS,
                WND_TITLE,
                style,
                monitor.x,
                monitor.y,
                width,
                height,
                None,
                None,
                Some(&hinstance),
                None,
            )
        }
        .map_err(|e| HostError::Platform(format!("CreateWindowExW failed: {e}")))?;

        // SAFETY: fresh valid HWND owned by this thread.
        unsafe {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
            let _ = SetWindowPos(
                hwnd,
                Some(&HWND_BOTTOM),
                monitor.x,
                monitor.y,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        Ok(Self {
            hwnd,
            parent: None,
            mode: HostMode::LayeredFallback,
        })
    }
}

impl Drop for DesktopWindow {
    fn drop(&mut self) {
        // SAFETY: destroying a window owned by the current thread.
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

fn module_instance() -> Result<HINSTANCE, HostError> {
    // SAFETY: null requests the handle of the current executable module.
    let module = unsafe { GetModuleHandleW(None) }
        .map_err(|e| HostError::Platform(format!("GetModuleHandleW failed: {e}")))?;
    Ok(HINSTANCE(module.0))
}

fn ensure_class_registered() -> Result<(), HostError> {
    if CLASS_REGISTERED.load(Ordering::Acquire) {
        return Ok(());
    }
    let _guard = CLASS_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if CLASS_REGISTERED.load(Ordering::Acquire) {
        return Ok(());
    }
    let hinstance = module_instance()?;
    // SAFETY: standard window class registration; constants are valid.
    unsafe {
        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(host_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: Default::default(),
            hCursor: cursor,
            hbrBackground: HBRUSH::default(),
            lpszMenuName: PCWSTR::null(),
            lpszClassName: WND_CLASS,
            hIconSm: Default::default(),
        };
        let atom = RegisterClassExW(&class);
        if atom != 0 {
            CLASS_REGISTERED.store(true, Ordering::Release);
            return Ok(());
        }
        let err = GetLastError();
        if err == ERROR_CLASS_ALREADY_EXISTS {
            // Another worker thread (or module instance) registered it first.
            CLASS_REGISTERED.store(true, Ordering::Release);
            return Ok(());
        }
        Err(HostError::Platform(format!(
            "RegisterClassExW failed: {}",
            windows::core::Error::from_win32()
        )))
    }
}

unsafe extern "system" fn host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        // Let mouse input fall through to the desktop icons / list view.
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Top-left corner of a parent's client area in screen coordinates and the
/// child offset for `monitor` inside it.
fn child_position_in_parent(parent: HWND, monitor: &MonitorInfo) -> (i32, i32) {
    // SAFETY: plain coordinate queries on a live HWND.
    unsafe {
        let mut origin = POINT { x: 0, y: 0 };
        let _ = ClientToScreen(parent, &mut origin);
        (
            monitor.x.saturating_sub(origin.x),
            monitor.y.saturating_sub(origin.y),
        )
    }
}

/// True when `parent`'s client area (in screen coordinates) covers `monitor`.
/// Child windows are clipped to the parent's client area, so a parent that
/// does not cover the monitor cannot host its wallpaper.
fn parent_covers_monitor(parent: HWND, monitor: &MonitorInfo) -> bool {
    // SAFETY: plain rectangle queries on a live HWND.
    unsafe {
        let mut client = RECT::default();
        if GetClientRect(parent, &mut client).is_err() {
            return false;
        }
        let mut top_left = POINT { x: client.left, y: client.top };
        let mut bottom_right = POINT { x: client.right, y: client.bottom };
        if !ClientToScreen(parent, &mut top_left).as_bool()
            || !ClientToScreen(parent, &mut bottom_right).as_bool()
        {
            return false;
        }
        let mx1 = monitor.x;
        let my1 = monitor.y;
        let mx2 = monitor.x.saturating_add(monitor.width as i32);
        let my2 = monitor.y.saturating_add(monitor.height as i32);
        top_left.x <= mx1 && top_left.y <= my1 && bottom_right.x >= mx2 && bottom_right.y >= my2
    }
}

/// Finds the parent for a new host window. Sends the WorkerW spawn message
/// once and gives Explorer a few short moments to create the WorkerW.
fn discover_for_create(monitor: &MonitorInfo) -> Option<(HWND, HostMode)> {
    // A child window is clipped to its parent's client area, so a parent that
    // does not cover the whole monitor cannot host its wallpaper (Progman, for
    // example, only covers the primary display).
    let target = discover_desktop_target(true)
        .filter(|(parent, _)| parent_covers_monitor(*parent, monitor));
    if target.as_ref().map(|(_, mode)| *mode) == Some(HostMode::WorkerW) {
        return target;
    }
    // Explorer may create the WorkerW asynchronously after 0x052C.
    for _ in 0..4 {
        std::thread::sleep(Duration::from_millis(50));
        if let Some((workerw, HostMode::WorkerW)) = discover_desktop_target(false) {
            if parent_covers_monitor(workerw, monitor) {
                return Some((workerw, HostMode::WorkerW));
            }
        }
    }
    target
}

/// Searches for the window that should own wallpaper child windows. When
/// `spawn_worker` is true it first asks Progman to create the wallpaper
/// WorkerW; the hot validation path never sends that message.
pub fn discover_desktop_target(spawn_worker: bool) -> Option<(HWND, HostMode)> {
    // SAFETY: all calls use static class names and valid handles returned by
    // the system; enumeration callbacks only touch the pointer we pass.
    unsafe {
        let progman = FindWindowW(w!("Progman"), PCWSTR::null()).ok();

        if spawn_worker {
            // Ask Explorer to split the desktop into SHELLDLL_DefView and a
            // WorkerW that sits behind the icons.
            if let Some(p) = progman {
                let _ = SendMessageTimeoutW(
                    p,
                    WM_SPAWN_WORKERW,
                    WPARAM(0),
                    LPARAM(0),
                    SMTO_ABORTIFHUNG,
                    1000,
                    None,
                );
            }
        }

        // Classic layout: a top-level window hosts SHELLDLL_DefView and a
        // sibling WorkerW directly after it is the wallpaper worker.
        let mut next_workerw: Option<HWND> = None;
        let _ = EnumWindows(
            Some(find_workerw_after_defview_proc),
            LPARAM(&mut next_workerw as *mut Option<HWND> as isize),
        );
        if let Some(w) = next_workerw {
            log::debug!("desktop target: WorkerW {:?} behind DefView", w);
            return Some((w, HostMode::WorkerW));
        }

        // Some Windows 11 builds keep SHELLDLL_DefView inside a WorkerW. In
        // that case pick any other top-level WorkerW without the icon host.
        let mut empty_workerw: Option<HWND> = None;
        let _ = EnumWindows(
            Some(find_empty_workerw_proc),
            LPARAM(&mut empty_workerw as *mut Option<HWND> as isize),
        );
        if let Some(w) = empty_workerw {
            log::debug!("desktop target: empty WorkerW {:?}", w);
            return Some((w, HostMode::WorkerW));
        }

        if let Some(p) = progman {
            log::debug!("desktop target: Progman fallback");
            return Some((p, HostMode::Progman));
        }
        None
    }
}

unsafe extern "system" fn find_workerw_after_defview_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let out = &mut *(lparam.0 as *mut Option<HWND>);
    if out.is_some() {
        return BOOL(0);
    }
    // Does this top-level window host the desktop icons?
    if FindWindowExW(Some(&hwnd), None, w!("SHELLDLL_DefView"), PCWSTR::null()).is_ok() {
        if let Ok(workerw) = FindWindowExW(None, Some(&hwnd), w!("WorkerW"), PCWSTR::null()) {
            *out = Some(workerw);
            return BOOL(0);
        }
    }
    BOOL(1)
}

unsafe extern "system" fn find_empty_workerw_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let out = &mut *(lparam.0 as *mut Option<HWND>);
    if out.is_some() {
        return BOOL(0);
    }
    let mut buf = [0u16; 64];
    let len = GetClassNameW(hwnd, &mut buf);
    if len > 0 {
        let class = String::from_utf16_lossy(&buf[..len as usize]);
        if class == "WorkerW"
            && FindWindowExW(Some(&hwnd), None, w!("SHELLDLL_DefView"), PCWSTR::null()).is_err()
            && FindWindowExW(Some(&hwnd), None, w!("SysListView32"), PCWSTR::null()).is_err()
        {
            *out = Some(hwnd);
            return BOOL(0);
        }
    }
    BOOL(1)
}

#[allow(dead_code)]
fn _keep_types(_: *mut c_void, _: WINDOW_STYLE, _: WINDOW_EX_STYLE) {}
