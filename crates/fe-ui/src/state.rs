//! UI state, demo data, live library mapping and the action reducer.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use eframe::egui;
use fe_core::{
    AppAction, AppRule, Config, Fit, GpuPreference, Library, MonitorInfo, MultiMonitorMode,
    Playlist, ScheduleRule, WallpaperOverride, WallpaperType,
};

use crate::art;
use crate::editor::EditorState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Library,
    Monitors,
    Playlists,
    Audio,
    Performance,
    Customise,
    Editor,
    Settings,
    About,
}

impl Page {
    /// Sidebar order with the label and icon key of each page.
    pub const NAV: [(Page, &'static str, &'static str); 9] = [
        (Page::Library, "Library", "library"),
        (Page::Monitors, "Monitors", "monitors"),
        (Page::Playlists, "Playlists", "playlists"),
        (Page::Audio, "Audio", "audio"),
        (Page::Performance, "Performance", "performance"),
        (Page::Customise, "Customise", "customise"),
        (Page::Editor, "Editor", "editor"),
        (Page::Settings, "Settings", "settings"),
        (Page::About, "About", "about"),
    ];

    pub fn label(self) -> &'static str {
        Self::NAV
            .iter()
            .find(|(page, _, _)| *page == self)
            .map(|(_, label, _)| *label)
            .unwrap_or("Page")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    All,
    Video,
    Web,
    Scene,
    Image,
    Application,
}

impl Filter {
    pub const ALL: [Filter; 6] = [
        Filter::All,
        Filter::Video,
        Filter::Web,
        Filter::Scene,
        Filter::Image,
        Filter::Application,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::Video => "Video",
            Filter::Web => "Web",
            Filter::Scene => "Scene",
            Filter::Image => "Image",
            Filter::Application => "App",
        }
    }

    pub fn matches(self, kind: &WallpaperType) -> bool {
        match self {
            Filter::All => true,
            Filter::Video => *kind == WallpaperType::Video,
            Filter::Web => *kind == WallpaperType::Web,
            Filter::Scene => *kind == WallpaperType::Scene,
            Filter::Image => *kind == WallpaperType::Image,
            Filter::Application => *kind == WallpaperType::Application,
        }
    }
}

/// Playlist filters offered as chips on the Playlists page.
pub const PLAYLIST_TYPES: [&str; 5] = ["video", "web", "scene", "image", "application"];

/// Which desktop toggle an action flips.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopToggle {
    Tray,
    CloseToTray,
    Autostart,
    Hotkeys,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleKind {
    Fullscreen,
    Lock,
    Battery,
}

#[derive(Debug, Clone)]
pub struct WallpaperItem {
    pub id: String,
    pub title: String,
    pub author: String,
    pub kind: WallpaperType,
    pub meta: String,
    pub tags: Vec<String>,
    pub preview: Option<PathBuf>,
    /// Scene content (`.pkg`, `scene.json` or a folder) used to render a CPU
    /// preview when no preview image file exists. `None` for other kinds.
    pub scene_content: Option<PathBuf>,
    pub art_seed: usize,
    pub description: String,
}

impl WallpaperItem {
    pub fn kind_label(&self) -> String {
        kind_label(&self.kind)
    }
}

pub fn kind_label(kind: &WallpaperType) -> String {
    match kind {
        WallpaperType::Video => "VIDEO".into(),
        WallpaperType::Web => "WEB".into(),
        WallpaperType::Scene => "SCENE".into(),
        WallpaperType::Image => "IMAGE".into(),
        WallpaperType::Application => "APP".into(),
        WallpaperType::Unknown(s) if s.is_empty() => "UNKNOWN".into(),
        WallpaperType::Unknown(s) => s.to_uppercase(),
    }
}

/// Bounds of the frame-rate slider shown in the UI. `config.json` accepts
/// 10..=240 (see `fe_core::MIN_FPS_CAP` / `MAX_FPS_CAP`); the slider and its
/// tick labels cover 10..=120.
pub const UI_MIN_FPS: u32 = 10;
pub const UI_MAX_FPS: u32 = 120;
/// How long a toast stays visible, in seconds.
pub const TOAST_SECONDS: f32 = 3.2;

/// Position (0..=1) of an FPS value on the UI slider.
pub fn fps_fraction(fps: u32) -> f32 {
    let fps = fps.clamp(UI_MIN_FPS, UI_MAX_FPS);
    (fps - UI_MIN_FPS) as f32 / (UI_MAX_FPS - UI_MIN_FPS) as f32
}

/// FPS value for a slider position (0..=1), rounded and clamped to the UI range.
pub fn fps_from_fraction(t: f32) -> u32 {
    let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
    let span = (UI_MAX_FPS - UI_MIN_FPS) as f32;
    ((UI_MIN_FPS as f32 + t * span).round() as u32).clamp(UI_MIN_FPS, UI_MAX_FPS)
}

pub fn kind_color(kind: &WallpaperType) -> egui::Color32 {
    match kind {
        WallpaperType::Video => crate::theme::AMBER,
        WallpaperType::Web => crate::theme::TEAL,
        WallpaperType::Scene => crate::theme::EMBER,
        WallpaperType::Image => crate::theme::SKY,
        _ => crate::theme::MUTED,
    }
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub text: String,
    pub ok: bool,
    pub at: Instant,
}

/// Loaded preview texture plus its aspect ratio (width / height).
pub struct PreviewTexture {
    pub handle: egui::TextureHandle,
    pub aspect: f32,
}

/// Actions collected while painting a frame and applied after painting.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Navigate(Page),
    SelectWallpaper(String),
    SelectMonitor(String),
    SelectFilter(Filter),
    ClearFilters,
    AssignSelected,
    Assign { wallpaper: String, monitor: String },
    ClearMonitor(String),
    TogglePause,
    ToggleRule(RuleKind),
    SetFps(u32),
    OpenImport,
    CloseImport,
    DoImport,
    Rescan,
    /// Assigns the next wallpaper in the library to the selected monitor.
    NextWallpaper,
    SelectTag(Option<String>),
    // Playlists
    SelectPlaylist(String),
    AddPlaylist(String),
    RemovePlaylist(String),
    PlaylistAddItem { playlist: String, item: String },
    PlaylistRemoveItem { playlist: String, index: usize },
    PlaylistSetInterval { playlist: String, secs: u64 },
    PlaylistToggleShuffle { playlist: String },
    PlaylistToggleTag { playlist: String, tag: String },
    PlaylistToggleType { playlist: String, kind: String },
    AssignPlaylist { playlist: String, monitor: String },
    // Audio
    SetAudioLoopback(bool),
    SetAudioMicrophone(bool),
    SetAudioGain(f32),
    SetAudioDevice(String),
    SetMicrophoneDevice(String),
    // Performance and app rules
    SetGpu(GpuPreference),
    SetReducedMotion(bool),
    SetPauseOnCovered(bool),
    SetIdleFps(u32),
    AddAppRule { process: String, title_contains: String, action: AppAction },
    RemoveAppRule(usize),
    CycleAppRuleAction(usize),
    // Customise
    SetFit(Fit),
    SetAlignX(f32),
    SetAlignY(f32),
    SetBrightness(f32),
    SetSaturation(f32),
    SetContrast(f32),
    SetHdr(bool),
    SetMultiMonitor(MultiMonitorMode),
    SetAccent(String),
    AddSchedule(ScheduleRule),
    RemoveSchedule(usize),
    UpdateSchedule { index: usize, rule: ScheduleRule },
    SetWeatherEnabled(bool),
    SetWeatherCurrent(String),
    SetWeatherMap { condition: String, wallpaper: String },
    RemoveWeatherMap(String),
    // Desktop extras, profiles and settings files
    SetDesktopToggle(DesktopToggle),
    SavePreset(String),
    ApplyPreset(String),
    DeletePreset(String),
    ExportSettings(String),
    ImportSettings(String),
    // Per-wallpaper overrides (scene editor / overrides card)
    SetOverride { id: String, over: WallpaperOverride },
    ClearOverride(String),
}

pub struct UiState {
    pub config: Config,
    pub wallpapers: Vec<WallpaperItem>,
    pub monitors: Vec<MonitorInfo>,
    pub page: Page,
    pub filter: Filter,
    pub search: String,
    pub selected_wallpaper: Option<String>,
    pub selected_monitor: Option<String>,
    pub live: bool,
    /// True when the host daemon is running (or when demo data is shown).
    pub host_running: bool,
    pub config_path: Option<PathBuf>,
    pub import_open: bool,
    pub import_path: String,
    pub import_error: Option<String>,
    pub toast: Option<Toast>,
    /// Snapshot-only hover override for cards.
    pub snapshot_hover: Option<String>,
    pub previews: HashMap<String, PreviewTexture>,
    /// Grid scroll offset in points (negative = scrolled down).
    pub grid_scroll: f32,
    /// Scroll offset of the Monitors and Settings pages, in points (>= 0).
    pub page_scroll: f32,
    /// Set while the FPS slider is dragged so the config is saved only once,
    /// when the drag ends.
    pub slider_drag_value: Option<u32>,
    /// Preview images that failed to load; retried on the next rescan.
    pub preview_misses: HashSet<String>,
    /// Set when the import modal opens so its path field receives focus.
    pub import_focus_pending: bool,
    pub pending_actions: Vec<Action>,
    /// Selected tag filter chip on the Library page.
    pub tag_filter: Option<String>,
    /// Selected playlist on the Playlists page.
    pub selected_playlist: Option<String>,
    /// Index of the app rule selected for editing on the Performance page.
    pub selected_app_rule: Option<usize>,
    /// Text and action of the "add app rule" row.
    pub new_app_process: String,
    pub new_app_title: String,
    pub new_app_action: u8,
    pub new_app_fps: u32,
    /// Draft used by the "add schedule" row on the Customise page.
    pub draft_schedule: ScheduleRule,
    /// Draft used by the "add weather mapping" row.
    pub draft_weather_condition: String,
    pub new_playlist_name: String,
    pub new_preset_name: String,
    /// Path used by the settings export/import buttons.
    pub settings_io_path: String,
    /// Scene editor state (layers, particles, effects, timeline, project).
    pub editor: EditorState,
    /// Text fields bound to the audio device ids on the Audio page.
    pub audio_device_input: String,
    pub mic_device_input: String,
    /// Text field bound to the accent colour on the Customise page.
    pub accent_input: String,
    /// Wallpaper id targeted by the per-wallpaper overrides card in the editor.
    pub override_wallpaper_id: String,
}

