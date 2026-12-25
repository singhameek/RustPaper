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
| `rustpaper` Windows default launch starts the host | Implemented: an in-process host thread starts on Windows unless a host is already running for the same config file or `--no-host` is passed | Liveness uses per-config named kernel objects: a mutex owned by the daemon (Windows releases it on exit or crash, so it can never go stale) and a reload event that wakes the daemon immediately. The daemon reloads `config.json` when its contents change, rescans the library every 2 s and reconciles monitors every 2 s. `--config <FILE>` is honoured by the window, the in-process host and the CLI commands. |
| `--daemon` non-Windows exit code 2 | Prints an explanation and exits **1** | Convention: 1 for "not available on this platform"; consistent with `rustpaper run`. |
| `--snapshot <dir>` | Implemented as a top-level flag of `rustpaper`; the separate `rustpaper-snapshot` binary was removed | Uses the headless renderer in `fe-ui::snapshot`. |
| Drag-and-drop import | Implemented for dropped file/folder paths | Live mode imports the dropped path directly; demo mode shows a toast explaining it works in the Windows app. |
| Presets (save/apply UI) | Config model and methods exist (`save_preset`, `apply_preset`); no UI or CLI command | Cut to keep the first release small. Assignments are edited directly in the UI and CLI. |
| Responsive down to 1100×700 | Layout responds to width (sidebar 204/220 px, 1–4 grid columns) and height: the Library grid, the Monitors page and the Settings page scroll inside the window with a slim draggable scrollbar, so every card and button stays reachable from 1120×720 up to large desktops. The 1440×900 screenshots remain the reference target. | The Library grid is clipped to the space between the filter row and the "Bring your own wallpaper" strip; extra monitors extend the Monitors page instead of overlapping fixed cards. |
| Selection semantics | Cards show a focused/selected ring; the inspector's "Now Playing" reflects the live wallpaper on the **selected monitor**; the primary assign button assigns the selected wallpaper to the selected monitor. Live wallpapers are marked with `LIVE · DISPLAY n` badges. | Keeps "what is playing" truthful instead of conflating selection with assignment. |
| App icon motif | Dark rounded tile with an ember folded-paper plane/play mark and a mint wave arc | Original artwork. It reads as "paper plane + play + live wave" rather than a literal "R". |

## Behaviour details worth knowing

- **FPS cap range:** `Config` clamps to 10–240; the UI slider covers 10–120, shows the true track position for 60 and commits once when the drag ends. The CLI has no direct FPS command; edit `config.json` or use the UI (the daemon picks up the change within about 250 ms).
- **Web pause:** pausing freezes the last rendered frame and stops timers, animation frames and audio pushes; the host window keeps pumping Win32 messages so it stays responsive and resume is instant. Video and scene runners freeze the same way.
- **Video audio:** video wallpapers are muted; RustPaper does not play video sound. Audio reactivity listens to system playback through WASAPI loopback, not to wallpaper content.
- **GIFs:** `.gif` can be imported as an image but only the first frame is shown; there is no animation decoder.
- **Config presets** are serialized in `config.json` under `presets` for forward compatibility.
- **Scene previews:** the procedural demo artwork in the UI does not come from scene files. `fe-scene::render_scene_preview` can render real CPU previews for scenes and is unit-tested, but the Library currently generates procedural fallbacks when no PNG/JPEG/WebP/BMP preview exists.
- **Docs/contracts:** `docs/CONTRACTS.md` and `docs/contracts/*.md` were the working internal contract notes written during implementation; where they differ from this file and the code, the code and this file are authoritative.

## Hardening and bug-fix pass (post-0.1.0, unreleased)

The first Windows build of the single executable opened but was not functional enough to use. This pass rebuilt the weak parts and added tests for each fix. Nothing below changed the public wallpaper formats or CLI syntax.

**Host and engines**

