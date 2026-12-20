//! Windows WebView2 host built on wry 0.48.
//!
//! `run_web_wallpaper` runs on the calling thread with its own Win32 message
//! pump. The webview is created as a child of the host HWND, loads the local
//! entry page, and receives properties and the 128-bin audio spectrum through
//! `WebView::evaluate_script`.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::num::NonZeroIsize;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use fe_audio::AudioBus;
use fe_core::PlaybackControl;
use raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle};
use serde_json::Value;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetClientRect, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
};
use wry::dpi::{PhysicalPosition, PhysicalSize, Position, Size};
use wry::{Rect, WebViewBuilder, WebViewBuilderExtWindows};

use crate::bridge;
use crate::{WebError, WebOptions};

/// Minimal `HasWindowHandle` wrapper around a raw Win32 HWND.
struct RawHostWindow {
    hwnd: isize,
}

impl HasWindowHandle for RawHostWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let hwnd = NonZeroIsize::new(self.hwnd).ok_or(HandleError::Unavailable)?;
        let raw = RawWindowHandle::Win32(Win32WindowHandle::new(hwnd));
        // SAFETY: the host owns the HWND for the duration of the webview; wry
        // only reads the handle during `build_as_child`.
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

fn client_size(hwnd: isize) -> (u32, u32) {
    let mut rect = RECT::default();
    let ok = unsafe { GetClientRect(HWND(hwnd as *mut c_void), &mut rect).is_ok() };
    if ok {
        let w = (rect.right - rect.left).max(1) as u32;
        let h = (rect.bottom - rect.top).max(1) as u32;
        return (w, h);
    }
    (1280, 720)
}