impl UiState {
    pub fn demo() -> Self {
        let analog = |id: &str, name: &str, x: i32, y: i32, w: u32, h: u32, primary: bool| MonitorInfo {
            id: id.into(),
            name: name.into(),
            x,
            y,
            width: w,
            height: h,
            is_primary: primary,
        };
        let mut config = Config::default();
        config.set_assignment("DISPLAY-1", "aurora-drift");
        config.set_assignment("DISPLAY-2", "tidal-glass");
        config.playlists.insert(
            "Night".into(),
            Playlist {
                items: vec![
                    "aurora-drift".into(),
                    "night-circuit".into(),
                    "paper-moon".into(),
                ],
                interval_secs: 120,
                shuffle: true,
                tags: vec!["parallax".into()],
                types: Vec::new(),
            },
        );
        config.playlists.insert(
            "Web Showcase".into(),
            Playlist {
                items: vec!["tidal-glass".into(), "signal-bloom".into()],
                interval_secs: 300,
                shuffle: false,
                tags: Vec::new(),
                types: vec!["web".into()],
            },
        );
        config.rules.apps.push(AppRule {
            process: "game.exe".into(),
            title_contains: String::new(),
            action: AppAction::Pause,
        });
        config.rules.apps.push(AppRule {
            process: "code.exe".into(),
            title_contains: String::new(),
            action: AppAction::throttle(30),
        });
        config.rules.schedules.push(ScheduleRule {
            days: vec![1, 2, 3, 4, 5],
            start_minute: 9 * 60,
            end_minute: 17 * 60,
            monitor: "*".into(),
            wallpaper: "night-circuit".into(),
        });
        config.rules.weather.conditions.insert("rain".into(), "tidal-glass".into());
        config.rules.weather.conditions.insert("snow".into(), "paper-moon".into());
        config.overrides.insert(
            "aurora-drift".into(),
            WallpaperOverride {
                speed: Some(1.25),
                volume: Some(0.8),
                muted: Some(false),
                fit: Some(Fit::Contain),
                brightness: Some(1.05),
            },
        );

        let wallpapers = vec![
            WallpaperItem {
                id: "aurora-drift".into(),
                title: "Aurora Drift".into(),
                author: "RustPaper Studio".into(),
                kind: WallpaperType::Scene,
                meta: "Scene · 2560×1440".into(),
                tags: vec!["Audio reactive".into(), "Parallax".into()],
                preview: None,
                scene_content: None,
                art_seed: 0,
                description: "Slow aurora ribbons over a quiet ridge, driven by your audio.".into(),
            },
            WallpaperItem {
                id: "ember-dunes".into(),
                title: "Ember Dunes".into(),
                author: "Mara Voss".into(),
                kind: WallpaperType::Video,
                meta: "Video · 4K loop".into(),
                tags: vec!["4K".into(), "Loop".into()],
                preview: None,
                scene_content: None,
                art_seed: 1,
                description: "A warm sun sinking into layered dunes. Hardware-decoded video loop.".into(),
            },
            WallpaperItem {
                id: "tidal-glass".into(),
                title: "Tidal Glass".into(),
                author: "RustPaper Studio".into(),
                kind: WallpaperType::Web,
                meta: "Web · WebGL".into(),
                tags: vec!["WebGL".into(), "Audio bridge".into()],
                preview: None,
                scene_content: None,
                art_seed: 2,
                description: "Translucent glass waves animated in WebGL, with an audio bridge.".into(),
            },
            WallpaperItem {
                id: "night-circuit".into(),
                title: "Night Circuit".into(),
                author: "Kito Aki".into(),
                kind: WallpaperType::Scene,
                meta: "Scene · 4K layers".into(),
                tags: vec!["Neon".into(), "Parallax".into()],
                preview: None,
                scene_content: None,
                art_seed: 3,
                description: "A neon sun and endless grid rendered from a parsed scene package.".into(),
            },
            WallpaperItem {
                id: "paper-moon".into(),
                title: "Paper Moon".into(),
                author: "Lena Ortiz".into(),
                kind: WallpaperType::Image,
                meta: "Image · 5K still".into(),
                tags: vec!["Minimal".into(), "Still".into()],
                preview: None,
                scene_content: None,
                art_seed: 4,
                description: "A cream moon over layered plum hills. Quiet, crisp and static.".into(),
            },
            WallpaperItem {
                id: "signal-bloom".into(),
                title: "Signal Bloom".into(),
                author: "RustPaper Studio".into(),
                kind: WallpaperType::Web,
                meta: "Web · Audio visualizer".into(),
                tags: vec!["Audio reactive".into(), "Web".into()],
                preview: None,
                scene_content: None,
                art_seed: 5,
                description: "Petals and spectrum bars that bloom with whatever is playing.".into(),
            },
        ];

        let monitors = vec![
            analog("DISPLAY-1", "DISPLAY 1", 0, 0, 2560, 1440, true),
            analog("DISPLAY-2", "DISPLAY 2", 2560, 360, 1920, 1080, false),
        ];

        Self {
            config,
            wallpapers,
            monitors,
            page: Page::Library,
            filter: Filter::All,
            search: String::new(),
            selected_wallpaper: Some("aurora-drift".into()),
            selected_monitor: Some("DISPLAY-1".into()),
            live: false,
            host_running: true,
            config_path: None,
            import_open: false,
            import_path: String::new(),
            import_error: None,
            toast: None,
            snapshot_hover: None,
            previews: HashMap::new(),
            grid_scroll: 0.0,
            page_scroll: 0.0,
            slider_drag_value: None,
            preview_misses: HashSet::new(),
            import_focus_pending: false,
            pending_actions: Vec::new(),
            tag_filter: None,
            selected_playlist: Some("Night".into()),
            selected_app_rule: None,
            new_app_process: String::new(),
            new_app_title: String::new(),
            new_app_action: 0,
            new_app_fps: 30,
            draft_schedule: ScheduleRule {
                days: vec![1, 2, 3, 4, 5],
                start_minute: 18 * 60,
                end_minute: 23 * 60,
                monitor: String::new(),
                wallpaper: "aurora-drift".into(),
            },
            draft_weather_condition: "clear".into(),
            new_playlist_name: String::new(),
            new_preset_name: String::new(),
            settings_io_path: fe_core::config_dir()
                .join("rustpaper-settings.json")
                .display()
                .to_string(),
            editor: EditorState::demo(),
            audio_device_input: String::new(),
            mic_device_input: String::new(),
            accent_input: fe_core::DEFAULT_ACCENT.to_string(),
            override_wallpaper_id: "aurora-drift".into(),
        }
    }

    /// Demo state tuned for the Library screenshot: one focused card, one
    /// hovered card and two live badges with a different monitor selected.
    pub fn snapshot_demo(page: Page) -> Self {
        let mut s = Self::demo();
        s.page = page;
        s.selected_wallpaper = Some("night-circuit".into());
        s.selected_monitor = Some("DISPLAY-2".into());
        s.snapshot_hover = if page == Page::Library {
            Some("ember-dunes".into())
        } else {
            None
        };
        s
    }

    /// Builds state from the real config, library and monitors (used on Windows).
    pub fn load_live() -> Self {
        Self::load_live_at(fe_core::config_path())
    }

    /// Builds state from the real config at `path`, the scanned library and
    /// the system monitors. `rustpaper --config <FILE>` passes its custom path
    /// here so the window saves to the same file the CLI and host use.
    pub fn load_live_at(path: PathBuf) -> Self {
        let (config, mut toast) = match Config::load(&path) {
            Ok(c) => (c, None),
            Err(err) => (
                Config::default(),
                Some(Toast {
                    text: format!("Config could not be read; using defaults ({err})"),
                    ok: false,
                    at: Instant::now(),
                }),
            ),
        };
        let audio_in = config.audio.device.clone().unwrap_or_default();
        let mic_in = config.audio.microphone_device.clone().unwrap_or_default();
        let accent_in = config.theme.accent.clone();
        let settings_io = path
            .parent()
            .map(|p| p.join("rustpaper-settings.json"))
            .unwrap_or_else(|| PathBuf::from("rustpaper-settings.json"))
            .display()
            .to_string();
        let mut state = Self {
            config,
            wallpapers: Vec::new(),
            monitors: Vec::new(),
            page: Page::Library,
            filter: Filter::All,
            search: String::new(),
            selected_wallpaper: None,
            selected_monitor: None,
            live: true,
            host_running: false,
            config_path: Some(path),
            import_open: false,
            import_path: String::new(),
            import_error: None,
            toast: toast.take(),
            snapshot_hover: None,
            previews: HashMap::new(),
            grid_scroll: 0.0,
            page_scroll: 0.0,
            slider_drag_value: None,
            preview_misses: HashSet::new(),
            import_focus_pending: false,
            pending_actions: Vec::new(),
            tag_filter: None,
            selected_playlist: None,
            selected_app_rule: None,
            new_app_process: String::new(),
            new_app_title: String::new(),
            new_app_action: 0,
            new_app_fps: 30,
            draft_schedule: ScheduleRule {
                days: vec![1, 2, 3, 4, 5],
                start_minute: 18 * 60,
                end_minute: 23 * 60,
                monitor: String::new(),
                wallpaper: String::new(),
            },
            draft_weather_condition: "clear".into(),
            new_playlist_name: String::new(),
            new_preset_name: String::new(),
            settings_io_path: settings_io,
            editor: EditorState::default(),
            audio_device_input: audio_in,
            mic_device_input: mic_in,
            accent_input: accent_in,
            override_wallpaper_id: String::new(),
        };
        state.rescan_library(false);
        let host_path = state.host_config_path();
        state.host_running = state.live && host_is_running(&host_path);
        state.monitors = system_monitors();
        if let Some(primary) = state.monitors.iter().find(|m| m.is_primary) {
            state.selected_monitor = Some(primary.id.clone());
        } else {
            state.selected_monitor = state.monitors.first().map(|m| m.id.clone());
        }
        state
    }

    pub fn wallpaper(&self, id: &str) -> Option<&WallpaperItem> {
        self.wallpapers.iter().find(|w| w.id == id)
    }

    pub fn monitor(&self, id: &str) -> Option<&MonitorInfo> {
        self.monitors.iter().find(|m| m.id == id)
    }

    /// Assignment for a monitor, only if the wallpaper exists in the library.
    pub fn live_on(&self, monitor_id: &str) -> Option<&str> {
        let id = self.config.assignment_for(monitor_id)?;
        if self.wallpapers.iter().any(|w| w.id == id) {
            Some(id)
        } else {
            None
        }
    }

