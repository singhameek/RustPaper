//! Windows-only host implementation.

pub mod daemon;
pub mod desktop;
pub mod probes;

use std::mem::size_of;

use fe_core::MonitorInfo;
use windows::Win32::Foundation::{BOOL, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage, WM_QUIT,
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

/// Asks Windows for per-monitor-v2 DPI awareness for the whole process.
///
/// This is only effective before the first window exists. In the single
/// `rustpaper` executable the windowing layer has usually set awareness
/// already, in which case the call fails harmlessly and the existing setting
/// is kept.
pub fn enable_process_dpi_awareness() {
    // SAFETY: process-wide setting; failure means awareness was already set.
    unsafe {
        if let Err(err) = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) {
            log::debug!("process DPI awareness left unchanged: {err}");
        }
    }
}

/// RAII guard that gives a worker thread per-monitor-v2 DPI awareness so its
/// window coordinates are physical pixels, and restores the previous context
/// when the thread ends.
pub struct ThreadDpiScope {
    previous: Option<DPI_AWARENESS_CONTEXT>,
}

impl ThreadDpiScope {
    pub fn enter() -> Self {
        // SAFETY: thread-local setting; a null return means the API is not
        // available on this Windows version, in which case nothing changes.
        let previous = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let previous = if previous.0.is_null() {
            None
        } else {
            Some(previous)
        };
        Self { previous }
    }
}

impl Drop for ThreadDpiScope {
    fn drop(&mut self) {
        if let Some(previous) = self.previous {
            // SAFETY: restores the context this thread had before `enter`.
            unsafe {
                let _ = SetThreadDpiAwarenessContext(previous);
            }
        }
    }
}

/// Drains the Win32 message queue of the calling thread.
///
/// Only the thread that owns the desktop host window may call this. Returns
/// `true` when a `WM_QUIT` message was seen, which means the caller should
/// stop its loop.
pub fn pump_thread_messages() -> bool {
    let mut msg = MSG::default();
    let mut quit = false;
    // SAFETY: standard message pump on the thread that owns the window.
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_QUIT {
                quit = true;
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    quit
}
