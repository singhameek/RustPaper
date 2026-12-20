# RustPaper internal contracts (first pass)

All crates are in one Cargo workspace (edition 2021, license MIT). Work only in your owned files.
Rust: `. "$HOME/.cargo/env"`. VM: 2 cores, ~3.8 GB RAM, no sudo, no X/GPU. Prefix cargo with `CARGO_BUILD_JOBS=1`.
Never run workspace-wide or release builds, never run git. Windows code is compile-checked only:
`cargo check -p <crate> --target x86_64-pc-windows-msvc`. Linux: `cargo test -p <crate>` / `cargo check -p <crate>`.
If a sibling crate is still a placeholder, write your code against this contract and retry checks after 30-60 s.

## fe-core (pure Rust, platform independent)

```rust
pub const CONFIG_VERSION: u32 = 1;
pub const DEFAULT_FPS_CAP: u32 = 60;
pub const MIN_FPS_CAP: u32 = 10;
pub const MAX_FPS_CAP: u32 = 240;

#[derive(Clone, Debug, PartialEq, Eq)] pub enum WallpaperType { Video, Web, Scene, Image, Application, Unknown(String) }
// serde as snake_case strings; Application and Unknown are not supported. Display/FromStr/as_str/is_supported.

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct GeneralSettings { pub supportsaudioprocessing: bool, pub properties: BTreeMap<String, serde_json::Value> }

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Project {
  pub title: Option<String>, pub description: Option<String>,
  #[serde(rename = "type")] pub wallpaper_type: WallpaperType,
  pub file: Option<String>, pub preview: Option<String>, pub thumbnail: Option<String>,
  pub author: Option<String>, pub tags: Vec<String>, pub version: Option<u32>, pub content_rating: Option<String>,
  pub general: GeneralSettings,
}
// Unknown JSON fields ignored. type -> wallpaper_type. Missing type = Unknown(""). WallpaperType::default() = Unknown(String::new()).
// Project::from_json_str(&str) -> Result<Project, CoreError>; Project::load(path) -> Result<Project, CoreError>;
// Project::from_dir(dir) -> Result<Project, CoreError> (reads dir/project.json); Project::validate(&self, dir: &Path) -> ValidationReport

#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum IssueSeverity { Error, Warning }
#[derive(Clone, Debug)] pub struct ValidationIssue { pub severity: IssueSeverity, pub code: String, pub message: String }
#[derive(Clone, Debug, Default)] pub struct ValidationReport { pub issues: Vec<ValidationIssue> }
// is_valid() == no Error issues; errors(), warnings(); Display for ValidationReport.

pub fn slugify(input: &str) -> String;

#[derive(Clone, Debug)] pub struct LibraryEntry {
  pub id: String, pub folder: PathBuf, pub project: Project, pub title: String, pub description: String,
  pub wallpaper_type: WallpaperType, pub preview: Option<PathBuf>, pub content_file: Option<PathBuf>,
  pub report: ValidationReport, pub valid: bool,
}
#[derive(Clone, Debug, Default)] pub struct Library { pub entries: Vec<LibraryEntry> }
impl Library {
  pub fn scan(extra_folders: &[PathBuf]) -> Self; // default library dir + extra folders (dedup); immediate child dirs with project.json
  pub fn scan_dirs(dirs: &[PathBuf]) -> Self;    // only these dirs
  pub fn find(&self, id: &str) -> Option<&LibraryEntry>;
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MonitorInfo { pub id: String, pub name: String, pub x: i32, pub y: i32, pub width: u32, pub height: u32, pub is_primary: bool }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct PauseRules { pub on_fullscreen: bool, pub on_lock: bool, pub on_battery: bool }
// Default: true, true, false.

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
  pub version: u32, pub library_folders: Vec<PathBuf>,
  pub assignments: BTreeMap<String, String>, // monitor id -> wallpaper id; "*" = all monitors
  pub presets: BTreeMap<String, BTreeMap<String, String>>,
  pub pause: PauseRules, pub fps_cap: u32, pub manual_pause: bool,
}
impl Default for Config { /* version 1, empty maps, PauseRules default, fps_cap 60, manual_pause false */ }
impl Config {
  pub fn load(path: &Path) -> Result<Config, CoreError>; // missing file => default
  pub fn save(&self, path: &Path) -> Result<(), CoreError>; // create parents, clamp fps MIN..MAX, atomic temp+rename, pretty JSON
  pub fn load_default() -> Result<Config, CoreError>; pub fn save_default(&self) -> Result<(), CoreError>;
  pub fn set_assignment(&mut self, monitor_id: &str, wallpaper_id: &str);
  pub fn assign_all(&mut self, wallpaper_id: &str); // sets assignments["*"]
  pub fn clear_assignment(&mut self, monitor_id: &str);
  pub fn assignment_for(&self, monitor_id: &str) -> Option<&str>; // specific, else "*", else None
  pub fn save_preset(&mut self, name: &str); pub fn apply_preset(&mut self, name: &str) -> bool;
  pub fn list_wallpapers(&self) -> Library; // Library::scan(&self.library_folders)
}
pub fn config_dir() -> PathBuf;   // RUSTPAPER_HOME, else Windows %APPDATA%/RustPaper, else XDG_CONFIG_HOME/rustpaper or ~/.config/rustpaper
pub fn library_dir() -> PathBuf;  // config_dir()/library
pub fn config_path() -> PathBuf;  // config_dir()/config.json

pub fn import_wallpaper(config: &mut Config, source: &Path) -> Result<LibraryEntry, CoreError>;
// Folder with valid project.json: validate, copy recursively into library_dir()/<slug>, unique suffix -2..; media file (video/image ext):
// create folder, copy file, write generated project.json and set preview=file for images. Never overwrite. Returns the installed entry.
// Bare project.json validation: errors make import fail.

#[derive(Clone, Debug)] pub struct PlaybackControl { /* Arc<AtomicBool> paused, stop; Arc<AtomicU32> fps */ }
impl PlaybackControl {
  pub fn new(fps_cap: u32) -> Self; pub fn set_paused(&self, v: bool); pub fn is_paused(&self) -> bool;
  pub fn set_stopped(&self, v: bool); pub fn is_stopped(&self) -> bool;
  pub fn set_fps_cap(&self, fps: u32); pub fn fps_cap(&self) -> u32; // clamped 1..=240
}
impl Default for PlaybackControl { /* 60 */ }

#[derive(Debug, thiserror::Error)] pub enum CoreError { Io(#[from] std::io::Error), Json(#[from] serde_json::Error), InvalidProject(String), NotFound(String), InvalidInput(String), Unsupported(String) }
```
Validation rules: application type and unknown type are errors; missing/empty file is an error (except scene where `scene.pkg` exists in dir and file is empty, missing or `scene.json`); path escapes (`..`, absolute, root, drive prefix) are errors; missing content file is an error (scene allows `scene.pkg`); video extensions mp4/webm/mov/m4v/avi/wmv; image png/jpg/jpeg/webp/bmp/gif; web html/htm. Missing preview is a warning. `content_file`: scene prefers existing dir/scene.pkg, else dir/file; others dir/file. `preview`: existing `preview`, else `thumbnail`, else `preview.jpg|jpeg|png|webp|gif|jpg` in dir. IDs from folder name slug; duplicates get -2, -3. Sorting by lowercase title then id. Skip folders without readable project.json.

