//! RustPaper core: `project.json` model, library scanning and import, settings,
//! automation rules, playlists and shared playback control. This crate is
//! platform independent.

mod config;
mod control;
mod error;
mod library;
mod playlist;
mod project;
pub mod rules;

pub use config::{
    config_dir, config_path, is_valid_accent, library_dir, AudioOptions, Config, DesktopOptions,
    DisplayOptions, Fit, GpuPreference, MultiMonitorMode, PauseRules, PerformanceOptions, ThemeOptions,
    WallpaperOverride, CONFIG_VERSION, DEFAULT_ACCENT, DEFAULT_FPS_CAP, MAX_FPS_CAP, MIN_FPS_CAP,
};
pub use control::{
    PlaybackControl, MAX_BRIGHTNESS, MAX_PLAYBACK_RATE, MIN_BRIGHTNESS, MIN_PLAYBACK_RATE,
};
pub use error::CoreError;
pub use library::{
    export_share_bundle, import_share_bundle, import_wallpaper, slugify, Library, LibraryEntry,
};
pub use playlist::{
    playlist_name, Playlist, MAX_INTERVAL_SECS, MAX_PLAYLIST_ITEMS, PLAYLIST_PREFIX,
};
pub use project::{
    has_allowed_extension, is_safe_relative_path, validate_project, ApplicationTarget,
    GeneralSettings, IssueSeverity, Project, ValidationIssue, ValidationReport, WallpaperType,
};
pub use rules::{
    app_rule_action, evaluate_app_rules, normalize_condition, AppAction, AppRule, AutomationRules,
    ForegroundApp, ScheduleRule, WeatherRule, MAX_RULES, MAX_THROTTLE_FPS, MIN_THROTTLE_FPS,
};

/// A display monitor description shared by the host and the UI.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, Default)]
pub struct MonitorInfo {
    /// Stable device id, for example `\\.\DISPLAY1` on Windows.
    pub id: String,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub is_primary: bool,
}
