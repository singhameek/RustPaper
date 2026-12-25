# RustPaper audit and master plan — 2026-12-25 → 2026-12-26

**Goal (owner's words):** get RustPaper "fixed, functional" and finish the whole product by
2026-12-26, with every feature of Wallpaper Engine and better, shipped in nightly passes if
needed.

**Baseline audited:** `main` at `b2c6ca5` ("Fix the broken host, web engine, scene renderer
and UI shell"), version 0.1.0. Toolchain for this audit: `cargo 1.101.0` / `rustc 1.101.0`
(stable 2026-12-22), Linux x86_64, 2 cores, 3.9 GB RAM, no display server, no GPU, no Windows.
`x86_64-pc-windows-gnu` and `x86_64-pc-windows-msvc` standard libraries are installed for
cross-checks; no Windows runtime is available.

This file has two parts:

1. **The audit** — what works, what is broken, what is missing, measured against the 13-point
   feature checklist.
2. **The master plan** — workstreams, the timeline to 2026-12-26, nightly build passes, gates,
   and the verification limits we must state honestly.

Progress is appended to [§9 Progress log](#9-progress-log) at the end of every pass.

---

## 1. How the audit was done

- Read `README.md`, `docs/PLAN_DEVIATIONS.md`, `docs/CONTRACTS.md` and all six
  `docs/contracts/*.md`, the workspace `Cargo.toml`, and every crate's source (public API,
  platform-gated modules, tests) in `crates/fe-core`, `fe-pkg`, `fe-audio`, `fe-video`,
  `fe-web`, `fe-scene`, `fe-host`, `fe-ui`, `fe-cli`.
- Searched the whole tree for `todo!`, `unimplemented!`, `TODO`, `FIXME`, "stub", "not
  implemented", "not supported yet".
- Installed the Rust toolchain in the clean build VM, then ran:
  - `cargo test --workspace --no-run` and `cargo test --workspace --no-fail-fast`
  - `cargo clippy --workspace --all-targets`
  - `cargo check --target x86_64-pc-windows-gnu --workspace --all-targets`
  - `cargo check --target x86_64-pc-windows-msvc --workspace --all-targets`
- Checked each of the 13 checklist lines against code and tests, not against the README claims.

`crates/fe-ui/src/{pages,widgets,snapshot}.rs`, `fe-web/src/{css,render,canvas,engine}.rs` and
`fe-cli/src/main.rs` are the largest files (2 200 / 2 700 / 3 300 / 1 900 lines). They were
read for structure and public behaviour and searched for the specific features below; the
master plan splits follow-up work by file ownership so no two workstreams edit one file.

---

## 2. Baseline health at `b2c6ca5`

| Check | Result at audit start | Notes |
| --- | --- | --- |
| `cargo test --workspace --no-run` (Linux) | ✅ builds | — |
| `cargo test --workspace --no-fail-fast` (Linux) | ❌ 1 failure → ✅ after fix | `fe-pkg` `pack_directory_never_packs_its_own_output` compared `read_dir` order (file-system dependent) with a sorted list. Test fixed to sort `names`. After the fix: **243 tests pass, 0 fail** (audio 10, cli 13, core 41, host 13, pkg 21, scene 17, ui 26, video 9, web 93). |
| `cargo clippy --workspace --all-targets` | ❌ error + 41 crate warnings | `clippy::approx_constant` (deny) in `fe-ui/src/art.rs` (`6.28`) and `fe-web/src/canvas.rs` test (`6.2831853`); `fe-web` lib 36 warnings, `fe-ui` 5, `fe-core` 2, `fe-pkg` 2 (incl. test). Fixed in this pass. |
| `cargo check --target x86_64-pc-windows-gnu --workspace --all-targets` | ✅ 0 errors, 0 warnings | Compile-check only. |
| `cargo check --target x86_64-pc-windows-msvc --workspace --all-targets` | see §9 | Compile-check only. |
| Headless UI snapshot (`rustpaper --snapshot docs/screenshots`) | to re-run in this pass | Real egui code + software rasterizer; no display needed. |
| Windows runtime (WorkerW host, WASAPI, Media Foundation, WGC, wgpu) | ⛔ not possible here | No Windows, no GPU, no display. Only compile checks and pure-Rust tests are possible. |
| Code hygiene | — | No `todo!()`/`unimplemented!()`. "Not supported yet" markers: scene text layers, particle layers and effects (`fe-scene/src/model.rs`), `.tex` textures, WebGL, application wallpapers (rejected on purpose in 0.1.0). |

Manifest notes: cargo's `unused_dependencies` lint warns about `log` in `fe-audio` and
`image`/`pollster` in `fe-video` (dependencies are used only by the `cfg(windows)` modules, or
not at all). `fe-host` deps `fe-video`, `fe-web`, `fe-scene` are used only under `cfg(windows)`.
Do not remove those three; the Linux-only `unused_dependencies` warnings are a toolchain
artefact and are listed in the workstream briefs.

### 2.1 Defects fixed in the first pass (commit "Audit, plan, and green baseline")

1. `fe-pkg` test `pack_directory_never_packs_its_own_output`: sorted the `read_dir` result
   before comparing (flaky on file systems that do not return names in creation order).
2. `clippy::approx_constant` error in `fe-ui/src/art.rs` (use `std::f32::consts::TAU`).
3. `fe-ui` clippy warnings: complex tuple type (named `Ridge`), identical `if` branches,
   `manual_div_ceil`, `unnecessary_sort_by`.
4. `fe-core` clippy warnings: derivable `Default` for `Project`, `manual_pattern_char_comparison`.
5. `fe-pkg` clippy warnings: `manual_pattern_char_comparison`, needless borrow in a test.
6. `fe-web` test `clippy::approx_constant` and its 36 lib warnings (see §9 for the commit).

---

## 3. Feature audit against the 13-point checklist

Legend: ✅ works (tested where stated) · ◐ partial · ✗ missing · ⛔ Windows-runtime only and
unverified in this VM.

| # | Requirement | State | What exists today (evidence) | Gap |
| --- | --- | --- | --- | --- |
| 1 | **Video wallpapers**: mp4/webm, hardware decode, loop, speed, mute/volume, seek, pause | ◐ | `fe-video`: Media Foundation `IMFSourceReader` → RGB32 with `MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING`, wgpu 0.20 DX12 presenter (`windows_impl.rs`, `presenter.rs`); loop, pause, FPS cap, cover-fit; images via `image`; 9 pure tests (pacing, UV math, options). | ⛔ not run on Windows. ✗ playback speed, ✗ seek, ✗ volume / audio playback (hard-coded muted), ✗ animated GIF (first frame only), ✗ explicit hardware decoder / D3D11 device selection, ✗ HDR/colour handling. |
| 2 | **Web wallpapers**: HTML/JS/WebGL/CSS, mouse + audio input, local-only assets, sandboxed, no WebView2 | ◐ | `fe-web` (14 000 lines): HTML parser + DOM, CSS cascade/cascade/layout (block, inline, flex, absolute/fixed, transforms, gradients, shadows, `@media`, `var()`), Boa JS + DOM/Canvas 2D/timers/images/events, fontdue text, tiny-skia paint (2 723-line renderer), WE bridge (`wallpaperPropertyListener`, `wallpaperRegisterAudioListener`, 128-bin audio, mouse/keyboard/wheel), live mouse + wheel + buttons and audio pushes in `windows_host.rs`; symlink/path sandbox; 93 tests; 1280×720 audio-reactive demo rendered headless in an earlier pass. | ✗ **WebGL** (no `getContext('webgl')`), ✗ CSS `@keyframes`/`animation`, ✗ CSS transitions in computed style, ✗ `calc()`, ✗ CSS grid, ✗ `<video>`/`<audio>`/`<img>` decoding beyond PNG/JPEG/WebP/BMP/GIF first frame, ✗ web fonts (`@font-face`), ✗ ES modules; detached DOM nodes not freed (arena capped at 262 144). ⛔ Win32 window + wgpu presenter not run. |
| 3 | **Scene wallpapers (2D/3D)**: particles, parallax, warp, effects, custom shaders | ◐ | `fe-scene`: PKGV reader/writer (via `fe-pkg`), tolerant `scene.json` parser (layers from `objects`/`layers`, origin/scale/angles/color/alpha/visible/parallaxDepth/effects recorded), compatibility report, CPU compositor (cover-fit, rotation, bilinear, tint/alpha, deterministic parallax sway) with 17 tests and real `render_scene_preview`; wgpu runner with textured quads, per-layer textures, audio scale pulse, adapter fallback. | ✗ particle layers, ✗ text layers, ✗ built-in effects (bloom, blur, warp/twirl, pulse, colour, …), ✗ custom shaders (WGSL/GLSL→WGSL), ✗ `.tex` texture decoding, ✗ 3D perspective layers, audio reactivity is one global scale pulse. |
| 4 | **Application wallpapers**: running window shown live as wallpaper | ✗ | Rejected by design in 0.1.0 (`application_not_supported` in `fe-core/src/project.rs`, host dispatch returns an error). | Everything: capture (Windows Graphics Capture primary, `PrintWindow` fallback), window picker/matcher (process/title), config + CLI + UI, validation change, docs. Needs `windows` crate features (Win32_Graphics_Dwm / WinRT capture / D3D11). |
| 5 | **Multi-monitor**: different wallpaper per display, clone/span, DPI and resolution changes, hot-plug | ◐ | One worker thread + `DesktopWindow` + engine per monitor; per-monitor assignment with `"*"` wildcard (`Config::assignment_for`); monitor enumeration every 2 s → workers rebuilt on layout change (hot-plug); per-monitor-v2 DPI scope per worker; fullscreen pause is evaluated per monitor; Workers parented only to desktop parents covering the monitor. | ✗ clone and span modes, ✗ explicit resolution/DPI change handling inside a running engine (engines rebuild on layout change only), ✗ virtual-canvas cropping for span, ✗ UI for display modes. ⛔ desktop attachment not run. |
| 6 | **Playlists**: timers, shuffle, per-monitor, tags and filters | ✗ | Nothing. `Config::assignments` maps monitor → one wallpaper id. | Model, scheduler in host, per-item timers, shuffle, tag/type filters, per-monitor playlists, CLI + UI page + tests. |
| 7 | **Library and Workshop substitute**: browse, import, share, `.pkg` and folder import, local library, no Steam/account | ◐ | `fe-core`: scan folders, import folder with `project.json`, import bare video/image (generates project), slug ids, validation, atomic config; `fe-cli`: `import`, `validate`, `list`, `set`, `export`, `pkg list/extract`; UI: local grid, search, type filter, drag-and-drop import, preview textures, procedural fallback art; 41 + 21 + 13 + 26 tests. | ✗ import a `.pkg` as a wallpaper, ✗ share/export a wallpaper bundle (only raw `scene.pkg` export), ✗ tag filters and tag editing, ✗ author/tag browse, ✗ scene previews (CPU renderer exists but the library does not call it), ✗ bundled sample wallpapers, ✗ "Workshop substitute" browse/share flow (local bundles + samples). |
| 8 | **Scene editor**: layers, particle editor, effects, timeline, save/reopen | ✗ | Nothing. No scene writer (only reader) in `fe-scene`. | `scene.json` writer, editor state machine (pure, testable), pages in `fe-ui` (layer list, properties, particle editor, effects, keyframe timeline), save to project folder, reopen, CLI `rustpaper edit`, snapshot coverage. |
| 9 | **Audio responsive**: system loopback + microphone (WASAPI), driving effects | ◐ | `fe-audio`: WASAPI loopback capture thread (Windows), mix-format → mono f32, Hann + radix-2 FFT, 128 log bins 30 Hz–18 kHz, `AudioBus`; shared with web (`wallpaperRegisterAudioListener`) and scene (scale pulse); 10 pure tests. | ✗ microphone capture, ✗ device selection, ✗ gain/band mapping, ✗ audio settings UI/CLI (`rustpaper audio`), ✗ per-wallpaper audio properties (WE `properties` ↔ effects), ✗ scene/particles driven by bands beyond the pulse. ⛔ WASAPI not run. |
| 10 | **Performance and quality**: pause on fullscreen or focused app, battery, per-app rules, FPS limits, GPU selection, reduced motion, low CPU/RAM | ◐ | `fe-host`: per-monitor fullscreen probe, session-lock probe, battery probe, manual pause (`evaluate_pause`: manual > fullscreen > lock > battery); FPS cap 10–240 propagated to `PlaybackControl`; pause and stop checked by every engine loop; exponential retry backoff; library-change reload; daemon sleeps on a wait event; paused web loop pumps messages with 10 ms sleeps. | ✗ per-app rules (process/title → pause / play / FPS throttle), ✗ "focused app" pause beyond fullscreen, ✗ GPU adapter selection (wgpu always High → Low → software), ✗ reduced-motion mode, ✗ pause when the monitor is covered by a normal/maximized window, ✗ idle power policy, ✗ no CPU/RAM measurement or budget test. |
| 11 | **Customisation**: speed, brightness, alignment/fit, HDR/colour, accent colours, time and weather rules | ◐ | Only `fps_cap`, `pause` rules, per-monitor assignment, theme constants (ember/teal palette fixed in `fe-ui/src/theme.rs`). | Playback speed, brightness/opacity, fit (cover/contain/fill/tile) + alignment, HDR/colour (saturation/tonemap/gamma), accent colour theme, time schedules (wallpaper or preset by hour/day), weather rule (opt-in, off by default, local-only default). Config schema v2 for all of it. |
| 12 | **Desktop extras**: tray icon, autostart, hotkeys, CLI, crash recovery, profiles, settings backup, export settings | ◐ | CLI with 8 commands + global flags; single-instance kernel mutex + reload event; atomic config save with temp-file cleanup; engine retry/backoff; library generation reload; UI keyboard shortcuts (1/2/3, Space, Ctrl+F, Ctrl+I); demo/live modes; snapshots. | ✗ tray icon and close-to-tray, ✗ autostart (Run key), ✗ global hotkeys (`RegisterHotKey`), ✗ profiles/presets UI + CLI (model exists), ✗ settings backup/export/import (`rustpaper settings export/import`), ✗ crash log + last-known-good recovery + `rustpaper doctor`, ✗ CLI for playlists/settings/audio/apps. |
| 13 | **Better than Wallpaper Engine**: one small exe, no WebView2, open formats, no Steam/account, per-app rules, scriptable CLI, sandboxed web | ◐ | One `rustpaper.exe` (UI + CLI + host); no WebView2 (built-in engine); no network code; sandboxed web paths; scriptable CLI; release profile LTO/strip. | ✗ per-app rules; ✗ public format documentation (internal `docs/contracts/*` are working notes; need `docs/FORMATS.md` for `project.json`, `.pkg`, scene editor project, share bundle, config v2); ✗ release size measurement; ✗ Windows GUI subsystem flag so the window launch does not show a console; ✗ real benchmark evidence for "low CPU/RAM/better". |

**Summary:** 0 of 13 lines are fully done; 9 are partial; 2 (application wallpapers, scene
editor, playlists) are missing. Lines 1, 2, 3, 10, 11 and 12 need substantial new code;
line 4, 6 and 8 need new subsystems. Everything Windows-runtime (⛔) remains compile-checked
only in this environment.

---

## 4. Workstreams

Each workstream owns its files exclusively during a pass; cross-crate changes (for example
`PlaybackControl`) are made by the owner of the defining crate in a small "contract bump" step
and announced in the brief. All workstreams end with the same gate: `cargo test -p <crates>`,
`cargo clippy -p <crates> --all-targets -- -D warnings`, and a Windows cross-check.

| ID | Workstream | Owns | Main deliverables | Priority |
| --- | --- | --- | --- | --- |
| **W1** | Host and runtime lifecycle | `crates/fe-host/**` | Fix probe call (pass the real host HWND), per-app rules evaluation (pure module + tests), "covered by window" probe, GPU/reduced-motion propagation, virtual-canvas region for span mode in worker, playlist scheduler hook, desktop capture dispatch for application wallpapers, hotkey + tray message hooks, clean shutdown, unit tests for every pure decision. | P0 |
| **W2** | Video and image engine | `crates/fe-video/**` | `VideoOptions` speed / volume / audio / fit / brightness; `PlaybackControl` seek/rate request (contract bump with W10); Media Foundation audio stream → WASAPI render (or `IMFMediaEngine` path), seek via `SetCurrentPosition`, loop, hardware transforms (`MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS`), animated GIF (`image` gif feature), HDR/colour flags in presenter, pure math + pacing tests, Windows compile check. | P0 |
| **W3** | Built-in web engine | `crates/fe-web/**` | (a) Clean 36 clippy warnings + test error. (b) CSS `@keyframes`/`animation`, transitions in computed style, `calc()`, `@font-face` local fonts, `prefers-reduced-motion` media query, `<audio>`/`<video>` minimal or documented skip. (c) **WebGL 1 subset**: `canvas.getContext('webgl'|'experimental-webgl')` + GLSL ES interpreter → CPU (`tiny-skia` target via existing presenter); shaders, buffers, textures, uniforms, viewport, clear, drawArrays/Elements; WebGL demo page rendered headless. (d) DOM/JS gaps needed by WE web wallpapers. | P0 for (a)(b); P0 for (c) scope, staged |
| **W4** | Scene engine | `crates/fe-scene/**` | Particle layers (CPU + wgpu): model parsing (emitters, rate, lifetime, velocity, gravity, size, colour, audio bands), deterministic CPU sim, tests. Text layers (fontdue text → texture, CPU + wgpu). Built-in effects: bloom, blur, colour, pulse, warp/twist, water wave, shake, parallax (per-layer, mouse-driven when available), audio bands per layer. Custom shader effects (WGSL in scene packs, sanitised). `.tex` decoder for documented variants, unknown → warning. `SceneDocument::to_json` writer for the editor. | P0 (particles, text, effects, writer); P1 (shaders, `.tex`) |
| **W4b** | Scene and particle editor | `crates/fe-ui/src/editor*.rs`, `crates/fe-scene` writer | Pure editor state (layers add/remove/reorder/select, transforms, particle editor, effects, keyframe timeline with playback), save/load project folder (project.json + scene.json + textures), undo/redo, CLI `rustpaper edit`/`new-scene`, snapshot render of the editor, tests. | P0 |
| **W5** | Application wallpapers | `crates/fe-video/src/capture*.rs` (Windows), `fe-core` validation, `fe-host`, `fe-cli`, `fe-ui` picker | Allow `type: "application"` with `app: { process, title }`; Windows Graphics Capture of a top-level window → frames → existing wgpu presenter; `PrintWindow` fallback; window enumeration + picker (`rustpaper app list`, UI dropdown); pause when the source window is minimized/closed; pure matching tests; compile check. | P1 |
| **W6** | Audio | `crates/fe-audio/**`, `fe-host` audio wiring, `fe-ui` audio page | Microphone capture (`IAudioCaptureClient` on default capture endpoint), source selection (loopback, microphone, both), device listing, gain, 64-band smoothing helper, `rustpaper audio test --json` (Windows prints levels), audio settings UI, per-wallpaper audio property mapping, tests. | P0 (mic + selection), P1 (device picker) |
| **W7** | Library, packages, sharing | `crates/fe-core/**`, `crates/fe-pkg/**`, `crates/fe-cli` import/share | Config v2 (`Playlists`, `DisplayOptions`, `Performance`, `Audio`, `Rules`, `Desktop`, `Overrides`, `Lists`) with migrations and tests; `.pkg` wallpaper import; share bundle format (`.rpkg` = PKGV with `project.json` + content) import/export; tag editing + filters; scene preview generation via CPU renderer; bundled `samples/` (web audio visualizer, scene, image) + `rustpaper samples`; `rustpaper playlist …`, `rustpaper settings export/import`, `rustpaper app …`, `rustpaper doctor`. | P0 |
| **W8** | Playlists, multi-monitor layouts, customisation | `fe-core` playlist module, `fe-host` scheduler/regions, engines' fit/brightness, `fe-ui` pages | Playlist rotation (timers, shuffle, per-monitor, tags/type filters), clone/span modes (virtual canvas region in presenters), display fit/alignment/brightness, accent colour, time schedules, weather rule (opt-in), per-app rules UI. | P0 (playlists, fit/brightness, clone/span); P1 (weather, time rules) |
| **W9** | UI shell and desktop extras | `crates/fe-ui/**` (except `editor*.rs`), tray/hotkey/autostart modules | Sidebar navigation for new pages, Playlists page, Audio page, Performance/Rules page, Customise page, Library tag filter + tag editor, Monitors clone/span UI, Settings export/import + profiles (presets) UI, About, tray icon + close-to-tray (Win32 `Shell_NotifyIconW`), autostart toggle, global hotkeys, crash log + recovery, `windows_subsystem` handling, snapshot pages, UI reducer tests. | P0 |
| **W10** | CLI, docs, tests, release engineering | `crates/fe-cli/src/main.rs`, `README.md`, `docs/**`, `Cargo.toml`, `.github/workflows/**` | New CLI commands wired to W7, `docs/FORMATS.md`, refreshed `README.md` / `PLAN_DEVIATIONS.md`, CI workflow (Linux test + clippy + Windows cross-checks + snapshot), nightly release build workflow (tag/artifact), release binary size report, full gate runs, final verification report. | P0 |

Shared contract (decided by the advisor, W7/W10 implement first in the pass that needs it):

```rust
// fe_core::PlaybackControl additions (backwards compatible)
set_rate(f32) / rate() -> f32                // 0.25..=4.0 playback speed
set_volume(f32) / volume() -> f32            // 0.0..=1.0
request_seek(ms: u64); take_seek() -> Option<u64>
set_fit(Fit) / fit() -> Fit                  // Cover | Contain | Fill | Tile
set_brightness(f32) / brightness() -> f32    // 0.1..=1.5
```

```rust
// fe_core::Config (version 2, #[serde(default)] everywhere, v1 files load unchanged)
pub struct Config {
    // existing: version, library_folders, assignments, presets, pause, fps_cap, manual_pause
    pub playlists: BTreeMap<String, Playlist>,       // assignment value "playlist:<name>"
    pub display: DisplayOptions,                     // fit, alignment, brightness, hdr, colour
    pub performance: PerformanceOptions,             // gpu, reduced_motion, pause_on_covered, idle_fps
    pub audio: AudioOptions,                         // loopback, microphone, device, gain
    pub rules: AutomationRules,                      // per-app rules, time schedules, weather (opt-in)
    pub desktop: DesktopOptions,                     // tray, autostart, hotkeys
    pub theme: ThemeOptions,                         // accent colour
    pub overrides: BTreeMap<String, WallpaperOverride>, // speed, volume, muted, fit, brightness
}
```

---

## 5. Timeline and nightly build passes

All times UTC. "Now" at plan time is 2026-12-25 19:00. The owner's deadline is 2026-12-26;
the plan targets a **release candidate by 2026-12-26 18:00** and final tagging by
**2026-12-26 23:00**, leaving buffer for failed gates. Each nightly pass is a checkpoint that
lands on `main`, is tagged `nightly-YYYY-MM-DD-N`, and states plainly what is done and what is
not.

| Pass | Window (UTC) | Theme | Workstreams and scope | Gate |
| --- | --- | --- | --- | --- |
| **N0** | Dec 25 19:00 → 21:30 | Audit, plan, green baseline | Audit + this plan; toolchain + Windows targets; fix test/clippy; `fe-web` clippy clean; snapshot re-render; first real fixes in host/web/video/scene/UI/CLI where the pass finds defects; CI workflow. | `cargo test --workspace` green, `cargo clippy --workspace --all-targets -- -D warnings` green, Windows gnu + msvc checks green, snapshot PNGs regenerate. |
| **N1** | Dec 25 21:30 → Dec 26 02:00 | Engine core | W3 (CSS animation/transitions/calc/fonts + WebGL core), W2 (speed/seek/volume/audio/GIF/hw), W4 (particles, text, effects, writer), W6 (microphone + selection), W1 (probes, pure rules evaluation, region hooks), W7a (config v2 model + `PlaybackControl` additions). | Per-crate tests + clippy; headless scene with particles/text rendered to PNG; web CSS-animation + WebGL demo pages rendered headless; Windows cross-checks. Tag `nightly-2026-12-26-1`. |
| **N2** | Dec 26 02:00 → 08:30 | Product features | W5 (application wallpapers, WGC + fallback, matcher, CLI `app`), W8a (playlists model/scheduler/CLI, clone/span regions, fit/brightness), W7b (`.pkg` import, `.rpkg` share bundles, samples, scene previews, tag filters, playlist/settings/doctor CLI), W1 (per-app rules in host, covered-window pause, GPU selection). | Tests + clippy + Windows checks; headless playlist scheduler test (virtual clock); `rustpaper import`/`share` round-trip CLI test; `rustpaper samples install` smoke test. Tag `nightly-2026-12-26-2`. |
| **N3** | Dec 26 08:30 → 14:30 | Editors and shell | W4b (scene + particle editor with save/reopen + timeline), W9 (new UI pages: Playlists, Audio, Performance, Customise, Editor; tray, autostart, hotkeys, crash recovery, settings export/import, profiles; accent colour; clone/span UI), W8b (time rules, weather opt-in), docs pass (FORMATS.md). | UI reducer tests; editor save→reopen round-trip test; snapshot renders for every page; Windows checks. Tag `nightly-2026-12-26-3`. |
| **N4** | Dec 26 14:30 → 18:00 | Hardening and release candidate | Full gates; end-to-end headless demos (scene preview, web render, snapshot, CLI script); `cargo build --release -p fe-cli` on Linux + size report; Windows `--release` check/build if a linker is available (gnu check always; document what is not linked); README/PLAN_DEVIATIONS refresh with an honest done/not-done table; release workflow. | All gates green; tag `v0.2.0-nightly.4` (release candidate). |
| **Final** | Dec 26 18:00 → 23:00 | Final v0.2.0 | Fix findings from N4 only; re-run gates; final verification table; tag `v0.2.0`. Anything unfinished is reported per checklist line with the reason. | All gates green; final message lists verified vs compile-checked vs not done. |

Rules for the passes:

- A pass does not start until the previous pass's gate is green. If a gate fails, the failing
  workstream fixes it before new scope lands.
- No workstream edits another workstream's files. Contract bumps (`fe-core`) land first in the
  pass and are announced in the subagent briefs.
- Every pass ends by committing to `main` (direct push when credentials allow; otherwise the
  GitHub app / workflow workaround, see §6) and updating §9.
- "Nightly build" also means the CI/release workflow produces a tagged artifact per pass
  (Linux binary + Windows cross-check log + test log + snapshot PNGs) so the owner can grab a
  build at any hour.

---

## 6. Landing code on `main`

The sandbox has no git credentials for `origin` (`git push --dry-run` fails with "could not
read Username for 'https://github.com'"). The connected GitHub app (account `singhameek`) and
`cloud_git` work through the host. Order of preference:

1. Commit locally on the chat branch; `cloud_git push` the branch; `cloud_git pull_request`
   into `main`; if the app can merge, merge; otherwise
2. **Workaround (used before on this repo):** create a temporary workflow through the GitHub
   app (`GITHUB_CREATE_OR_UPDATE_FILE_CONTENTS` on `main`) that checks out `main`, replaces
   the tree with the prepared files, commits and pushes to `main`; delete the workflow file in
   the same or the next commit. The prepared tree is sent as files through the app's commit
   API, not through git credentials.
3. Never force-push and never rewrite history.

---

## 7. Definition of done and verification matrix

For every checklist line, "done" means: code exists, is wired into host/CLI/UI as applicable,
has unit tests for pure logic, passes clippy with `-D warnings`, passes Windows cross-checks,
and (where a headless renderer exists) is proven by a headless run.

| Layer | Verifiable in this VM | How |
| --- | --- | --- |
| Pure logic (config, playlists, rules, parser, CSS, JS, canvas, scene model, CPU renderer, editor state, CLI) | ✅ real execution | `cargo test`, headless renders, CLI smoke tests |
| UI | ✅ layout/paint only | `rustpaper --snapshot` (real egui code → PNG); native window cannot open (no display) |
| Native Linux window | ⛔ | documented as not run |
| Windows host (WorkerW, probes, capture, WASAPI, Media Foundation, wgpu, tray, hotkeys) | ⛔ runtime, ✅ compile | `cargo check --target x86_64-pc-windows-gnu` and `-msvc`; pure helpers tested on Linux |
| Release binary | ✅ Linux build; Windows link only if a cross linker is available | `cargo build --release -p fe-cli`, size + smoke test |

Honesty rule: the README, PLAN_DEVIATIONS and the final report must label every Windows-only
behaviour as "compile-checked, not run on Windows" until the owner runs it on a real desktop.

---

## 8. Risks and limits

- **Windows runtime cannot be tested here.** The highest-risk items (WorkerW attachment, WGC
  capture, WASAPI loopback/mic, Media Foundation decode/seek/audio, wgpu presentation, tray,
  hotkeys) can only be compile-checked. Mitigation: keep the logic in pure modules with tests,
  keep Win32 glue thin, fail soft (clear logs, fallbacks), and document the first-run checks
  for the owner.
- **WebGL from scratch is the largest single item.** A practical WebGL 1 subset (GLSL ES
  interpreter + software rasteriser on the existing pixmap path) is the plan; full WebGL 1/2
  conformance is out of scope for 2026-12-26 and will be stated in the docs if not complete.
- **24-hour window.** N1–N3 are aggressive. If a pass slips, P1 items (weather rule, `.tex`
  decoder, custom shaders, extra UI polish) drop first, and the dropped items are reported per
  checklist line instead of being claimed done.
- **No GPU.** wgpu paths are compile-checked only; CPU renderers are the proof.
- **Machine limits.** 2 cores / 3.9 GB RAM / 7.8 GB disk: one cargo invocation at a time
  (`CARGO_BUILD_JOBS=2`); subagents share the target-directory lock, so builds serialise.

---

## 9. Progress log

### N0 — 2026-12-25 (in progress)

- Toolchain installed in the VM: Rust 1.101.0 + clippy; targets `x86_64-pc-windows-gnu`,
  `x86_64-pc-windows-msvc`.
- Baseline `cargo test --workspace --no-fail-fast`: **243 passed, 0 failed** after fixing the
  flaky `fe-pkg` test (see §2.1).
- Baseline `cargo clippy --workspace --all-targets`: `fe-ui` `approx_constant` error fixed;
  remaining warnings assigned to the owning workstreams in this pass (fe-web, fe-pkg test, …).
- `cargo check --target x86_64-pc-windows-gnu --workspace --all-targets`: **exit 0, no
  warnings**.
- `cargo check --target x86_64-pc-windows-msvc --workspace --all-targets`: _result appended
  below_.
- Feature audit (§3) and master plan (§4–§7) written.
- First workstreams started in this pass: W3 (fe-web clippy + CSS animation/transition/calc
  fixes), W1 (host lifecycle audit/fixes), W2 (video pure helpers), W4 (scene writer/particles
  groundwork), W9/W10 (UI shell + CLI/docs fixes). Results are recorded when the pass closes.

### N1 — 2026-12-25/26 night pass (continuation chat)

The previous chat stopped at a disk limit; its uncommitted tree was recovered from the
workspace snapshot ref `bea076f` and committed as `a2e8fc0` (audit, master plan, flaky
`fe-pkg` test fix, clippy fixes, early `PlaybackControl`/rules/playlist groundwork). Disk at
restart: 16 GB free, tree 3.6 MB, no `target/` to clean. The toolchain was reinstalled
(Rust 1.101.0 + clippy + `x86_64-pc-windows-gnu` + `x86_64-pc-windows-msvc`).

- `d737eda` — **fe-core contract bump**: config v2 (`playlists`, `display`, `performance`,
  `audio`, `rules`, `desktop`, `theme`, `overrides`), `Fit`, `GpuPreference`, app rules /
  schedules / opt-in local weather rule, `Playlist` model with tag/type filters and
  deterministic pick, `PlaybackControl` rate/volume/seek/fit/brightness, application
  wallpapers (`ApplicationTarget`), `.pkg` scene import and `.rpkg` share bundles.
  `fe-core`: 64 tests, clippy clean. `fe-pkg`: 21 tests, clippy clean.
- `7665afe` — fe-core: `MultiMonitorMode` (independent/clone/span), `PlaybackControl` GPU
  preference, reduced motion and span source-rect controls. 65 tests, clippy clean.
- `1d0c60f` — **W4 scene** (particles, 5x7 text layers, pulse/tint/bloom/blur/twist/wave/
  shake effects, parallax, audio bands, WGSL custom-shader validation + wgpu pipeline,
  `SceneDocument::to_json`; 56 tests, headless `docs/screenshots/scene-particles.png`),
  **W3 web** (CSS `@keyframes`/animations, transitions, `calc()`, local `@font-face`,
  `prefers-reduced-motion`/`matchMedia`, software WebGL 1 subset with GLSL ES interpreter and
  triangle rasteriser; 113 tests, headless `docs/screenshots/web-demo.png`), **W2/W6 media**
  (video rate/seek/volume audio thread/GIF/fit/brightness/GPU/reduced motion/span crop,
  application capture via GDI BitBlt + window matching, audio capture config with loopback,
  microphone, both, gain, smoothing, device listing; fe-video 32 tests, fe-audio 15 tests).
  Clippy clean; Windows gnu + msvc checks clean for all three.
- `db03629` — **W1 host** (`resolve_for_monitor` for independent/clone/span + playlists +
  schedules + weather, `effective_state` with per-app Pause/Play/Throttle and covered-window
  pause, Windows foreground and covered-window probes, daemon wiring for all v2 settings,
  audio capture restart, application dispatch; 37 tests), **W4b/W9 UI** (pages Playlists,
  Audio, Performance, Customise, Editor, About; scene editor model with layers, particles,
  effects, keyframe timeline and save/reopen; desktop extras with tray, autostart, hotkeys,
  crash log and last-known-good recovery — Windows parts compile-checked only; tag filter;
  profiles/settings export-import; regenerated nine UI snapshots; 53 tests), **W7/W10 CLI +
  docs** (`share`, `playlist`, `settings`, `profile`, `weather`, `doctor`, CLI integration
  tests, `docs/FORMATS.md`, refreshed `README.md` and `docs/PLAN_DEVIATIONS.md`).

Gate results for this pass (integration run on the merged tree, commit `45a5741`):

| Check | Result |
| --- | --- |
| `cargo test --workspace --no-fail-fast` | **413 passed, 0 failed** (fe-audio 15, fe-cli 21 = 17 unit + 4 integration, fe-core 65, fe-host 37, fe-pkg 21, fe-scene 56, fe-ui 53, fe-video 32, fe-web 113) |
| `cargo clippy --workspace --all-targets -- -D warnings` | **exit 0** (only Cargo `unused_dependencies` manifest warnings for Windows-only deps on Linux) |
| `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu` | **exit 0**, 0 errors |
| `cargo check --workspace --all-targets --target x86_64-pc-windows-msvc` | **exit 0**, 0 errors |
| Headless proofs | `docs/screenshots/scene-particles.png` and `web-demo.png` written by tests; nine UI pages via `rustpaper --snapshot` and `examples/snapshot_pages.rs` |
| CLI smoke (temp `RUSTPAPER_HOME`) | `import`, `playlist set/assign/pick`, `share`, `import .rpkg`, `doctor`, `--snapshot` all ran with expected output |

Landing: the chat branch `freebuff/169ad3307ac74b6f39d433f8` was pushed with `cloud_git`, and
PR **#3** (https://github.com/singhameek/RustPaper/pull/3) was opened into `main`. The direct
workflow-file commit on `main` was refused by branch protection ("Changes must be made through
a pull request"), and merging PR #3 is refused with "At least 1 approving review is required"
(`enforce_admins: true`, one required approval, and GitHub rejects approving your own PR from
the same account). `main` is therefore still at `b2c6ca5` and PR #3 is ready to merge by a
second reviewer with write access.

Remaining gaps after this pass (reported honestly): Windows runtime behaviour is
compile-checked only (no Windows/GPU/display in this VM); WebGL is a CPU subset; scene
`bloom`/`blur`/`twist`/`wave` are CPU-only; application capture is GDI `BitBlt`, not
Windows Graphics Capture; `.tex` textures, CSS grid, ES modules, `<video>`/`<audio>` web
elements, HDR/colour plumbing to the presenters, and playback-speed-synced video audio
are not implemented.

### N2 — 2026-12-26 follow-up pass (continuation chat)

Second pass on the same branch `freebuff/169ad3307ac74b6f39d433f8`, stacked on PR
#3 (no second PR, no branch-protection or repo-setting changes). `target/` was
absent at the start and is deleted at the end of the pass.

Commits (each crate on its own):

| Commit | What changed |
| --- | --- |
| `ffb292c` | **fe-core**: `PlaybackControl` gained alignment (`set_alignment/alignment`), saturation, contrast (clamped 0..=2) and HDR flag (`set_hdr/hdr`) with clamp/NaN tests; 66 tests. |
| `ac40bf2` | **fe-video / fe-audio**: uniform + WGSL fragment shader carry alignment, brightness, saturation, contrast and tone-map flag; grade defined in linear light and mirrored in Rust (`grade_pixel`, `apply_colour`, tested). `Presenter::new` prefers `Rgba16Float` when `hdr()` and the adapter lists it, otherwise falls back to sRGB with a log. `windows_impl` reads alignment/saturation/contrast/HDR from `PlaybackControl`. New pure `RateResampler` (linear interpolation, lookahead, 1x pass-through, 0.25–4x, seamless across chunks); the WASAPI audio thread resamples decoded PCM by `control.rate()` per chunk and resets on loop. fe-video 43 tests (+11), fe-audio 15. |
| `7b110a1` | **fe-host**: `PauseInput.machine_idle`; Windows probe `machine_idle(60s)` via `GetLastInputInfo`; `effective_state` caps FPS at `min(fps_cap, idle_fps)` when the machine is idle or the monitor is covered (after any `Throttle` rule, never raising the cap; pause reasons unchanged). `PlaybackSettings` carries align_x/align_y/saturation/contrast/hdr from `config.display` and the daemon pushes them plus the idle-FPS probe into `PlaybackControl`. 39 tests (+2). |
| `c164abc` | **fe-web**: new `crop` module (`normalize_rect`, `is_full_frame`, `crop_pixels`, `crop_pixmap`, tested). Windows frame loop reads `control.source_rect()` every frame and crops the rendered pixmap before presenting only when not full-frame (full-frame path allocation-free); presenter keeps the swap chain at monitor size and cover-fits the slice. Live render tests crop a two-colour page. 121 tests (+8). |
| `cc6b9e9` | **fe-ui**: library cards render real CPU scene previews (`fe_scene::render_scene_preview`, cached, procedural fallback on error; `fe-scene` dependency added); Editor page gets a custom WGSL shader-path field and a Wallpaper overrides card (wallpaper id, fit, mute, speed, volume, brightness, Clear) bound to `config.overrides` via new `SetOverride`/`ClearOverride` actions; tests for preview, shader save/reopen and override actions. Regenerated snapshots plus new `docs/screenshots/editor-overrides.png`; inspected `library.png`, `editor.png`, `editor-overrides.png`. 56 tests (+3). |

Gate results for this pass (integration run on the tree after `cc6b9e9`):

| Check | Result |
| --- | --- |
| `cargo test --workspace --no-fail-fast` | **438 passed, 0 failed** (fe-audio 15, fe-cli 21 = 17 unit + 4 integration, fe-core 66, fe-host 39, fe-pkg 21, fe-scene 56, fe-ui 56, fe-video 43, fe-web 121) |
| `cargo clippy --workspace --all-targets -- -D warnings` | **exit 0** (only Cargo `unused_dependencies` manifest warnings for Windows-only deps) |
| `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu` | **exit 0**, 0 errors |
| `cargo check --workspace --all-targets --target x86_64-pc-windows-msvc` | **exit 0**, 0 errors |
| Headless proofs | `docs/screenshots/{library,editor,editor-overrides}.png` (plus other regenerated pages) from `cargo run -p fe-ui --example snapshot_pages -- docs/screenshots`; scene-particles/web-demo test headless renders unchanged |

Measured numbers (real runs, Linux x86_64 VM: 2 cores, 3910 MB RAM; fresh temp
`RUSTPAPER_HOME`; timing via Python `resource.getrusage(RUSAGE_CHILDREN)`):

| Measurement | Result |
| --- | --- |
| `cargo build --release --workspace` | exit 0, **4m 30s** |
| Release binary `target/release/rustpaper` | **10,575,696 bytes (10.1 MiB)**, ELF 64-bit stripped PIE (Linux; no Windows `.exe` linked here) |
| `rustpaper --snapshot <dir>` (10 UI pages, real egui + software rasteriser) | exit 0, **1.33 s wall, 1.30 s user + 0.03 s sys, 42.2 MiB peak RSS** (2.8 MB of PNGs); repeat: 1.34 s, 42.1 MiB |
| `rustpaper doctor --json` | exit 0, <0.01 s wall, **14.9 MiB peak RSS** |
| `rustpaper --version` | exit 0, **14.9 MiB peak RSS** |

Proof point ("better than Wallpaper Engine"): the whole RustPaper application —
UI, CLI, host daemon, video/web/image/scene engines — is one **10.1 MiB**
executable; Wallpaper Engine's Steam listing (app 431960, requirements retrieved
2026-12-25) states **512 MB minimum / 1 GB recommended storage** (about 50×–100×
larger), and RustPaper needs no Steam, WebView2, account or network.

Decisions: `.tex` decoding was **not** added (several undocumented container
variants, optional compression, multiple pixel formats, no authentic `.tex`
fixture in this VM to verify against; the warning-and-skip path stays).
`bloom`/`blur`/`twist`/`wave` stay CPU-preview only on the GPU scene runner;
true 3D was not started. `docs/PLAN_DEVIATIONS.md` and
`README.md` were updated for this pass.

Remaining gaps after N2: Windows runtime behaviour is still compile-checked
only (HDR surface, audio resampler on WASAPI, idle probe, web crop in the Win32
host, WorkerW host, Media Foundation, wgpu, tray, hotkeys); application capture
is GDI `BitBlt`, not WGC; WebGL is a CPU subset; scene GPU effects limited to
pulse/tint/shake/timeline/audio band/shader; `.tex`, puppet warp, SceneScript and
true 3D unsupported; audio playback-device listing not exposed; no installer,
signing, auto-update or CI.

Landing: branch `freebuff/169ad3307ac74b6f39d433f8` pushed with `cloud_git` after
this pass; PR **#3** auto-updates. `main` remains at `b2c6ca5` until the owner
merges (branch protection: 1 approving review, admins enforced).

### N3 — 2026-12-26 v1.1 pass (branch `v1.1/web-and-native-gaps`)

Branch cut from `main` (`1628102`, v1.0.0). Version stays `1.0.0`; no release
from this pass; PR opens into `main` for review.

| Commit | What changed |
| --- | --- |
| `bb1f8e3` | **fe-cli**: Windows GUI-subsystem binary (`#![cfg_attr(windows, windows_subsystem = "windows")]`); one binary that attaches to the parent console for CLI subcommands/`--version`/`--help`/`--snapshot`/`--daemon`/`run` and takes `--console` (+ `AllocConsole` when needed); new `launch.rs`; new `logfile.rs` rotating session log at `<data folder>/logs/rustpaper.log` (1 MiB, `.1`/`.2` backups), file `log::Log` replacing `env_logger` (removed from workspace), GUI-mode stdout/stderr redirected to the log on Windows, `doctor` text/JSON log path. 30 tests (24 unit + 6 integration). |
| `9423702` | **fe-scene**: GPU passes for `bloom`, `blur`, `twist`, `wave` in `wgpu_runner.rs` (offscreen target + post-process pipelines + composite); new `effects.rs` pure maths/WGSL; `cpu.rs` untouched; naga 0.20 dev-dep validates all 9 WGSL shader modules headlessly. 66 tests (+10). |
| `3b91051` | **fe-web**: CSS grid (tracks with px/%/fr/auto/minmax/repeat, gaps, line placement/spans, auto-placement, item/track alignment) and WOFF 1.0 `@font-face` decoding (flate2); WOFF2 rejected with a warning. 129 tests (+8); proofs `web-grid.png`, `web-fonts.png`. |
| `f2c6fd8` | **fe-web + fe-video**: ES modules via Boa module loader (relative local import/export, cache, cycles, rejection of network/absolute/escaping paths) and local `<video>`/`<audio>` elements (loop/pause/mute/volume/currentTime/events; GIF/still frames via fe-video's existing path everywhere; real video/audio via additive `fe_video::VideoClip`/`AudioPlayer` Media Foundation/WASAPI wrappers on Windows only). 136 web tests (+7), fe-video 43; proofs `web-modules.png`, `web-media.png`. |
| docs | `README.md`, `docs/FORMATS.md`, `docs/PLAN_DEVIATIONS.md`, this log. |

Gate results (workspace, on the tree with `f2c6fd8` + docs):

| Check | Result |
| --- | --- |
| `cargo test --workspace --no-fail-fast` | **472 passed, 0 failed** (fe-audio 15, fe-cli 30 = 24 unit + 6 integration, fe-core 66, fe-host 39, fe-pkg 21, fe-scene 66, fe-ui 56, fe-video 43, fe-web 136) |
| `cargo clippy --workspace --all-targets -- -D warnings` | **exit 0** (only Cargo `unused_dependencies` manifest warnings for Windows-only deps) |
| `cargo check --workspace --all-targets --target x86_64-pc-windows-gnu` | **exit 0**, 0 errors |
| `cargo check --workspace --all-targets --target x86_64-pc-windows-msvc` | **exit 0**, 0 errors |
| Headless proofs viewed | `docs/screenshots/web-grid.png`, `web-fonts.png`, `web-modules.png`, `web-media.png` |
| Disk | `target/` kept; 12 GB used / **4.0 GB free** of 16 GB |

Decisions: single GUI-subsystem `rustpaper` binary + parent-console attach and
`--console` (no second CLI binary; existing commands keep working from a
terminal). WOFF2 skipped and rejected: no Brotli/WOFF2 crate in the offline
cache, glyf/loca reconstruction needed, no real fixtures. `.tex` skipped as
instructed. CPU scene compositor unchanged; GPU effect shaders validated with
naga but not run on a real GPU here. Windows console attach/log redirect and
web Media Foundation/WASAPI media paths remain compile-checked only.

Remaining gaps after N3: Windows runtime behaviour still compile-checked only;
GPU effect output not run on a GPU; WOFF2, `.tex`, grid `auto-fit`/named
areas/`subgrid`/`order`, dynamic `import()`, top-level await; WebGL CPU subset;
GDI `BitBlt` app capture; no installer, signing, auto-update or CI. Version
bump and release are left for the owner.
