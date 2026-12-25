# RustPaper file formats

RustPaper uses small, documented, open formats. No account, no Steam, no
proprietary database. Everything lives in plain files and can be edited by hand
or produced by a script. This file describes every format the application reads
or writes, as implemented in this repository.

> **Platform note:** the formats and their pure-Rust parsers/writers are tested on
> Linux. Windows-only runtime behaviour (desktop attachment, Media Foundation,
> WASAPI capture, wgpu presentation) is compile-checked only in this build
> environment. See `docs/PLAN_DEVIATIONS.md`.

## 1. Data folder layout

The data folder is chosen in this order:

1. `%RUSTPAPER_HOME%` when set (used by tests and portable installs),
2. Windows: `%APPDATA%\RustPaper\`,
3. Linux/other: `$XDG_CONFIG_HOME/rustpaper/` or `~/.config/rustpaper/`.

```
<data folder>/
  config.json                 settings (version 2, see section 6)
  config.json.bak             copy made before `rustpaper settings import`
  library/<id>/               imported wallpapers, one folder per wallpaper
    project.json
    ...content files...
```

A library folder entry is a directory that directly contains a `project.json`.
Its id is the lower-case ASCII slug of the folder name (`My Wall` -> `my-wall`);
duplicate ids get `-2`, `-3`, ... in scan order. Extra library roots can be
listed in `config.json` under `library_folders`; each root is scanned the same
way (one level deep: `<root>/<wallpaper>/project.json`).

## 2. Wallpaper folder and `project.json`

A wallpaper is a folder with a `project.json` (same idea as a Wallpaper Engine
project). Unknown fields are ignored; missing fields take defaults. The file
must be a JSON object and is capped at 4 MiB. A UTF-8 byte-order mark is
accepted.

```json
{
  "title": "Aurora Drift",
  "description": "Slow aurora ribbons over a quiet ridge.",
  "type": "scene",
  "file": "scene.json",
  "preview": "preview.png",
  "thumbnail": null,
  "author": "Your Name",
  "tags": ["audio reactive", "aurora"],
  "version": 1,
  "contentrating": "Everyone",
  "general": {
    "supportsaudioprocessing": true,
    "properties": { "speed": { "value": 0.4 } }
  }
}
```

| Field | Type | Meaning |
| --- | --- | --- |
| `title` | string? | Display name. Missing or blank gives a `missing_title` warning; the folder name is used. |
| `description` | string? | Free text shown in the UI and `list`. |
| `type` | string | `video`, `web`, `scene`, `image` or `application`. Unknown values are preserved and rejected by validation. |
| `file` | string? | Content file relative to the folder (rules per type below). |
| `preview` / `thumbnail` | string? | Preview image relative to the folder. |
| `author` | string? | Optional credit. |
| `tags` | string[] | Free-form tags used by playlist filters. |
| `version` | u32? | Optional project version metadata. |
| `contentrating` (alias `content_rating`) | string? | Optional content rating text. |
| `general.supportsaudioprocessing` | bool | Hint that the wallpaper reacts to audio. |
| `general.properties` | object | Wallpaper-specific properties passed to web wallpapers (`wallpaperPropertyListener`). |
| `application` (alias `app`) | object? | Target window for `type: "application"` (section 2.1). |

### Content by type

| `type` | `file` | Content |
| --- | --- | --- |
| `video` | required | `mp4`, `webm`, `mov`, `m4v`, `avi` or `wmv`. |
| `image` | required | `png`, `jpg`, `jpeg`, `webp`, `bmp` or `gif` (animated GIFs play frame by frame). |
| `web` | required | `html` or `htm` with local assets (scripts, styles, images, fonts). |
| `scene` | optional | `scene.pkg` next to `project.json`, or a `scene.json` (optionally inside the package). `file` may be missing, empty, `scene.pkg` or `scene.json`. |
| `application` | optional | Shows a running window live. Needs an `application` target (section 2.1). |

### 2.1 Application wallpapers

```json
{
  "title": "Notepad live",
  "type": "application",
  "application": { "process": "notepad.exe", "title_contains": "Untitled" }
}
```

`process` matches the window's image file name case-insensitively, with or
without `.exe` (`notepad` matches `notepad.exe`). `title_contains` matches a
case-insensitive substring of the window title. One of the two must be
non-empty; both may be set. The `file` field is ignored for this type.

### Validation rules (`rustpaper validate`, library scan)

Errors make a wallpaper invalid; warnings do not.

- `application` without a valid `application` target: error `missing_application_target`.
- Unknown `type`: error `unsupported_type`.
- Missing or empty `file` (except `scene` with `scene.pkg`, and `application`): error `missing_file`.
- Unsupported extension for the type: error `unsupported_extension`.
- Path escaping the folder (`..`, absolute paths, drive prefixes, UNC paths,
  colons/ADS, reserved Windows device names such as `CON`/`NUL`/`COM1`, trailing
  dots or spaces): error `path_escape`.
- Content file missing: error `missing_file`; a content or preview file that is
  a symlink resolving outside the folder: error `path_escape`.
- Missing preview, or a preview field pointing at a missing file: warning `missing_preview`.
- Missing/blank title: warning `missing_title`.

Preview lookup order when scanning the library: `preview`, `thumbnail`, then
`preview.jpg`, `preview.jpeg`, `preview.png`, `preview.webp`, `preview.gif`,
`preview.bmp` in the folder.

### 2.2 Importing

`rustpaper import <path>` (or the UI import dialog) accepts:

| Source | Result |
| --- | --- |
| Folder with valid `project.json` | Copied recursively to `library/<slug>[-N]`. Symlinks are followed only when they stay inside the folder; special files and escaping/cyclic links are skipped. Never overwrites. |
| Bare video or image file | New folder with the file copied and a generated `project.json`; images use themselves as preview. |
| Bare `.pkg` scene package | New scene wallpaper folder with the file stored as `scene.pkg` and a generated `project.json`. |
| Bare `.rpkg` share bundle | Unpacked into a new wallpaper folder (section 4). |

A failed import is rolled back; no partial folder is left behind. Importing a
folder that contains the library folder itself is refused.

## 3. Scene format (`scene.json`)

A scene is JSON (or a `scene.json` inside a `.pkg`, section 4). Coordinates are
scene pixels with the origin at the top-left. Missing fields take defaults.

```json
{
  "general": {
    "orthogonalprojection": { "width": 1920, "height": 1080 },
    "clearcolor": "0.02 0.03 0.06 1"
  },
  "objects": [
    {
      "name": "stars",
      "image": "textures/stars.png",
      "origin": "960 540 0",
      "scale": "1.2 1.2 1",
      "angles": "0 0 0",
      "color": "1 1 1",
      "alpha": 1.0,
      "visible": true,
      "parallaxDepth": "0.1 0.05",
      "effects": [
        { "name": "bloom", "amount": 0.8 },
        { "name": "pulse", "amount": 0.4 }
      ],
      "audio_band": "bass",
      "timeline": [
        { "property": "scale", "time": 0.0, "value": 1.0 },
        { "property": "scale", "time": 4.0, "value": 1.15 }
      ]
    },
    { "name": "title", "text": { "value": "AURORA", "font_size": 96 }, "origin": "960 160 0", "color": "1 0.9 0.7" },
    {
      "name": "snow",
      "particle": {
        "rate": 40, "lifetime": 6, "max_particles": 300, "size": 6,
        "velocity": "0 30", "jitter": 20, "gravity": "0 8",
        "emit_radius": 60, "color": "0.8 0.9 1", "alpha": 0.8,
        "audio_band": "mid", "audio_boost": 1.0
      },
      "origin": "960 540 0"
    }
  ]
}
```

- Both `objects` and `layers` are read as the top-level layer array.
- `general.orthogonalprojection.width/height`: scene size (default 1920x1080).
- `general.clearcolor`: `"r g b a"` with 0..=1 components (default opaque black).
- Layer fields:
  - `name`: optional label.
  - `image`: texture path inside the scene package/folder (PNG, JPEG, WebP, BMP).
    `.tex` textures and missing textures are reported in the compatibility
    report and skipped.
  - `text`: object `{ "value": "...", "font_size": 8..512 }` (or a plain
    string). Drawn with the built-in 5x7 bitmap font. Aliases: `text`/`content`
    for the string, `fontSize`/`size` for the size.
  - `particle`: an inline object (fields above; `rate` 0.1..=2000 particles/s,
    `lifetime` 0.05..=120 s, `max_particles` 1..=4000, `emit_radius`, `jitter`),
    or a string path to a JSON particle file inside the scene. Aliases used by
    the parser: `emitRate`, `lifeTime`, `particleSize`. Defaults: rate 24,
    lifetime 4, max_particles 200, size 8, velocity "0 30", jitter 20,
    gravity "0 0", emit_radius 0, color = layer color, alpha 0.8, audio_band
    "bass", audio_boost 1.
  - `origin`: `"x y z"`; the layer centre in scene pixels (default scene centre).
  - `scale`: `"x y z"` (default 1, 1).
  - `angles`: `"x y z"` degrees; Z is the 2D rotation (X/Y parsed and stored;
    only Z is rendered).
  - `color`: `"r g b"` tint, 0..=1 (optional 4th alpha).
  - `alpha`: 0..=1, `visible`: bool (default true).
  - `parallaxDepth`: `"x y"` — gentle deterministic parallax sway.
  - `effects`: array of strings or objects `{ "name", "amount" (0..=4), "color" }`.
    Canonical names (aliases in brackets):
    - `pulse` [audiopulse, audio_pulse, beat] — audio/time scale pulse,
    - `tint` [color, colour, colortint, colourtint, grading] — colour multiply,
    - `bloom` [glow] — bright-pass glow,
    - `blur` [gaussianblur, gaussian_blur, soften],
    - `twist` [warp, swirl, vortex],
    - `wave` [water, waterwave, water_wave, ripple],
    - `shake` [camerashake, camera_shake, jitter].
    Unknown effect names are kept in the compatibility report as unsupported.
    In the CPU reference renderer all seven canonical effects are applied; the
    wgpu runner applies pulse, tint, shake, timeline, brightness and audio band
    scaling plus GPU passes for bloom, blur, twist and wave (see
    `docs/PLAN_DEVIATIONS.md`).
  - `shader`: path inside the scene to a WGSL fragment shader. Validated:
    at most 256 KiB, valid UTF-8 without NUL, must contain `@fragment` and
    `fn fs_main`, balanced braces. The wgpu runner builds a pipeline with it
    inside an error scope and falls back to the built-in pipeline on failure.
  - `audio_band`: `bass`, `mid` or `treble` — drives audio-reactive size/brightness.
  - `timeline`: keyframes `{ "property": "scale" | "alpha" | "rotation", "time": seconds, "value": number }`;
    linear interpolation, clamped before the first and after the last keyframe.
    Aliases: `keyframes`, `size` -> scale, `opacity` -> alpha, `rotate`/`angle`/`angles` -> rotation.

`SceneDocument::to_json()` / `to_json_pretty()` write the same layout
(`general` + `objects`); `from_json_str(to_json())` round-trips every layer.

## 4. `.pkg` package (PKGV container)

`.pkg` is RustPaper's scene package, compatible with the `PKGV` container used
by Steam Workshop scene wallpapers. All integers are little-endian.

```
u32  version_len          (4..=64)
u8[] version             UTF-8, must start with "PKGV" (e.g. "PKGV0005")
u32  entry_count         (0..=1_000_000)
entry_count * {
    u32  path_len        (1..=4096)
    u8[] path            UTF-8, "/" separators
    u32  offset          relative to the start of the data section
    u32  size            bytes
}
u8[] data_section        entry data at data_section_start + offset
```

Reader rules (`fe-pkg`):

- Rejects bad magic, truncated header/index/data, entries beyond the file, and
  entry sizes over 512 MiB.
- Entry paths are canonicalized: no leading `/` or `\`, no empty path, no `..`,
  no drive letters or colons, no control characters, no trailing dots/spaces,
  no reserved Windows device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`..`COM9`,
  `LPT1`..`LPT9`), max 4096 bytes.
