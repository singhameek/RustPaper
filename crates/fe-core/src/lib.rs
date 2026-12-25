//! RustPaper core: `project.json` model, library scanning and import, settings,
//! and shared playback control. This crate is platform independent.

mod config;
mod control;
mod error;
mod library;
mod project;

pub use config::{
    config_dir, config_path, library_dir, Config, PauseRules, CONFIG_VERSION, DEFAULT_FPS_CAP,
    MAX_FPS_CAP, MIN_FPS_CAP,
};
pub use control::{PlaybackControl, MAX_PLAYBACK_RATE, MIN_PLAYBACK_RATE};
pub use error::CoreError;
pub use library::{import_wallpaper, slugify, Library, LibraryEntry};
pub use project::{
    validate_project, GeneralSettings, IssueSeverity, Project, ValidationIssue, ValidationReport,
    WallpaperType,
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