    pub fn live_monitors(&self, wallpaper_id: &str) -> Vec<&MonitorInfo> {
        self.monitors
            .iter()
            .filter(|m| self.live_on(&m.id) == Some(wallpaper_id))
            .collect()
    }

    pub fn is_live(&self, wallpaper_id: &str) -> bool {
        !self.live_monitors(wallpaper_id).is_empty()
    }

    pub fn live_on_count(&self) -> usize {
        self.monitors
            .iter()
            .filter(|m| self.live_on(&m.id).is_some())
            .count()
    }

    pub fn selected_wallpaper_item(&self) -> Option<&WallpaperItem> {
        self.selected_wallpaper.as_deref().and_then(|id| self.wallpaper(id))
    }

    pub fn selected_monitor_info(&self) -> Option<&MonitorInfo> {
        self.selected_monitor.as_deref().and_then(|id| self.monitor(id))
    }

    /// The selected wallpaper can be assigned when a monitor is selected and
    /// that monitor does not already show it.
    pub fn can_assign_selected(&self) -> bool {
        match (self.selected_wallpaper.as_deref(), self.selected_monitor.as_deref()) {
            (Some(w), Some(m)) => {
                self.wallpaper(w).is_some() && self.monitor(m).is_some() && self.live_on(m) != Some(w)
            }
            _ => false,
        }
    }

    pub fn filtered_wallpapers(&self) -> Vec<&WallpaperItem> {
        let query = self.search.trim().to_lowercase();
        self.wallpapers
            .iter()
            .filter(|w| self.filter.matches(&w.kind))
            .filter(|w| match &self.tag_filter {
                None => true,
                Some(tag) => w.tags.iter().any(|t| t.eq_ignore_ascii_case(tag)),
            })
            .filter(|w| {
                if query.is_empty() {
                    return true;
                }
                w.title.to_lowercase().contains(&query)
                    || w.author.to_lowercase().contains(&query)
                    || w.kind_label().to_lowercase().contains(&query)
                    || w.tags.iter().any(|t| t.to_lowercase().contains(&query))
            })
            .collect()
    }

