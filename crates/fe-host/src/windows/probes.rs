//! Win32 probes used by the pause rules.

use std::ffi::c_void;

use fe_core::MonitorInfo;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, OpenInputDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS,
    DESKTOP_SWITCHDESKTOP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible,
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

/// True when the foreground window completely covers `monitor`.
/// Desktop, shell, minimized and RustPaper windows never count as fullscreen
/// apps. The caller only passes the monitor this probe is for, so a
/// fullscreen app on another monitor does not pause this one.
pub fn fullscreen_on_monitor(monitor: &MonitorInfo, own_hwnd: HWND) -> bool {
    // SAFETY: all calls are read-only queries on handles returned by Windows.
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() || fg == own_hwnd || is_own_process_window(fg) {
            return false;
        }
        if !IsWindowVisible(fg).as_bool() || IsIconic(fg).as_bool() {
            return false;
        }
        let class = class_name(fg);
        if is_desktop_class(&class) {
            return false;
        }
        // Cloaked UWP windows / virtual-desktop windows are not on screen.
        let mut cloaked: u32 = 0;
        let cloaked_res = DwmGetWindowAttribute(
            fg,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut c_void,
            std::mem::size_of::<u32>() as u32,
        );
        if cloaked_res.is_ok() && cloaked != 0 {
            return false;
        }
        let mut rect = RECT::default();
        if GetWindowRect(fg, &mut rect).is_err() {
            return false;
        }
        let tolerance = 2i32;
        let mx1 = monitor.x;
        let my1 = monitor.y;
        let mx2 = monitor.x.saturating_add(monitor.width as i32);
        let my2 = monitor.y.saturating_add(monitor.height as i32);
        rect.left <= mx1 + tolerance
            && rect.top <= my1 + tolerance
            && rect.right >= mx2 - tolerance
            && rect.bottom >= my2 - tolerance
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
