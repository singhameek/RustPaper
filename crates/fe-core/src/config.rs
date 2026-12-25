use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::playlist::Playlist;
use crate::rules::{normalize_condition, AutomationRules};
use crate::{CoreError, Library};

pub const CONFIG_VERSION: u32 = 2;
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

/// How a wallpaper is fitted into the monitor. Shared by the config and the
/// engines through [`crate::PlaybackControl`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Fit {
    /// Fill the monitor and crop the overhang (default).
    #[default]
    Cover,
    /// Show the whole frame, letterboxed.
    Contain,
    /// Stretch to the monitor, ignoring aspect ratio.
    Fill,
    /// Repeat the frame from the top-left corner.
    Tile,
}

impl Fit {
    pub fn as_str(&self) -> &'static str {
        match self {
            Fit::Cover => "cover",
            Fit::Contain => "contain",
            Fit::Fill => "fill",
            Fit::Tile => "tile",
        }
    }
}

impl std::fmt::Display for Fit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for Fit {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "cover" => Ok(Fit::Cover),
            "contain" => Ok(Fit::Contain),
            "fill" => Ok(Fit::Fill),
            "tile" => Ok(Fit::Tile),
            other => Err(CoreError::InvalidInput(format!(
                "unknown fit '{other}' (expected cover, contain, fill or tile)"
            ))),
        }
    }
}

/// Visual customisation applied to every wallpaper.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DisplayOptions {
    pub fit: Fit,
    /// Horizontal alignment bias, -1.0 (left) ..= 1.0 (right).
    pub align_x: f32,
    /// Vertical alignment bias, -1.0 (top) ..= 1.0 (bottom).
    pub align_y: f32,
    /// Brightness multiplier, 0.1 ..= 1.5.
    pub brightness: f32,
    /// Ask the presenter for HDR output where the display supports it.
    pub hdr: bool,
    /// Saturation multiplier, 0.0 (grey) ..= 2.0.
    pub saturation: f32,
    /// Contrast multiplier, 0.0 ..= 2.0.
    pub contrast: f32,
    /// How several monitors share wallpapers.
    pub multi_monitor: MultiMonitorMode,
}

impl Default for DisplayOptions {
    fn default() -> Self {
        Self {
            fit: Fit::Cover,
            align_x: 0.0,
            align_y: 0.0,
            brightness: 1.0,
            hdr: false,
            saturation: 1.0,
            contrast: 1.0,
            multi_monitor: MultiMonitorMode::Independent,
        }
    }
}

/// How wallpapers are spread over several monitors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum MultiMonitorMode {
    /// Each monitor shows its own assignment (default).
    #[default]
    Independent,
    /// Every monitor clones the primary monitor's wallpaper.
    Clone,
    /// One wallpaper spans the whole virtual desktop, cropped per monitor.
    Span,
}

impl MultiMonitorMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            MultiMonitorMode::Independent => "independent",
            MultiMonitorMode::Clone => "clone",
            MultiMonitorMode::Span => "span",
        }
    }
}

impl std::fmt::Display for MultiMonitorMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for MultiMonitorMode {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "independent" => Ok(MultiMonitorMode::Independent),
            "clone" | "mirror" => Ok(MultiMonitorMode::Clone),
            "span" => Ok(MultiMonitorMode::Span),
            other => Err(CoreError::InvalidInput(format!(
                "unknown multi-monitor mode '{other}' (expected independent, clone or span)"
            ))),
        }
    }
}

/// Which GPU adapter the renderers should prefer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GpuPreference {
    /// Pick the best adapter automatically (default).
    #[default]
    Auto,
    /// Prefer the discrete/high-performance adapter.
    HighPerformance,
    /// Prefer the integrated/low-power adapter.
    LowPower,
    /// Always use the software (CPU) adapter.
    Software,
}

impl GpuPreference {
    pub fn as_str(&self) -> &'static str {
        match self {
            GpuPreference::Auto => "auto",
            GpuPreference::HighPerformance => "high_performance",
            GpuPreference::LowPower => "low_power",
            GpuPreference::Software => "software",
        }
    }
}

