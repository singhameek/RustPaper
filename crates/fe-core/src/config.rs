use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{CoreError, Library};

pub const CONFIG_VERSION: u32 = 1;
pub const DEFAULT_FPS_CAP: u32 = 60;
pub const MIN_FPS_CAP: u32 = 10;
pub const MAX_FPS_CAP: u32 = 240;

/// Rules that pause wallpapers automatically.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PauseRules {
    pub on_fullscreen: bool,
    pub on_lock: bool,
    pub on_battery: bool,
}

impl Default for PauseRules {
    fn default() -> Self {
        Self {
            on_fullscreen: true,
            on_lock: true,
            on_battery: false,
        }
    }
}

/// Persistent RustPaper settings. `assignments` maps monitor id -> wallpaper id;
/// the special key `"*"` assigns a wallpaper to every unassigned monitor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub version: u32,
    pub library_folders: Vec<PathBuf>,
    pub assignments: BTreeMap<String, String>,
    pub presets: BTreeMap<String, BTreeMap<String, String>>,
    pub pause: PauseRules,
    pub fps_cap: u32,
    pub manual_pause: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            library_folders: Vec::new(),
            assignments: BTreeMap::new(),
            presets: BTreeMap::new(),
            pause: PauseRules::default(),
            fps_cap: DEFAULT_FPS_CAP,
            manual_pause: false,
        }
    }
}

impl Config {
    /// Loads a config file. A missing file gives the default config; broken
    /// JSON is an error so callers can keep the previous config.
    pub fn load(path: &Path) -> Result<Self, CoreError> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(err.into()),
        };
        let mut config: Config = serde_json::from_str(&text)?;
        config.sanitize();
        Ok(config)
    }

    pub fn load_default() -> Result<Self, CoreError> {
        Self::load(&config_path())
    }

    /// Saves atomically: write a temp file next to the target, then rename.
    pub fn save(&self, path: &Path) -> Result<(), CoreError> {
        let mut clean = self.clone();
        clean.sanitize();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let json = serde_json::to_string_pretty(&clean)?;
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("config.json");
        let tmp = path.with_file_name(format!(".{file_name}.{}.tmp", std::process::id()));
        {
            use std::io::Write;
            let mut file = std::fs::File::create(&tmp)?;
            file.write_all(json.as_bytes())?;
            file.write_all(b"\n")?;
            file.sync_all()?;
        }
        if let Err(err) = std::fs::rename(&tmp, path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err.into());
        }
        Ok(())
    }

    pub fn save_default(&self) -> Result<(), CoreError> {
        self.save(&config_path())
    }

    fn sanitize(&mut self) {
        self.version = CONFIG_VERSION;
        self.fps_cap = self.fps_cap.clamp(MIN_FPS_CAP, MAX_FPS_CAP);
    }

    pub fn effective_fps_cap(&self) -> u32 {
        self.fps_cap.clamp(MIN_FPS_CAP, MAX_FPS_CAP)
    }

    pub fn set_assignment(&mut self, monitor_id: &str, wallpaper_id: &str) {
        self.assignments
            .insert(monitor_id.to_string(), wallpaper_id.to_string());
    }

    pub fn clear_assignment(&mut self, monitor_id: &str) {
        self.assignments.remove(monitor_id);
    }

    /// Assigns one wallpaper to every monitor that has no specific assignment.
    pub fn assign_all(&mut self, wallpaper_id: &str) {
        self.assignments.insert("*".to_string(), wallpaper_id.to_string());
    }

    /// Returns the monitor-specific assignment, falling back to the `"*"` entry.
    pub fn assignment_for(&self, monitor_id: &str) -> Option<&str> {
        self.assignments
            .get(monitor_id)
            .or_else(|| self.assignments.get("*"))
            .map(String::as_str)
    }

    /// Stores a copy of the current assignments under `name`.
    pub fn save_preset(&mut self, name: &str) {
        self.presets.insert(name.to_string(), self.assignments.clone());
    }

    /// Replaces the current assignments with a saved preset.
    pub fn apply_preset(&mut self, name: &str) -> bool {
        if let Some(saved) = self.presets.get(name).cloned() {
            self.assignments = saved;
            true
        } else {
            false
        }
    }

    /// Scans the default library folder plus any extra configured folders.
    pub fn list_wallpapers(&self) -> Library {
        Library::scan(&self.library_folders)
    }
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

