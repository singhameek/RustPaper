//! UI state, demo data, live library mapping and the action reducer.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use eframe::egui;
use fe_core::{Config, Library, MonitorInfo, WallpaperType};

use crate::art;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Library,
    Monitors,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    All,
    Video,
    Web,
    Scene,
    Image,
}

impl Filter {
    pub const ALL: [Filter; 5] = [
        Filter::All,
        Filter::Video,
        Filter::Web,
        Filter::Scene,
        Filter::Image,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::Video => "Video",
            Filter::Web => "Web",
            Filter::Scene => "Scene",
            Filter::Image => "Image",
        }
    }

    pub fn matches(self, kind: &WallpaperType) -> bool {
        match self {
            Filter::All => true,
            Filter::Video => *kind == WallpaperType::Video,
            Filter::Web => *kind == WallpaperType::Web,
            Filter::Scene => *kind == WallpaperType::Scene,
            Filter::Image => *kind == WallpaperType::Image,
        }
    }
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

        let wallpapers = vec![
            WallpaperItem {
                id: "aurora-drift".into(),
                title: "Aurora Drift".into(),
                author: "RustPaper Studio".into(),
                kind: WallpaperType::Scene,
                meta: "Scene · 2560×1440".into(),
                tags: vec!["Audio reactive".into(), "Parallax".into()],
                preview: None,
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
                    description: if e.description.trim().is_empty() {
                        "Imported from your local library.".into()
                    } else {
                        e.description.clone()
                    },
                }
            })
            .collect();
        items.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));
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
    fn rescan_keeps_selection_valid() {
        let mut s = UiState::demo();
        s.selected_wallpaper = Some("does-not-exist".into());
        s.selected_monitor = Some("also-missing".into());
        s.apply(Action::Rescan);
        assert_eq!(s.selected_wallpaper.as_deref(), Some("aurora-drift"));
        assert_eq!(s.selected_monitor.as_deref(), Some("DISPLAY-1"));
        assert_eq!(s.wallpapers.len(), 6);
    }
}