impl std::fmt::Display for GpuPreference {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for GpuPreference {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(GpuPreference::Auto),
            "high_performance" | "high" | "high-performance" | "discrete" => {
                Ok(GpuPreference::HighPerformance)
            }
            "low_power" | "low" | "low-power" | "integrated" => Ok(GpuPreference::LowPower),
            "software" | "cpu" => Ok(GpuPreference::Software),
            other => Err(CoreError::InvalidInput(format!(
                "unknown gpu preference '{other}' (expected auto, high_performance, low_power or software)"
            ))),
        }
    }
}

/// Performance and power options.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PerformanceOptions {
    pub gpu: GpuPreference,
    /// Reduce animation for motion sensitivity.
    pub reduced_motion: bool,
    /// Pause when a normal (not fullscreen) window covers the monitor.
    pub pause_on_covered: bool,
    /// Frame rate used while nothing is visible or the desktop is idle, 1..=60.
    pub idle_fps: u32,
}

impl Default for PerformanceOptions {
    fn default() -> Self {
        Self {
            gpu: GpuPreference::Auto,
            reduced_motion: false,
            pause_on_covered: false,
            idle_fps: 15,
        }
    }
}

/// Audio capture options for the system loopback and microphone inputs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioOptions {
    pub loopback: bool,
    pub microphone: bool,
    /// Playback device id; `None` means the default render device.
    pub device: Option<String>,
    /// Capture device id; `None` means the default microphone.
    pub microphone_device: Option<String>,
    /// Input gain multiplier, 0.0 ..= 4.0.
    pub gain: f32,
}

impl Default for AudioOptions {
    fn default() -> Self {
        Self {
            loopback: true,
            microphone: false,
            device: None,
            microphone_device: None,
            gain: 1.0,
        }
    }
}

/// Desktop integration options.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DesktopOptions {
    pub tray: bool,
    pub close_to_tray: bool,
    pub autostart: bool,
    pub hotkeys: bool,
    pub hotkey_pause: String,
    pub hotkey_next: String,
    pub hotkey_quit: String,
}

impl Default for DesktopOptions {
    fn default() -> Self {
        Self {
            tray: true,
            close_to_tray: true,
            autostart: false,
            hotkeys: true,
            hotkey_pause: "Ctrl+Alt+P".to_string(),
            hotkey_next: "Ctrl+Alt+N".to_string(),
            hotkey_quit: "Ctrl+Alt+Q".to_string(),
        }
    }
}

/// Default ember accent colour.
pub const DEFAULT_ACCENT: &str = "#ff8a4c";

/// UI accent colour.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeOptions {
    /// `#rrggbb` accent colour; anything else falls back to the default.
    pub accent: String,
}

impl Default for ThemeOptions {
    fn default() -> Self {
        Self {
            accent: DEFAULT_ACCENT.to_string(),
        }
    }
}

/// True for `#rrggbb` (six ASCII hex digits after a hash).
pub fn is_valid_accent(color: &str) -> bool {
    let bytes = color.as_bytes();
    bytes.len() == 7
        && bytes[0] == b'#'
        && bytes[1..].iter().all(|b| b.is_ascii_hexdigit())
}

/// Per-wallpaper overrides keyed by wallpaper id in `Config::overrides`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WallpaperOverride {
    /// Playback speed 0.25..=4.0.
    pub speed: Option<f32>,
    /// Sound volume 0.0..=1.0.
    pub volume: Option<f32>,
    pub muted: Option<bool>,
    pub fit: Option<Fit>,
    /// Brightness 0.1..=1.5.
    pub brightness: Option<f32>,
}