/// RustPaper data folder. `RUSTPAPER_HOME` overrides it (used by tests and the CLI).
pub fn config_dir() -> PathBuf {
    if let Some(home) = non_empty_env("RUSTPAPER_HOME") {
        return PathBuf::from(home);
    }
    if cfg!(windows) {
        if let Some(appdata) = non_empty_env("APPDATA") {
            return PathBuf::from(appdata).join("RustPaper");
        }
        if let Some(profile) = non_empty_env("USERPROFILE") {
            return PathBuf::from(profile)
                .join("AppData")
                .join("Roaming")
                .join("RustPaper");
        }
    } else {
        if let Some(xdg) = non_empty_env("XDG_CONFIG_HOME") {
            return PathBuf::from(xdg).join("rustpaper");
        }
        if let Some(home) = non_empty_env("HOME") {
            return PathBuf::from(home).join(".config").join("rustpaper");
        }
    }
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(".rustpaper")
}

pub fn library_dir() -> PathBuf {
    config_dir().join("library")
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults() {
        let c = Config::default();
        assert_eq!(c.version, 1);
        assert_eq!(c.fps_cap, 60);
        assert!(!c.manual_pause);
        assert!(c.pause.on_fullscreen);
        assert!(c.pause.on_lock);
        assert!(!c.pause.on_battery);
        assert!(c.assignments.is_empty());
    }

    #[test]
    fn roundtrip_and_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("config.json");
        assert_eq!(Config::load(&path).unwrap(), Config::default());

        let mut c = Config::default();
        c.fps_cap = 90;
        c.manual_pause = true;
        c.pause.on_battery = true;
        c.set_assignment("\\\\.\\DISPLAY1", "aurora");
        c.library_folders.push(PathBuf::from("/tmp/walls"));
        c.save(&path).unwrap();
        let loaded = Config::load(&path).unwrap();
        assert_eq!(loaded, c);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"fps_cap\": 90"));
        // no temp files left behind
        let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["config.json"]);
    }

    #[test]
    fn broken_json_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(&path, "{broken").unwrap();
        assert!(Config::load(&path).is_err());
    }

    #[test]
    fn partial_json_uses_defaults_and_clamps_fps() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(&path, r#"{"fps_cap": 9999, "assignments": {"a": "x"}}"#).unwrap();
        let c = Config::load(&path).unwrap();
        assert_eq!(c.fps_cap, MAX_FPS_CAP);
        assert_eq!(c.assignment_for("a"), Some("x"));
        assert_eq!(c.assignment_for("b"), None);
        assert!(c.pause.on_lock);

        std::fs::write(&path, r#"{"fps_cap": 2}"#).unwrap();
        assert_eq!(Config::load(&path).unwrap().fps_cap, MIN_FPS_CAP);
    }

    #[test]
    fn save_clamps_fps() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let mut c = Config::default();
        c.fps_cap = 0;
        c.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap().fps_cap, MIN_FPS_CAP);
        assert_eq!(c.fps_cap, 0); // save does not mutate the caller
        c.fps_cap = 500;
        assert_eq!(c.effective_fps_cap(), 240);
    }

    #[test]
    fn wildcard_assignment_and_clear() {
        let mut c = Config::default();
        c.assign_all("rain");
        assert_eq!(c.assignment_for("DISPLAY1"), Some("rain"));
        c.set_assignment("DISPLAY1", "aurora");
        assert_eq!(c.assignment_for("DISPLAY1"), Some("aurora"));
        assert_eq!(c.assignment_for("DISPLAY2"), Some("rain"));
        c.clear_assignment("DISPLAY1");
        assert_eq!(c.assignment_for("DISPLAY1"), Some("rain"));
        assert_eq!(c.assignments.get("*").map(String::as_str), Some("rain"));
    }

    #[test]
    fn presets_snapshot_and_apply() {
        let mut c = Config::default();
        c.set_assignment("A", "one");
        c.set_assignment("B", "two");
        c.save_preset("work");
        assert!(c.presets.contains_key("work"));
        c.set_assignment("A", "three");
        c.assign_all("four");
        assert!(c.apply_preset("work"));
        assert_eq!(c.assignment_for("A"), Some("one"));
        assert_eq!(c.assignment_for("B"), Some("two"));
        assert_eq!(c.assignment_for("C"), None);
        assert!(!c.apply_preset("missing"));
        // Applying a preset copies it; later edits do not change the saved copy.
        c.set_assignment("A", "changed");
        assert!(c.apply_preset("work"));
        assert_eq!(c.assignment_for("A"), Some("one"));
    }

    #[test]
    fn config_dir_override_and_paths() {
        // The test environment is process-wide, so only verify the pure helper here.
        assert_eq!(non_empty_env("RUSTPAPER_HOME_DEFINITELY_NOT_SET"), None);
        let dir = config_dir();
        assert!(dir.is_absolute() || dir.starts_with("."));
        assert_eq!(library_dir(), config_dir().join("library"));
        assert_eq!(config_path(), config_dir().join("config.json"));
    }
}