- Duplicate entry paths are rejected.
- Version strings with a newer `PKGV` suffix are accepted tolerantly.
- `resolve_path`/`contains`/`read_entry` normalize `/`, then try an exact match
  and then a case-insensitive match.

Writer (`PkgBuilder`, `pack_directory`): default version `PKGV0005`,
`pack_directory(dir, out)` packs every regular file recursively (sorted,
forward-slash relative paths), skips symlinks, escaping links and cycles,
never packs the output file into itself, and refuses files over 512 MiB or
folders nested deeper than 64 levels. `rustpaper export <dir> -o out.pkg` and
`rustpaper pkg list|extract` wrap this; extraction never overwrites existing
files.

## 5. `.rpkg` share bundle (local Workshop substitute)

A `.rpkg` is a PKGV package (section 4) with:

- `project.json` at the package root (required),
- the wallpaper's content files at the same relative paths a wallpaper folder
  would have.

Rules:

- `fe_core::export_share_bundle(folder, out)` validates the folder first
  (`project.json` must exist and pass validation), then packs the folder.
  `rustpaper share <folder|id> -o out.rpkg` uses it; a library id resolves to
  its folder.
- `fe_core::import_share_bundle(path)` / `rustpaper import out.rpkg`:
  - requires a readable `project.json` inside the bundle,
  - canonicalizes every entry path (same rules as `.pkg`),
  - limits: 64 MiB per file, 512 MiB total unpacked,
  - unpacks into a fresh `library/<bundle-stem>[-N]` folder (never overwrites),
  - re-validates the installed wallpaper and rolls the folder back when the
    install fails.

