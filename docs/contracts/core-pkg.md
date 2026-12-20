# Contract: fe-core and fe-pkg

You own `crates/fe-core/**` and `crates/fe-pkg/**` only. Do not edit other files or run git.
Rust: `. "$HOME/.cargo/env"`; always use `CARGO_BUILD_JOBS=1`; no workspace-wide builds. Verify: `cargo test -p fe-core -p fe-pkg`.

## fe-core (platform independent; deps serde, serde_json, thiserror; dev tempfile)

Constants: `CONFIG_VERSION = 1`, `DEFAULT_FPS_CAP = 60`, `MIN_FPS_CAP = 10`, `MAX_FPS_CAP = 240`.

`WallpaperType`: `Video, Web, Scene, Image, Application, Unknown(String)`. Serde string: video/web/scene/image/application, unknown keeps its string. Implement `FromStr`, `Display`, `as_str()`, `is_supported()` (Video/Web/Scene/Image), `supports_audio()` (Web/Scene).

`Project { title: Option<String>, description: Option<String>, #[serde(rename="type")] wallpaper_type: WallpaperType, file: Option<String>, preview: Option<String>, thumbnail: Option<String>, author: Option<String>, tags: Vec<String>, general: GeneralSettings, version: Option<u32>, content_rating: Option<String> }` + Default.
`GeneralSettings { supportsaudioprocessing: bool, properties: BTreeMap<String, serde_json::Value> }` (serde rename `supportsaudioprocessing`, defaults).
Parse both real Wallpaper Engine `project.json` and simple RustPaper files. Ignore unknown fields; missing type => Unknown(""), missing general => default. `Project::from_json_str`, `Project::load(path)`, `Project::validate(&self, dir) -> ValidationReport`.

`IssueSeverity { Error, Warning }`, `ValidationIssue { severity, code: String, message: String }`, `ValidationReport { issues: Vec<ValidationIssue> }` with `is_valid()` (no errors), `errors()`, `warnings()`.
Rules: Application => error `application_not_supported`; Unknown => error `unsupported_type`; missing title => warning; missing/empty file => error `missing_file`; absolute or `..` path => error `path_escape`; missing content file => error, EXCEPT Scene where `file` names `scene.json` and `scene.pkg` exists in dir; extensions: Video mp4/webm/mov/m4v/avi/wmv, Web html/htm, Image png/jpg/jpeg/webp/bmp/gif, Scene json; wrong ext => error `unsupported_extension`; missing preview => warning only; unsafe preview path => error. Never panic on bad JSON.

`LibraryEntry { id, folder: PathBuf, project, title: String, description: String, wallpaper_type: WallpaperType, preview: Option<PathBuf>, content_file: Option<PathBuf>, report: ValidationReport, valid: bool }`. Title falls back to folder name. Preview resolves project.preview, then thumbnail, then preview.jpg/jpeg/png/webp if existing. `content_file`: for Scene, prefer `dir/scene.pkg` if exists, else `dir/file` if exists; otherwise `dir/file` if exists; else None.
`Library { entries: Vec<LibraryEntry> }`: `scan(extra_folders: &[PathBuf]) -> Self` (default library_dir + extras, dedup), `scan_dirs(&[PathBuf]) -> Self`, `find(&self, id) -> Option<&LibraryEntry>`. Scan immediate child directories with `project.json`; skip malformed entries. IDs: `slugify(folder name)` (lowercase alnum, other runs -> '-', trim, fallback "wallpaper"); duplicate IDs get -2, -3. Sort by title case-insensitively.

Paths: `config_dir()` = RUSTPAPER_HOME override, else Windows %APPDATA%/RustPaper, else $XDG_CONFIG_HOME/rustpaper or $HOME/.config/rustpaper, else ./.rustpaper. `library_dir()` = config_dir()/library. `config_path()` = config_dir()/config.json.

