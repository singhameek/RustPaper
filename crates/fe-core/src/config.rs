use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::{CoreError, Library};

pub const CONFIG_VERSION: u32 = 1;
pub const DEFAULT_FPS_CAP: u32 = 60;
pub const MIN_FPS_CAP: u32 = 10;
pub const MAX_FPS_CAP: u32 = 240;

/// Largest config file accepted from disk. A real `config.json` is a few KiB;
/// the cap keeps a broken or hostile file from exhausting memory.
const MAX_CONFIG_BYTES: u64 = 8 * 1024 * 1024;
const MAX_LIBRARY_FOLDERS: usize = 256;
const MAX_ASSIGNMENTS: usize = 4096;
const MAX_PRESETS: usize = 256;
const MAX_KEY_LEN: usize = 512;
const MAX_VALUE_LEN: usize = 256;

/// Monitor ids, preset names and wallpaper ids are short single-line strings.
/// Empty or control-character entries are dropped instead of being persisted.
fn valid_key(key: &str) -> bool {
    !key.trim().is_empty() && key.len() <= MAX_KEY_LEN && !key.chars().any(|c| c.is_control())
}

fn valid_value(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= MAX_VALUE_LEN
        && !value.chars().any(|c| c.is_control())
}

/// Keeps a deterministic subset of a `BTreeMap` when it grew past `limit`.
fn truncate_map<V>(map: &mut BTreeMap<String, V>, limit: usize) {
    if map.len() <= limit {
        return;
    }
    let extra: Vec<String> = map.keys().skip(limit).cloned().collect();
    for key in extra {
        map.remove(&key);
    }
}

