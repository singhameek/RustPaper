# Plan deviations and scope notes (v0.1.0)

This file records where the shipped RustPaper 0.1.0 differs from the original plan, and why. The guiding rule was: keep the workspace compiling on Linux and Windows, keep the library window excellent, be honest about what is a skeleton.

## Architecture-level changes

| Plan | What shipped | Why |
| --- | --- | --- |
| FFmpeg for video decoding, D3D11 for presentation | Media Foundation `SourceReader` (RGB32) for video, `image` for stills, wgpu 0.20 for presentation | Avoids shipping FFmpeg binaries and C build tooling; uses the Windows codecs already present. `fe-video` keeps a clean blocking API, so a different decoder/presenter can be swapped in later. |
| Four wallpaper types (video, web, scene, application) | Video, web, scene **plus image**; application is rejected | Still images are a small, dependable addition. Application wallpapers run arbitrary native code, so they stay unsupported on purpose. |
| Scene rendering with full effect/shader support | PKGV reader/writer, tolerant `scene.json` parser, compatibility report, CPU reference compositor, wgpu runner that draws textured layers (cover-fit, origin, scale, rotation, tint/alpha, visibility) | A realistic milestone-2 skeleton. Particles, text layers, shader effects and `.tex` decoding are reported as unsupported rather than faked. |
| `.tex` texture decoding | PNG, JPEG, WebP and BMP inside `.pkg` are decoded; `.tex` references produce a warning and are skipped | The `.tex` container variants in the wild are undocumented and varied; a wrong decoder would be worse than a clear warning. |
| Audio loopback + 128-bin spectrum | WASAPI loopback (Windows), Hann-windowed radix-2 FFT, 128 log-spaced bins, thread-safe `AudioBus` shared by web and scene engines | Implemented as planned. Web wallpapers receive the spectrum through `wallpaperRegisterAudioListener` callbacks; scene audio reactivity is limited to a subtle pulse in the wgpu runner. |
| Web engine via WebView2 | **Replaced by a built-in pure-Rust web engine** in `fe-web`: HTML parser and DOM, CSS cascade and selector matching, block/inline/flex layout, tiny-skia 2D renderer, fontdue text, Boa JavaScript engine with a DOM/Canvas 2D/timer API, local image loading, JS bridge, and a Win32 + wgpu presenter on Windows (`present.rs`, `windows_host.rs`). No wry, no WebView2, no system browser. | Removes the WebView2 Runtime dependency and keeps the whole app in Rust. Scope is a focused engine: no WebGL, network, `<video>`/`<audio>`, web fonts or full DOM API. Pause hides the window; the frame loop honours pause and the FPS cap. |
| Two executables: `rustpaper-ui` (window) and `rustpaper` (CLI) | **One executable: `rustpaper`** (`fe-cli` links `fe-ui` as a library). Running it with no arguments or with `ui` opens the window; `--daemon`, `--live`, `--no-host` and `--snapshot <DIR>` are top-level flags; `run` and `ui [ARGS]` subcommands remain. The separate `rustpaper-snapshot` binary was merged into `rustpaper --snapshot <DIR>`. | Fewer build outputs and one binary to ship. The snapshot renderer is the same `fe-ui::snapshot` code. |

## Host and UI gaps

