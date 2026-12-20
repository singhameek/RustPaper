//! Windows-only host implementation.

pub mod daemon;
pub mod desktop;
pub mod probes;

use std::ffi::c_void;
use std::mem::size_of;

use fe_core::MonitorInfo;
use windows::Win32::Foundation::{BOOL, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
};

/// Enumerates active monitors with `EnumDisplayMonitors`.
pub fn enumerate_monitors() -> Vec<MonitorInfo> {
    let mut monitors: Vec<MonitorInfo> = Vec::new();
    // SAFETY: the callback only writes to the Vec passed through `lparam`,
    // which outlives the synchronous EnumDisplayMonitors call.
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(monitor_enum_proc),
            LPARAM(&mut monitors as *mut Vec<MonitorInfo> as isize),
        );
    }
    monitors.sort_by_key(|m| (!m.is_primary, m.x, m.y));
    monitors
}

unsafe extern "system" fn monitor_enum_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _clip: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let monitors = &mut *(lparam.0 as *mut Vec<MonitorInfo>);
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    if GetMonitorInfoW(hmonitor, &mut info.monitorInfo as *mut MONITORINFO).as_bool() {
        let end = info
            .szDevice
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(info.szDevice.len());
        let device = String::from_utf16_lossy(&info.szDevice[..end]);
        let id = if device.is_empty() {
            format!("DISPLAY-{}", monitors.len() + 1)
        } else {
            format!("\\\\.\\{device}")
        };
        let name = if device.is_empty() {
            format!("Display {}", monitors.len() + 1)
        } else {
            device
        };
        let r = info.monitorInfo.rcMonitor;
        let width = (r.right - r.left).max(1) as u32;
        let height = (r.bottom - r.top).max(1) as u32;
        let is_primary = (info.monitorInfo.dwFlags & 1) != 0; // MONITORINFOF_PRIMARY
        monitors.push(MonitorInfo {
            id,
            name,
            x: r.left,
            y: r.top,
            width,
            height,
            is_primary,
        });
    }
    BOOL(1)
}

#[allow(dead_code)]
fn _assert_c_void(_: *mut c_void) {}