fn truncate_assignments(map: &mut BTreeMap<String, String>) {
    map.retain(|k, v| valid_key(k) && valid_value(v));
    truncate_map(map, MAX_ASSIGNMENTS);
}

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
    /// Loads a config file. A missing or empty file gives the default config;
    /// broken JSON is an error so callers can keep the previous config.
    pub fn load(path: &Path) -> Result<Self, CoreError> {
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(err.into()),
        };
        let meta = file.metadata()?;
        if meta.is_dir() {
            return Err(CoreError::InvalidInput(format!(
                "config path {} is a directory",
                path.display()
            )));
        }
        if meta.len() > MAX_CONFIG_BYTES {
            return Err(CoreError::InvalidInput(format!(
                "config file {} is too large ({} bytes, limit {} bytes)",
                path.display(),
                meta.len(),
                MAX_CONFIG_BYTES
            )));
        }
        // Read with a hard cap so a file that grows while we read it cannot
        // exhaust memory either.
        let mut text = String::new();
        file.take(MAX_CONFIG_BYTES + 1).read_to_string(&mut text)?;
        if text.len() as u64 > MAX_CONFIG_BYTES {
            return Err(CoreError::InvalidInput(format!(
                "config file {} is too large (limit {} bytes)",
                path.display(),
                MAX_CONFIG_BYTES
            )));
        }
        // Notepad and other Windows editors may prepend a UTF-8 byte order mark.
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        if text.trim().is_empty() {
            return Ok(Self::default());
        }
        let mut config: Config = serde_json::from_str(text)?;
        config.sanitize();
        Ok(config)
    }

    pub fn load_default() -> Result<Self, CoreError> {
        Self::load(&config_path())
    }

    /// Saves atomically: write a uniquely named temp file next to the target,
    /// flush it to disk, then rename it over the target. A failed save never
    /// leaves a temp file behind and never truncates the previous config.
    pub fn save(&self, path: &Path) -> Result<(), CoreError> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);

        let mut clean = self.clone();
        clean.sanitize();
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
        if let Some(parent) = parent {
            std::fs::create_dir_all(parent)?;
        }
        if path.is_dir() {
            return Err(CoreError::InvalidInput(format!(
                "config path {} is a directory",
                path.display()
            )));
        }
        let json = serde_json::to_string_pretty(&clean)?;
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "config.json".to_string());

        // Create the temp file exclusively so two concurrent saves (or a
        // leftover temp from a crashed process) never share a file.
        let mut created = None;
        for attempt in 0..64u32 {
            let nonce = COUNTER.fetch_add(1, Ordering::Relaxed);
            let candidate = path.with_file_name(format!(
                ".{file_name}.{}.{}.{}.tmp",
                std::process::id(),
                nonce,
                attempt
            ));
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(file) => {
                    created = Some((candidate, file));
                    break;
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err.into()),
            }
        }
        let Some((tmp, mut file)) = created else {
            return Err(CoreError::InvalidInput(format!(
                "could not create a temporary file next to {}",
                path.display()
            )));
        };

        let write_result: std::io::Result<()> = (|| {
            use std::io::Write;
            file.write_all(json.as_bytes())?;
            file.write_all(b"\n")?;
            file.sync_all()?;
            Ok(())
        })();
        drop(file);
        if let Err(err) = write_result {
            let _ = std::fs::remove_file(&tmp);
            return Err(err.into());
        }
        if let Err(err) = std::fs::rename(&tmp, path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err.into());
        }
        // Best effort: flush the directory entry so the rename survives a
        // sudden power loss. Not supported on Windows.
        #[cfg(unix)]
        if let Some(parent) = parent {
            if let Ok(dir) = std::fs::File::open(parent) {
                let _ = dir.sync_all();
            }
        }
        Ok(())
    }

    pub fn save_default(&self) -> Result<(), CoreError> {
        self.save(&config_path())
    }

    /// Brings a loaded or about-to-be-saved config into a safe canonical shape:
    /// clamps the FPS cap, drops malformed assignments and presets, and
    /// removes duplicate or empty library folders.
    fn sanitize(&mut self) {
        self.version = CONFIG_VERSION;
        self.fps_cap = self.fps_cap.clamp(MIN_FPS_CAP, MAX_FPS_CAP);

        let mut seen_folders: HashSet<PathBuf> = HashSet::new();
        self.library_folders.retain(|folder| {
            let usable = !folder.as_os_str().is_empty()
                && !folder
                    .to_string_lossy()
                    .chars()
                    .any(|c| c == '\0' || (c.is_control() && c != '\t'))
                && seen_folders.insert(folder.clone());
            usable
        });
        self.library_folders.truncate(MAX_LIBRARY_FOLDERS);

        truncate_assignments(&mut self.assignments);

        self.presets.retain(|name, _| valid_key(name));
        for saved in self.presets.values_mut() {
            truncate_assignments(saved);
        }
        truncate_map(&mut self.presets, MAX_PRESETS);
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

    /// Stores a copy of the current assignments under `name`. Blank or
    /// oversized names are ignored.
    pub fn save_preset(&mut self, name: &str) {
        let name = name.trim();
        if !valid_key(name) {
            return;
        }
        let mut saved = self.assignments.clone();
        truncate_assignments(&mut saved);
        if !self.presets.contains_key(name) && self.presets.len() >= MAX_PRESETS {
            return;
        }
        self.presets.insert(name.to_string(), saved);
    }

    /// Replaces the current assignments with a saved preset.
    pub fn apply_preset(&mut self, name: &str) -> bool {
        if let Some(saved) = self.presets.get(name.trim()).cloned() {
            let mut saved = saved;
            truncate_assignments(&mut saved);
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
        // Blank names are ignored.
        c.save_preset("   ");
        assert!(!c.presets.contains_key(""));
        assert!(!c.apply_preset("  "));
    }

    #[test]
    fn load_accepts_bom_empty_and_rejects_oversized_or_directory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");

        std::fs::write(&path, "\u{feff}{\"fps_cap\": 90}").unwrap();
        assert_eq!(Config::load(&path).unwrap().fps_cap, 90);

        std::fs::write(&path, "  \n\t").unwrap();
        assert_eq!(Config::load(&path).unwrap(), Config::default());

        // A directory is reported instead of being read as an empty config.
        assert!(Config::load(dir.path()).is_err());

        // Files over the 8 MiB cap are rejected before parsing.
        let big = dir.path().join("big.json");
        let mut data = Vec::new();
        data.resize(MAX_CONFIG_BYTES as usize + 1, b' ');
        std::fs::write(&big, &data).unwrap();
        assert!(matches!(Config::load(&big), Err(CoreError::InvalidInput(_))));
    }

    #[test]
    fn sanitize_drops_malformed_entries_and_dedups_folders() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let json = r#"{
            "library_folders": ["/walls", "", "/walls", "/more"],
            "assignments": {"": "x", "D1": "  ", "D2": "ok", "bad\u0000key": "x"},
            "presets": {"  ": {"D1": "x"}, "night": {"D1": "ok", "D2": ""}},
            "fps_cap": 1000
        }"#;
        std::fs::write(&path, json).unwrap();
        let c = Config::load(&path).unwrap();
        assert_eq!(
            c.library_folders,
            vec![PathBuf::from("/walls"), PathBuf::from("/more")]
        );
        assert_eq!(c.assignments.len(), 1);
        assert_eq!(c.assignments.get("D2").map(String::as_str), Some("ok"));
        assert!(!c.presets.contains_key("  "));
        assert_eq!(c.presets.len(), 1);
        assert_eq!(c.presets["night"].len(), 1);
        assert_eq!(c.fps_cap, MAX_FPS_CAP);
        // Saving writes the same sanitized form.
        c.save(&path).unwrap();
        let reloaded = Config::load(&path).unwrap();
        assert_eq!(reloaded, c);
    }

    #[test]
    fn concurrent_saves_never_leave_temp_files_or_corrupt_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let mut handles = Vec::new();
        for n in 0..8u32 {
            let path = path.clone();
            handles.push(std::thread::spawn(move || {
                for round in 0..10u32 {
                    let mut c = Config::default();
                    c.fps_cap = 30 + (n + round) % 60;
                    c.set_assignment("D1", &format!("wall-{n}-{round}"));
                    c.save(&path).unwrap();
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let loaded = Config::load(&path).unwrap();
        assert!((30..=89).contains(&loaded.fps_cap));
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["config.json"]);
    }

    #[test]
    fn save_to_a_directory_path_fails_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("is-a-dir");
        std::fs::create_dir_all(&target).unwrap();
        assert!(Config::default().save(&target).is_err());
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["is-a-dir"]);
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
