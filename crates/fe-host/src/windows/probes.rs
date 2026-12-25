//! Win32 probes used by the pause rules, per-app rules and power options.

use std::ffi::c_void;

use fe_core::{ForegroundApp, MonitorInfo};
use windows::core::PWSTR;
use windows::Win32::Foundation::{BOOL, CloseHandle, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, OpenInputDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS,
    DESKTOP_SWITCHDESKTOP,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
};

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 96];
    // SAFETY: valid handle or null; GetClassNameW writes at most buf.len() units.
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len > 0 {
        String::from_utf16_lossy(&buf[..len as usize])
    } else {
        String::new()
    }
}

fn is_desktop_class(class: &str) -> bool {
    matches!(
        class,
        "Progman"
            | "WorkerW"
            | "SHELLDLL_DefView"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "SysListView32"
    ) || class.starts_with("RustPaper")
}

/// True when `hwnd` belongs to this process (the UI window, a host window or
/// any other RustPaper window must never pause wallpapers).
fn is_own_process_window(hwnd: HWND) -> bool {
    let mut pid = 0u32;
    // SAFETY: plain out-parameter query; a null out-pointer is allowed too.
    let thread = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    thread != 0 && pid == std::process::id()
}

/// True for cloaked windows (UWP apps on another virtual desktop, suspended
/// store apps) which are not actually on screen.
unsafe fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    let result = DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED,
        &mut cloaked as *mut u32 as *mut c_void,
        std::mem::size_of::<u32>() as u32,
    );
    result.is_ok() && cloaked != 0
}

/// True when `hwnd`'s window rectangle covers the given screen rectangle
/// (within a two-pixel tolerance for drop shadows and rounding).
unsafe fn rect_covers(hwnd: HWND, mx1: i32, my1: i32, mx2: i32, my2: i32) -> bool {
    let mut rect = RECT::default();
    if GetWindowRect(hwnd, &mut rect).is_err() {
        return false;
    }
    let tolerance = 2i32;
    rect.left <= mx1.saturating_add(tolerance)
        && rect.top <= my1.saturating_add(tolerance)
        && rect.right >= mx2.saturating_sub(tolerance)
        && rect.bottom >= my2.saturating_sub(tolerance)
}

/// True when a normal window would pause wallpapers for this `hwnd`: visible,
/// not minimized, not cloaked, not a desktop/shell window and not ours.
unsafe fn is_candidate_window(hwnd: HWND) -> bool {
    if is_own_process_window(hwnd) {
        return false;
    }
    if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
        return false;
    }
    if is_cloaked(hwnd) {
        return false;
    }
    !is_desktop_class(&class_name(hwnd))
}

/// True when the foreground window completely covers `monitor`.
/// Desktop, shell, minimized and RustPaper windows never count as fullscreen
/// apps. The caller only passes the monitor this probe is for, so a
/// fullscreen app on another monitor does not pause this one.
pub fn fullscreen_on_monitor(monitor: &MonitorInfo, own_hwnd: HWND) -> bool {
    // SAFETY: all calls are read-only queries on handles returned by Windows.
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() || fg == own_hwnd || !is_candidate_window(fg) {
            return false;
        }
        let mx1 = monitor.x;
        let my1 = monitor.y;
        let mx2 = monitor.x.saturating_add(monitor.width as i32);
        let my2 = monitor.y.saturating_add(monitor.height as i32);
        rect_covers(fg, mx1, my1, mx2, my2)
    }
}

struct CoverCtx {
    mx1: i32,
    my1: i32,
    mx2: i32,
    my2: i32,
    covered: bool,
}

/// True when any visible, non-minimized, non-shell top-level window covers
/// `monitor`. Used for the opt-in `performance.pause_on_covered` rule, so a
/// maximized or large normal window pauses this monitor's wallpaper.
pub fn covered_by_window(monitor: &MonitorInfo) -> bool {
    let mut ctx = CoverCtx {
        mx1: monitor.x,
        my1: monitor.y,
        mx2: monitor.x.saturating_add(monitor.width as i32),
        my2: monitor.y.saturating_add(monitor.height as i32),
        covered: false,
    };
    // SAFETY: the callback only writes to the CoverCtx passed through lparam,
    // which outlives this synchronous EnumWindows call.
    unsafe {
        let _ = EnumWindows(
            Some(covered_window_proc),
            LPARAM(&mut ctx as *mut CoverCtx as isize),
        );
    }
    ctx.covered
}