- **Host liveness was broken.** The old `host.running` marker file was never removed, so after the first run the window believed a daemon was running (or skipped starting one) and wallpapers never appeared. Liveness now uses per-config named kernel objects (mutex + reload event) that Windows releases on exit or crash. A second daemon gets a clear error instead of fighting the first.
- **Worker/engine threading was wrong.** Each monitor's engine now runs on the thread that owns its desktop host window, with a small controller thread that mirrors pause/FPS/assignment state and stops the engine when the wallpaper changes, the daemon shuts down or the host window disappears. The window-owning thread pumps Win32 messages in every engine loop (video, image, scene and web), including while paused, and treats `WM_QUIT` as stop.
- **A paused start showed a blank monitor, and library edits were ignored.** Every engine now presents one frame before it honours the pause, so a wallpaper assigned while paused, locked or covered by a fullscreen app shows a frozen frame instead of nothing. When a library rescan finds changed content (a fixed or re-imported wallpaper, a replaced video, an edited entry page) the daemon bumps a library generation and the running engine restarts immediately with the fresh entry, without waiting for a backoff.
- **Failed wallpapers never retried, dead engines were ignored.** Missing/invalid/failing wallpapers now retry with an exponential backoff (500 ms → 30 s, reset on wallpaper change or a healthy run) and the daemon rescans the library every 2 s, so importing a wallpaper or fixing a folder takes effect without restarting the app.
- **Explorer and multi-monitor handling.** `0x052C` is sent once per window creation instead of on every validation; the hot path uses cheap `IsWindow`/`GetParent` checks. Child windows are only parented to windows whose client area covers the monitor (Progman covers only the primary display); otherwise the layered fallback is used. Class registration is serialized, per-monitor-v2 DPI awareness is applied per worker thread, and the fullscreen probe ignores our own process, minimized and invisible windows.
- **Video was upside down.** Media Foundation RGB32 stride orientation was inverted; positive stride is now treated as top-down. The decoder is asked to convert to RGB32 via video processing and non-RGB32 output is rejected instead of misread. The scene runner gained adapter fallbacks (high → low → software) and no longer aborts on vertex overflow.

**Window UI**

- Hover buttons on Library cards vanished as soon as the pointer moved onto them; they now stay clickable.
- The Library grid was cut off and hidden behind the "Bring your own wallpaper" strip at the default 1360×880 window; Monitors and Settings overflowed at 720 px height and 3+ monitors overlapped fixed cards. All three pages now compute their layout from the real window size and scroll with a draggable scrollbar.
- `rustpaper --config <FILE>` was ignored by the window and in-process host; it is now plumbed through everywhere.
- The HOST card in the sidebar now polls the daemon's liveness mutex once per second and shows a toast if the in-process host stops with an error, so it can no longer claim a host is active when there is none.
- Config save failures are reported and the in-memory change is rolled back; `import` reports save failures instead of ignoring them; `pkg extract` refuses to overwrite existing files.
- Shortcuts no longer fire while typing or while the import modal is open; the modal takes focus, closes on Esc or outside click and imports on Enter. Multi-file drop imports every dropped path. Toasts time out visually and stay above scrolled content.

**Built-in web engine**

- Non-inherited CSS properties leaked into every descendant (backgrounds, borders, sizes, opacity, transforms). Cascade order for `!important` vs inline styles, `border: 0`, `transform-origin`, `var()` cycles, `:nth-child()`, selector lists with commas, `line-height` percentages and `background` position/size were fixed.
- `document.body`, `document.head` and `document.documentElement` were always `null`, and basic constructors (`Event`, `CustomEvent`, `HTMLElement`, `CanvasRenderingContext2D`, `Path2D`, …) were undefined. They exist now, with capture/bubble event dispatch, `stopPropagation`, `once`, hover transitions, `getComputedStyle`, layout-backed `offsetWidth`/`clientWidth` and working `on*` handlers.
- Canvas: gradients were transformed twice, `getTransform()` returned identity, `putImageData`/`getImageData` broke on typed arrays (now base64), `arcTo` and `roundRect` were wrong, shadows were missing, `createPattern`/`Path2D`/`OffscreenCanvas` were missing, and same-value `canvas.width` resizes did not clear. Canvas, image and style work is bounded by pixel/memory budgets.
- Text: adjacent inline runs no longer gain or lose spaces, `visibility: hidden`, `margin: 0 auto`, flex `align-items`/`flex-grow`/`flex-shrink`, inline-block decoration, transformed hit-testing, `z-index` ordering and background-image clipping were fixed; glyph caches are bounded.
- Long-running pages no longer grow the DOM without bound: `textContent` updates reuse the existing text node instead of allocating a new one every frame, and the DOM node arena is capped at 262,144 nodes. A page that reaches the cap gets a script error or warning and keeps its existing children instead of exhausting memory. Detached nodes are still not freed; the cap is the bound.
- Safety: script, image, stylesheet and entry-page paths reject symlinks that resolve outside the wallpaper folder; data-URI images work; malformed HTML/CSS cannot recurse or index out of bounds.

