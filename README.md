# RustPaper

**Free, open-source live wallpapers for Windows 10 and 11 — written in Rust.**

RustPaper puts video, web, image, scene and application wallpapers behind your desktop icons, with one engine per monitor and a dark, carefully designed library window. No account, no telemetry, no Steam, no WebView2, no bundled Wallpaper Engine content. Everything runs locally.

![RustPaper Library window](docs/screenshots/library.png)

<p align="center">
  <img src="docs/screenshots/monitors.png" alt="RustPaper Monitors page" width="49%">
  <img src="docs/screenshots/settings.png" alt="RustPaper Settings page" width="49%">
</p>

The screenshots above are rendered at 1440×900 from the real egui UI code by the headless `rustpaper --snapshot` renderer in this repository.

## Status

**v1.0.0 release, plus unreleased v1.1 changes (branch `v1.1/web-and-native-gaps`).** The single `rustpaper` executable contains the library window, the CLI and the Windows host daemon. All engines, the `config.json` version 2 model, playlists, automation rules, the scene editor, the share-bundle format and the new CLI commands are implemented and unit-tested on Linux; the Windows-only code is compile-checked for `x86_64-pc-windows-gnu` and `x86_64-pc-windows-msvc`. The Linux x86_64 release build is a single **10,575,696-byte (10.1 MiB)** stripped executable; see [Verification](#verification).

> **Honest scope note:** this build was produced in a Linux VM without Windows, a GPU or a display server. Everything Windows-only — the WorkerW/Progman host, Media Foundation video, WASAPI loopback and microphone capture, the built-in web engine's Win32 window and wgpu presentation, web `<video>`/`<audio>` Media Foundation playback, application capture, the tray icon, global hotkeys, the GUI-subsystem console attach and log redirect, the scene GPU effect passes and wgpu presentation on a real GPU — is **compile-checked but has not been run on Windows yet**. See [Verification](#verification) for what was actually executed.

RustPaper is an independent project. It reads the common `project.json` wallpaper-folder layout and Steam Workshop `PKGV` scene packages, but it is not affiliated with or endorsed by Wallpaper Engine. Every format RustPaper reads or writes is documented in [docs/FORMATS.md](docs/FORMATS.md).

## Features

- **Video wallpapers** — MP4/WebM/MOV/M4V/AVI/WMV through Media Foundation (`SourceReader` → RGB32) with hardware transforms requested and a software fallback, presented with wgpu. Loop, pause, FPS cap, playback speed, seek, mute/volume with an optional WASAPI audio output thread (resampled to the playback speed by a tested linear resampler), cover/contain/fill/tile fit, alignment bias, brightness, saturation, contrast, optional HDR surface preference with a tone-mapping shader pass, crop-safe UV math and span-mode source-rect cropping.
- **Image wallpapers** — PNG/JPEG/WebP/BMP stills and animated GIFs, cover-fit and presented with wgpu with the same fit/alignment/brightness/saturation/contrast options.
- **Web wallpapers** — local HTML/CSS/JavaScript rendered by a built-in pure-Rust web engine (Boa JS engine, tiny-skia 2D canvas, fontdue text, wgpu presenter on Windows). No WebView2 or system browser is needed. Includes the Wallpaper Engine-style bridge (`wallpaperPropertyListener`, `wallpaperRegisterAudioListener`, 128-bin audio spectrum, mouse input), CSS layout (block, inline, flexbox, **CSS grid** with real tracks, gaps, spans and alignment, absolute/fixed, transforms, gradients, shadows, `@media`), **CSS `@keyframes` animations, transitions, `calc()`, local `@font-face` fonts including WOFF 1.0 and `prefers-reduced-motion`**, **ES modules** (`<script type="module">`, relative local `import`/`export`), **local `<video>` and `<audio>` elements** (loop, play/pause, muted, volume; GIF/still video frames go through fe-video's existing decode path on every platform, other video formats and audio use Media Foundation/WASAPI on Windows only), a Canvas 2D API, DOM/events, and a **software WebGL 1 subset** (`getContext('webgl')`: GLSL ES shader interpreter, buffers, textures, uniforms, `drawArrays`/`drawElements` rasterised to the canvas). All file access stays inside the wallpaper folder.
- **Scene wallpapers** — a `PKGV` package reader/writer, tolerant `scene.json` parser, CPU reference compositor and a wgpu runner. Layers: textured images, **text layers** (built-in 5x7 font), **particle emitters** (deterministic simulation, audio-boosted), parallax sway, **timeline keyframes**, **audio bands** (bass/mid/treble) and **built-in effects** (`pulse`, `tint`, `bloom`, `blur`, `twist`/`warp`, `wave`/`water`, `shake`). Layers can reference a **custom WGSL fragment shader** which is validated and used by the wgpu runner (with fallback). The wgpu runner applies `pulse`, `tint`, `shake`, timelines, audio-band scaling, custom shaders and **GPU passes for `bloom`, `blur`, `twist` and `wave`**; the CPU compositor stays as the fallback and preview path without a GPU adapter. `SceneDocument::to_json` writes scenes back out for the editor. Library cards render real CPU scene previews for scene wallpapers that have no preview image.
- **Application wallpapers** — `type: "application"` with a window target (`process` and/or `title_contains`). On Windows the matched top-level window is captured live (`BitBlt` of the window DC) and presented as the wallpaper; the capture stops cleanly when the window disappears. Window matching is pure-tested, the Win32 capture is compile-checked only.
- **Audio reactivity** — WASAPI loopback and microphone capture (or both mixed) with gain, Hann-windowed FFT, 128 log-spaced spectrum bins, smoothing, and device listing; shared with web and scene engines. The looping capture path is unchanged; see [Known limitations](#known-limitations).
- **Playlists** — named playlists with timers, deterministic shuffle, per-monitor assignment (`playlist:<name>`), tag filters and wallpaper-type filters, resolved against the local library and driven by a virtual clock (tested on Linux).
- **Library and sharing** — scan folders, import a folder, video, image, `.pkg` scene package or `.rpkg` share bundle, slug ids, validation, atomic config saves, preview images, procedural fallback art, tag/type filtering, and **`.rpkg` share bundles** (a PKGV package with `project.json` and the content) to share wallpapers without Steam or an account.
- **Scene editor** — a pure editor state machine plus an Editor page: place, select, reorder, move/scale/rotate and delete layers; edit text and particle emitter settings, effects and a **custom WGSL shader path**; keyframe timeline (`scale`, `alpha`, `rotation`) with a playhead; a **Wallpaper overrides** card that edits per-wallpaper speed/volume/mute/fit/brightness in `config.overrides`; save a project folder (`project.json` + `scene.json`) and reopen it (round-trip tested).
- **Performance and quality** — pause on fullscreen apps, the lock screen, battery (optional), a normal window covering the monitor (optional) or manual pause; **per-application rules** (pause, keep playing, or throttle FPS) matched against the foreground process/title; FPS cap 10–240 with an **idle FPS** value that takes effect while the machine is idle (no input for 60 s) or a window covers the monitor; GPU adapter preference (auto / high / low / software); **reduced-motion** mode; retry with backoff; library-change reload; Explorer-restart recovery.
- **Customisation** — playback speed, volume/mute, brightness, saturation, contrast, fit (cover/contain/fill/tile), alignment bias, HDR preference, accent colour, time schedules, and an opt-in local **weather rule** (no network code: the condition is set with `rustpaper weather set`).
- **Multi-monitor** — one worker and engine per monitor, different wallpaper per display, per-monitor DPI awareness, hot-plug rescan, and **clone** (all monitors show the primary's wallpaper) and **span** (one wallpaper across the virtual desktop, each monitor shows its slice; video, scene and web presenters all apply the span crop) modes.
- **Desktop extras** — tray icon with menu, close-to-tray, autostart toggle, global hotkeys, profiles (presets), settings export/import with backup, crash log and last-known-good config recovery, and the scriptable CLI. Windows integration is compile-checked only.
- **CLI** — `rustpaper` manages imports, validation, assignments, playlists, profiles, settings, weather, share bundles, packages, diagnostics (`doctor`) and launches the UI or host.
- **Local only** — no network code in the app, no analytics, no account.

## Quick start (Windows 10/11)

Requirements:

- Windows 10 or 11, x64
- [Rust](https://rustup.rs) 1.80 or newer with the MSVC toolchain (`rustup default stable-msvc`)
- A GPU/driver that supports DirectX 12 or Vulkan for wgpu presentation

```powershell
git clone https://github.com/singhameek/RustPaper.git
cd RustPaper

cargo build --release -p fe-cli

# Opens the library window. A host daemon starts in-process unless one is already running.
.\target\release\rustpaper.exe
```

Useful variants:

```powershell
rustpaper.exe ui                # same as running rustpaper with no arguments
rustpaper.exe --no-host        # window only, does not start the wallpaper host
rustpaper.exe --daemon         # headless host only (no window)
rustpaper.exe --snapshot out   # render the UI pages to PNG without a display
```

On Windows the normal launch is a GUI-subsystem program: double-clicking `rustpaper.exe` opens the library window with **no console window**. GUI output and logs go to `%APPDATA%\RustPaper\logs\rustpaper.log` (rotating: `rustpaper.log` → `.1` → `.2` at 1 MiB) and `rustpaper doctor` prints the log file path. Running any CLI subcommand (`rustpaper --version`, `doctor`, `import`, `playlist`, `profile`, `settings`, `share`, …) or flag such as `--daemon`/`--snapshot` from a terminal attaches to that terminal so the output is visible; pass `--console` to attach explicitly or to open a console window for a double-clicked launch. The Windows console attach and log redirect are compile-checked only in this Linux build environment.

Data lives in `%APPDATA%\RustPaper\`:

- `config.json` — assignments, playlists, rules, display/audio/performance/desktop settings
- `library\<id>\` — imported wallpapers, each with `project.json`

Set `RUSTPAPER_HOME` to relocate the whole data folder.

## Wallpaper folders

A wallpaper is a folder with a `project.json` (the same idea as a Wallpaper Engine project). RustPaper reads a tolerant subset:

```json
{
  "title": "Aurora Drift",
  "description": "Slow aurora ribbons over a quiet ridge.",
  "type": "scene",
  "file": "scene.json",
  "preview": "preview.png",
  "author": "Your Name",
  "tags": ["audio reactive", "aurora"],
  "general": {
    "supportsaudioprocessing": true,
    "properties": { "speed": { "value": 0.4 } }
  }
}
```

| `type` | Content | Engine |
| --- | --- | --- |
| `video` | `file`: mp4, webm, mov, m4v, avi or wmv | Media Foundation + wgpu |
| `image` | `file`: png, jpg/jpeg, webp, bmp or gif (animated) | `image` + wgpu |
| `web` | `file`: html or htm with local assets | Built-in web engine (Boa JS, tiny-skia canvas, software WebGL, wgpu presenter) |
| `scene` | `scene.pkg` next to `project.json`, or `scene.json` | PKGV reader + scene renderer |
| `application` | `application: { "process": "notepad.exe", "title_contains": "" }` | Live window capture + wgpu presenter |

Project paths must be relative and cannot escape the wallpaper folder. Preview images in `preview`, `thumbnail` or `preview.{jpg,jpeg,png,webp,gif,bmp}` are picked up as card art when present. Validate any folder with `rustpaper validate <folder>`.

Import a bare video/image file, a `.pkg` scene package or a `.rpkg` share bundle and RustPaper wraps it in a library folder for you. The full format reference — including scene layers, effects, particles, shaders, the `PKGV` container, `.rpkg` bundles and `config.json` version 2 — is in [docs/FORMATS.md](docs/FORMATS.md).

### Scene packages (`.pkg`)

RustPaper reads the `PKGV` container format (version string starting with `PKGV`, an entry index, and a data section) and tolerates any `PKGV` suffix. `scene.json` parsing accepts `objects` and/or `layers`, `general.orthogonalprojection`, `general.clearcolor`, and per-layer `image`, `text`, `particle`, `origin`, `scale`, `angles`, `color`, `alpha`, `visible`, `parallaxDepth`, `effects`, `shader`, `audio_band` and `timeline`.

Textures stored as PNG, JPEG, WebP or BMP inside the package are decoded and rendered. **`.tex` textures are not decoded yet**; layers that reference them produce a warning and are skipped. Unsupported layer types and effects are reported in the compatibility report instead of failing the wallpaper.

## Command line

```
rustpaper [--config <FILE>] <COMMAND>

import <PATH>                                  Import a folder, video/image, .pkg or .rpkg
validate <PATH> [--json]                       Validate a folder or inspect a .pkg
list [--json]                                  List library wallpapers and assignments
set <ID|playlist:NAME> --monitor <MONITOR>     Assign a wallpaper or playlist to one monitor
set <ID> --all                                 Assign to every unassigned monitor ("*")
set --clear --monitor <MONITOR>                Clear one monitor
set --clear                                    Clear all assignments
share <ID|FOLDER> -o <OUT.rpkg>                Pack a wallpaper into a shareable .rpkg bundle
playlist list [--json]                         List playlists
playlist show <NAME> [--json]                  Show one playlist
playlist set <NAME> [--items a,b] [--interval SECS]
             [--shuffle|--no-shuffle] [--tag T]... [--type T]...
playlist assign <NAME> --monitor <MONITOR>     Assign a playlist to a monitor
playlist remove <NAME>                         Remove a playlist and its assignments
playlist pick <NAME> [--elapsed SECS] [--json] Show the item due at the elapsed time
settings export <FILE>                         Export settings to a portable JSON file
settings import <FILE>                         Import settings (keeps <config>.bak)
settings show [--json]                         Show current settings
profile list | save <NAME> | apply <NAME>      Assignment profiles (presets)
weather set <COND> | off | map <COND> <ID> | clear [COND]
doctor [--json]                                Check config and library for problems
export <DIR> -o <OUT.pkg>                      Pack a directory into a scene.pkg
pkg list <PKG> [--json]                        List files in a package
pkg extract <PKG> <OUT_DIR>                    Extract a package safely
ui [ARGS...]                                   Launch the library window (same as no arguments)
run / --daemon                                 Run the wallpaper host daemon
```

Top-level flags: `--daemon` (host only), `--no-host` (window without the in-process host), `--snapshot <DIR>` (headless UI screenshots), `--live` (use the real config and library outside Windows) and `--config <FILE>` (used by the window, its in-process host and every CLI command).

Examples:

```powershell
rustpaper import .\MyScene
rustpaper import .\shared-wallpaper.rpkg
rustpaper list
rustpaper set aurora-drift --monitor "\\.\DISPLAY1"
rustpaper playlist set night --items aurora-drift,paper-moon --interval 600 --shuffle --tag calm
rustpaper playlist assign night --monitor "\\.\DISPLAY1"
rustpaper share aurora-drift -o aurora.rpkg
rustpaper settings export .\rustpaper-settings.json
rustpaper doctor --json
```

Running `rustpaper` with no arguments, or with `ui`, opens the library window. `run` and `--daemon` start the host; on non-Windows systems they exit with an explanation.

## Configuration

`config.json` is plain JSON (version 2) and is saved atomically; version 1 files load unchanged. Highlights:

```json
{
  "version": 2,
  "assignments": { "\\\\.\\DISPLAY1": "aurora-drift", "*": "playlist:night" },
  "playlists": { "night": { "items": ["aurora-drift", "paper-moon"], "interval_secs": 300, "shuffle": true, "tags": ["calm"], "types": [] } },
  "pause": { "on_fullscreen": true, "on_lock": true, "on_battery": false },
  "fps_cap": 60,
  "display": { "fit": "cover", "brightness": 1.0, "multi_monitor": "independent" },
  "performance": { "gpu": "auto", "reduced_motion": false, "pause_on_covered": false, "idle_fps": 15 },
  "audio": { "loopback": true, "microphone": false, "gain": 1.0 },
  "rules": {
    "apps": [{ "process": "game.exe", "title_contains": "", "action": "Pause" }],
    "schedules": [{ "days": [1,2,3,4,5], "start_minute": 540, "end_minute": 1020, "monitor": "*", "wallpaper": "work" }],
    "weather": { "enabled": false, "current": null, "conditions": {} }
  },
  "desktop": { "tray": true, "close_to_tray": true, "autostart": false, "hotkeys": true },
  "theme": { "accent": "#ff8a4c" }
}
```

Every field, default and clamped range is documented in [docs/FORMATS.md §6](docs/FORMATS.md#6-configjson-version-2). Assignment resolution order: time schedule (specific monitor beats wildcard, later beats earlier) → opt-in weather rule → assignment (monitor entry, else `"*"`). A `"playlist:<name>"` value rotates through the playlist's filtered items.

## Workspace layout

| Crate | What it does | Platform |
| --- | --- | --- |
| `fe-core` | `project.json` model and validation, library scan/import, `.pkg`/`.rpkg` import, config v2, playlists, automation rules (apps, schedules, weather), playback control, monitor info | pure Rust |
| `fe-pkg` | `PKGV` package reader/builder, safe entry paths, directory packing | pure Rust |
| `fe-audio` | WASAPI loopback + microphone capture, gain/smoothing, FFT, 128-bin spectrum, `AudioBus` | Windows + pure DSP |
| `fe-video` | Media Foundation video/image/GIF decoding with speed/seek/volume, application capture, wgpu presenter | Windows (`image`/GIF helpers on all) |
| `fe-web` | Built-in web engine: HTML/CSS parser and layout, CSS animations/transitions/calc/local fonts, Boa JS runtime, 2D canvas, software WebGL 1 subset, text, JS bridge, wgpu presenter | all (presenter Windows only) |
| `fe-scene` | Scene model + writer, particles, text, effects, custom-shader validation, compatibility report, CPU compositor, wgpu runner | wgpu on Windows, CPU everywhere |
| `fe-host` | WorkerW/Progman/layered host windows, daemon loop, pause/per-app/covered probes, playlist/schedule resolution, engine dispatch | Windows + pure logic |
| `fe-ui` | Library app library (linked into `rustpaper`), pages (Library, Monitors, Playlists, Audio, Performance, Customise, Editor, Settings, About), scene editor state, desktop extras (tray/autostart/hotkeys/crash log), procedural art, headless snapshot renderer | all (live host and desktop extras Windows only) |
| `fe-cli` | `rustpaper`: the single executable (window, CLI and host daemon) | all (host commands Windows only) |

The release profile uses fat LTO, one codegen unit, abort-on-panic and stripping. Measured on this Linux x86_64 VM: `cargo build --release --workspace` finished in 4m 30s; `target/release/rustpaper` is **10,575,696 bytes (10.1 MiB)** and renders all ten snapshot pages headlessly in 1.33 s with a 42.2 MiB peak RSS. For comparison, Wallpaper Engine's Steam listing (app 431960) states 512 MB minimum / 1 GB recommended storage.

## Building and testing on Linux

The single `rustpaper` executable builds on Linux for development. The live desktop host only runs on Windows; on Linux the window opens with built-in demo data (unless `--live` is passed).

```bash
cargo test -p fe-core -p fe-pkg -p fe-audio -p fe-video -p fe-scene -p fe-web -p fe-host -p fe-ui -p fe-cli
cargo clippy -p fe-core -p fe-pkg -p fe-audio -p fe-video -p fe-scene -p fe-web -p fe-host -p fe-ui -p fe-cli --all-targets -- -D warnings
cargo build --release -p fe-cli

# Regenerate the README screenshots with real egui layout + software rasterizer
cargo run -p fe-cli -- --snapshot docs/screenshots
```

Cross-check the Windows code without a Windows machine:

```bash
rustup target add x86_64-pc-windows-msvc x86_64-pc-windows-gnu
cargo check --target x86_64-pc-windows-msvc -p fe-audio -p fe-video -p fe-web -p fe-scene -p fe-host -p fe-ui -p fe-cli
cargo check --target x86_64-pc-windows-gnu -p fe-audio -p fe-video -p fe-web -p fe-scene -p fe-host -p fe-ui -p fe-cli
```

## Verification

What was checked for the v1.1 pass (branch `v1.1/web-and-native-gaps`):

- **Linux tests**: **472 passed, 0 failed** across all nine crates. New tests cover fe-cli console-mode classification, log rotation and the `doctor` log path; fe-scene GPU effect parameter maths and naga validation of all nine WGSL shader modules; fe-web CSS grid parsing/layout and rendered pixels, WOFF 1.0 decoding and `@font-face` rendering, ES module loading/cache/cycles/local-only rejection, and local `<video>`/`<audio>` state machines and rejection rules; plus the additive fe-video media API. Exact counts are in [docs/MASTER_PLAN.md §9](docs/MASTER_PLAN.md).
- **Linux `cargo clippy --all-targets -- -D warnings`** is clean for every crate.
- **Windows compile checks** pass for all Windows-relevant crates with `x86_64-pc-windows-gnu` and `x86_64-pc-windows-msvc` (compile-check only, no Windows runtime here).
- **Headless proofs** rendered with the real renderer code and written by tests: `docs/screenshots/web-grid.png` (CSS grid tracks, gaps, spans and alignment), `docs/screenshots/web-fonts.png` (text in a local WOFF 1.0 `@font-face`), `docs/screenshots/web-modules.png` (ES module import/export checks), `docs/screenshots/web-media.png` (decoded GIF frame in a `<video>` element with its state panel), plus the existing `scene-particles.png`, `web-demo.png` and the UI snapshots.
- **Measured headless numbers** (v1.0.0 release binary, this 2-core / 3.9 GB Linux VM, fresh `RUSTPAPER_HOME`): `rustpaper --snapshot <dir>` renders ten UI pages in **1.33 s wall / 1.33 s CPU / 42.2 MiB peak RSS** (second run: 1.34 s, 42.1 MiB); `rustpaper doctor --json` exits 0 in under 0.01 s at **14.9 MiB peak RSS**; `--version` peaks at 14.9 MiB. The v1.0.0 release binary is **10,575,696 bytes (10.1 MiB)**.

What was **not** checked:

- RustPaper has **not been executed on Windows** in this environment. The WorkerW/Progman/Explorer-restart host logic, layered-window fallback, fullscreen/lock/battery/covered/per-app probes, Media Foundation decoding/seek/audio, WASAPI loopback and microphone capture, application capture, the built-in web engine's Win32 window and wgpu presentation, the tray icon, autostart, global hotkeys, DPI-scaled multi-monitor layouts and the in-process daemon have only been compile-checked.
- The native Linux/Windows eframe window was not opened (no display server); its layout code is exercised by the headless snapshot renderer.

## Known limitations

See [docs/PLAN_DEVIATIONS.md](docs/PLAN_DEVIATIONS.md) for the full list and reasons. Highlights:

- `.tex` scene textures are not decoded; use PNG/JPEG/WebP/BMP inside `.pkg` files. (Decided again in the 2026-12-26 pass: the container has several undocumented variants, optional compression and pixel formats, and there is no authentic `.tex` file here to verify a decoder against.)
- Scene wgpu rendering applies `pulse`, `tint`, `shake`, timelines, audio-band scaling, custom shaders and GPU passes for `bloom`, `blur`, `twist` and `wave`; the CPU compositor keeps those effects as the fallback and preview path. The GPU effect passes are validated as WGSL with naga and compile for both Windows targets, but have not run on a real GPU adapter in this environment.
- WebGL is a CPU-rasterised subset: no depth buffer, framebuffer objects, mipmaps, multiple texture units, line/point drawing or uniform arrays. The web engine has no network access. CSS grid covers explicit and implicit tracks, `fr`/`%`/`px`/`auto`/`minmax()`/`repeat()`, gaps, line placement and spans, and item/track alignment; `auto-fit`/`auto-fill`, named areas/lines, `subgrid` and `order` are not implemented. `@font-face` accepts TTF/OTF and WOFF 1.0; WOFF2 is rejected with a warning (no offline Brotli decoder, glyph-table reconstruction and no real fixtures). ES modules support relative local `import`/`export` only (no dynamic `import()`, bare specifiers or top-level await). `<video>`/`<audio>` elements support local files with loop, play/pause, muted and volume: GIF/still video frames work everywhere through fe-video's GIF/image path; other video formats and audio output use Media Foundation/WASAPI on Windows and are compile-checked only, and `<audio>` is always hidden.
- On Windows the GUI-subsystem console attach and log redirect are compile-checked only. `cmd.exe` does not wait for GUI-subsystem programs, so CLI output may appear just after the prompt returns; PowerShell waits.
- Application wallpapers use GDI `BitBlt` window capture (a minimized source window keeps its last frame); Windows Graphics Capture is not implemented.
- Video audio follows the playback speed with linear resampling (pitch rises with speed, no time-stretch) and restarts on seek/loop. Alignment, saturation, contrast and the HDR/tone-map path are plumbed into the video presenter and all compile on both Windows targets, but they have not been run on Windows or on an HDR display; when the adapter exposes no HDR surface the presenter falls back to the normal sRGB format.
- Audio capture lists and selects microphone endpoints; playback (loopback) device listing is not exposed in the CLI/UI yet.
- Animated GIF playback is CPU-presented; there is no per-frame GIF hardware decode.
- Scene X/Y rotation and 3D perspective are parsed and stored but only Z rotation is rendered; puppet warp and SceneScript are unsupported and reported.
- No installer, code signing, auto-update or CI workflow is included yet.

## Contributing

Contributions are welcome — see [CONTRIBUTING.md](CONTRIBUTING.md). Please report security issues privately as described in [SECURITY.md](SECURITY.md).

## License

RustPaper is released under the [MIT License](LICENSE). Bundled fonts are under the SIL Open Font License 1.1 (`assets/fonts/OFL-*.txt`); the icon and demo artwork are original MIT work (`assets/LOGO_LICENSE.md`). RustPaper ships no Wallpaper Engine files or artwork.