/// Persistent RustPaper settings. `assignments` maps monitor id -> wallpaper id
/// (or `"playlist:<name>"`); the `"*"` special key assigns a wallpaper to
/// every unassigned monitor.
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
    pub playlists: BTreeMap<String, Playlist>,
    pub display: DisplayOptions,
    pub performance: PerformanceOptions,
    pub audio: AudioOptions,
    pub rules: AutomationRules,
    pub desktop: DesktopOptions,
    pub theme: ThemeOptions,
    pub overrides: BTreeMap<String, WallpaperOverride>,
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
            playlists: BTreeMap::new(),
            display: DisplayOptions::default(),
            performance: PerformanceOptions::default(),
            audio: AudioOptions::default(),
            rules: AutomationRules::default(),
            desktop: DesktopOptions::default(),
            theme: ThemeOptions::default(),
            overrides: BTreeMap::new(),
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

        // Playlists and overrides: clean names, clamp values, keep caps.
        for playlist in self.playlists.values_mut() {
            playlist.sanitize();
        }
        self.playlists
            .retain(|name, p| valid_key(name) && !p.items.is_empty());
        truncate_map(&mut self.playlists, MAX_PRESETS);
        for over in self.overrides.values_mut() {
            over.speed = over.speed.map(|v| if v.is_finite() { v.clamp(0.25, 4.0) } else { 1.0 });
            over.volume = over.volume.map(|v| if v.is_finite() { v.clamp(0.0, 1.0) } else { 1.0 });
            over.brightness = over
                .brightness
                .map(|v| if v.is_finite() { v.clamp(0.1, 1.5) } else { 1.0 });
        }
        self.overrides.retain(|id, _| valid_key(id));
        truncate_map(&mut self.overrides, MAX_ASSIGNMENTS);

        self.display.align_x = clamp_unit(self.display.align_x);
        self.display.align_y = clamp_unit(self.display.align_y);
        self.display.brightness = clamp_finite(self.display.brightness, 0.1, 1.5, 1.0);
        self.display.saturation = clamp_finite(self.display.saturation, 0.0, 2.0, 1.0);
        self.display.contrast = clamp_finite(self.display.contrast, 0.0, 2.0, 1.0);

        self.performance.idle_fps = self.performance.idle_fps.clamp(1, 60);
        self.audio.gain = clamp_finite(self.audio.gain, 0.0, 4.0, 1.0);
        self.audio.device = self.audio.device.take().filter(|d| !d.trim().is_empty());
        self.audio.microphone_device = self
            .audio
            .microphone_device
            .take()
            .filter(|d| !d.trim().is_empty());

        self.rules.sanitize();
        if let Some(current) = self.rules.weather.current.as_mut() {
            *current = normalize_condition(current);
        }

        if !is_valid_accent(&self.theme.accent) {
            self.theme.accent = DEFAULT_ACCENT.to_string();
        }
        self.desktop.hotkey_pause = sanitize_hotkey(&self.desktop.hotkey_pause, "Ctrl+Alt+P");
        self.desktop.hotkey_next = sanitize_hotkey(&self.desktop.hotkey_next, "Ctrl+Alt+N");
        self.desktop.hotkey_quit = sanitize_hotkey(&self.desktop.hotkey_quit, "Ctrl+Alt+Q");
    }

    /// Resolves what should play on `monitor_id` at the given local time.
    ///
    /// Precedence: a matching time schedule for this monitor (specific rules
    /// beat wildcard rules, later rules beat earlier ones), then the opt-in
    /// weather rule, then the normal assignment. The result may be a wallpaper
    /// id or `"playlist:<name>"`; use [`Config::playlist_for`] to expand it.
    pub fn resolve_assignment(&self, monitor_id: &str, weekday: u8, minute_of_day: u16) -> Option<String> {
        let mut chosen: Option<&str> = None;
        let mut specific = false;
        for rule in &self.rules.schedules {
            let monitor = rule.monitor.trim();
            let is_specific = !monitor.is_empty() && monitor != "*" && monitor == monitor_id;
            let applies = is_specific || monitor.is_empty() || monitor == "*";
            if !applies || !rule.active_at(weekday, minute_of_day) {
                continue;
            }
            if is_specific {
                chosen = Some(rule.wallpaper.as_str());
                specific = true;
            } else if !specific {
                chosen = Some(rule.wallpaper.as_str());
            }
        }
        if let Some(wallpaper) = chosen {
            return Some(wallpaper.to_string());
        }
        if let Some(wallpaper) = self.rules.weather.active_wallpaper() {
            return Some(wallpaper.to_string());
        }
        self.assignment_for(monitor_id).map(str::to_string)
    }

    /// Looks up a playlist by name (`"night"` or `"playlist:night"`).
    pub fn playlist_for(&self, name: &str) -> Option<&Playlist> {
        let name = crate::playlist::playlist_name(name).unwrap_or(name).trim();
        self.playlists.get(name)
    }

    /// Saves a copy of this config as a portable settings export.
    pub fn export_settings(&self, path: &Path) -> Result<(), CoreError> {
        self.save(path)
    }

    /// Loads a settings export or backup. Unlike [`Config::load`], a missing
    /// file is an error so a typo cannot silently replace settings with defaults.
    pub fn import_settings(path: &Path) -> Result<Config, CoreError> {
        if !path.is_file() {
            return Err(CoreError::NotFound(path.display().to_string()));
        }
        Self::load(path)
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

fn clamp_unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

fn clamp_finite(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

fn sanitize_hotkey(value: &str, fallback: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 64 || trimmed.chars().any(char::is_control) {
        fallback.to_string()
    } else {
        trimmed.to_string()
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
        assert_eq!(c.version, CONFIG_VERSION);
        assert_eq!(c.version, 2);
        assert_eq!(c.fps_cap, 60);
        assert!(!c.manual_pause);
        assert!(c.pause.on_fullscreen);
        assert!(c.pause.on_lock);
        assert!(!c.pause.on_battery);
        assert!(c.assignments.is_empty());
        assert!(c.playlists.is_empty());
        assert_eq!(c.display.fit, Fit::Cover);
        assert_eq!(c.display.brightness, 1.0);
        assert_eq!(c.performance.gpu, GpuPreference::Auto);
        assert!(c.audio.loopback && !c.audio.microphone);
        assert!(c.desktop.tray && c.desktop.close_to_tray && !c.desktop.autostart);
        assert_eq!(c.theme.accent, DEFAULT_ACCENT);
        assert!(!c.rules.weather.enabled);
    }

    #[test]
    fn roundtrip_and_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("config.json");
        assert_eq!(Config::load(&path).unwrap(), Config::default());

        let mut c = Config {
            fps_cap: 90,
            manual_pause: true,
            ..Config::default()
        };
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
        let mut c = Config {
            fps_cap: 0,
            ..Config::default()
        };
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
                    let mut c = Config {
                        fps_cap: 30 + (n + round) % 60,
                        ..Config::default()
                    };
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
    fn config_v2_fields_roundtrip_and_v1_files_still_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");

        // A v1 config has none of the v2 fields; every default must fill in.
        let v1 = r#"{
            "version": 1,
            "library_folders": ["/walls"],
            "assignments": {"D1": "aurora"},
            "presets": {"night": {"D1": "moon"}},
            "pause": {"on_fullscreen": true, "on_lock": false, "on_battery": true},
            "fps_cap": 45,
            "manual_pause": true
        }"#;
        std::fs::write(&path, v1).unwrap();
        let loaded = Config::load(&path).unwrap();
        assert_eq!(loaded.version, CONFIG_VERSION);
        assert_eq!(loaded.fps_cap, 45);
        assert_eq!(loaded.assignment_for("D1"), Some("aurora"));
        assert!(loaded.presets.contains_key("night"));
        assert!(loaded.pause.on_battery && !loaded.pause.on_lock);
        assert_eq!(loaded.display, DisplayOptions::default());
        assert_eq!(loaded.performance, PerformanceOptions::default());
        assert_eq!(loaded.audio, AudioOptions::default());
        assert_eq!(loaded.rules, AutomationRules::default());
        assert_eq!(loaded.desktop, DesktopOptions::default());
        assert_eq!(loaded.theme, ThemeOptions::default());
        assert!(loaded.playlists.is_empty() && loaded.overrides.is_empty());

        // Save a fully populated v2 config and load it back unchanged.
        let mut c = Config::default();
        c.playlists.insert(
            "night".into(),
            Playlist {
                items: vec!["aurora".into(), "moon".into()],
                interval_secs: 120,
                shuffle: true,
                tags: vec!["calm".into()],
                types: vec!["scene".into()],
            },
        );
        c.display.fit = Fit::Contain;
        c.display.align_x = 0.5;
        c.display.brightness = 0.8;
        c.display.hdr = true;
        c.performance.gpu = GpuPreference::HighPerformance;
        c.performance.reduced_motion = true;
        c.performance.pause_on_covered = true;
        c.performance.idle_fps = 10;
        c.audio.microphone = true;
        c.audio.device = Some("Speakers".into());
        c.audio.gain = 1.5;
        c.rules.apps.push(crate::AppRule {
            process: "game.exe".into(),
            title_contains: String::new(),
            action: crate::AppAction::Pause,
        });
        c.rules.schedules.push(crate::ScheduleRule {
            days: vec![1, 2, 3, 4, 5],
            start_minute: 540,
            end_minute: 1020,
            monitor: "*".into(),
            wallpaper: "playlist:night".into(),
        });
        c.rules.weather.enabled = true;
        c.rules.weather.current = Some("rain".into());
        c.rules.weather.conditions.insert("rain".into(), "rain-wall".into());
        c.desktop.autostart = true;
        c.desktop.hotkey_pause = "Ctrl+Shift+P".into();
        c.theme.accent = "#22d3ee".into();
        c.overrides.insert(
            "aurora".into(),
            WallpaperOverride {
                speed: Some(1.5),
                volume: Some(0.25),
                muted: Some(true),
                fit: Some(Fit::Fill),
                brightness: Some(1.2),
            },
        );
        c.save(&path).unwrap();
        let back = Config::load(&path).unwrap();
        assert_eq!(back, c);

        // Portable settings export/import.
        let export = dir.path().join("rustpaper-settings.json");
        c.export_settings(&export).unwrap();
        assert_eq!(Config::import_settings(&export).unwrap(), c);
        assert!(matches!(
            Config::import_settings(&dir.path().join("missing.json")),
            Err(CoreError::NotFound(_))
        ));
    }

    #[test]
    fn sanitize_clamps_v2_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let json = r#"{
            "playlists": {
                "good": {"items": [" a ", "a", ""], "interval_secs": 0, "tags": [" Calm "], "types": [" SCENE ", "bogus"]},
                "empty": {"items": []},
                "  ": {"items": ["x"]}
            },
            "display": {"brightness": 99.0, "align_x": -7.0, "align_y": 7.0, "saturation": 9.0, "contrast": -1.0, "fit": "tile"},
            "performance": {"idle_fps": 0, "gpu": "low_power"},
            "audio": {"gain": 99.0, "device": "  ", "microphone_device": "Mic"},
            "desktop": {"hotkey_pause": "  ", "hotkey_next": "Ctrl+Alt+X"},
            "theme": {"accent": "not-a-colour"},
            "overrides": {
                "ok": {"speed": 99.0, "volume": -1.0, "brightness": 9.0},
                "": {"speed": 1.0}
            },
            "rules": {
                "weather": {"enabled": true, "current": " RAIN ", "conditions": {"Rain": "r", "": "x"}},
                "apps": [{"process": " game ", "action": {"Throttle": 999}}]
            }
        }"#;
        std::fs::write(&path, json).unwrap();
        let c = Config::load(&path).unwrap();
        assert_eq!(c.playlists.len(), 1, "empty and blank-named playlists are dropped");
        let night = &c.playlists["good"];
        assert_eq!(night.items, vec!["a", "a"]);
        assert_eq!(night.interval_secs, 1);
        assert_eq!(night.tags, vec!["calm"]);
        assert_eq!(night.types, vec!["scene"]);
        assert_eq!(c.display.fit, Fit::Tile);
        assert_eq!(c.display.brightness, 1.5);
        assert_eq!(c.display.align_x, -1.0);
        assert_eq!(c.display.align_y, 1.0);
        assert_eq!(c.display.saturation, 2.0);
        assert_eq!(c.display.contrast, 0.0);
        assert_eq!(c.performance.idle_fps, 1);
        assert_eq!(c.performance.gpu, GpuPreference::LowPower);
        assert_eq!(c.audio.gain, 4.0);
        assert_eq!(c.audio.device, None);
        assert_eq!(c.audio.microphone_device.as_deref(), Some("Mic"));
        assert_eq!(c.desktop.hotkey_pause, "Ctrl+Alt+P");
        assert_eq!(c.desktop.hotkey_next, "Ctrl+Alt+X");
        assert_eq!(c.theme.accent, DEFAULT_ACCENT);
        assert_eq!(c.overrides.len(), 1);
        let over = &c.overrides["ok"];
        assert_eq!(over.speed, Some(4.0));
        assert_eq!(over.volume, Some(0.0));
        assert_eq!(over.brightness, Some(1.5));
        assert_eq!(c.rules.weather.current.as_deref(), Some("rain"));
        assert_eq!(c.rules.weather.conditions.len(), 1);
        assert_eq!(c.rules.apps[0].process, "game");
        assert_eq!(c.rules.apps[0].action, crate::AppAction::Throttle(240));
        assert!(is_valid_accent("#22d3ee") && is_valid_accent("#ABCDEF"));
        assert!(!is_valid_accent("22d3ee") && !is_valid_accent("#22d3e") && !is_valid_accent("#gggggg"));
        for (text, expected) in [("cover", Fit::Cover), ("contain", Fit::Contain), ("fill", Fit::Fill), ("tile", Fit::Tile)] {
            assert_eq!(text.parse::<Fit>().unwrap(), expected);
            assert_eq!(expected.to_string(), text);
        }
        assert!("zoom".parse::<Fit>().is_err());
        for (text, expected) in [
            ("auto", GpuPreference::Auto),
            ("high_performance", GpuPreference::HighPerformance),
            ("low_power", GpuPreference::LowPower),
            ("software", GpuPreference::Software),
            ("high", GpuPreference::HighPerformance),
            ("cpu", GpuPreference::Software),
        ] {
            assert_eq!(text.parse::<GpuPreference>().unwrap(), expected);
        }
        assert!("quantum".parse::<GpuPreference>().is_err());
    }

    #[test]
    fn resolve_assignment_uses_schedules_weather_then_assignments() {
        let mut c = Config::default();
        c.set_assignment("D1", "aurora");
        c.assign_all("moon");
        assert_eq!(c.resolve_assignment("D1", 3, 600).as_deref(), Some("aurora"));
        assert_eq!(c.resolve_assignment("D2", 3, 600).as_deref(), Some("moon"));

        // Time schedule overrides the assignment while active.
        c.rules.schedules.push(crate::ScheduleRule {
            days: vec![1, 2, 3, 4, 5],
            start_minute: 540,
            end_minute: 1020,
            monitor: String::new(),
            wallpaper: "work".into(),
        });
        assert_eq!(c.resolve_assignment("D1", 3, 600).as_deref(), Some("work"));
        assert_eq!(c.resolve_assignment("D2", 3, 600).as_deref(), Some("work"));
        assert_eq!(c.resolve_assignment("D1", 3, 500).as_deref(), Some("aurora"));

        // A monitor-specific rule beats a wildcard rule, even an earlier one.
        c.rules.schedules.push(crate::ScheduleRule {
            days: vec![] as Vec<u8>,
            start_minute: 0,
            end_minute: 1439,
            monitor: "D1".into(),
            wallpaper: "playlist:night".into(),
        });
        c.rules.schedules.insert(0, crate::ScheduleRule {
            days: vec![],
            start_minute: 0,
            end_minute: 1439,
            monitor: "*".into(),
            wallpaper: "wild".into(),
        });
        assert_eq!(c.resolve_assignment("D1", 3, 600).as_deref(), Some("playlist:night"));
        assert_eq!(c.resolve_assignment("D2", 3, 600).as_deref(), Some("work"), "later wildcard rules beat earlier ones");

        // Weather applies when no schedule matches and the rule is enabled.
        let mut c = Config::default();
        c.set_assignment("D1", "aurora");
        c.rules.weather.current = Some("rain".into());
        c.rules.weather.conditions.insert("rain".into(), "rain-wall".into());
        assert_eq!(c.resolve_assignment("D1", 0, 0).as_deref(), Some("aurora"), "disabled by default");
        c.rules.weather.enabled = true;
        assert_eq!(c.resolve_assignment("D1", 0, 0).as_deref(), Some("rain-wall"));

        // Playlist lookup accepts the bare name or the prefixed assignment.
        c.playlists.insert("night".into(), Playlist::new(vec!["a".into()], 60, false));
        assert!(c.playlist_for("playlist:night").is_some());
        assert!(c.playlist_for(" night ").is_some());
        assert!(c.playlist_for("playlist:missing").is_none());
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