## Verification gaps

- No Windows runtime testing was possible in the build environment (Linux VM, no display, no GPU). The WorkerW/Progman/layered fallback, Explorer-restart recovery, fullscreen/lock/battery probes, Media Foundation playback, WASAPI capture, the built-in web engine's Win32 window and wgpu surfaces are compile-checked for Windows only.
- The native Linux/Windows eframe window was not opened; the same layout code is exercised by the headless snapshot renderer, which uses egui tessellation plus a small software rasterizer for triangles, textures (nearest/bilinear), vertex colours and clip rectangles.
- No CI workflows, installer, code signing, auto-update or crash reporting in 0.1.0.
- The source was committed locally and **not pushed** to GitHub: the build environment has no GitHub push credentials (no token, no `gh` CLI, no SSH key). The connected GitHub app was used to create the repository, to enable Dependabot alerts and to read secret scanning alerts, but it could not edit branch protection or other security settings. The owner must push `main` and enable branch protection, push protection, Dependabot security updates and private vulnerability reporting (see `SECURITY.md`).

## Night pass (2026-12-25 → 2026-12-26, unreleased v0.2.0-nightly)

This pass worked through the 13-point feature checklist in `docs/MASTER_PLAN.md`.
Formats are documented in `docs/FORMATS.md`; the code and that file are the
reference for what exists.

**What was added or changed**

- **Config v2** (`fe-core`): playlists, display options (fit, alignment,
  brightness, saturation, contrast, HDR preference, multi-monitor mode),
  performance options (GPU preference, reduced motion, pause on covered, idle
  FPS), audio options (loopback, microphone, devices, gain), automation rules
  (per-app rules, time schedules, opt-in local weather mapping), desktop
  options (tray, close-to-tray, autostart, hotkeys), theme accent and
  per-wallpaper overrides. Version 1 files load unchanged. `PlaybackControl`
  gained playback rate, volume/seek requests, fit, brightness, GPU preference,
  reduced-motion and span source-rect controls. Settings export/import with a
  `.bak` backup. Application wallpapers are now a supported type with an
  `application` target block. Library import accepts `.pkg` scene packages and
  `.rpkg` share bundles; export writes `.rpkg` bundles.
- **Scene renderer** (`fe-scene`): `SceneDocument::to_json` writer, particle
  layers with deterministic CPU simulation, text layers (built-in 5x7 font),
  built-in effects in the CPU compositor (`pulse`, `tint`, `bloom`, `blur`,
  `twist`/`warp`, `wave`/`water`, `shake`), audio bands, timeline keyframes, and
  validated custom WGSL shader layers. The wgpu runner draws image, text and
  particle layers, applies fit/brightness/reduced-motion/GPU preference/source
  rect/rate, and uses custom shader pipelines with fallback. `bloom`, `blur`,
  `twist` and `wave` are CPU-preview only on the GPU path.
- **Web engine** (`fe-web`): CSS `@keyframes` animations, transitions, `calc()`,
  local `@font-face` fonts, `prefers-reduced-motion` (also `matchMedia`),
  `performance.now()`, and a software WebGL 1 subset (GLSL ES 1.00 interpreter,
  buffers, textures, uniforms, triangle rasteriser, `drawArrays`/`drawElements`,
  `readPixels`). Clippy is clean.