## fe-pkg (pure Rust)

```rust
pub const MAGIC_PREFIX: &str = "PKGV";
#[derive(Clone, Debug, PartialEq, Eq)] pub struct PackageEntry { pub path: String, pub offset: u64, pub size: u64 } // offset relative to data section
#[derive(Clone, Debug)] pub struct Package { /* ... */ }
impl Package {
  pub fn open(path: impl AsRef<Path>) -> Result<Self, PkgError>;   // file-backed or bytes; metadata parsed eagerly
  pub fn from_bytes(bytes: impl Into<Vec<u8>>) -> Result<Self, PkgError>;
  pub fn version(&self) -> &str;
  pub fn entries(&self) -> &[PackageEntry];
  pub fn data_start(&self) -> u64;
  pub fn resolve_path(&self, path: &str) -> Option<&PackageEntry>; // normalized, exact then case-insensitive
  pub fn contains(&self, path: &str) -> bool;
  pub fn read_entry(&self, path: &str) -> Result<Vec<u8>, PkgError>;
  pub fn read_entry_by_index(&self, index: usize) -> Result<Vec<u8>, PkgError>;
}
#[derive(Default)] pub struct PkgBuilder { /* ... */ }
impl PkgBuilder {
  pub fn new() -> Self; pub fn with_version(version: &str) -> Self;
  pub fn add_file(&mut self, path: &str, data: impl Into<Vec<u8>>) -> Result<(), PkgError>;
  pub fn len(&self) -> usize; pub fn is_empty(&self) -> bool;
  pub fn build_bytes(&self) -> Result<Vec<u8>, PkgError>; pub fn write(&self, path: impl AsRef<Path>) -> Result<(), PkgError>;
}
pub fn pack_directory(dir: &Path, out: &Path) -> Result<usize, PkgError>; // recursive, relative forward-slash paths, returns file count
#[derive(Debug, thiserror::Error)] pub enum PkgError { Io(#[from] std::io::Error), InvalidMagic, Truncated, InvalidVersion, TooManyEntries, InvalidUtf8, UnsafePath(String), EntryOutOfBounds { index: usize, path: String }, EntryNotFound(String), DuplicateEntry(String), InvalidPath(String) }
```
Binary layout (little-endian): u32 version_len + version UTF-8 (must start "PKGV", 4..=64 bytes; any suffix tolerated); u32 entry_count; per entry u32 path_len + path bytes, u32 offset, u32 size; data section follows index. MAX_ENTRIES 1_000_000, max path 4096. Reader rejects traversal/absolute/drive paths and out-of-bounds entries. Paths normalized to `/`. Tests must include hand-built fixture bytes, roundtrip, bad magic, truncated header/index/data, unsafe paths, case-insensitive lookup, pack_directory.

