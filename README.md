# RustPaper

**Free, open-source live wallpapers for Windows 10 and 11 — written in Rust.**

RustPaper puts video, web, image and scene wallpapers behind your desktop icons, with one engine per monitor and a dark, carefully designed library window. No account, no telemetry, no bundled Wallpaper Engine content. Everything runs locally.

![RustPaper Library window](docs/screenshots/library.png)

<p align="center">
  <img src="docs/screenshots/monitors.png" alt="RustPaper Monitors page" width="49%">
  <img src="docs/screenshots/settings.png" alt="RustPaper Settings page" width="49%">
</p>

The screenshots above are rendered at 1440×900 from the real egui UI code by the headless `rustpaper --snapshot` renderer in this repository.

## Status

**v0.1.0 — milestones 0–2.** The workspace, library app, all four wallpaper engines, the Windows host, the `.pkg` reader and the scene renderer skeleton are implemented and compile for Windows (MSVC). Everything platform-independent is unit-tested and passing on Linux.

> **Honest scope note:** this release was built and checked in a Linux VM without Windows, a GPU or a display server. The Windows-only engines and host were compile-checked for `x86_64-pc-windows-msvc` (and `x86_64-pc-windows-gnu`) but have **not been run on Windows** yet. See [Verification](#verification) for the exact list.

RustPaper is an independent project. It reads the common `project.json` wallpaper-folder layout and Steam Workshop `PKGV` scene packages, but it is not affiliated with or endorsed by Wallpaper Engine. **Application wallpapers are intentionally not supported.**

## Features

- **Library window** — custom-painted dark interface (egui/eframe) with Space Grotesk and JetBrains Mono, procedural artwork for sample wallpapers, real preview-image loading, hover actions, live badges, search, type filters, per-monitor inspector and keyboard shortcuts.
- **Video wallpapers** — MP4/WebM/MOV/M4V/AVI/WMV where the system's Media Foundation codecs are available, presented with wgpu, paced by frame timestamps, looping, pause-aware with an FPS cap.
- **Image wallpapers** — PNG/JPEG/WebP/BMP stills, cover-fit and presented with wgpu.
- **Web wallpapers** — local HTML/CSS/JavaScript rendered by a built-in pure-Rust web engine (Boa JS engine, tiny-skia 2D canvas, fontdue text, wgpu presenter on Windows). No WebView2 or system browser is needed. It has a Wallpaper Engine-style bridge (`wallpaperPropertyListener`, `wallpaperRegisterAudioListener`, a 128-bin audio spectrum, mouse position), CSS layout (block, inline, flexbox, absolute/fixed, transforms, gradients, shadows), a Canvas 2D API and DOM/event APIs, and all file access stays inside the wallpaper folder.
- **Scene wallpapers** — a `PKGV` package reader/writer, tolerant `scene.json` parser, CPU reference compositor and a wgpu runner that draws textured layers; `.pkg` files can be listed, validated, packed and extracted from the CLI.
- **Audio reactivity** — WASAPI loopback capture with a Hann-windowed FFT producing 128 log-spaced spectrum bins, shared with web and scene engines.
- **Windows desktop host** — parents wallpaper windows to `WorkerW` behind `SHELLDLL_DefView`, falls back to `Progman` and then to a bottom-most layered tool window, runs one worker per monitor with the engine on the window's owning thread, reloads `config.json` when it changes (and at least twice per second), rescans the library and reloads a running wallpaper when its files change, retries failed wallpapers with backoff, rebuilds after Explorer restarts, and pauses for fullscreen apps, the lock screen, battery or manual pause. Host liveness uses Windows kernel objects, so a crashed host is never mistaken for a running one.
- **CLI** — `rustpaper` manages imports, validation, assignments, package packing/extraction, and launches the UI or host.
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
rustpaper.exe --snapshot out   # render the three UI pages to PNG without a display
```

Data lives in `%APPDATA%\RustPaper\`:

- `config.json` — assignments, pause rules, FPS cap, extra library folders
- `library\<id>\` — imported wallpapers, each with `project.json`

Set `RUSTPAPER_HOME` to relocate the whole data folder.

Closing the window ends the in-process host. There is no tray icon in 0.1.0; see [Known limitations](#known-limitations).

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
| `image` | `file`: png, jpg/jpeg, webp or bmp | `image` + wgpu |
| `web` | `file`: html or htm with local assets | Built-in web engine (Boa JS, tiny-skia canvas) + wgpu |
| `scene` | `scene.pkg` next to `project.json` (or `scene.json` inside the package) | PKGV reader + scene renderer |
| `application` | — | rejected by design |
| unknown/missing | — | rejected |

Project paths must be relative and cannot escape the wallpaper folder. Preview images in `preview`, `thumbnail` or `preview.{jpg,jpeg,png,webp}` are picked up as card art when present. Validate any folder with `rustpaper validate <folder>`.

Import a bare video or image file and RustPaper wraps it in a generated project folder for you.

### Scene packages (`.pkg`)

RustPaper reads the `PKGV` container format (version string starting with `PKGV`, an entry index, and a data section) and tolerates any `PKGV` suffix. `scene.json` parsing accepts `objects` and/or `layers`, `general.orthogonalprojection`, `general.clearcolor`, and per-layer `image`, `origin`, `scale`, `angles`, `color`, `alpha`, `visible` and `parallaxDepth`.

Textures stored as PNG, JPEG, WebP or BMP inside the package are decoded and rendered. **`.tex` textures are not decoded in 0.1.0**; layers that reference them produce a warning and are skipped. Unsupported layer types and effects are reported in the compatibility report instead of failing the wallpaper.

## Command line

```
rustpaper [--config <FILE>] <COMMAND>

import <PATH>                         Import a wallpaper folder, video or image
validate <PATH> [--json]              Validate a folder or inspect a .pkg
list [--json]                         List library wallpapers and assignments
set <ID> --monitor <MONITOR>          Assign a wallpaper to one monitor
set <ID> --all                        Assign to every unassigned monitor ("*")
set --clear --monitor <MONITOR>       Clear one monitor
set --clear                           Clear all assignments
export <DIR> -o <OUT.pkg>             Pack a directory into a scene.pkg
pkg list <PKG> [--json]               List files in a package
pkg extract <PKG> <OUT_DIR>           Extract a package safely
ui [ARGS...]                          Launch the library window (same as no arguments)
run                                   Run the wallpaper host daemon
```

Top-level flags: `--daemon` (host only), `--no-host` (window without the in-process host), `--snapshot <DIR>` (headless UI screenshots), `--live` (use the real config and library outside Windows) and `--config <FILE>` (used by the window, its in-process host and every CLI command).

Examples:

```powershell
rustpaper import .\MyScene
rustpaper list
rustpaper set my-scene --monitor "\\.\DISPLAY1"
rustpaper set my-scene --all
rustpaper export .\scene-src -o .\scene.pkg
rustpaper pkg extract .\scene.pkg .\scene-out
rustpaper validate .\MyScene --json
```

Running `rustpaper` with no arguments, or with `ui`, opens the library window. `run` and `--daemon` start the host; on non-Windows systems they exit with an explanation.

## Configuration

`config.json` is plain JSON and is saved atomically:

```json
{
  "version": 1,
  "library_folders": [],
  "assignments": {
    "\\.\DISPLAY1": "aurora-drift",
    "*": "paper-moon"
  },
  "presets": {},
  "pause": { "on_fullscreen": true, "on_lock": true, "on_battery": false },
  "fps_cap": 60,
  "manual_pause": false
}
```

- `assignments` maps a monitor id (or `"*"` for every monitor without its own entry) to a wallpaper id.
- `library_folders` adds extra library roots to scan.
- `fps_cap` is clamped to 10–240 (the UI slider covers 10–120).
- `presets` exists in the config model and `Config` API, but has no UI yet.

## Workspace layout

| Crate | What it does | Platform |
| --- | --- | --- |
| `fe-core` | `project.json` model and validation, library scan/import, config, playback control, monitor info | pure Rust |
| `fe-pkg` | `PKGV` package reader/builder, safe entry paths, directory packing | pure Rust |
| `fe-audio` | WASAPI loopback capture, FFT, 128-bin spectrum, `AudioBus` | Windows + pure DSP |
| `fe-video` | Media Foundation video + image decoding, wgpu presenter | Windows (`image` fallback helpers on all) |
| `fe-web` | Built-in web engine: HTML/CSS parser and layout, Boa JavaScript runtime, 2D canvas, text, JS bridge, wgpu presenter | all (presenter Windows only) |
| `fe-scene` | Scene model, compatibility report, CPU compositor, wgpu runner | wgpu on Windows, CPU everywhere |
| `fe-host` | WorkerW/Progman/layered host windows, daemon loop, pause probes, engine dispatch | Windows + pure pause logic |
| `fe-ui` | Library app library (linked into `rustpaper`), procedural art, theme, headless snapshot renderer | all (live host Windows only) |
| `fe-cli` | `rustpaper`: the single executable (window, CLI and host daemon) | all (host commands Windows only) |

The release profile uses fat LTO, one codegen unit, abort-on-panic and stripping. No GitHub Actions workflows are included in 0.1.0.

## Building and testing on Linux

The single `rustpaper` executable builds on Linux for development. The live desktop host only runs on Windows; on Linux the window opens with built-in demo data (unless `--live` is passed).

```bash
cargo test -p fe-core -p fe-pkg -p fe-audio -p fe-video -p fe-scene -p fe-web -p fe-host -p fe-ui -p fe-cli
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

What was checked for this release:

- **Linux unit tests** pass for all nine crates (230 library tests plus 13 CLI tests), covering `project.json` parsing and validation, `config.json`, library import/scan, `PKGV` reading/writing and path safety, FFT/spectrum math, pacing helpers, scene parsing/CPU rendering, HTML/CSS parsing, layout and painting, web runtime/DOM/canvas/bridge behaviour, pause and retry logic, UI state/reducer, layout helpers and rasterizer, and CLI argument handling/commands.
- **Linux `cargo build --release -p fe-cli`** succeeds and the release binary was smoke-tested (`import`, `list`, `validate`, `set`, `export`, `pkg list`, `pkg extract`, `run` refusal).
- **Windows executable** cross-built as `target/x86_64-pc-windows-gnu/release/rustpaper.exe` with llvm-mingw (a real PE32+ link, not just a check).
- **Screenshots** in `docs/` were rendered by the real egui UI code through `rustpaper --snapshot` and visually reviewed.
- **Built-in web engine** rendered a full 1280×720 audio-reactive Canvas 2D + HTML overlay demo page with zero script errors; the PNG was opened and reviewed.
- **Windows compile checks** pass for all Windows-relevant crates (`fe-audio`, `fe-video`, `fe-web`, `fe-scene`, `fe-host`, `fe-ui`, `fe-cli`) with `x86_64-pc-windows-gnu` with no warnings (`x86_64-pc-windows-msvc` checked in earlier passes).

What was **not** checked:

- RustPaper has **not been executed on Windows** in this environment. The WorkerW/Progman/Explorer-restart host logic, layered-window fallback, fullscreen/lock/battery probes, the built-in web engine's Win32 window and wgpu presentation, Media Foundation decoding of real video files, WASAPI loopback capture, wgpu presentation on a real GPU, DPI-scaled multi-monitor layouts and the in-process daemon have only been compile-checked.
- The built-in web engine was tested on Linux with synthetic pages and unit tests (HTML/CSS parsing, layout, JS runtime, canvas, images, timers and the bridge). It is a focused engine, not a full browser: no WebGL, no network access, no `<video>`/`<audio>` elements, no web fonts, no CSS `@keyframes`/`transition`/`calc()`/grid and no JavaScript DOM APIs beyond the implemented subset. Detached DOM nodes are not freed; the node arena is capped at 262,144 nodes, and `textContent` updates reuse the existing text node.
- The native Linux window was not launched (the build environment has no display server); its layout code is the same code used by the snapshot renderer.
- No installer, code signing, auto-update or crash reporting is included.

## Known limitations

See [docs/PLAN_DEVIATIONS.md](docs/PLAN_DEVIATIONS.md) for the full list and the reasons. Highlights:

- No system tray icon and no close-to-tray behaviour yet. Closing the window exits the app and its in-process host; run `rustpaper --daemon` separately if you want the host to stay alive.
- The built-in web engine supports a practical subset of HTML/CSS, Canvas 2D and JavaScript. Complex sites that rely on WebGL, web fonts, media elements, modules or uncommon DOM APIs will not render fully.
- `.tex` scene textures, animated GIFs and video audio playback are not implemented.
- Scene rendering is a layered textured-quad renderer skeleton: no particle systems, text layers or shader effects.
- Application wallpapers are deliberately unsupported.
- Presets exist in the config model/CLI core but have no UI.
- Windows runtime hardening gaps may exist until the app is tested on real desktops.

## Contributing

Contributions are welcome — see [CONTRIBUTING.md](CONTRIBUTING.md). Please report security issues privately as described in [SECURITY.md](SECURITY.md).

## License

RustPaper is released under the [MIT License](LICENSE). Bundled fonts are under the SIL Open Font License 1.1 (`assets/fonts/OFL-*.txt`); the icon and demo artwork are original MIT work (`assets/LOGO_LICENSE.md`). RustPaper ships no Wallpaper Engine files or artwork.