- **Video and image** (`fe-video`): playback rate, seek, volume/mute with an
  optional WASAPI audio thread, hardware transforms requested with fallback,
  animated GIF playback, cover/contain/fill/tile UVs, brightness, source-rect
  crop, GPU preference adapter selection, reduced motion, and application
  window capture (`BitBlt` of the matched window; window enumeration and
  process/title matching).
- **Audio** (`fe-audio`): microphone capture, loopback + microphone mixing,
  device selection, gain, spectrum smoothing and capture-device listing.
- **Host** (`fe-host`): schedule/weather/playlist resolution helpers and
  effective pause/FPS evaluation with per-app rules and covered-window pause;
  daemon wiring for config v2, playlists, audio capture options and application
  wallpaper dispatch.
- **UI** (`fe-ui`): new pages (Playlists, Audio, Performance, Customise, Editor,
  About), tag filters, profiles and settings export/import, accent colour, the
  scene/particle/timeline editor, tray icon, close-to-tray, autostart, global
  hotkeys, crash log and last-known-good recovery, and updated headless
  snapshots.
- **CLI** (`fe-cli`): `share`, `playlist` (list/show/set/assign/remove/pick),
  `settings` (export/import/show), `profile` (list/save/apply), `doctor`, and
  `weather` (set/off/map/clear); `set` accepts `playlist:<name>`; `validate
  --json` includes application targets; integration tests run the real binary
  against a temporary `RUSTPAPER_HOME`.

**Not done or limited in this pass**

- Windows runtime was still unavailable: every Windows-only behaviour (host,
  probes, Media Foundation, WASAPI capture/playback, application capture, Win32
  web presenter, wgpu presentation, tray, hotkeys, autostart) is compile-checked
  for `x86_64-pc-windows-gnu` and `x86_64-pc-windows-msvc` only.
- Application capture uses GDI `BitBlt`, not Windows Graphics Capture; a
  minimized source window keeps its last frame.
- Video sound plays at 1x and restarts on seek/loop; display alignment and HDR
  are not plumbed into the video presenter.
- Audio playback-device listing (loopback) is not exposed yet; capture-device
  listing covers microphones.
- WebGL is a CPU-rasterised subset (no depth buffer, FBOs, mipmaps, multiple
  texture units, line/point primitives or uniform arrays); the web engine has
  no CSS grid, ES modules, `<video>`/`<audio>` or WOFF fonts.
- Scene GPU rendering does not reproduce `bloom`/`blur`/`twist`/`wave`; `.tex`
  textures, puppet warp, SceneScript and true 3D perspective remain unsupported
  and are reported rather than faked.
- A Windows release binary was not linked; the release build and size report
  are Linux-only in this environment.

## Follow-up pass (2026-12-26, unreleased v0.2.0-nightly)

This pass closed the code gaps listed at the end of the night pass on the same
chat branch (`freebuff/169ad3307ac74b6f39d433f8`, stacked on PR #3; no second PR,
no branch-protection or repo-setting changes).

**Closed in this pass**

- **Video colour, alignment and HDR** (`fe-core`, `fe-video`): `PlaybackControl`
  gained `set_alignment/alignment`, `set_saturation/saturation`,
  `set_contrast/contrast`, `set_hdr/hdr` (clamped, NaN-safe, tested). The video
  presenter uniform and WGSL fragment shader now carry alignment,
  saturation, contrast and a tone-map flag. The grade is defined once in linear
  light and implemented identically in Rust (`fe_video::grade_pixel`, tested)
  and WGSL: brightness → luma mix (Rec.709 weights) → contrast around 0.5 →
  clamp → normalized Reinhard `2v/(1+v)` when HDR is on. When `hdr()` is true
  the presenter prefers a `Rgba16Float` surface if the adapter lists it and
  otherwise falls back to the normal format with a log line. The host pushes
  these values from `config.display` through `PlaybackSettings`.