Sharing is just copying one file; there is no server, account or Steam.

## 6. `config.json` (version 2)

Plain JSON, saved atomically (unique temp file + flush + rename; the parent
directory is fsynced on Unix). Missing or empty files give defaults; broken
JSON is an error and leaves the previous file untouched. Files are capped at
8 MiB. Version 1 files (without the v2 fields) load unchanged: every missing
field takes its default and `version` becomes 2 on save.

```json
{
  "version": 2,
  "library_folders": [],
  "assignments": { "\\\\.\\DISPLAY1": "aurora-drift", "*": "playlist:night" },
  "presets": { "work": { "\\\\.\\DISPLAY1": "aurora-drift" } },
  "pause": { "on_fullscreen": true, "on_lock": true, "on_battery": false },
  "fps_cap": 60,
  "manual_pause": false,
  "playlists": {
    "night": {
      "items": ["aurora-drift", "paper-moon"],
      "interval_secs": 300,
      "shuffle": false,
      "tags": [],
      "types": []
    }
  },
  "display": {
    "fit": "cover",
    "align_x": 0.0,
    "align_y": 0.0,
    "brightness": 1.0,
    "hdr": false,
    "saturation": 1.0,
    "contrast": 1.0,
    "multi_monitor": "independent"
  },
  "performance": {
    "gpu": "auto",
    "reduced_motion": false,
    "pause_on_covered": false,
    "idle_fps": 15
  },
  "audio": {
    "loopback": true,
    "microphone": false,
    "device": null,
    "microphone_device": null,
    "gain": 1.0
  },
  "rules": {
    "apps": [
      { "process": "game.exe", "title_contains": "", "action": "Pause" },
      { "process": "chrome", "title_contains": "video", "action": { "Throttle": 30 } }
    ],
    "schedules": [
      { "days": [1, 2, 3, 4, 5], "start_minute": 540, "end_minute": 1020, "monitor": "*", "wallpaper": "playlist:night" }
    ],
    "weather": { "enabled": false, "current": null, "conditions": {} }
  },
  "desktop": {
    "tray": true,
    "close_to_tray": true,
    "autostart": false,
    "hotkeys": true,
    "hotkey_pause": "Ctrl+Alt+P",
    "hotkey_next": "Ctrl+Alt+N",
    "hotkey_quit": "Ctrl+Alt+Q"
  },
  "theme": { "accent": "#ff8a4c" },
  "overrides": {
    "aurora-drift": { "speed": 1.5, "volume": 0.25, "muted": true, "fit": "fill", "brightness": 1.2 }
  }
}
```