`PauseRules { on_fullscreen: bool, on_lock: bool, on_battery: bool }`, Default true,true,false.
`Config { version: u32, library_folders: Vec<PathBuf>, assignments: BTreeMap<String,String>, presets: BTreeMap<String, BTreeMap<String,String>>, pause: PauseRules, fps_cap: u32, manual_pause: bool }` + Default. Methods: `load(path)` (missing => default), `load_default()`, `save(&self, path)` (create parents, clamp fps 10..=240, atomic temp+rename, pretty JSON), `save_default()`, `set_assignment(monitor, wallpaper)`, `clear_assignment(monitor)`, `assign_all(wallpaper)` (key `"*"`), `assignment_for(monitor) -> Option<&str>` (specific then `"*"`), `save_preset(name)`, `apply_preset(name) -> bool`, `list_wallpapers(&self) -> Library`.
`import_wallpaper(config: &mut Config, source: &Path) -> Result<LibraryEntry, CoreError>`: bare video/image file -> copy into `library_dir()/unique-slug/`, write project.json (title from stem, type, file, preview for images); directory with project.json -> validate and copy recursively (no symlinks, regular files only) into new unique folder; never overwrite; invalid => error. library_dir is always scanned.
`CoreError` (thiserror): Io, Json, InvalidProject(String), NotFound(String), InvalidInput(String), Validation(String).
`slugify(&str) -> String`.

`PlaybackControl` (Clone, Debug): `new(fps_cap)`, Default=60. Wraps Arc atomics. Methods `set_paused(bool)`, `is_paused()`, `stop()`, `set_stopped(bool)`, `is_stopped()`, `set_fps_cap(u32)` (clamp 1..=240), `fps_cap()`.
`MonitorInfo { id, name, x: i32, y: i32, width: u32, height: u32, is_primary: bool }` derives Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default.

Tests (tempfile): WE-style and simple project.json, unknown/application types, extension/path checks, scene.pkg exception, preview fallback, scan + duplicate IDs, import dir and bare media, config roundtrip/missing/clamp/presets/wildcard, PlaybackControl.

## fe-pkg (deps thiserror, serde; dev tempfile)

PKG container: u32 LE version_len + UTF-8 version string starting `PKGV` + u32 LE entry_count; entries: u32 path_len + UTF-8 path + u32 offset + u32 size (offset relative to data section start = byte after last entry); data follows.

`PackageEntry { path: String, offset: u64, size: u64 }` Debug Clone PartialEq Eq.
`Package` Debug Clone: `open(path) -> Result<Self, PkgError>` (file-backed, do not load all data), `from_bytes(bytes: impl Into<Vec<u8>>) -> Result<Self, PkgError>`, `version() -> &str`, `entries() -> &[PackageEntry]`, `data_start() -> u64`, `read_entry(&self, path) -> Result<Vec<u8>, PkgError>`, `read_entry_by_index(&self, idx) -> Result<Vec<u8>, PkgError>`, `resolve_path(&self, path) -> Option<&PackageEntry>`, `contains(&self, path) -> bool`.
Lookup normalizes `\` to `/`, strips leading `./`, exact then case-insensitive. Parser: accept any version starting PKGV; reject empty/absolute/drive/`..` entry paths (`UnsafePath`), count > 1_000_000 or too large for remaining bytes, path_len not 1..=4096, invalid UTF-8, out-of-bounds offset+size. Empty package valid. No unsafe/unwrap on untrusted input. `PkgError`: Io, InvalidMagic, InvalidVersion, Truncated, TooManyEntries, InvalidUtf8, UnsafePath, DuplicateEntry(String), EntryNotFound(String), EntryOutOfBounds, InvalidIndex(usize), InvalidData(String).

`PkgBuilder` (Default, Debug, Clone): `new()` (PKGV0005), `with_version(&str)`, `add_file(&mut self, path: &str, data: impl Into<Vec<u8>>) -> Result<(), PkgError>` (normalize, reject unsafe/duplicate), `build_bytes()`, `write(path)`, `len()`, `is_empty()`. `pack_directory(dir, out) -> Result<usize, PkgError>`: recursive regular files only, sorted, forward-slash relative paths, returns count.

Tests: in-memory/file roundtrip, pack_directory, empty package, unknown PKGV0009 accepted, bad magic, truncated header/table/path, entry out of bounds, unsafe paths, duplicate builder, case-insensitive/backslash lookup, missing entry/index, multi-entry data.