- **Video audio follows playback speed** (`fe-video`): new pure
  `RateResampler` (linear interpolation with lookahead, exact pass-through at
  1x, 0.25–4x clamp, seamless across chunks, reset on loop). The WASAPI render
  thread resamples decoded PCM by `control.rate()` per chunk. Pitch rises with
  speed; there is no time-stretch.
- **Idle FPS works** (`fe-host`): `PauseInput` gained `machine_idle`; the
  Windows probe uses `GetLastInputInfo` with a 60 s threshold. `effective_state`
  caps FPS at `min(fps_cap, idle_fps)` whenever the machine is idle or a window
  covers the monitor, never raising the cap, after any `Throttle` rule. Pause
  reasons are unchanged (`pause_on_covered` still pauses when enabled).
- **Web span crop** (`fe-web`): new tested `crop` module
  (`normalize_rect`, `is_full_frame`, `crop_pixels`, `crop_pixmap`). The Windows
  frame loop reads `control.source_rect()` every frame and crops the rendered
  pixmap before presenting only when the rect is not the full frame; the full
  frame path stays allocation-free. Live engine tests render a two-colour page
  and prove the crop.
- **UI** (`fe-ui`): library cards now render a real CPU scene preview via
  `fe_scene::render_scene_preview` when a scene entry has content but no
  preview image (cached per entry, procedural fallback on error). The Editor
  page has a custom-WGSL-shader-path field for the selected layer and a
  Wallpaper overrides card (wallpaper id, fit, mute, speed, volume, brightness,
  Clear) bound to `config.overrides`; both are unit-tested. New/updated
  snapshots: `library.png`, `editor.png`, `editor-overrides.png` (plus the
  regenerated other pages).
- **Release size and headless numbers** (measured, Linux x86_64, 2-core /
  3.9 GB VM): `cargo build --release --workspace` = 4m 30s;
  `target/release/rustpaper` = **10,575,696 bytes (10.1 MiB)**.
  `--snapshot <dir>` renders ten pages in **1.33 s wall, 1.33 s CPU, 42.2 MiB
  peak RSS**; `doctor --json` exits 0 in <0.01 s at **14.9 MiB peak RSS**.
  Wallpaper Engine's Steam listing (app 431960) states 512 MB minimum / 1 GB
  recommended storage.

**Decisions kept**

- **`.tex` decoding was not added.** The container has several variants in the
  wild, optional compression and multiple pixel formats, and this VM has no
  authentic `.tex` file to verify a decoder against; a wrong decoder that
  silently produces garbage is worse than the existing clear warning and skip.
- **`bloom`, `blur`, `twist` and `wave` stay CPU-preview only** on the GPU scene
  runner; true 3D perspective, puppet warp and SceneScript remain unsupported
  and reported.

**Still limited after this pass**

- No Windows runtime: HDR surface selection, the WASAPI resampler, the
  `GetLastInputInfo` idle probe, the web crop in the Win32 host and everything
  else Windows-only are compile-checked for `x86_64-pc-windows-gnu` and
  `x86_64-pc-windows-msvc` only. No Windows `.exe` was linked here (no cross
  linker); the size figure is the Linux x86_64 release binary.
- Application capture is still GDI `BitBlt` (not Windows Graphics Capture).
- WebGL remains a CPU subset; web engine still lacks CSS grid, ES modules,
  `<video>`/`<audio>` and WOFF fonts.
- Audio playback-device (loopback) listing is not exposed in CLI/UI.
- Scene X/Y rotation and true 3D are parsed/stored but not rendered.
- No installer, code signing, auto-update or CI workflow.

## v1.0.1 hotfix (branch `fix/windows-media-path`, 2026-12-26)

**Problem.** On a real Windows 10/11 PC, v1.0.0 failed every video and audio
wallpaper the moment the engine started, on every display and library copy:

```
could not decode media: could not open C:\Users\...\library\...\....mp4: The network path was not found. (0x80070035)
```

and sometimes `The specified network name is no longer available. (0x80070040)`.