    /// All tags in the library, sorted and de-duplicated (case-insensitive).
    pub fn available_tags(&self) -> Vec<String> {
        let mut tags: Vec<String> = Vec::new();
        for w in &self.wallpapers {
            for tag in &w.tags {
                let tag = tag.trim();
                if !tag.is_empty() && !tags.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
                    tags.push(tag.to_string());
                }
            }
        }
        tags.sort_by_key(|t| t.to_lowercase());
        tags
    }

    pub fn count_for(&self, filter: Filter) -> usize {
        self.wallpapers
            .iter()
            .filter(|w| filter.matches(&w.kind))
            .count()
    }

    pub fn assigned_summary(&self) -> String {
        let n = self
            .monitors
            .iter()
            .filter(|m| self.live_on(&m.id).is_some())
            .count();
        format!("{n} of {} displays assigned", self.monitors.len())
    }

    /// Config file used by the running window (the default location unless
    /// `--config <FILE>` was passed). The host daemon uses the same path so
    /// liveness and reload notifications target the right instance.
    pub fn host_config_path(&self) -> PathBuf {
        self.config_path.clone().unwrap_or_else(fe_core::config_path)
    }

    pub fn toast_visible(&self) -> Option<(&str, bool)> {
        let t = self.toast.as_ref()?;
        if t.at.elapsed().as_secs_f32() > TOAST_SECONDS {
            None
        } else {
            Some((&t.text, t.ok))
        }
    }

    /// True when a toast exists but its display time has elapsed.
    pub fn toast_expired(&self) -> bool {
        self.toast
            .as_ref()
            .map(|t| t.at.elapsed().as_secs_f32() > TOAST_SECONDS)
            .unwrap_or(false)
    }

    pub fn notify(&mut self, ok: bool, text: impl Into<String>) {
        self.toast = Some(Toast {
            text: text.into(),
            ok,
            at: Instant::now(),
        });
    }

    /// Saves the config in live mode. Returns false (after showing an error
    /// toast) when the file could not be written. Demo mode returns true.
    pub fn persist(&mut self) -> bool {
        if !self.live {
            return true;
        }
        let Some(path) = self.config_path.clone() else {
            return true;
        };
        match self.config.save(&path) {
            Ok(()) => true,
            Err(err) => {
                self.notify(false, format!("Could not save settings: {err}"));
                false
            }
        }
    }

    /// Applies `change` to the config, saves it in live mode (rolling back on
    /// failure) and asks a running host to reload its config. Returns true
    /// when the change was kept.
    pub fn update_config(&mut self, change: impl FnOnce(&mut Config)) -> bool {
        let previous = self.config.clone();
        change(&mut self.config);
        if self.live && !self.persist() {
            self.config = previous;
            return false;
        }
        if self.live {
            let host_path = self.host_config_path();
            self.host_running = notify_host_rescan(&host_path);
        }
        true
    }

    /// Like [`Self::update_config`] for changes whose save result the caller
    /// does not need to branch on.
    pub fn apply_config(&mut self, change: impl FnOnce(&mut Config)) {
        let _ = self.update_config(change);
    }

    pub fn assign(&mut self, wallpaper_id: &str, monitor_id: &str) {
        let monitor_label = self
            .monitor(monitor_id)
            .map(|m| m.name.clone())
            .unwrap_or_else(|| monitor_id.to_string());
        let title = self
            .wallpaper(wallpaper_id)
            .map(|w| w.title.clone())
            .unwrap_or_else(|| wallpaper_id.to_string());
        if self.wallpaper(wallpaper_id).is_none() || self.monitor(monitor_id).is_none() {
            self.notify(false, "That wallpaper or display is no longer available.");
            return;
        }
        let previous = self.config.clone();
        self.config.set_assignment(monitor_id, wallpaper_id);
        if self.live && !self.persist() {
            // Keep memory and disk in agreement when the save fails.
            self.config = previous;
            return;
        }
        if self.live {
            let host_path = self.host_config_path();
            let host_ok = notify_host_rescan(&host_path);
            self.host_running = host_ok;
            self.notify(
                true,
                if host_ok {
                    format!("{title} is now live on {monitor_label}")
                } else {
                    format!("{title} assigned to {monitor_label} · host not running")
                },
            );
        } else {
            self.notify(true, format!("{title} set on {monitor_label}"));
        }
    }

    fn rescan_library(&mut self, notify: bool) {
        if self.live {
        let library = Library::scan(&self.config.library_folders);
        let mut items: Vec<WallpaperItem> = library
            .entries
            .into_iter()
            .filter(|e| e.valid && e.wallpaper_type.is_supported())
            .map(|e| {
                let title = e.title.clone();
                let kind = e.wallpaper_type.clone();
                let meta_suffix = match kind {
                    WallpaperType::Video => "Media Foundation".to_string(),
                    WallpaperType::Web => "Built-in web engine".to_string(),
                    WallpaperType::Scene => "Scene package".to_string(),
                    WallpaperType::Image => {
                        let dims = e
                            .content_file
                            .as_deref()
                            .and_then(|p| image::image_dimensions(p).ok())
                            .map(|(w, h)| format!("{w}×{h}"));
                        dims.unwrap_or_else(|| "Still image".into())
                    }
                    _ => "Local".into(),
                };
                let mut tags: Vec<String> = e
                    .project
                    .tags
                    .iter()
                    .filter(|t| !t.trim().is_empty())
                    .take(2)
                    .cloned()
                    .collect();
                if tags.is_empty() {
                    tags.push("Local".into());
                }
                let preview = e.preview.clone().or_else(|| {
                    if e.wallpaper_type == WallpaperType::Image {
                        e.content_file.clone()
                    } else {
                        None
                    }
                });
                let scene_content = if e.wallpaper_type == WallpaperType::Scene {
                    e.content_file.clone()
                } else {
                    None
                };
                WallpaperItem {
                    id: e.id.clone(),
                    art_seed: art::seed_for_id(&e.id),
                    title,
                    author: e
                        .project
                        .author
                        .clone()
                        .filter(|a| !a.trim().is_empty())
                        .unwrap_or_else(|| "Your library".into()),
                    meta: format!("{} · {}", kind_label(&kind), meta_suffix),
                    kind,
                    tags,
                    preview,
                    scene_content,
                    description: if e.description.trim().is_empty() {
                        "Imported from your local library.".into()
                    } else {
                        e.description.clone()
                    },
                }
            })
            .collect();
        items.sort_by_key(|a| a.title.to_lowercase());
        self.wallpapers = items;

        // Drop textures for wallpapers that vanished or whose preview failed.
        let live_ids: Vec<String> = self.wallpapers.iter().map(|w| w.id.clone()).collect();
        self.previews.retain(|id, _| live_ids.contains(id));
        }

        let ids: Vec<String> = self.wallpapers.iter().map(|w| w.id.clone()).collect();
        self.preview_misses.retain(|id| ids.contains(id));
        if self
            .selected_wallpaper
            .as_ref()
            .map(|id| !ids.contains(id))
            .unwrap_or(true)
        {
            self.selected_wallpaper = self.wallpapers.first().map(|w| w.id.clone());
        }
        let monitor_ids: Vec<String> = self.monitors.iter().map(|m| m.id.clone()).collect();
        if self
            .selected_monitor
            .as_ref()
            .map(|id| !monitor_ids.contains(id))
            .unwrap_or(true)
        {
            self.selected_monitor = self.monitors.first().map(|m| m.id.clone());
        }
        if self.override_wallpaper_id.trim().is_empty() {
            self.override_wallpaper_id = self
                .selected_wallpaper
                .clone()
                .or_else(|| self.wallpapers.first().map(|w| w.id.clone()))
                .unwrap_or_default();
        }
        if notify {
            if self.live {
                let n = self.wallpapers.len();
                self.notify(true, format!("Library refreshed · {n} wallpaper{}", if n == 1 { "" } else { "s" }));
            } else {
                self.notify(true, "Library is up to date · 6 sample wallpapers");
            }
        }
    }

    pub fn rescan(&mut self) {
        if self.live {
            self.monitors = system_monitors();
        }
        // Retry preview images that failed earlier (the file may only have
        // appeared after the first scan).
        for id in std::mem::take(&mut self.preview_misses) {
            self.previews.remove(&id);
        }
        self.rescan_library(true);
    }

    fn do_import(&mut self) {
        let raw = self.import_path.trim().trim_matches('"').to_string();
        if raw.is_empty() {
            self.import_error = Some("Enter a wallpaper folder or a video/image file path.".into());
            return;
        }
        if !self.live {
            self.import_error = Some(
                "Importing works in the installed Windows app. This demo shows sample wallpapers."
                    .into(),
            );
            return;
        }
        self.import_source(&raw);
    }

    /// Imports `raw` (a folder, video or image path). On success the modal
    /// closes and the new wallpaper is selected; on failure `import_error` is
    /// set so the open modal can show it.
    fn import_source(&mut self, raw: &str) {
        let source = PathBuf::from(raw);
        match fe_core::import_wallpaper(&mut self.config, &source) {
            Ok(entry) => {
                let id = entry.id.clone();
                let title = entry.title.clone();
                self.import_open = false;
                self.import_focus_pending = false;
                self.import_path.clear();
                self.import_error = None;
                self.rescan_library(false);
                self.selected_wallpaper = Some(id);
                self.filter = Filter::All;
                self.search.clear();
                self.grid_scroll = 0.0;
                let host_path = self.host_config_path();
                let host_ok = notify_host_rescan(&host_path);
                self.host_running = host_ok;
                if host_ok {
                    self.notify(true, format!("Imported {title}"));
                } else {
                    self.notify(true, format!("Imported {title} into your library"));
                }
            }
            Err(err) => {
                let message = err.to_string();
                self.import_error = Some(message.clone());
                if !self.import_open {
                    self.notify(false, format!("Import failed: {message}"));
                }
            }
        }
    }

    /// Handles a dropped file or folder. In live mode it imports the path and
    /// opens the import modal with the error when that fails; in demo mode it
    /// explains that importing needs the Windows app.
    pub fn begin_drop_import(&mut self, path: &Path) {
        if !self.live {
            self.notify(
                false,
                "Drag-and-drop import works in the Windows app. This demo uses sample wallpapers.",
            );
            return;
        }
        let raw = path.display().to_string();
        self.import_path = raw.clone();
        self.import_error = None;
        self.import_source(&raw);
        if self.import_open {
            self.import_focus_pending = true;
        }
    }

    /// Applies one action. Returns true when the action changed data that the
    /// live host should reload.
    pub fn apply(&mut self, action: Action) {
        match action {
            Action::Navigate(page) => {
                if self.page != page {
                    self.page = page;
                    self.page_scroll = 0.0;
                    self.slider_drag_value = None;
                }
            }
            Action::SelectWallpaper(id) => self.selected_wallpaper = Some(id),
            Action::SelectMonitor(id) => self.selected_monitor = Some(id),
            Action::SelectFilter(filter) => self.filter = filter,
            Action::ClearFilters => {
                self.filter = Filter::All;
                self.search.clear();
                self.tag_filter = None;
            }
            Action::AssignSelected => {
                if let (Some(w), Some(m)) = (
                    self.selected_wallpaper.clone(),
                    self.selected_monitor.clone(),
                ) {
                    self.assign(&w, &m);
                }
            }
            Action::Assign { wallpaper, monitor } => self.assign(&wallpaper, &monitor),
            Action::ClearMonitor(monitor) => {
                let label = self
                    .monitor(&monitor)
                    .map(|m| m.name.clone())
                    .unwrap_or_else(|| monitor.clone());
                let previous = self.config.clone();
                self.config.clear_assignment(&monitor);
                if self.live && !self.persist() {
                    self.config = previous;
                    return;
                }
                if self.live {
                    let host_path = self.host_config_path();
                    let host_ok = notify_host_rescan(&host_path);
                    self.host_running = host_ok;
                    self.notify(
                        true,
                        if host_ok {
                            format!("Cleared {label}")
                        } else {
                            format!("Cleared {label} · host not running")
                        },
                    );
                } else {
                    self.notify(true, format!("Cleared {label}"));
                }
            }
            Action::TogglePause => {
                let previous = self.config.manual_pause;
                self.config.manual_pause = !previous;
                if self.live && !self.persist() {
                    self.config.manual_pause = previous;
                    return;
                }
                let paused = self.config.manual_pause;
                if self.live {
                    let host_path = self.host_config_path();
                    self.host_running = notify_host_rescan(&host_path);
                }
                self.notify(true, if paused { "Wallpapers paused" } else { "Wallpapers resumed" });
            }
            Action::ToggleRule(rule) => {
                let previous = self.config.pause.clone();
                match rule {
                    RuleKind::Fullscreen => self.config.pause.on_fullscreen = !self.config.pause.on_fullscreen,
                    RuleKind::Lock => self.config.pause.on_lock = !self.config.pause.on_lock,
                    RuleKind::Battery => self.config.pause.on_battery = !self.config.pause.on_battery,
                }
                if self.live && !self.persist() {
                    self.config.pause = previous;
                    return;
                }
                if self.live {
                    let host_path = self.host_config_path();
                    let _ = notify_host_rescan(&host_path);
                }
            }
            Action::SetFps(fps) => {
                let fps = fps.clamp(fe_core::MIN_FPS_CAP, fe_core::MAX_FPS_CAP);
                if fps != self.config.fps_cap {
                    let previous = self.config.fps_cap;
                    self.config.fps_cap = fps;
                    if self.live && !self.persist() {
                        self.config.fps_cap = previous;
                        return;
                    }
                    if self.live {
                        let host_path = self.host_config_path();
                        let _ = notify_host_rescan(&host_path);
                    }
                }
            }
            Action::OpenImport => {
                self.import_open = true;
                self.import_error = None;
                self.import_focus_pending = true;
            }
            Action::CloseImport => {
                self.import_open = false;
                self.import_error = None;
                self.import_focus_pending = false;
            }
            Action::DoImport => self.do_import(),
            Action::Rescan => self.rescan(),
            Action::NextWallpaper => {
                if let Some(monitor) = self.selected_monitor.clone() {
                    if !self.wallpapers.is_empty() {
                        let current = self.config.assignment_for(&monitor).map(str::to_string);
                        let pos = current
                            .as_deref()
                            .and_then(|c| self.wallpapers.iter().position(|w| w.id == c));
                        let next = match pos {
                            Some(i) => (i + 1) % self.wallpapers.len(),
                            None => 0,
                        };
                        let id = self.wallpapers[next].id.clone();
                        self.assign(&id, &monitor);
                    }
                }
            }
            Action::SelectTag(tag) => {
                self.tag_filter = tag
                    .map(|t| t.trim().to_string())
                    .filter(|t| !t.is_empty());
            }
            Action::SelectPlaylist(name) => {
                if self.config.playlists.contains_key(&name) {
                    self.selected_playlist = Some(name);
                }
            }
            Action::AddPlaylist(name) => {
                let name = name.trim().to_string();
                if name.is_empty() {
                    self.notify(false, "Enter a playlist name first.");
                    return;
                }
                if self.config.playlists.contains_key(&name) {
                    self.selected_playlist = Some(name.clone());
                    self.notify(false, format!("Playlist {name} already exists"));
                    return;
                }
                let seed = self
                    .selected_wallpaper
                    .clone()
                    .filter(|id| self.wallpaper(id).is_some())
                    .or_else(|| self.wallpapers.first().map(|w| w.id.clone()));
                let Some(seed) = seed else {
                    self.notify(false, "Import a wallpaper before creating a playlist.");
                    return;
                };
                let insert_name = name.clone();
                if self.update_config(move |c| {
                    c.playlists
                        .insert(insert_name, Playlist::new(vec![seed], 120, false));
                }) {
                    self.selected_playlist = Some(name.clone());
                    self.notify(true, format!("Playlist {name} created"));
                }
            }
            Action::RemovePlaylist(name) => {
                if !self.config.playlists.contains_key(&name) {
                    return;
                }
                let key = name.clone();
                if self.update_config(move |c| {
                    c.playlists.remove(&key);
                }) {
                    if self.selected_playlist.as_deref() == Some(name.as_str()) {
                        self.selected_playlist = self.config.playlists.keys().next().cloned();
                    }
                    self.notify(true, format!("Playlist {name} removed"));
                }
            }
            Action::PlaylistAddItem { playlist, item } => {
                if self.wallpaper(&item).is_none() {
                    return;
                }
                let (pl, it) = (playlist.clone(), item.clone());
                let added = self.update_config(move |c| {
                    if let Some(p) = c.playlists.get_mut(&pl) {
                        if !p.items.contains(&it) {
                            p.items.push(it);
                        }
                    }
                });
                if added {
                    self.notify(true, format!("Added {item} to {playlist}"));
                }
            }
            Action::PlaylistRemoveItem { playlist, index } => {
                let pl = playlist.clone();
                let removed = self
                    .config
                    .playlists
                    .get(&playlist)
                    .map(|p| index < p.items.len())
                    .unwrap_or(false);
                if !removed {
                    return;
                }
                let changed = self.update_config(move |c| {
                    if let Some(p) = c.playlists.get_mut(&pl) {
                        if index < p.items.len() {
                            p.items.remove(index);
                        }
                    }
                });
                if changed {
                    // The config sanitizer drops empty playlists on load/save, so
                    // drop them in memory too and keep the selection valid.
                    self.config.playlists.retain(|_, p| !p.items.is_empty());
                    if !self.config.playlists.contains_key(&playlist) {
                        self.selected_playlist = self.config.playlists.keys().next().cloned();
                        self.notify(true, format!("Playlist {playlist} is empty and was removed"));
                    }
                }
            }
            Action::PlaylistSetInterval { playlist, secs } => {
                let secs = secs.clamp(5, fe_core::MAX_INTERVAL_SECS);
                let pl = playlist.clone();
                self.apply_config(move |c| {
                    if let Some(p) = c.playlists.get_mut(&pl) {
                        p.interval_secs = secs;
                    }
                });
            }
            Action::PlaylistToggleShuffle { playlist } => {
                let pl = playlist.clone();
                self.apply_config(move |c| {
                    if let Some(p) = c.playlists.get_mut(&pl) {
                        p.shuffle = !p.shuffle;
                    }
                });
            }
            Action::PlaylistToggleTag { playlist, tag } => {
                let tag = tag.trim().to_ascii_lowercase();
                if tag.is_empty() {
                    return;
                }
                let pl = playlist.clone();
                self.apply_config(move |c| {
                    if let Some(p) = c.playlists.get_mut(&pl) {
                        if let Some(pos) = p.tags.iter().position(|t| t == &tag) {
                            p.tags.remove(pos);
                        } else {
                            p.tags.push(tag);
                        }
                    }
                });
            }
            Action::PlaylistToggleType { playlist, kind } => {
                let kind = kind.trim().to_ascii_lowercase();
                if !PLAYLIST_TYPES.contains(&kind.as_str()) {
                    return;
                }
                let pl = playlist.clone();
                self.apply_config(move |c| {
                    if let Some(p) = c.playlists.get_mut(&pl) {
                        if let Some(pos) = p.types.iter().position(|t| t == &kind) {
                            p.types.remove(pos);
                        } else {
                            p.types.push(kind);
                        }
                    }
                });
            }
            Action::AssignPlaylist { playlist, monitor } => {
                let monitor_label = self
                    .monitor(&monitor)
                    .map(|m| m.name.clone())
                    .unwrap_or_else(|| monitor.clone());
                if !self.config.playlists.contains_key(&playlist) || self.monitor(&monitor).is_none() {
                    self.notify(false, "That playlist or display is no longer available.");
                    return;
                }
                let value = format!("playlist:{playlist}");
                let mon = monitor.clone();
                if self.update_config(move |c| c.set_assignment(&mon, &value)) {
                    self.notify(true, format!("Playlist {playlist} is now live on {monitor_label}"));
                }
            }
            Action::SetAudioLoopback(on) => {
                if self.update_config(move |c| c.audio.loopback = on) {
                    self.notify(true, if on { "System audio capture on" } else { "System audio capture off" });
                }
            }
            Action::SetAudioMicrophone(on) => {
                if self.update_config(move |c| c.audio.microphone = on) {
                    self.notify(true, if on { "Microphone capture on" } else { "Microphone capture off" });
                }
            }
            Action::SetAudioGain(gain) => {
                let gain = if gain.is_finite() { gain.clamp(0.0, 4.0) } else { 1.0 };
                self.apply_config(move |c| c.audio.gain = gain);
            }
            Action::SetAudioDevice(device) => {
                let device = device.trim().to_string();
                self.audio_device_input = device.clone();
                let value = (!device.is_empty()).then_some(device);
                self.apply_config(move |c| c.audio.device = value);
            }
            Action::SetMicrophoneDevice(device) => {
                let device = device.trim().to_string();
                self.mic_device_input = device.clone();
                let value = (!device.is_empty()).then_some(device);
                self.apply_config(move |c| c.audio.microphone_device = value);
            }
            Action::SetGpu(gpu) => {
                if self.update_config(move |c| c.performance.gpu = gpu) {
                    self.notify(true, format!("GPU preference: {gpu}"));
                }
            }
            Action::SetReducedMotion(on) => {
                self.apply_config(move |c| c.performance.reduced_motion = on);
            }
            Action::SetPauseOnCovered(on) => {
                self.apply_config(move |c| c.performance.pause_on_covered = on);
            }
            Action::SetIdleFps(fps) => {
                let fps = fps.clamp(1, 60);
                self.apply_config(move |c| c.performance.idle_fps = fps);
            }
            Action::AddAppRule { process, title_contains, action } => {
                let process = process.trim().to_string();
                let title_contains = title_contains.trim().to_string();
                if process.is_empty() && title_contains.is_empty() {
                    self.notify(false, "An app rule needs a process name or a window title.");
                    return;
                }
                let action = match action {
                    AppAction::Throttle(fps) => AppAction::throttle(fps),
                    other => other,
                };
                if self.update_config(move |c| {
                    if c.rules.apps.len() < fe_core::MAX_RULES {
                        c.rules.apps.push(AppRule {
                            process,
                            title_contains,
                            action,
                        });
                    }
                }) {
                    self.new_app_process.clear();
                    self.new_app_title.clear();
                    self.notify(true, "App rule added");
                }
            }
            Action::RemoveAppRule(index) => {
                if index >= self.config.rules.apps.len() {
                    return;
                }
                if self.update_config(move |c| {
                    if index < c.rules.apps.len() {
                        c.rules.apps.remove(index);
                    }
                }) {
                    self.selected_app_rule = None;
                    self.notify(true, "App rule removed");
                }
            }
            Action::CycleAppRuleAction(index) => {
                let Some(rule) = self.config.rules.apps.get(index).cloned() else {
                    return;
                };
                let next = match rule.action {
                    AppAction::Pause => AppAction::Play,
                    AppAction::Play => AppAction::throttle(30),
                    AppAction::Throttle(_) => AppAction::Pause,
                };
                self.apply_config(move |c| {
                    if let Some(r) = c.rules.apps.get_mut(index) {
                        r.action = next;
                    }
                });
            }
            Action::SetFit(fit) => {
                self.apply_config(move |c| c.display.fit = fit);
            }
            Action::SetAlignX(v) => {
                let v = if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 };
                self.apply_config(move |c| c.display.align_x = v);
            }
            Action::SetAlignY(v) => {
                let v = if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 };
                self.apply_config(move |c| c.display.align_y = v);
            }
            Action::SetBrightness(v) => {
                let v = if v.is_finite() { v.clamp(0.1, 1.5) } else { 1.0 };
                self.apply_config(move |c| c.display.brightness = v);
            }
            Action::SetSaturation(v) => {
                let v = if v.is_finite() { v.clamp(0.0, 2.0) } else { 1.0 };
                self.apply_config(move |c| c.display.saturation = v);
            }
            Action::SetContrast(v) => {
                let v = if v.is_finite() { v.clamp(0.0, 2.0) } else { 1.0 };
                self.apply_config(move |c| c.display.contrast = v);
            }
            Action::SetHdr(on) => {
                self.apply_config(move |c| c.display.hdr = on);
            }
            Action::SetMultiMonitor(mode) => {
                if self.update_config(move |c| c.display.multi_monitor = mode) {
                    self.notify(true, format!("Multi-monitor mode: {mode}"));
                }
            }
            Action::SetAccent(color) => {
                let color = color.trim().to_string();
                if !fe_core::is_valid_accent(&color) {
                    self.notify(false, format!("Accent must be a #rrggbb colour, not '{color}'"));
                    return;
                }
                let value = color.clone();
                self.accent_input = color.clone();
                if self.update_config(move |c| c.theme.accent = value) {
                    self.notify(true, format!("Accent colour set to {color}"));
                }
            }
            Action::AddSchedule(rule) => {
                let mut rule = rule;
                rule.wallpaper = rule.wallpaper.trim().to_string();
                if rule.wallpaper.is_empty() {
                    self.notify(false, "Pick a wallpaper for the schedule.");
                    return;
                }
                rule.monitor = rule.monitor.trim().to_string();
                rule.days.retain(|d| *d < 7);
                rule.days.sort_unstable();
                rule.days.dedup();
                rule.start_minute = rule.start_minute.min(1439);
                rule.end_minute = rule.end_minute.min(1440);
                if self.update_config(move |c| {
                    if c.rules.schedules.len() < fe_core::MAX_RULES {
                        c.rules.schedules.push(rule);
                    }
                }) {
                    self.notify(true, "Schedule added");
                }
            }
            Action::RemoveSchedule(index) => {
                if index >= self.config.rules.schedules.len() {
                    return;
                }
                if self.update_config(move |c| {
                    if index < c.rules.schedules.len() {
                        c.rules.schedules.remove(index);
                    }
                }) {
                    self.notify(true, "Schedule removed");
                }
            }
            Action::UpdateSchedule { index, rule } => {
                if index >= self.config.rules.schedules.len() {
                    return;
                }
                let mut rule = rule;
                rule.wallpaper = rule.wallpaper.trim().to_string();
                if rule.wallpaper.is_empty() {
                    return;
                }
                if self.update_config(move |c| {
                    if let Some(slot) = c.rules.schedules.get_mut(index) {
                        *slot = rule;
                    }
                }) {
                    self.notify(true, "Schedule updated");
                }
            }
            Action::SetWeatherEnabled(on) => {
                if self.update_config(move |c| c.rules.weather.enabled = on) {
                    self.notify(true, if on { "Weather rule on (local condition only)" } else { "Weather rule off" });
                }
            }
            Action::SetWeatherCurrent(condition) => {
                let condition = condition.trim().to_ascii_lowercase();
                let value = (!condition.is_empty()).then_some(condition);
                let label = value.clone();
                if self.update_config(move |c| c.rules.weather.current = value) {
                    self.notify(true, match label { Some(v) => format!("Weather condition: {v}"), None => "Weather condition cleared".into() });
                }
            }
            Action::SetWeatherMap { condition, wallpaper } => {
                let condition = fe_core::normalize_condition(&condition);
                let wallpaper = wallpaper.trim().to_string();
                if condition.is_empty() || wallpaper.is_empty() {
                    self.notify(false, "A weather mapping needs a condition and a wallpaper.");
                    return;
                }
                if self.update_config(move |c| {
                    c.rules.weather.conditions.insert(condition, wallpaper);
                }) {
                    self.notify(true, "Weather mapping saved");
                }
            }
            Action::RemoveWeatherMap(condition) => {
                let key = fe_core::normalize_condition(&condition);
                if self.update_config(move |c| {
                    c.rules.weather.conditions.remove(&key);
                }) {
                    self.notify(true, "Weather mapping removed");
                }
            }
            Action::SetDesktopToggle(toggle) => match toggle {
                DesktopToggle::Tray => {
                    let on = !self.config.desktop.tray;
                    if self.update_config(move |c| c.desktop.tray = on) {
                        self.notify(true, if on { "Tray icon on" } else { "Tray icon off" });
                    }
                }
                DesktopToggle::CloseToTray => {
                    let on = !self.config.desktop.close_to_tray;
                    self.apply_config(move |c| c.desktop.close_to_tray = on);
                }
                DesktopToggle::Hotkeys => {
                    let on = !self.config.desktop.hotkeys;
                    if self.update_config(move |c| c.desktop.hotkeys = on) {
                        self.notify(true, if on { "Global hotkeys on" } else { "Global hotkeys off" });
                    }
                }
                DesktopToggle::Autostart => {
                    let on = !self.config.desktop.autostart;
                    if self.live {
                        if let Err(err) = crate::desktop::set_autostart(on) {
                            self.notify(false, format!("Autostart: {err}"));
                            return;
                        }
                    }
                    if self.update_config(move |c| c.desktop.autostart = on) {
                        self.notify(true, if on { "Start with Windows on" } else { "Start with Windows off" });
                    }
                }
            },
            Action::SavePreset(name) => {
                let name = name.trim().to_string();
                if name.is_empty() {
                    self.notify(false, "Enter a profile name first.");
                    return;
                }
                let key = name.clone();
                if self.update_config(move |c| c.save_preset(&key)) {
                    self.new_preset_name.clear();
                    self.notify(true, format!("Profile {name} saved"));
                }
            }
            Action::ApplyPreset(name) => {
                let name = name.trim().to_string();
                if !self.config.presets.contains_key(&name) {
                    self.notify(false, format!("Profile {name} does not exist"));
                    return;
                }
                let key = name.clone();
                if self.update_config(move |c| {
                    c.apply_preset(&key);
                }) {
                    self.notify(true, format!("Profile {name} applied"));
                }
            }
            Action::DeletePreset(name) => {
                let name = name.trim().to_string();
                if !self.config.presets.contains_key(&name) {
                    return;
                }
                let key = name.clone();
                if self.update_config(move |c| {
                    c.presets.remove(&key);
                }) {
                    self.notify(true, format!("Profile {name} deleted"));
                }
            }
            Action::ExportSettings(path) => {
                let raw = path.trim().trim_matches('"').to_string();
                if raw.is_empty() {
                    self.notify(false, "Enter a file path for the settings export.");
                    return;
                }
                match self.config.export_settings(Path::new(&raw)) {
                    Ok(()) => self.notify(true, format!("Settings exported to {raw}")),
                    Err(err) => self.notify(false, format!("Could not export settings: {err}")),
                }
            }
            Action::ImportSettings(path) => {
                let raw = path.trim().trim_matches('"').to_string();
                if raw.is_empty() {
                    self.notify(false, "Enter a settings file to import.");
                    return;
                }
                match Config::import_settings(Path::new(&raw)) {
                    Ok(imported) => {
                        let previous = std::mem::replace(&mut self.config, imported);
                        if self.live && !self.persist() {
                            self.config = previous;
                            return;
                        }
                        if self.live {
                            let host_path = self.host_config_path();
                            self.host_running = notify_host_rescan(&host_path);
                        }
                        if self
                            .selected_playlist
                            .as_ref()
                            .map(|p| !self.config.playlists.contains_key(p))
                            .unwrap_or(true)
                        {
                            self.selected_playlist = self.config.playlists.keys().next().cloned();
                        }
                        self.notify(true, format!("Settings imported from {raw}"));
                    }
                    Err(err) => self.notify(false, format!("Could not import settings: {err}")),
                }
            }
            Action::SetOverride { id, over } => {
                let id = id.trim().to_string();
                if id.is_empty() {
                    self.notify(false, "Enter a wallpaper id for the override.");
                    return;
                }
                let key = id.clone();
                if self.update_config(move |c| {
                    c.overrides.insert(key, over);
                }) {
                    self.notify(true, format!("Override saved for {id}"));
                }
            }
            Action::ClearOverride(id) => {
                let id = id.trim().to_string();
                if id.is_empty() {
                    self.notify(false, "Enter a wallpaper id first.");
                    return;
                }
                if !self.config.overrides.contains_key(&id) {
                    self.notify(false, format!("No override saved for {id}"));
                    return;
                }
                let key = id.clone();
                if self.update_config(move |c| {
                    c.overrides.remove(&key);
                }) {
                    self.notify(true, format!("Override cleared for {id}"));
                }
            }
        }
    }

    /// Applies queued actions and returns the number applied.
    pub fn apply_pending(&mut self) -> usize {
        let actions = std::mem::take(&mut self.pending_actions);
        let n = actions.len();
        for action in actions {
            self.apply(action);
        }
        n
    }
}

