# Workstream brief (shared rules and contracts) — 2026-12-25 night pass

All workers read this file first. It is written by the advisor (the main agent).

## Environment and rules

- Repo root is `/workspace/chats/169ad3307ac74b6f39d433f8` (the workspace cwd).
- Rust: `export PATH="$HOME/.cargo/bin:$PATH" CARGO_BUILD_JOBS=2` in every shell command.
- Edit ONLY the files your assignment says you own. Never run git commands (the advisor commits).
- Never run workspace-wide builds, release builds, `cargo clean`, or delete `target/`.
  Run only:
  - `cargo test -p <your crate>`
  - `cargo clippy -p <your crate> --all-targets -- -D warnings`
  - `cargo check -p <your crate> --target x86_64-pc-windows-gnu` and `--target x86_64-pc-windows-msvc`
    (for crates with Windows-only code; `cargo clippy ... --target ...` needs no linker).
- Other agents edit sibling crates at the same time. The cargo target directory is shared and
  builds serialise on its lock. If a sibling crate fails to compile mid-edit, wait ~20 s and
  retry; never edit it.
- Do not add new external crates. You MAY add workspace dependencies (`serde`, `serde_json`,
  `image`, `fontdue`, `windows`, `wgpu`, ...) to your own crate's `Cargo.toml`, and enable extra
  cargo features of an existing dependency there (e.g. `windows` features).
- No network code anywhere. Everything stays local.
- Finish with `cargo test -p <crate>` green and `cargo clippy -p <crate> --all-targets -- -D warnings`
  clean, plus the Windows checks for crates with Windows code. Headless proof images go to the
  paths your assignment names.
- Report back: files changed, test counts, clippy result, Windows check result (each target, exit
  status), headless artifacts written, what is done, and what is missing or only compile-checked.

## fe-core public API (stable, already committed)

`Config` (version 2, `#[serde(default)]` everywhere; v1 files load unchanged):

```rust
pub struct Config {
    pub version: u32, pub library_folders: Vec<PathBuf>,
    pub assignments: BTreeMap<String, String>,       // monitor id or "*" -> id or "playlist:<name>"
    pub presets: BTreeMap<String, BTreeMap<String, String>>,
    pub pause: PauseRules { on_fullscreen, on_lock, on_battery },
    pub fps_cap: u32, pub manual_pause: bool,
    pub playlists: BTreeMap<String, Playlist>,
    pub display: DisplayOptions { fit: Fit, align_x: f32, align_y: f32, brightness: f32, hdr: bool, saturation: f32, contrast: f32, multi_monitor: MultiMonitorMode },
    pub performance: PerformanceOptions { gpu: GpuPreference, reduced_motion: bool, pause_on_covered: bool, idle_fps: u32 },
    pub audio: AudioOptions { loopback: bool, microphone: bool, device: Option<String>, microphone_device: Option<String>, gain: f32 },
    pub rules: AutomationRules { apps: Vec<AppRule>, schedules: Vec<ScheduleRule>, weather: WeatherRule },
    pub desktop: DesktopOptions { tray, close_to_tray, autostart, hotkeys, hotkey_pause, hotkey_next, hotkey_quit },
    pub theme: ThemeOptions { accent: String },       // "#rrggbb"
    pub overrides: BTreeMap<String, WallpaperOverride { speed, volume, muted, fit, brightness }>,
}
```

- `Fit`: `Cover | Contain | Fill | Tile` (lowercase serde, `FromStr`, `Display`, `as_str()`).
- `GpuPreference`: `Auto | HighPerformance | LowPower | Software` (snake_case serde).
- `MultiMonitorMode`: `Independent | Clone | Span`.
- `Config::resolve_assignment(monitor_id, weekday: u8 /*0=Sun*/, minute_of_day: u16) -> Option<String>`
  (time schedules > weather > assignment; value may be `"playlist:<name>"`).
- `Config::playlist_for(name) -> Option<&Playlist>` (accepts `"night"` or `"playlist:night"`).
- `Config::export_settings(path)`, `Config::import_settings(path)`, `save`, `load`, `set_assignment`,
  `assign_all`, `clear_assignment`, `assignment_for`, `save_preset`, `apply_preset`, `list_wallpapers`.