| Plan | What shipped | Why / impact |
| --- | --- | --- |
| System tray icon (Open, Pause/Resume, Quit) and close-to-tray | **Not implemented.** Closing the window exits the app, including the in-process host. `rustpaper --daemon` / `rustpaper run` keep a host alive without a window. | A Win32 tray icon and its menu loop could not be runtime-tested in the Linux build environment. Shipping an untested tray that might trap the window in a hidden state was judged worse than a clear gap. Planned for the first Windows-tested follow-up. |
| Window close hides to tray | Window close quits | Follows from no tray icon. |
| `rustpaper` Windows default launch starts the host | Implemented: an in-process host thread starts on Windows unless a host marker is already present or `--no-host` is passed | The UI checks `host.running` next to `config.json`; the daemon writes this marker on start and polls `config.json` about every 500 ms. |
| `--daemon` non-Windows exit code 2 | Prints an explanation and exits **1** | Convention: 1 for "not available on this platform"; consistent with `rustpaper run`. |
| `--snapshot <dir>` | Implemented as a top-level flag of `rustpaper`; the separate `rustpaper-snapshot` binary was removed | Uses the headless renderer in `fe-ui::snapshot`. |
| Drag-and-drop import | Implemented for dropped file/folder paths | Live mode imports the dropped path directly; demo mode shows a toast explaining it works in the Windows app. |
| Presets (save/apply UI) | Config model and methods exist (`save_preset`, `apply_preset`); no UI or CLI command | Cut to keep the first release small. Assignments are edited directly in the UI and CLI. |
| Responsive down to 1100×700 | Layout responds to width (sidebar 204/220 px, 1–3 grid columns). The snapshot target is 1440×900; smaller sizes were not visually reviewed. | The grid scrolls vertically; the inspector hides lower pause rows when height is tight. |
| Selection semantics | Cards show a focused/selected ring; the inspector's "Now Playing" reflects the live wallpaper on the **selected monitor**; the primary assign button assigns the selected wallpaper to the selected monitor. Live wallpapers are marked with `LIVE · DISPLAY n` badges. | Keeps "what is playing" truthful instead of conflating selection with assignment. |
| App icon motif | Dark rounded tile with an ember folded-paper plane/play mark and a mint wave arc | Original artwork. It reads as "paper plane + play + live wave" rather than a literal "R". |

## Behaviour details worth knowing

- **FPS cap range:** `Config` clamps to 10–240; the UI slider covers 10–120. The CLI has no direct FPS command; edit `config.json` or use the UI (the daemon reloads within about half a second).
- **Web pause:** pausing hides the web window; the engine still runs page timers while hidden. Visible frames honour the pause and FPS cap like video and scene runners.
- **Video audio:** video wallpapers are muted; RustPaper does not play video sound. Audio reactivity listens to system playback through WASAPI loopback, not to wallpaper content.
- **GIFs:** `.gif` can be imported as an image but only the first frame is shown; there is no animation decoder.
- **Config presets** are serialized in `config.json` under `presets` for forward compatibility.
- **Scene previews:** the procedural demo artwork in the UI does not come from scene files. `fe-scene::render_scene_preview` can render real CPU previews for scenes and is unit-tested, but the Library currently generates procedural fallbacks when no PNG/JPEG/WebP/BMP preview exists.
- **Docs/contracts:** `docs/CONTRACTS.md` and `docs/contracts/*.md` were the working internal contract notes written during implementation; where they differ from this file and the code, the code and this file are authoritative.

## Verification gaps

- No Windows runtime testing was possible in the build environment (Linux VM, no display, no GPU). The WorkerW/Progman/layered fallback, Explorer-restart recovery, fullscreen/lock/battery probes, Media Foundation playback, WASAPI capture, the built-in web engine's Win32 window and wgpu surfaces are compile-checked for Windows only.
- The native Linux/Windows eframe window was not opened; the same layout code is exercised by the headless snapshot renderer, which uses egui tessellation plus a small software rasterizer for triangles, textures (nearest/bilinear), vertex colours and clip rectangles.
- No CI workflows, installer, code signing, auto-update or crash reporting in 0.1.0.
- The source was committed locally and **not pushed** to GitHub: the build environment has no GitHub push credentials (no token, no `gh` CLI, no SSH key). The connected GitHub app was used to create the repository, to enable Dependabot alerts and to read secret scanning alerts, but it could not edit branch protection or other security settings. The owner must push `main` and enable branch protection, push protection, Dependabot security updates and private vulnerability reporting (see `SECURITY.md`).
