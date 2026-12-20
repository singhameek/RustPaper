//! RustPaper Windows host layer.
//!
//! On Windows 10/11 this crate places one wallpaper window per monitor behind
//! the desktop icons:
//!
//! 1. It asks Progman to spawn a `WorkerW` and parents a child window to the
//!    `WorkerW` behind `SHELLDLL_DefView`.
//! 2. If that fails it falls back to `Progman`, then to a bottom-most layered
//!    tool window for Windows 11 builds that lay out the desktop differently.
//! 3. A daemon loop watches the config, monitors, fullscreen apps, session lock,
//!    battery state and Explorer restarts, and restarts wallpapers when the
//!    desktop host window disappears.
//!
//! The pure pause-rule logic in [`pause`] compiles and is tested on every
//! platform. [`run_daemon`] returns [`HostError::UnsupportedPlatform`] outside
//! Windows.

use std::path::Path;

pub mod pause;

pub use pause::{evaluate_pause, PauseInput, PauseReason};

#[cfg(windows)]
mod windows;

#[derive(Debug, thiserror::Error)]
pub enum HostError {
    #[error("the live wallpaper host is only available on Windows 10/11")]
    UnsupportedPlatform,
    #[error("core error: {0}")]
    Core(#[from] fe_core::CoreError),
    #[error("Windows platform error: {0}")]
    Platform(String),
    #[error("wallpaper engine error: {0}")]
    Engine(String),
}

/// Lists the active monitors. On Windows this uses `EnumDisplayMonitors`; on
/// other platforms it returns an empty list.
pub fn enumerate_monitors() -> Vec<fe_core::MonitorInfo> {
    #[cfg(windows)]
    {
        windows::enumerate_monitors()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Returns true when a host daemon is running for the default config. The
/// daemon polls `config.json` about twice per second, so callers only need to
/// save the config and then call this to choose an accurate status message.
pub fn request_reload() -> bool {
    #[cfg(windows)]
    {
        windows::daemon::notify_reload()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Runs the wallpaper host daemon. Blocks until the process exits or a fatal
/// platform error occurs. The caller initializes logging and runs this on a
/// dedicated thread (or as the process main loop).
pub fn run_daemon(config_path: &Path) -> Result<(), HostError> {
    #[cfg(windows)]
    {
        windows::daemon::run(config_path)
    }
    #[cfg(not(windows))]
    {
        let _ = config_path;
        Err(HostError::UnsupportedPlatform)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_windows_daemon_reports_unsupported() {
        #[cfg(not(windows))]
        {
            let err = run_daemon(Path::new("config.json"));
            assert!(matches!(err, Err(HostError::UnsupportedPlatform)));
            assert!(enumerate_monitors().is_empty());
        }
        let _ = Path::new("config.json");
    }
}