unsafe extern "system" fn covered_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &mut *(lparam.0 as *mut CoverCtx);
    if ctx.covered {
        return BOOL(0);
    }
    if is_candidate_window(hwnd) && rect_covers(hwnd, ctx.mx1, ctx.my1, ctx.mx2, ctx.my2) {
        ctx.covered = true;
        return BOOL(0);
    }
    BOOL(1)
}

/// Process image name (full path when available, empty when the process
/// cannot be opened, for example a protected system process).
unsafe fn process_image_name(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
        return String::new();
    };
    let mut buf = [0u16; 1024];
    let mut size = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(
        handle,
        PROCESS_NAME_FORMAT(0),
        PWSTR(buf.as_mut_ptr()),
        &mut size,
    )
    .is_ok();
    let _ = CloseHandle(handle);
    if ok && size > 0 {
        String::from_utf16_lossy(&buf[..(size as usize).min(buf.len())])
    } else {
        String::new()
    }
}

/// Window title text, capped at 1023 UTF-16 units.
unsafe fn window_title(hwnd: HWND) -> String {
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return String::new();
    }
    let cap = (len as usize).saturating_add(1).min(1024);
    let mut buf = vec![0u16; cap];
    let written = GetWindowTextW(hwnd, &mut buf);
    if written > 0 {
        String::from_utf16_lossy(&buf[..written as usize])
    } else {
        String::new()
    }
}

/// The foreground application (process image path and window title) for the
/// per-app rules. `None` only when there is no foreground window at all (for
/// example while the desktop is locked).
pub fn foreground_app() -> Option<ForegroundApp> {
    // SAFETY: read-only queries on handles returned by Windows.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        Some(ForegroundApp::new(
            process_image_name(pid),
            window_title(hwnd),
        ))
    }
}

/// True when the input desktop cannot be opened, which happens while the
/// workstation is locked or on the secure desktop.
pub fn session_locked() -> bool {
    // SAFETY: OpenInputDesktop returns a desktop handle or an error; handles
    // we receive are closed again.
    unsafe {
        match OpenInputDesktop(
            DESKTOP_CONTROL_FLAGS(0),
            false,
            DESKTOP_ACCESS_FLAGS(DESKTOP_SWITCHDESKTOP.0),
        ) {
            Ok(desktop) => {
                let _ = CloseDesktop(desktop);
                false
            }
            Err(_) => true,
        }
    }
}

/// True only when Windows reports battery power. Unknown (255) means AC.
pub fn on_battery() -> bool {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: plain out-structure query.
    let ok = unsafe { GetSystemPowerStatus(&mut status) }.is_ok();
    ok && status.ACLineStatus == 0
}

/// Seconds since the last keyboard or mouse input in this session. Uses the
/// wrapping subtraction of two millisecond tick counts, so it stays correct
/// across the 49-day tick wrap. `None` when Windows refuses the query.
pub fn seconds_since_last_input() -> Option<u32> {
    let mut info = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: plain out-structure query on a stack LASTINPUTINFO.
    let ok = unsafe { GetLastInputInfo(&mut info) }.as_bool();
    if !ok {
        return None;
    }
    // SAFETY: GetTickCount takes no arguments and cannot fail.
    let now = unsafe { GetTickCount() };
    Some(now.wrapping_sub(info.dwTime) / 1000)
}

/// True when the machine has had no keyboard or mouse input for at least
/// `threshold_secs` seconds. A failed probe returns `false`, so the host never
/// slows wallpapers down because a query failed.
pub fn machine_idle(threshold_secs: u32) -> bool {
    match seconds_since_last_input() {
        Some(elapsed) => elapsed >= threshold_secs,
        None => false,
    }
}