### Fields, defaults and clamped ranges

| Field | Default | Range / notes |
| --- | --- | --- |
| `assignments` | `{}` | Monitor id or `*` -> wallpaper id or `playlist:<name>`. Bad keys/values are dropped; at most 4096 entries. |
| `presets` | `{}` | Named assignment snapshots (profiles). Names must be non-blank and at most 512 bytes; at most 256. |
| `pause.on_fullscreen` / `on_lock` / `on_battery` | true / true / false | Automatic pause rules. |
| `fps_cap` | 60 | Clamped 10..=240 on load/save (runtime control allows 1..=240). |
| `manual_pause` | false | User pause switch. |
| `playlists.<name>` | — | `items` (non-blank ids, max 512), `interval_secs` 1..=86400 (default 300), `shuffle` false, `tags` (case-insensitive, max 64), `types` (any of `video`, `web`, `scene`, `image`, `application`). Empty playlists and blank names are dropped; at most 256. |
| `display.fit` | `"cover"` | `cover`, `contain`, `fill`, `tile`. |
| `display.align_x` / `align_y` | 0.0 | Clamped -1.0..=1.0. |
| `display.brightness` | 1.0 | Clamped 0.1..=1.5. |
| `display.hdr` | false | Prefer HDR presentation where supported. |
| `display.saturation` / `contrast` | 1.0 | Clamped 0.0..=2.0. |
| `display.multi_monitor` | `"independent"` | `independent`, `clone` (all monitors show the primary monitor's wallpaper), `span` (one wallpaper across the virtual desktop, each monitor shows its slice). |
| `performance.gpu` | `"auto"` | `auto`, `high_performance`, `low_power`, `software`. |
| `performance.reduced_motion` | false | Reduces animation (passes to engines and `prefers-reduced-motion`). |
| `performance.pause_on_covered` | false | Pause when a normal window covers the monitor. |
| `performance.idle_fps` | 15 | Clamped 1..=60. |
| `audio.loopback` / `microphone` | true / false | System loopback capture and microphone capture. |
| `audio.device` / `microphone_device` | null | Optional device id; blank values become null. |
| `audio.gain` | 1.0 | Clamped 0.0..=4.0. |
| `rules.apps[]` | `[]` | `{ "process", "title_contains", "action" }`. `process` matches the image file name case-insensitively with/without `.exe`; empty `process` or `title_contains` matches anything. `action`: `"Pause"`, `"Play"` (keeps playing even when fullscreen pause would apply) or `{ "Throttle": fps }` (fps clamped 10..=240). First matching rule wins. At most 256. |
| `rules.schedules[]` | `[]` | `days` (0 = Sunday .. 6 = Saturday; empty = every day), `start_minute` 0..=1439, `end_minute` 0..=1440 (exclusive; `end <= start` wraps over midnight; `start == end` never fires), `monitor` (empty/`*` = all), `wallpaper` (id or `playlist:<name>`). At most 256; rules with a blank wallpaper are dropped. |
| `rules.weather` | disabled | `enabled` false, `current` (condition string, set locally by `rustpaper weather set`), `conditions` (lower-case condition -> wallpaper id or `playlist:<name>`, at most 256). RustPaper makes no network requests. |
| `desktop.tray` / `close_to_tray` / `autostart` / `hotkeys` | true / true / false / true | Desktop integration toggles. |
| `desktop.hotkey_pause` / `hotkey_next` / `hotkey_quit` | `Ctrl+Alt+P` / `Ctrl+Alt+N` / `Ctrl+Alt+Q` | Blank or control-character values fall back to the default. |
| `theme.accent` | `"#ff8a4c"` | Must be `#rrggbb`, otherwise the default is used. |
| `overrides.<id>` | `{}` | Per-wallpaper `speed` (0.25..=4.0), `volume` (0.0..=1.0), `muted`, `fit`, `brightness` (0.1..=1.5). Invalid ids are dropped; at most 4096. |

### Assignment resolution

1. **Time schedules** (`rules.schedules`): all rules that cover the current
   weekday/minute and the monitor are considered. A rule naming this monitor
   beats wildcard rules; among equal specificity the later rule wins.
2. **Weather** (`rules.weather`): when `enabled` is true and `current` matches a
   mapped condition, that mapping (wallpaper id or `playlist:<name>`).
3. **Assignment**: the monitor's own entry, else the `"*"` entry.

A resolved value of `playlist:<name>` is expanded by the host at runtime:
the playlist's items are filtered against the library (valid entries only;
tag/type filters when set) and the item due at the playlist's elapsed time is
chosen. `shuffle: true` visits items in a deterministic order: each item is
keyed by the 64-bit FNV-1a hash of `"<original index>\u{1f}<item>"` and items
are sorted by that key (stable, so equal keys keep their order). The same item
list always produces the same order.