- `Playlist { items: Vec<String>, interval_secs: u64, shuffle: bool, tags: Vec<String>, types: Vec<String> }`
  with `resolve_items(&Library) -> Vec<String>`, `pick(&[String], elapsed_secs) -> Option<String>`,
  `pick_from_library(&Library, elapsed_secs) -> Option<String>`; `playlist_name(&str) -> Option<&str>`.
- `PlaybackControl` (cheap to clone): `set_paused/is_paused`, `set_stopped/is_stopped/stop`,
  `set_fps_cap/fps_cap`, `set_rate(f32 0.25..=4.0)/rate`, `set_volume(0..=1)/volume`,
  `request_seek(ms)/take_seek() -> Option<u64>`, `set_fit(Fit)/fit`, `set_brightness(0.1..=1.5)/brightness`,
  `set_gpu(GpuPreference)/gpu`, `set_reduced_motion(bool)/reduced_motion`,
  `set_source_rect(u0,v0,u1,v1)/source_rect() -> [f32; 4]` (default `[0,0,1,1]`).
- `WallpaperType::Application` IS supported now. `Project.application: Option<ApplicationTarget { process: Option<String>, title_contains: Option<String> }>`
  (serde name `application`, alias `app`). Validation needs a process or title; `file` is optional.
- `fe_core::rules` (also re-exported by `fe_host::rules`): `AppRule { process, title_contains, action: AppAction }`,
  `AppAction { Pause, Play, Throttle(u32) }`, `ForegroundApp { process, title }`, `evaluate_app_rules`,
  `app_rule_action`, `ScheduleRule { days, start_minute, end_minute, monitor, wallpaper }` (`active_at(weekday, minute)`),
  `WeatherRule { enabled, current, conditions }` (`wallpaper_for`, `active_wallpaper`), `AutomationRules`.
- Library: `import_wallpaper` now accepts folders, video/image files, `.pkg` scene packages and
  `.rpkg` share bundles; `fe_core::export_share_bundle(folder, out) -> Result<usize, CoreError>`,
  `fe_core::import_share_bundle(source) -> Result<LibraryEntry, CoreError>`.
- `LibraryEntry { id, folder, project, title, description, wallpaper_type, preview, content_file, report, valid }`.

## Cross-crate function contracts (already agreed; implement exactly in the owning crate)

```rust
// fe-video (new, additive) — owned by the media workstream, called by fe-host
#[derive(Clone, Debug)]
pub struct ApplicationOptions { pub fps_cap: u32, pub process: Option<String>, pub title_contains: Option<String> }
#[derive(Clone, Debug)]
pub struct WindowInfo { pub title: String, pub process: String, pub hwnd: isize }
pub fn run_application_wallpaper(hwnd: isize, control: fe_core::PlaybackControl, options: ApplicationOptions) -> Result<(), VideoError>;
pub fn list_windows() -> Vec<WindowInfo>;

// fe-audio (new, additive) — owned by the media workstream, called by fe-host
#[derive(Clone, Debug)]
pub struct AudioCaptureConfig { pub loopback: bool, pub microphone: bool, pub device: Option<String>, pub microphone_device: Option<String>, pub gain: f32 }
impl Default for AudioCaptureConfig { /* true, false, None, None, 1.0 */ }
pub struct CaptureHandle { /* ... */ }
impl CaptureHandle { pub fn stop(&mut self); pub fn is_running(&self) -> bool; }
pub fn start_capture(config: AudioCaptureConfig, bus: AudioBus) -> Result<CaptureHandle, AudioError>;
pub fn list_capture_devices() -> Vec<String>;
```

## Headless proof files

- scene workstream: `docs/screenshots/scene-particles.png`
- web workstream: `docs/screenshots/web-demo.png`
- ui workstream: `docs/screenshots/{library,monitors,settings,editor,playlists,audio}.png`
- Nobody else writes into `docs/screenshots/`.