## fe-audio

```rust
pub const SPECTRUM_BINS: usize = 128; pub type Spectrum = [f32; SPECTRUM_BINS];
#[derive(Clone, Default)] pub struct AudioBus { /* Arc<Mutex<Spectrum>> */ }
impl AudioBus { pub fn new() -> Self; pub fn publish(&self, s: Spectrum); pub fn snapshot(&self) -> Spectrum; } // sanitize NaN/clamp 0..1
pub struct LoopbackCapture { /* ... */ }
impl LoopbackCapture {
  pub fn start(bus: AudioBus) -> Result<Self, AudioError>; // Windows WASAPI loopback; elsewhere Err(UnsupportedPlatform)
  pub fn stop(&mut self); // idempotent, joins thread; Drop calls stop
  pub fn is_running(&self) -> bool;
}
pub fn spectrum_from_samples(samples: &[f32], sample_rate: u32) -> Spectrum; // Hann + radix-2 FFT, 128 log bins 30Hz..min(18k, nyquist), dB normalize 0..1, silence zeros
#[derive(Debug, thiserror::Error)] pub enum AudioError { UnsupportedPlatform, Windows(String), NoDevice }
```
Tests: bus, silence, 1kHz sine peak bin, amplitude monotonic, 128 bins, bounds, non-Windows unsupported.

## fe-video

```rust
#[derive(Clone, Debug)] pub struct VideoOptions { pub fps_cap: u32, pub looping: bool, pub muted: bool } // Default 60,true,true
#[derive(Clone, Debug)] pub struct ImageOptions { pub fps_cap: u32 } // Default 60
pub fn run_video_wallpaper(hwnd: isize, file: &Path, control: fe_core::PlaybackControl, options: VideoOptions) -> Result<(), VideoError>;
pub fn run_image_wallpaper(hwnd: isize, file: &Path, control: fe_core::PlaybackControl, options: ImageOptions) -> Result<(), VideoError>;
#[derive(Debug, thiserror::Error)] pub enum VideoError { UnsupportedPlatform, Io(#[from] std::io::Error), Decode(String), Gpu(String), Surface(String), UnsupportedFormat(String) }
```
Both block until `control.is_stopped()`. Windows: wgpu 0.20 surface on raw HWND, fullscreen cover-fit textured quad, image decoded by `image`; video via Media Foundation SourceReader RGB32 (MFVideoFormat_RGB32, BGRX bottom-up -> RGBA/BGRA), paced by frame timestamps, loop, pause-aware, fps cap, clean COM release. Local MP4/WebM/MOV/M4V/AVI/WMV where MF codecs exist. Non-Windows returns UnsupportedPlatform. Linux: `cargo test -p fe-video` for pure helpers. Windows: MSVC target check.

## fe-web