### Settings export / import

`rustpaper settings export <file>` writes the sanitized config to any path.
`rustpaper settings import <file>` requires the file to exist, loads and
sanitizes it, copies the existing config to `<config>.bak`, then saves the
imported copy atomically. `Config::export_settings` / `Config::import_settings`
expose the same behaviour to embedders.

## 7. CLI JSON outputs

All commands that take `--json` print one JSON value to standard output.

`rustpaper list --json`:

```json
[
  {
    "id": "aurora-boreal", "title": "Aurora Boreal", "type": "web", "valid": true,
    "description": "", "folder": "/path/library/aurora-boreal",
    "assigned_to": ["D1"], "issues": []
  }
]
```

`rustpaper validate <folder> --json`:

```json
{
  "kind": "folder", "path": "/path", "title": "Game Wall", "type": "application",
  "supported": true, "valid": true, "issues": [],
  "application": { "process": "game.exe", "title_contains": "Main" }
}
```

`rustpaper validate <file.pkg> --json`:

```json
{ "kind": "pkg", "path": "x.pkg", "version": "PKGV0005", "entries": 2, "total_bytes": 1234, "valid": true,
  "files": [ { "path": "scene.json", "size": 100 } ] }
```

`rustpaper playlist show <name> --json`:

```json
{ "name": "night", "items": ["alpha", "beta"], "interval_secs": 300, "shuffle": false,
  "tags": [], "types": [], "assigned_to": ["D1"] }
```