Cause: `std::fs::canonicalize` on Windows returns a verbatim path
(`\\?\C:\Users\...`). `crates/fe-video/src/windows_impl.rs`
(`VideoReader::open`) and `crates/fe-video/src/audio_player.rs`
(`run_audio_inner`) passed that string to `MFCreateSourceReaderFromURL`.
Media Foundation's URL reader does not accept the `\\?\` prefix and resolves it
as a UNC network name. Linux `canonicalize` returns a plain path, so Linux
tests never caught it.

**Fix.**

- New `crates/fe-video/src/media_path.rs` with `media_foundation_path(&Path) -> PathBuf`:
  strips a leading `\\?\`; converts `\\?\UNC\server\share\...` (also lowercase
  `unc`) to `\\server\share\...`; leaves plain drive paths, relative paths and
  non-verbatim UNC paths unchanged. Compiled on every platform, with four unit
  tests that run on Linux.
- `VideoReader::open` and `run_audio_inner` canonicalise as before, then pass
  the result through `media_foundation_path` before building the `HSTRING`
  URL. Chosen approach: strip the verbatim prefix (shortest and safe; keeps
  canonicalisation and the URL reader). No `\\?\` string reaches Media
  Foundation.
- Audit: the only Media Foundation source-reader calls in the workspace are
  those two (`MFCreateSourceReaderFromURL`). There are no
  `MFCreateSourceReaderFromByteStream`, `MFCreateSourceReaderFromMediaSource`,
  `MFCreateSourceResolver`, `IMFByteStream` or file-URL builder call sites.
  The PR #5 (`v1.1/web-and-native-gaps`) wrappers `fe_video::VideoClip` and
  `fe_video::AudioPlayer` call `VideoReader::open` and `VideoAudio::start`, so
  they get the fix when both branches are merged; `crates/fe-video/src/media.rs`
  on that branch has no URL code of its own.
- WASAPI in `audio_player.rs` selects an endpoint through the device
  enumerator; no path is passed to WASAPI.
- `crates/fe-host/src/windows/daemon.rs` `config_key`: its `canonicalize`
  result only feeds a lower-cased hash for the mutex/event object names. No
  path is handed downstream or to Media Foundation/WASAPI, so it is unchanged
  (this also keeps the object names stable).
- Limit: a path longer than the legacy 260-character limit that needs the
  verbatim form for file access is not handled specially; Media Foundation
  receives the plain form. Normal library paths are far below that.

**Version and artifacts.** Workspace version `1.0.0` → `1.0.1` (`Cargo.toml`,
`Cargo.lock`, UI footer in `crates/fe-ui/src/pages.rs`); the ten UI screenshots
in `docs/screenshots/` were regenerated with the 1.0.1 binary. Linux release
built with `cargo build --release -p fe-cli`; Windows release built for
`x86_64-pc-windows-gnu` with the portable llvm-mingw 23.1 toolchain
(`x86_64-w64-mingw32-clang` linker, `x86_64-w64-mingw32-ar`). Both stripped and
copied to `dist/`.

| Artifact | Bytes | SHA-256 |
| --- | --- | --- |
| `dist/rustpaper-v1.0.1-linux-x86_64` | 10,579,312 | `832bcdc8e8808773d6f3bb8793fb1ab7b58beed1c2ff4cd694c43db5dc3d41f1` |
| `dist/rustpaper-v1.0.1-windows-x86_64.exe` | 20,005,376 | `fbac428d0b4210e70f3d785e886a169392f54b26051ca906431a2d8ad4860ad9` |

**Gate (workspace, on this branch).** `cargo test --workspace --no-fail-fast`:
**442 passed, 0 failed** (fe-audio 15, fe-cli 21 = 17 unit + 4 integration,
fe-core 66, fe-host 39, fe-pkg 21, fe-scene 56, fe-ui 56, fe-video 47,
fe-web 121); `cargo clippy --workspace --all-targets -- -D warnings` exit 0
(Cargo manifest `unused_dependencies` warnings for Windows-only deps only);
`cargo check --workspace --all-targets` for `x86_64-pc-windows-gnu` and
`x86_64-pc-windows-msvc` both exit 0.

**Not checked.** The fix and the 1.0.1 Windows exe were not run on Windows
(compile-checked only).
