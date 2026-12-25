//! Windows application-window capture for application wallpapers.
//!
//! Enumerates visible top-level windows and captures the matching one with
//! GDI (`GetWindowDC` + `BitBlt` into a top-down 32-bit DIB section) at the
//! requested frame rate. The captured BGRA pixels are converted to RGBA and
//! handed to the shared wgpu presenter. All of this is compile-checked only in
//! this build environment (no Windows runtime here).

use std::ffi::c_void;
use std::path::Path;

use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, BOOL, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetWindowDC,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS,
    SRCCOPY,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, GWL_EXSTYLE, WS_EX_TOOLWINDOW,
};

use crate::apps::{pick_window, ApplicationOptions, WindowInfo};
use crate::VideoError;

/// Largest window dimension captured; bigger windows are clipped.
const MAX_CAPTURE_DIMENSION: u32 = 8192;

fn window_title(hwnd: HWND) -> String {
    // SAFETY: standard Win32 text query sized from GetWindowTextLengthW.
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let copied = GetWindowTextW(hwnd, &mut buf);
        if copied <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..copied as usize])
    }
}

fn process_image(hwnd: HWND) -> String {
    // SAFETY: process handle is closed before returning.
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return String::new();
        }
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, BOOL(0), pid) else {
            return String::new();
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if ok && len > 0 {
            String::from_utf16_lossy(&buf[..len as usize])
        } else {
            String::new()
        }
    }
}

fn own_process_name() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()))
        .unwrap_or_default()
}

extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` is the pointer passed by `list_windows` which outlives
    // the EnumWindows call; every Win32 call here uses valid handles.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return BOOL(1);
        }
        // Skip tool windows (this includes our own layered fallback windows).
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if ex_style & WS_EX_TOOLWINDOW.0 != 0 {
            return BOOL(1);
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return BOOL(1);
        }
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        if width < 16 || height < 16 {
            return BOOL(1);
        }
        let process = process_image(hwnd);
        if process.is_empty() {
            return BOOL(1);
        }
        let own = own_process_name();
        if !own.is_empty() {
            let base = process
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(&process)
                .to_ascii_lowercase();
            if base == own {
                return BOOL(1);
            }
        }
        let list = &mut *(lparam.0 as *mut Vec<WindowInfo>);
        list.push(WindowInfo {
            title: window_title(hwnd),
            process,
            hwnd: hwnd.0 as isize,
        });
    }
    BOOL(1)
}

/// Lists visible top-level application windows (tool windows and our own
/// process excluded).
pub(crate) fn list_windows() -> Vec<WindowInfo> {
    let mut out: Vec<WindowInfo> = Vec::new();
    // SAFETY: `out` lives for the duration of the synchronous EnumWindows call.
    unsafe {
        let _ = EnumWindows(
            Some(enum_proc),
            LPARAM(&mut out as *mut Vec<WindowInfo> as isize),
        );
    }
    out
}

/// One captured window.
pub(crate) struct WindowCapture {
    target: HWND,
}

impl WindowCapture {
    /// Resolves the configured process/title to a live window. `Ok(None)` when
    /// no window matches.
    pub(crate) fn open(options: &ApplicationOptions) -> Result<Option<Self>, VideoError> {
        let windows = list_windows();
        let picked = pick_window(
            &windows,
            options.process.as_deref(),
            options.title_contains.as_deref(),
        );
        Ok(picked.and_then(|info| {
            if info.hwnd != 0 {
                Some(Self {
                    target: HWND(info.hwnd as *mut c_void),
                })
            } else {
                None
            }
        }))
    }

    /// True while the target window still exists.
    pub(crate) fn is_alive(&self) -> bool {
        // SAFETY: plain handle query.
        unsafe { IsWindow(self.target).as_bool() }
    }

    /// True while the target window is minimized.
    pub(crate) fn is_minimized(&self) -> bool {
        // SAFETY: plain handle query.
        unsafe { IsIconic(self.target).as_bool() }
    }

    /// Captures the window content as tightly packed top-down RGBA8 pixels.
    pub(crate) fn capture(&self) -> Result<(u32, u32, Vec<u8>), VideoError> {
        // SAFETY: all GDI objects created here are released before returning.
        unsafe {
            let mut rect = RECT::default();
            GetWindowRect(self.target, &mut rect)
                .map_err(|e| VideoError::Decode(format!("window rect failed: {e}")))?;
            let width = (rect.right - rect.left).max(0) as u32;
            let height = (rect.bottom - rect.top).max(0) as u32;
            if width < 1 || height < 1 {
                return Err(VideoError::Decode("source window has zero size".into()));
            }
            let width = width.min(MAX_CAPTURE_DIMENSION);
            let height = height.min(MAX_CAPTURE_DIMENSION);

            let screen_dc = GetWindowDC(self.target);
            if screen_dc.0.is_null() {
                return Err(VideoError::Decode("could not open the window device context".into()));
            }
            let mem_dc = CreateCompatibleDC(screen_dc);
            if mem_dc.0.is_null() {
                let _ = ReleaseDC(self.target, screen_dc);
                return Err(VideoError::Decode("could not create a capture device context".into()));
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    // Negative height asks for top-down rows.
                    biHeight: -(height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..BITMAPINFOHEADER::default()
                },
                ..BITMAPINFO::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bitmap = match CreateDIBSection(
                mem_dc,
                &bmi,
                DIB_RGB_COLORS,
                &mut bits,
                None,
                0,
            ) {
                Ok(b) if !bits.is_null() => b,
                _ => {
                    let _ = DeleteDC(mem_dc);
                    let _ = ReleaseDC(self.target, screen_dc);
                    return Err(VideoError::Decode("could not allocate the capture bitmap".into()));
                }
            };
            let old = SelectObject(mem_dc, bitmap);
            let blt = BitBlt(
                mem_dc,
                0,
                0,
                width as i32,
                height as i32,
                screen_dc,
                0,
                0,
                SRCCOPY | CAPTUREBLT,
            );
            SelectObject(mem_dc, old);

            let result = if blt.is_err() {
                Err(VideoError::Decode("could not copy the window pixels".into()))
            } else {
                let count = width as usize * height as usize * 4;
                let src = std::slice::from_raw_parts(bits as *const u8, count);
                let mut rgba = vec![0u8; count];
                for (dst, px) in rgba.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                    // GDI 32-bit DIB is B, G, R, X in memory.
                    dst[0] = px[2];
                    dst[1] = px[1];
                    dst[2] = px[0];
                    dst[3] = 255;
                }
                Ok((width, height, rgba))
            };

            let _ = DeleteObject(bitmap);
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(self.target, screen_dc);
            result
        }
    }
}

/// True when `path` exists, kept here so the Windows module does not depend on
/// `std::path` in the pure helpers.
#[allow(dead_code)]
pub(crate) fn is_existing_file(path: &Path) -> bool {
    path.is_file()
}