```rust
#[derive(Clone, Debug)] pub struct WebOptions { pub fps_cap: u32, pub audio_enabled: bool, pub user_properties: std::collections::BTreeMap<String, serde_json::Value> }
impl Default for WebOptions { /* 60, true, empty */ }
pub fn run_web_wallpaper(hwnd: isize, folder: &Path, entry_file: &Path, control: fe_core::PlaybackControl, audio: Option<fe_audio::AudioBus>, options: WebOptions) -> Result<(), WebError>;
pub fn bridge_script() -> &'static str;
pub fn general_properties_script(fps_cap: u32, title: &str) -> String;
pub fn user_properties_script(props: &BTreeMap<String, serde_json::Value>) -> String; // calls window.__rustpaperApplyUserProperties(...)
pub fn audio_script(spectrum: &fe_audio::Spectrum) -> String; // calls window.__rustpaperPushAudio([...])
#[derive(Debug, thiserror::Error)] pub enum WebError { UnsupportedPlatform, WebView(String), Io(#[from] std::io::Error), NotFound(String) }
```
Windows: wry 0.48 + WebView2 as child of raw HWND on a thread with its own Win32 message pump; load local entry file via file:// URL; deny navigation outside folder and new windows; inject `bridge_script()` as initialization script; push properties/general/audio via `evaluate_script` at fps cap; block until stop, then drop webview cleanly. Bridge named after WE API: `wallpaperPropertyListener.applyUserProperties/applyGeneralProperties` (page-defined; shim's `__rustpaperApplyUserProperties` invokes it), `wallpaperRegisterAudioListener(cb)` -> cb(128 floats), best-effort `wallpaperRegisterMedia*Listener` stubs, mouse position event. Non-Windows: UnsupportedPlatform + pure script tests. Verify Linux tests and Windows MSVC check.

## fe-scene

```rust
#[derive(Clone, Debug)] pub struct SceneOptions { pub fps_cap: u32, pub audio_enabled: bool } // Default 60,true
pub fn run_scene_wallpaper(hwnd: isize, content: &Path, control: fe_core::PlaybackControl, audio: Option<fe_audio::AudioBus>, options: SceneOptions) -> Result<(), SceneError>;
// content = .pkg file, or scene.json, or a directory with scene.pkg / scene.json
pub fn render_scene_preview(content: &Path, width: u32, height: u32, time: f32) -> Result<image::RgbaImage, SceneError>; // CPU renderer, works everywhere
#[derive(Debug, thiserror::Error)] pub enum SceneError { UnsupportedPlatform, Io(#[from] std::io::Error), Pkg(#[from] fe_pkg::PkgError), Json(#[from] serde_json::Error), InvalidScene(String), Render(String), Unsupported(String) }
```
Public model: `SceneDocument { width: f32, height: f32, clear_color: [f32;4], layers: Vec<SceneLayer>, warnings: Vec<String> }`; `SceneLayer { name, kind: LayerKind (Image/Text/Particle/Unsupported), image: Option<String>, origin: [f32;2], scale: [f32;2], rotation_z_deg: f32, color: [f32;3], alpha: f32, visible: bool, parallax: [f32;2], raw_type: Option<String> }`; `CompatibilityReport { image_layers, unsupported_layers, unsupported_effects, warnings, missing_textures }`. Methods `SceneDocument::from_json_str`, `from_pkg(&Package)`, `from_path(content)` and `report()`. Tolerantly read `objects` and/or `layers`: entries with `image` are Image layers; others Text/Particle/Unsupported. Parse `general.orthogonalprojection.width/height` (default 1920x1080), `general.clearcolor` "r g b a" 0..1, per layer `origin` "x y z" (default scene center), `scale` "x y z" (default 1,1), `angles` "x y z" (z rotation), `color` "r g b" (+optional a), `alpha`, `visible`, `parallaxDepth` "x y". Effects arrays on a layer/top-level => keep layer, add unsupported_effects names + warning. Textures: resolve layer.image in pkg (exact/normalized/case-insensitive; also try adding png/jpg/jpeg/webp/bmp); decode PNG/JPEG/WebP/BMP with `image`; `.tex` and missing/undecodable textures => warning + missing_textures, never panic. CPU renderer: RGBA canvas clear color, layers in order, scene coords -> output pixels cover-fit centered, inverse-transform rotated/scaled quad, bilinear sample, multiply tint/alpha, source-over blend, skip invisible/missing. Tests: JSON parsing variants/unsupported report, CPU pixels from a PkgBuilder fixture (scene.json + PNG layers) covering clear, placement, alpha, scale, visibility, tint, rotation sanity, report, preview via file and dir. Windows wgpu 0.20 runner: DX12 surface from HWND, WGSL pipeline, textured alpha-blended quads per visible image layer (cover-fit, rotation/scale/alpha/color, audio pulse optional), paused/fps cap/stop aware, skip-on-resize, clean errors. Non-Windows returns UnsupportedPlatform. Verify Linux tests + Windows MSVC check.