`rustpaper playlist pick <name> --elapsed <secs> --json`:

```json
{ "playlist": "night", "elapsed_secs": 0, "items": ["alpha"], "picked": "alpha" }
```

`rustpaper settings show --json`: the full sanitized config object (section 6).

`rustpaper doctor --json`:

```json
{
  "config": "/path/config.json", "config_version": 2, "library_dir": "/path/library",
  "library_folders": 0, "wallpapers": 1, "valid": 1, "invalid": [],
  "playlists": 0, "profiles": 0, "app_rules": 0, "schedules": 0,
  "weather_enabled": false, "assignments": 1
}
```

`invalid` entries are `{ "id", "title", "folder", "errors": [{ "code", "message" }] }`.

`rustpaper pkg list <pkg> --json`:

```json
{ "package": "x.pkg", "version": "PKGV0005", "total_bytes": 1234,
  "files": [ { "path": "scene.json", "size": 100, "offset": 0 } ] }
```

## 8. Sandboxing and limits

- Wallpaper content, previews, shaders, particle files, web scripts, styles,
  images and fonts must resolve inside the wallpaper folder; symlinks that
  leave the folder are rejected or skipped.
- Web wallpapers have no network APIs; the engine has no network code.
  ES module imports and `<video>`/`<audio>` sources resolve only inside the
  wallpaper folder with relative paths; absolute, network and escaping paths
  are rejected.
- Archives (`.pkg`, `.rpkg`) are unpacked only after every path is
  canonicalized, and with per-file and total size limits.
- Config and `project.json` are size-capped and loaded with bounded readers.
- The built-in web engine bounds DOM nodes (262,144) and canvas/image memory;
  the scene particle system bounds live particles per layer (max 4000).