fn system_monitors() -> Vec<MonitorInfo> {
    #[cfg(windows)]
    {
        fe_host::enumerate_monitors()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Asks the host daemon for `config_path` to reload config/monitors. Returns
/// true when a live daemon received the request. Liveness comes from the
/// daemon's kernel mutex, so a crashed host is never reported as running.
#[cfg(windows)]
fn notify_host_rescan(config_path: &Path) -> bool {
    fe_host::request_reload_for(config_path)
}

#[cfg(not(windows))]
fn notify_host_rescan(_config_path: &Path) -> bool {
    false
}

#[cfg(windows)]
pub(crate) fn host_is_running(config_path: &Path) -> bool {
    fe_host::is_running_for(config_path)
}

#[cfg(not(windows))]
fn host_is_running(_config_path: &Path) -> bool {
    false
}

/// Re-export for tests and callers that build a preset map.
pub fn assignments_snapshot(config: &Config) -> BTreeMap<String, String> {
    config.assignments.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_state_has_expected_content_and_assignments() {
        let s = UiState::demo();
        assert_eq!(s.wallpapers.len(), 6);
        assert_eq!(s.monitors.len(), 2);
        assert_eq!(s.live_on("DISPLAY-1"), Some("aurora-drift"));
        assert_eq!(s.live_on("DISPLAY-2"), Some("tidal-glass"));
        assert!(s.is_live("aurora-drift"));
        assert!(!s.is_live("night-circuit"));
        assert!(s.monitors.iter().any(|m| m.is_primary));
    }

    #[test]
    fn filters_and_search_combine() {
        let mut s = UiState::demo();
        assert_eq!(s.filtered_wallpapers().len(), 6);
        s.filter = Filter::Scene;
        assert_eq!(s.filtered_wallpapers().len(), 2);
        s.search = "aurora".into();
        let hits = s.filtered_wallpapers();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "aurora-drift");
        s.filter = Filter::Web;
        assert!(s.filtered_wallpapers().is_empty());
        s.apply(Action::ClearFilters);
        assert_eq!(s.filtered_wallpapers().len(), 6);
        s.search = "AUDIO".into();
        assert_eq!(s.filtered_wallpapers().len(), 3);
    }

    #[test]
    fn snapshot_demo_highlights_three_states() {
        let s = UiState::snapshot_demo(Page::Library);
        assert_eq!(s.selected_wallpaper.as_deref(), Some("night-circuit"));
        assert_eq!(s.selected_monitor.as_deref(), Some("DISPLAY-2"));
        assert_eq!(s.snapshot_hover.as_deref(), Some("ember-dunes"));
        assert!(s.can_assign_selected());
    }

    #[test]
    fn assigning_updates_config_and_selection_guard() {
        let mut s = UiState::demo();
        s.selected_wallpaper = Some("night-circuit".into());
        s.selected_monitor = Some("DISPLAY-2".into());
        assert!(s.can_assign_selected());
        s.apply(Action::AssignSelected);
        assert_eq!(s.live_on("DISPLAY-2"), Some("night-circuit"));
        assert!(!s.can_assign_selected());
        let ids: Vec<&str> = s
            .live_monitors("night-circuit")
            .iter()
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(ids, vec!["DISPLAY-2"]);
        assert!(s.toast.is_some());

        // Clearing falls back to no assignment.
        s.apply(Action::ClearMonitor("DISPLAY-2".into()));
        assert_eq!(s.live_on("DISPLAY-2"), None);
        assert!(s.can_assign_selected());

        // Direct assign ignores unknown ids.
        s.apply(Action::Assign {
            wallpaper: "missing".into(),
            monitor: "DISPLAY-1".into(),
        });
        assert_eq!(s.live_on("DISPLAY-1"), Some("aurora-drift"));
    }

    #[test]
    fn wildcard_assignment_shows_on_unassigned_monitor() {
        let mut s = UiState::demo();
        s.config.assignments.clear();
        s.config.assign_all("paper-moon");
        assert_eq!(s.live_on("DISPLAY-1"), Some("paper-moon"));
        assert_eq!(s.live_on("DISPLAY-2"), Some("paper-moon"));
        assert_eq!(s.live_monitors("paper-moon").len(), 2);
    }

    #[test]
    fn pause_rules_and_fps_reducer() {
        let mut s = UiState::demo();
        assert!(!s.config.manual_pause);
        s.apply(Action::TogglePause);
        assert!(s.config.manual_pause);
        s.apply(Action::ToggleRule(RuleKind::Battery));
        assert!(s.config.pause.on_battery);
        s.apply(Action::ToggleRule(RuleKind::Fullscreen));
        assert!(!s.config.pause.on_fullscreen);
        s.apply(Action::SetFps(999));
        assert_eq!(s.config.fps_cap, fe_core::MAX_FPS_CAP);
        s.apply(Action::SetFps(1));
        assert_eq!(s.config.fps_cap, fe_core::MIN_FPS_CAP);
        s.apply(Action::SetFps(60));
        assert_eq!(s.config.fps_cap, 60);
    }

    #[test]
    fn import_modal_validates_empty_and_demo_paths() {
        let mut s = UiState::demo();
        s.apply(Action::OpenImport);
        assert!(s.import_open);
        s.apply(Action::DoImport);
        assert!(s.import_open, "the modal stays open so the error is visible");
        assert!(s.import_error.as_deref().unwrap().contains("Enter a wallpaper"));
        s.import_path = "C:\\walls\\demo".into();
        s.apply(Action::DoImport);
        assert!(s.import_error.as_deref().unwrap().contains("Windows app"));
        s.apply(Action::CloseImport);
        assert!(!s.import_open);
        assert!(s.import_error.is_none());
    }

    #[test]
    fn pending_actions_are_applied_in_order() {
        let mut s = UiState::demo();
        assert!(s.pending_actions.is_empty());
        s.pending_actions.push(Action::Navigate(Page::Settings));
        s.pending_actions.push(Action::SelectMonitor("DISPLAY-2".into()));
        s.pending_actions.push(Action::TogglePause);
        assert_eq!(s.apply_pending(), 3);
        assert_eq!(s.page, Page::Settings);
        assert_eq!(s.selected_monitor.as_deref(), Some("DISPLAY-2"));
        assert!(s.config.manual_pause);
        assert_eq!(s.apply_pending(), 0);
    }

    #[test]
    fn navigate_resets_scroll_and_slider_state() {
        let mut s = UiState::demo();
        s.page_scroll = 120.0;
        s.slider_drag_value = Some(90);
        s.apply(Action::Navigate(Page::Settings));
        assert_eq!(s.page, Page::Settings);
        assert_eq!(s.page_scroll, 0.0);
        assert_eq!(s.slider_drag_value, None);
        s.page_scroll = 50.0;
        s.apply(Action::Navigate(Page::Settings));
        assert_eq!(s.page_scroll, 50.0, "same page keeps the scroll offset");
    }

    #[test]
    fn fps_slider_helpers_cover_the_ui_range() {
        assert_eq!(UI_MIN_FPS, 10);
        assert_eq!(UI_MAX_FPS, 120);
        assert_eq!(fps_from_fraction(0.0), 10);
        assert_eq!(fps_from_fraction(1.0), 120);
        assert_eq!(fps_from_fraction(-2.0), 10);
        assert_eq!(fps_from_fraction(9.0), 120);
        assert_eq!(fps_from_fraction(f32::NAN), 10);
        let t60 = fps_fraction(60);
        assert!((t60 - 50.0 / 110.0).abs() < 1e-5);
        assert_eq!(fps_from_fraction(t60), 60);
        assert_eq!(fps_fraction(240), 1.0);
        assert_eq!(fps_fraction(1), 0.0);
        for fps in UI_MIN_FPS..=UI_MAX_FPS {
            assert_eq!(fps_from_fraction(fps_fraction(fps)), fps);
        }
    }

    #[test]
    fn import_focus_toast_expiry_and_demo_persist() {
        let mut s = UiState::demo();
        s.apply(Action::OpenImport);
        assert!(s.import_open && s.import_focus_pending);
        s.apply(Action::CloseImport);
        assert!(!s.import_open && !s.import_focus_pending);
        assert!(!s.toast_expired());
        s.toast = Some(Toast {
            text: "old".into(),
            ok: true,
            at: Instant::now() - std::time::Duration::from_secs(5),
        });
        assert!(s.toast_expired());
        assert!(s.toast_visible().is_none());
        assert!(s.persist(), "demo mode never writes config and reports success");
        s.begin_drop_import(Path::new("C:\\walls\\demo"));
        assert!(s.toast.is_some(), "demo drop shows an explanatory toast");
        assert!(!s.import_open);
    }

    #[test]
    fn pages_nav_has_all_sections_and_filters_cover_application() {
        assert_eq!(Page::NAV.len(), 9);
        assert_eq!(Page::NAV[0].0, Page::Library);
        assert_eq!(Page::Editor.label(), "Editor");
        assert_eq!(Page::Customise.label(), "Customise");
        assert_eq!(Filter::ALL.len(), 6);
        assert!(Filter::Application.matches(&WallpaperType::Application));
        assert!(!Filter::Video.matches(&WallpaperType::Application));
        let s = UiState::demo();
        assert!(s.config.playlists.contains_key("Night"));
        assert!(!s.config.rules.apps.is_empty());
        assert_eq!(s.selected_playlist.as_deref(), Some("Night"));
        assert_eq!(s.editor.project.layers.len(), 3);
    }

    #[test]
    fn tag_filter_combines_with_type_and_search() {
        let mut s = UiState::demo();
        let tags = s.available_tags();
        assert!(tags.iter().any(|t| t == "Parallax"));
        assert!(tags.iter().any(|t| t == "Audio reactive"));
        // Tags are unique case-insensitively and sorted.
        let lower: Vec<String> = tags.iter().map(|t| t.to_lowercase()).collect();
        let mut sorted = lower.clone();
        sorted.sort();
        assert_eq!(lower, sorted);
        s.apply(Action::SelectTag(Some("parallax".into())));
        assert_eq!(s.filtered_wallpapers().len(), 2);
        s.apply(Action::SelectFilter(Filter::Scene));
        assert_eq!(s.filtered_wallpapers().len(), 2);
        s.search = "night".into();
        assert_eq!(s.filtered_wallpapers().len(), 1);
        s.apply(Action::SelectTag(Some("  ".into())));
        assert_eq!(s.tag_filter, None, "blank tag clears the filter");
        s.apply(Action::SelectTag(Some("Parallax".into())));
        s.apply(Action::ClearFilters);
        assert_eq!(s.tag_filter, None);
        assert_eq!(s.filter, Filter::All);
        assert_eq!(s.filtered_wallpapers().len(), 6);
    }

    #[test]
    fn playlist_actions_create_edit_filter_and_assign() {
        let mut s = UiState::demo();
        let _ = &mut s;
        s.apply(Action::AddPlaylist("  ".into()));
        assert!(!s.config.playlists.contains_key(""));
        s.apply(Action::AddPlaylist("Night".into()));
        assert_eq!(s.selected_playlist.as_deref(), Some("Night"));
        assert_eq!(s.config.playlists.len(), 2, "existing names are not duplicated");

        s.selected_wallpaper = Some("night-circuit".into());
        s.apply(Action::AddPlaylist("Morning".into()));
        assert_eq!(s.selected_playlist.as_deref(), Some("Morning"));
        let morning = s.config.playlists.get("Morning").unwrap();
        assert_eq!(morning.items, vec!["night-circuit"]);
        assert_eq!(morning.interval_secs, 120);

        // Adding an existing name just selects it.
        s.selected_playlist = None;
        s.apply(Action::AddPlaylist("Morning".into()));
        assert_eq!(s.selected_playlist.as_deref(), Some("Morning"));

        s.apply(Action::PlaylistAddItem { playlist: "Morning".into(), item: "aurora-drift".into() });
        s.apply(Action::PlaylistAddItem { playlist: "Morning".into(), item: "aurora-drift".into() });
        s.apply(Action::PlaylistAddItem { playlist: "Morning".into(), item: "missing".into() });
        assert_eq!(
            s.config.playlists["Morning"].items,
            vec!["night-circuit".to_string(), "aurora-drift".to_string()]
        );
        s.apply(Action::PlaylistRemoveItem { playlist: "Morning".into(), index: 0 });
        assert_eq!(s.config.playlists["Morning"].items, vec!["aurora-drift"]);
        s.apply(Action::PlaylistRemoveItem { playlist: "Morning".into(), index: 9 });
        assert_eq!(s.config.playlists["Morning"].items, vec!["aurora-drift"]);

        s.apply(Action::PlaylistSetInterval { playlist: "Morning".into(), secs: 1 });
        assert_eq!(s.config.playlists["Morning"].interval_secs, 5);
        s.apply(Action::PlaylistSetInterval { playlist: "Morning".into(), secs: u64::MAX });
        assert_eq!(s.config.playlists["Morning"].interval_secs, fe_core::MAX_INTERVAL_SECS);
        s.apply(Action::PlaylistSetInterval { playlist: "Morning".into(), secs: 45 });
        assert_eq!(s.config.playlists["Morning"].interval_secs, 45);

        assert!(!s.config.playlists["Morning"].shuffle);
        s.apply(Action::PlaylistToggleShuffle { playlist: "Morning".into() });
        assert!(s.config.playlists["Morning"].shuffle);

        s.apply(Action::PlaylistToggleTag { playlist: "Morning".into(), tag: " Calm ".into() });
        assert_eq!(s.config.playlists["Morning"].tags, vec!["calm"]);
        s.apply(Action::PlaylistToggleTag { playlist: "Morning".into(), tag: "calm".into() });
        assert!(s.config.playlists["Morning"].tags.is_empty());

        s.apply(Action::PlaylistToggleType { playlist: "Morning".into(), kind: "scene".into() });
        assert_eq!(s.config.playlists["Morning"].types, vec!["scene"]);
        s.apply(Action::PlaylistToggleType { playlist: "Morning".into(), kind: "bogus".into() });
        assert_eq!(s.config.playlists["Morning"].types, vec!["scene"]);

        s.apply(Action::AssignPlaylist { playlist: "Morning".into(), monitor: "DISPLAY-1".into() });
        assert_eq!(
            s.config.assignments.get("DISPLAY-1").map(String::as_str),
            Some("playlist:Morning")
        );
        s.apply(Action::AssignPlaylist { playlist: "Missing".into(), monitor: "DISPLAY-1".into() });
        s.apply(Action::AssignPlaylist { playlist: "Morning".into(), monitor: "NOPE".into() });
        assert_eq!(
            s.config.assignments.get("DISPLAY-1").map(String::as_str),
            Some("playlist:Morning")
        );

        s.apply(Action::SelectPlaylist("Missing".into()));
        assert_eq!(s.selected_playlist.as_deref(), Some("Morning"));
        s.apply(Action::SelectPlaylist("Night".into()));
        assert_eq!(s.selected_playlist.as_deref(), Some("Night"));

        // Emptying a playlist removes it and moves the selection.
        s.selected_playlist = Some("Morning".into());
        s.apply(Action::PlaylistRemoveItem { playlist: "Morning".into(), index: 0 });
        assert!(!s.config.playlists.contains_key("Morning"), "empty playlists are dropped");
        assert!(s.selected_playlist.is_some());
        assert_ne!(s.selected_playlist.as_deref(), Some("Morning"));

        s.apply(Action::RemovePlaylist("Night".into()));
        assert!(!s.config.playlists.contains_key("Night"));
        s.apply(Action::RemovePlaylist("Never-Existed".into()));
    }

    #[test]
    fn audio_and_performance_actions_update_config_with_clamps() {
        let mut s = UiState::demo();
        assert!(s.config.audio.loopback);
        s.apply(Action::SetAudioLoopback(false));
        assert!(!s.config.audio.loopback);
        s.apply(Action::SetAudioMicrophone(true));
        assert!(s.config.audio.microphone);
        s.apply(Action::SetAudioGain(99.0));
        assert_eq!(s.config.audio.gain, 4.0);
        s.apply(Action::SetAudioGain(-1.0));
        assert_eq!(s.config.audio.gain, 0.0);
        s.apply(Action::SetAudioGain(f32::NAN));
        assert_eq!(s.config.audio.gain, 1.0);
        s.apply(Action::SetAudioGain(1.5));
        assert_eq!(s.config.audio.gain, 1.5);
        s.apply(Action::SetAudioDevice("  Speakers  ".into()));
        assert_eq!(s.config.audio.device.as_deref(), Some("Speakers"));
        s.apply(Action::SetAudioDevice("   ".into()));
        assert_eq!(s.config.audio.device, None);
        s.apply(Action::SetMicrophoneDevice("USB Mic".into()));
        assert_eq!(s.config.audio.microphone_device.as_deref(), Some("USB Mic"));

        assert_eq!(s.config.performance.gpu, GpuPreference::Auto);
        s.apply(Action::SetGpu(GpuPreference::LowPower));
        assert_eq!(s.config.performance.gpu, GpuPreference::LowPower);
        s.apply(Action::SetReducedMotion(true));
        assert!(s.config.performance.reduced_motion);
        s.apply(Action::SetPauseOnCovered(true));
        assert!(s.config.performance.pause_on_covered);
        s.apply(Action::SetIdleFps(0));
        assert_eq!(s.config.performance.idle_fps, 1);
        s.apply(Action::SetIdleFps(999));
        assert_eq!(s.config.performance.idle_fps, 60);
        s.apply(Action::SetIdleFps(12));
        assert_eq!(s.config.performance.idle_fps, 12);
    }

    #[test]
    fn app_rule_actions_add_remove_and_cycle() {
        let mut s = UiState::demo();
        let start = s.config.rules.apps.len();
        s.apply(Action::AddAppRule { process: "  ".into(), title_contains: " ".into(), action: AppAction::Pause });
        assert_eq!(s.config.rules.apps.len(), start, "blank rules are rejected");
        s.apply(Action::AddAppRule {
            process: "  blender.exe ".into(),
            title_contains: "Render".into(),
            action: AppAction::Throttle(999),
        });
        assert_eq!(s.config.rules.apps.len(), start + 1);
        let rule = s.config.rules.apps.last().unwrap();
        assert_eq!(rule.process, "blender.exe");
        assert_eq!(rule.title_contains, "Render");
        assert_eq!(rule.action, AppAction::Throttle(240));
        assert!(s.new_app_process.is_empty() && s.new_app_title.is_empty());

        let idx = start;
        s.apply(Action::CycleAppRuleAction(idx));
        assert_eq!(s.config.rules.apps[idx].action, AppAction::Pause);
        s.apply(Action::CycleAppRuleAction(idx));
        assert_eq!(s.config.rules.apps[idx].action, AppAction::Play);
        s.apply(Action::CycleAppRuleAction(idx));
        assert_eq!(s.config.rules.apps[idx].action, AppAction::Throttle(30));
        s.apply(Action::CycleAppRuleAction(999));

        s.apply(Action::RemoveAppRule(idx));
        assert_eq!(s.config.rules.apps.len(), start);
        s.apply(Action::RemoveAppRule(999));
        assert_eq!(s.config.rules.apps.len(), start);
    }

    #[test]
    fn customise_actions_cover_display_accent_schedule_and_weather() {
        let mut s = UiState::demo();
        s.apply(Action::SetFit(Fit::Contain));
        assert_eq!(s.config.display.fit, Fit::Contain);
        s.apply(Action::SetAlignX(-9.0));
        assert_eq!(s.config.display.align_x, -1.0);
        s.apply(Action::SetAlignY(9.0));
        assert_eq!(s.config.display.align_y, 1.0);
        s.apply(Action::SetAlignY(f32::NAN));
        assert_eq!(s.config.display.align_y, 0.0);
        s.apply(Action::SetBrightness(99.0));
        assert_eq!(s.config.display.brightness, 1.5);
        s.apply(Action::SetBrightness(0.0));
        assert_eq!(s.config.display.brightness, 0.1);
        s.apply(Action::SetSaturation(9.0));
        assert_eq!(s.config.display.saturation, 2.0);
        s.apply(Action::SetContrast(-1.0));
        assert_eq!(s.config.display.contrast, 0.0);
        s.apply(Action::SetHdr(true));
        assert!(s.config.display.hdr);
        s.apply(Action::SetMultiMonitor(MultiMonitorMode::Span));
        assert_eq!(s.config.display.multi_monitor, MultiMonitorMode::Span);

        let default_accent = s.config.theme.accent.clone();
        s.apply(Action::SetAccent("#22d3ee".into()));
        assert_eq!(s.config.theme.accent, "#22d3ee");
        s.apply(Action::SetAccent("blue".into()));
        assert_eq!(s.config.theme.accent, "#22d3ee", "invalid colours are rejected");
        assert_eq!(default_accent, fe_core::DEFAULT_ACCENT);

        let start = s.config.rules.schedules.len();
        s.apply(Action::AddSchedule(ScheduleRule {
            days: vec![9, 1, 1, 3],
            start_minute: 5000,
            end_minute: 6000,
            monitor: " DISPLAY-2 ".into(),
            wallpaper: " paper-moon ".into(),
        }));
        assert_eq!(s.config.rules.schedules.len(), start + 1);
        let added = s.config.rules.schedules.last().unwrap();
        assert_eq!(added.days, vec![1, 3]);
        assert_eq!(added.start_minute, 1439);
        assert_eq!(added.end_minute, 1440);
        assert_eq!(added.monitor, "DISPLAY-2");
        assert_eq!(added.wallpaper, "paper-moon");
        s.apply(Action::AddSchedule(ScheduleRule { wallpaper: "  ".into(), ..ScheduleRule::default() }));
        assert_eq!(s.config.rules.schedules.len(), start + 1);
        s.apply(Action::UpdateSchedule {
            index: start,
            rule: ScheduleRule { days: vec![], start_minute: 0, end_minute: 60, monitor: "*".into(), wallpaper: "tidal-glass".into() },
        });
        assert_eq!(s.config.rules.schedules[start].wallpaper, "tidal-glass");
        s.apply(Action::UpdateSchedule { index: 999, rule: ScheduleRule::default() });
        s.apply(Action::RemoveSchedule(start));
        assert_eq!(s.config.rules.schedules.len(), start);
        s.apply(Action::RemoveSchedule(999));

        assert!(!s.config.rules.weather.enabled);
        s.apply(Action::SetWeatherEnabled(true));
        assert!(s.config.rules.weather.enabled);
        s.apply(Action::SetWeatherCurrent(" RAIN ".into()));
        assert_eq!(s.config.rules.weather.current.as_deref(), Some("rain"));
        s.apply(Action::SetWeatherMap { condition: " Clear ".into(), wallpaper: " paper-moon ".into() });
        assert_eq!(s.config.rules.weather.conditions.get("clear").map(String::as_str), Some("paper-moon"));
        s.apply(Action::SetWeatherMap { condition: "".into(), wallpaper: "x".into() });
        s.apply(Action::RemoveWeatherMap("CLEAR".into()));
        assert!(!s.config.rules.weather.conditions.contains_key("clear"));
        s.apply(Action::SetWeatherCurrent("  ".into()));
        assert_eq!(s.config.rules.weather.current, None);
        assert_eq!(s.config.rules.weather.active_wallpaper(), None);
    }

    #[test]
    fn desktop_profiles_and_settings_export_import_actions() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = UiState::demo();
        assert!(s.config.desktop.tray);
        s.apply(Action::SetDesktopToggle(DesktopToggle::Tray));
        assert!(!s.config.desktop.tray);
        s.apply(Action::SetDesktopToggle(DesktopToggle::CloseToTray));
        assert!(!s.config.desktop.close_to_tray);
        s.apply(Action::SetDesktopToggle(DesktopToggle::Hotkeys));
        assert!(!s.config.desktop.hotkeys);
        s.apply(Action::SetDesktopToggle(DesktopToggle::Autostart));
        assert!(s.config.desktop.autostart, "demo mode flips the flag without touching the registry");

        // Profiles (presets) save the current assignments and can be re-applied.
        s.apply(Action::SavePreset("  ".into()));
        assert!(s.config.presets.is_empty());
        s.new_preset_name = "Work".into();
        s.apply(Action::SavePreset(s.new_preset_name.clone()));
        assert!(s.config.presets.contains_key("Work"));
        assert!(s.new_preset_name.is_empty());
        s.apply(Action::Assign { wallpaper: "paper-moon".into(), monitor: "DISPLAY-1".into() });
        assert_eq!(s.live_on("DISPLAY-1"), Some("paper-moon"));
        s.apply(Action::ApplyPreset("Work".into()));
        assert_eq!(s.live_on("DISPLAY-1"), Some("aurora-drift"));
        s.apply(Action::ApplyPreset("Missing".into()));
        s.apply(Action::DeletePreset("Work".into()));
        assert!(!s.config.presets.contains_key("Work"));
        s.apply(Action::DeletePreset("Missing".into()));

        // Settings export and import round-trip through a file.
        let export = dir.path().join("settings.json");
        s.apply(Action::SetAccent("#45d6c2".into()));
        s.apply(Action::SetFit(Fit::Fill));
        s.apply(Action::ExportSettings(export.display().to_string()));
        assert!(export.is_file());
        s.apply(Action::SetAccent("#ff6b3d".into()));
        s.apply(Action::SetFit(Fit::Cover));
        s.apply(Action::ImportSettings(export.display().to_string()));
        assert_eq!(s.config.theme.accent, "#45d6c2");
        assert_eq!(s.config.display.fit, Fit::Fill);
        s.apply(Action::ImportSettings(dir.path().join("missing.json").display().to_string()));
        assert_eq!(s.config.theme.accent, "#45d6c2", "a failed import keeps the current config");
        s.apply(Action::ExportSettings("   ".into()));
        s.apply(Action::ImportSettings("   ".into()));
    }

    #[test]
    fn rescan_keeps_selection_valid() {
        let mut s = UiState::demo();
        s.selected_wallpaper = Some("does-not-exist".into());
        s.selected_monitor = Some("also-missing".into());
        s.apply(Action::Rescan);
        assert_eq!(s.selected_wallpaper.as_deref(), Some("aurora-drift"));
        assert_eq!(s.selected_monitor.as_deref(), Some("DISPLAY-1"));
        assert_eq!(s.wallpapers.len(), 6);
    }

    #[test]
    fn per_wallpaper_overrides_set_and_clear() {
        let mut s = UiState::demo();
        // The demo state seeds one override for the editor screenshot.
        assert!(s.config.overrides.contains_key("aurora-drift"));
        assert_eq!(s.override_wallpaper_id, "aurora-drift");

        let over = WallpaperOverride {
            speed: Some(1.5),
            volume: Some(0.4),
            muted: Some(true),
            fit: Some(Fit::Fill),
            brightness: Some(1.2),
        };
        s.apply(Action::SetOverride {
            id: " paper-moon ".into(),
            over: over.clone(),
        });
        assert_eq!(s.config.overrides.get("paper-moon"), Some(&over));
        assert!(s.toast.as_ref().map(|t| t.ok).unwrap_or(false));

        // A blank id is rejected and does not add anything to the config.
        s.apply(Action::SetOverride {
            id: "   ".into(),
            over: WallpaperOverride::default(),
        });
        assert!(!s.config.overrides.contains_key(""));

        // Updating an existing override replaces its fields.
        let mut updated = over.clone();
        updated.muted = None;
        updated.fit = None;
        s.apply(Action::SetOverride {
            id: "paper-moon".into(),
            over: updated.clone(),
        });
        assert_eq!(s.config.overrides.get("paper-moon"), Some(&updated));

        s.apply(Action::ClearOverride("paper-moon".into()));
        assert!(!s.config.overrides.contains_key("paper-moon"));
        // Clearing a missing override is harmless and keeps the others.
        s.apply(Action::ClearOverride("paper-moon".into()));
        s.apply(Action::ClearOverride("  ".into()));
        assert!(s.config.overrides.contains_key("aurora-drift"));
    }
}