## fe-host

```rust
pub fn run_daemon(config_path: &Path) -> Result<(), HostError>; // blocks; non-Windows Err(UnsupportedPlatform)
pub fn enumerate_monitors() -> Vec<fe_core::MonitorInfo>; // Windows EnumDisplayMonitors; non-Windows vec![]
#[derive(Debug, thiserror::Error)] pub enum HostError { UnsupportedPlatform, Windows(String), Core(#[from] fe_core::CoreError), Io(#[from] std::io::Error) }
```
Pure module compiled/tested on Linux: `PauseInput { fullscreen_on_monitor, session_locked, on_battery }`, `PauseReason { Manual, Fullscreen, SessionLocked, Battery }`, `evaluate_pause(&PauseRules, manual_pause, &PauseInput) -> Option<PauseReason>` (manual > fullscreen > lock > battery); tests. Windows host: EnumDisplayMonitors (device name id, friendly name if easy, virtual rect, primary). WorkerW discovery: FindWindow("Progman") -> SendMessageTimeout(0x052C) -> locate SHELLDLL_DefView / WorkerW (EnumWindows / FindWindowEx); if WorkerW found create child window there; else child of Progman; if discovery fails use fallback top-level layered tool window (WS_EX_LAYERED|WS_EX_TOOLWINDOW|WS_EX_NOACTIVATE, bounds=monitor, bottom of z-order). Worker per monitor thread owns hidden host HWND; engine runs on a separate thread calling the blocking runners above with `PlaybackControl`; shared per-monitor state (desired wallpaper id, paused, fps, stop). Main daemon loop 500ms: reload Config when file changes, rescan Library, reconcile monitor workers on display change, get `config.assignment_for(monitor.id)`, evaluate pause with real probes (foreground fullscreen window covering that monitor, input desktop locked, system on battery), update per-monitor paused/fps/desired. Worker restarts engine when desired changes; checks IsWindow(host) / WorkerW changed every ~500ms (Explorer restart) and recreates window + engine when lost. Start fe-audio::LoopbackCapture once if possible, share AudioBus. Engine dispatch: Video/Image/Web/Scene using `entry.content_file`, `entry.folder`, user properties; skip invalid/Application/Unknown. Engine APIs as in this file. `enumerate_monitors` public for UI. Linux `cargo test -p fe-host` (pure tests) and Windows MSVC check.

## fe-ui

Owns crates/fe-ui/**, assets/**, docs/screenshots/**. Binaries: `rustpaper-ui` (eframe 0.31 app) and `rustpaper-snapshot` (headless renderer to PNG for README screenshots). Uses fe-core (contract above). Windows-only deps gated `[target.'cfg(windows)'.dependencies]`: fe-host, optional tray crate/windows. Flags for rustpaper-ui: `--daemon` (Windows: env_logger init + `fe_host::run_daemon(&fe_core::config_path())`; non-Windows print message, exit 2); `--snapshot <dir>` optional; default native window 1440x900, min 1100x700, icon assets/icon.png. On Windows default mode: load config, spawn in-process daemon thread (`fe_host::run_daemon`), real library + monitors + imports; tray icon (Open, Pause/Resume, Quit), close hides to tray. On non-Windows: demo data for exploring UI; snapshot mode uses demo data. All pages work: Library grid, Monitors/assign, Settings; per-monitor assign, search/filter, import modal (path input, calls fe_core::import_wallpaper) + drag-and-drop, pause toggle, FPS cap, pause rules. Showpiece dark polished design. `rustpaper-snapshot <out_dir>`: run actual egui UI headlessly with ScreenRect 1440x900, rasterize egui primitives + textures in software to RGBA/PNG (custom rasterizer; no display needed), write library.png, monitors.png, settings.png in out_dir; inspect the PNGs and polish. Icon: assets/icon.svg, icon.png, icon.ico (distinctive, original).