fn pump_messages() {
    let mut msg = MSG::default();
    // SAFETY: standard Win32 message pump for the WebView2 controller on this thread.
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn percent_encode_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
        if unreserved {
            out.push(byte as char);
        } else {
            use std::fmt::Write;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// Converts a canonical absolute Windows directory path to a `file:///` URL
/// ending in `/`.
fn directory_url(dir: &Path) -> Result<String, WebError> {
    let path = dir.to_str().ok_or_else(|| {
        WebError::InvalidEntry(format!("folder path is not valid UTF-8: {}", dir.display()))
    })?;
    let normalized = path.replace('\\', "/");
    let trimmed = normalized.trim_start_matches('/');
    if trimmed.is_empty() {
        return Err(WebError::InvalidEntry("empty folder path".into()));
    }
    let mut url = String::from("file:///");
    for (index, segment) in trimmed.split('/').enumerate() {
        if segment.is_empty() {
            continue;
        }
        if index > 0 {
            url.push('/');
        }
        // Keep the drive colon readable ("C:"), encode everything else safely.
        if index == 0 && segment.len() == 2 && segment.ends_with(':') {
            url.push_str(segment);
        } else {
            url.push_str(&percent_encode_segment(segment));
        }
    }
    url.push('/');
    Ok(url)
}

/// Returns the canonical folder, canonical entry file and its `file:///` URL.
fn resolve_local_entry(folder: &Path, entry_file: &Path) -> Result<(PathBuf, PathBuf, String), WebError> {
    let folder_canon = folder.canonicalize().map_err(|e| {
        WebError::InvalidEntry(format!("wallpaper folder '{}' is not accessible: {e}", folder.display()))
    })?;
    if !folder_canon.is_dir() {
        return Err(WebError::InvalidEntry(format!(
            "'{}' is not a folder",
            folder.display()
        )));
    }
    let joined = if entry_file.is_absolute() {
        entry_file.to_path_buf()
    } else {
        folder.join(entry_file)
    };
    let entry_canon = joined.canonicalize().map_err(|e| {
        WebError::InvalidEntry(format!("entry page '{}' is not accessible: {e}", joined.display()))
    })?;
    if !entry_canon.is_file() {
        return Err(WebError::InvalidEntry(format!(
            "entry page '{}' is not a file",
            entry_canon.display()
        )));
    }
    let relative = entry_canon.strip_prefix(&folder_canon).map_err(|_| {
        WebError::InvalidEntry(format!(
            "entry page '{}' is outside wallpaper folder '{}'",
            entry_canon.display(),
            folder_canon.display()
        ))
    })?;
    let mut url = directory_url(&folder_canon)?;
    let mut first = true;
    for component in relative.components() {
        match component {
            Component::Normal(part) => {
                let part = part.to_str().ok_or_else(|| {
                    WebError::InvalidEntry("entry page path is not valid UTF-8".into())
                })?;
                if !first {
                    url.push('/');
                }
                url.push_str(&percent_encode_segment(part));
                first = false;
            }
            _ => {
                return Err(WebError::InvalidEntry(
                    "entry page path must stay inside the wallpaper folder".into(),
                ))
            }
        }
    }
    Ok((folder_canon, entry_canon, url))
}

/// True when `url` points at a file inside `folder_url` (which ends in `/`).
fn url_is_inside_folder(url: &str, folder_url: &str) -> bool {
    if url.len() >= folder_url.len() && url[..folder_url.len()].eq_ignore_ascii_case(folder_url) {
        return true;
    }
    // Some WebView2 versions use uppercase percent-escapes or a different
    // drive-letter case. Compare ASCII case-insensitively on the decoded path.
    let lower_url = url.to_ascii_lowercase();
    let lower_base = folder_url.to_ascii_lowercase();
    lower_url.starts_with(&lower_base)
}

pub(crate) fn run(
    hwnd: isize,
    folder: &Path,
    entry_file: &Path,
    control: PlaybackControl,
    audio: Option<AudioBus>,
    options: WebOptions,
) -> Result<(), WebError> {
    if hwnd == 0 {
        return Err(WebError::InvalidEntry("host window handle is null".into()));
    }
    let (folder_canon, _entry_canon, entry_url) = resolve_local_entry(folder, entry_file)?;
    let folder_url = directory_url(&folder_canon)?;

    let (width, height) = client_size(hwnd);
    let window = RawHostWindow { hwnd };

    let nav_folder = folder_url.clone();
    let mut builder = WebViewBuilder::new()
        .with_url(entry_url.clone())
        .with_initialization_script(bridge::bridge_script())
        .with_devtools(false)
        .with_background_color((12, 13, 16, 255))
        .with_browser_accelerator_keys(false)
        .with_bounds(Rect {
            position: Position::Physical(PhysicalPosition::new(0, 0)),
            size: Size::Physical(PhysicalSize::new(width, height)),
        })
        .with_navigation_handler(move |url| {
            let allowed = url_is_inside_folder(&url, &nav_folder) || url == "about:blank";
            if !allowed {
                log::warn!("web wallpaper blocked navigation to {url}");
            }
            allowed
        })
        .with_new_window_req_handler(|url| {
            log::warn!("web wallpaper blocked new window: {url}");
            false
        });

    // User properties and general properties are static metadata, so build the
    // scripts once. Empty user properties are skipped.
    let user_script = if options.user_properties.is_empty() {
        None
    } else {
        Some(bridge::build_user_property_script(&options.user_properties))
    };
    let general_script = bridge::build_general_property_script(
        control.fps_cap(),
        folder_canon
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("RustPaper"),
    );

    // `WebView` owns a COM object with thread affinity; it must stay on this thread.
    let webview = builder.build_as_child(&window).map_err(|e| {
        WebError::WebView(format!(
            "could not create the WebView2 view (is the WebView2 runtime installed?): {e}"
        ))
    })?;

    log::info!("web wallpaper started: {entry_url}");

    let start = Instant::now();
    let mut next_audio = Instant::now();
    let mut next_props = Instant::now();
    let mut props_pushes = 0u32;
    let audio_interval = Duration::from_secs_f64(1.0 / control.fps_cap().clamp(1, 60) as f64);
    let mut hidden_for_pause = false;
    let mut previous_audio = [f32::NAN; fe_audio::SPECTRUM_BINS];

    while !control.is_stopped() {
        pump_messages();

        if control.is_paused() {
            // Hiding the controller stops WebView2 from presenting frames while
            // an app is fullscreen or the user paused wallpapers.
            if !hidden_for_pause {
                let _ = webview.set_visible(false);
                hidden_for_pause = true;
            }
            std::thread::sleep(Duration::from_millis(30));
            continue;
        }
        if hidden_for_pause {
            let _ = webview.set_visible(true);
            hidden_for_pause = false;
            next_audio = Instant::now();
        }

        let now = Instant::now();

        // Push metadata a few times over the first seconds. The shim queues
        // values until the page installs its property listener and flushes on
        // DOMContentLoaded/load, so this covers late listeners too.
        if props_pushes < 6 && now >= next_props {
            if let Some(script) = &user_script {
                let _ = webview.evaluate_script(script);
            }
            let _ = webview.evaluate_script(&general_script);
            props_pushes += 1;
            next_props = start + Duration::from_millis(250 + 650 * props_pushes as u64);
        }

        if options.audio_enabled && now >= next_audio {
            if let Some(bus) = &audio {
                let spectrum = bus.snapshot();
                if spectrum != previous_audio {
                    let script = bridge::build_audio_script(&spectrum);
                    if let Err(err) = webview.evaluate_script(&script) {
                        log::debug!("web audio push failed: {err}");
                    }
                    previous_audio = spectrum;
                }
            }
            next_audio = now + audio_interval;
        }

        std::thread::sleep(Duration::from_millis(4));
    }

    log::info!("web wallpaper stopping");
    // Give pending WebView2 messages a brief chance to drain before teardown.
    for _ in 0..4 {
        pump_messages();
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(webview);
    pump_messages();
    Ok(())
}

/// Exposed for unit tests on every platform.
#[allow(dead_code)]
pub(crate) fn encode_test_url(folder: &Path) -> Result<String, WebError> {
    directory_url(folder)
}

#[allow(dead_code)]
pub(crate) fn parse_user_props_for_test(
    props: &BTreeMap<String, Value>,
) -> String {
    bridge::build_user_property_script(props)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_encoding_handles_spaces_and_unicode() {
        let url = directory_url(Path::new("C:\\Users\\Me\\My Wallpapers\\Aurora #1")).unwrap();
        assert_eq!(url, "file:///C:/Users/Me/My%20Wallpapers/Aurora%20%231/");
        assert!(url_is_inside_folder(
            "file:///C:/Users/Me/My%20Wallpapers/Aurora%20%231/index.html",
            &url
        ));
        assert!(!url_is_inside_folder(
            "file:///C:/Users/Me/My%20Wallpapers/Aurora%20%231/../secret.html",
            &url
        ));
        assert!(!url_is_inside_folder("https://example.com/", &url));
    }

    #[test]
    fn resolves_entry_inside_folder_and_rejects_escape() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("wall");
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        std::fs::write(folder.join("sub/page.html"), "<html></html>").unwrap();
        let outside = dir.path().join("outside.html");
        std::fs::write(&outside, "<html></html>").unwrap();

        let (_f, _e, url) = resolve_local_entry(&folder, Path::new("sub/page.html")).unwrap();
        assert!(url.ends_with("/wall/sub/page.html"), "{url}");

        let (_f, _e, url_abs) = resolve_local_entry(&folder, &folder.join("sub/page.html")).unwrap();
        assert_eq!(url, url_abs);

        let err = resolve_local_entry(&folder, &outside).unwrap_err();
        assert!(matches!(err, WebError::InvalidEntry(_)));
        assert!(matches!(
            resolve_local_entry(&folder, Path::new("missing.html")),
            Err(WebError::InvalidEntry(_))
        ));
    }
}
