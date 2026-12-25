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
//! Liveness is tracked with per-config named kernel objects (a mutex and a
//! reload event) owned by the running daemon, so a crashed daemon is never
//! mistaken for a running one. The pure helpers in [`pause`], [`effective`],
//! [`resolve`], [`retry`], [`rules`] and [`playlist`] compile and are tested on
//! every platform. [`run_daemon`] returns [`HostError::UnsupportedPlatform`]
//! outside Windows.

use std::path::Path;

pub mod effective;
pub mod pause;
pub mod playlist;
pub mod resolve;
pub mod retry;
pub mod rules;

pub use effective::{
    effective_state, playback_settings, EffectiveState, PlaybackSettings, IDLE_AFTER_SECS,
};
pub use pause::{evaluate_pause, PauseInput, PauseReason};
pub use playlist::PlaylistPlan;
pub use resolve::{
    lookup_monitor_id, playlist_signature, resolve_for_monitor, span_source_rect, ResolvedWallpaper,
};
pub use retry::EngineBackoff;
pub use rules::{
    app_rule_action, evaluate_app_rules, AppAction, AppRule, ForegroundApp, MAX_THROTTLE_FPS,
    MIN_THROTTLE_FPS,
};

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

/// Returns true when a host daemon is running for the default config, and asks
/// it to reload the config and library. Returns false when no daemon is alive
/// (in that case the caller may start one).
///
/// The check asks the operating system whether the daemon's kernel mutex is
/// still open, so a crashed daemon never looks alive.
pub fn request_reload() -> bool {
    request_reload_for(&fe_core::config_path())
}

/// Like [`request_reload`], for an explicit config file path. The daemon
/// reloads `config_path` and rescans the library within a few hundred
/// milliseconds even if the wake-up event cannot be signalled.
pub fn request_reload_for(config_path: &Path) -> bool {
    #[cfg(windows)]
    {
        windows::daemon::request_reload(config_path)
    }
    #[cfg(not(windows))]
    {
        let _ = config_path;
        false
    }
}

/// True when a host daemon currently owns the kernel objects for
/// `config_path`. Unlike the old marker-file check this cannot go stale: the
/// operating system releases the objects when the process exits, even on a
/// crash.
pub fn is_running_for(config_path: &Path) -> bool {
    #[cfg(windows)]
    {
        windows::daemon::is_running(config_path)
    }
    #[cfg(not(windows))]
    {
        let _ = config_path;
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
            assert!(!request_reload());
            assert!(!is_running_for(Path::new("config.json")));
        }
        let _ = Path::new("config.json");
    }
}
