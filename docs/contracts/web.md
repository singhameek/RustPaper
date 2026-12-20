# Contract: fe-web

You own `crates/fe-web/**` only. Do not edit other files or run git.
Rust: `. "$HOME/.cargo/env"`; always `CARGO_BUILD_JOBS=1`; no workspace/release builds. Siblings are concurrent; wait/retry if fe-core/fe-audio APIs are not ready. Verify Linux: `cargo test -p fe-web`; Windows compile check: `cargo check -p fe-web --target x86_64-pc-windows-msvc` (retry when cache busy). No Windows runtime test is possible; report it. You may add features/deps to your own Cargo.toml (workspace wry 0.48, windows 0.58; small deps like url/percent-encoding allowed if needed).

## Public API
- `WebOptions { fps_cap: u32, audio_enabled: bool, user_properties: BTreeMap<String, serde_json::Value> }` (Default fps 60, audio true, empty).
- `run_web_wallpaper(hwnd: isize, folder: &Path, entry_file: &Path, control: fe_core::PlaybackControl, audio: Option<fe_audio::AudioBus>, options: WebOptions) -> Result<(), WebError>`; blocks until `control.is_stopped()`. Non-Windows returns Err(WebError::UnsupportedPlatform).
- `WebError` (thiserror): UnsupportedPlatform, WebView(String), Io, InvalidEntry(String), Bridge(String).
- Platform-independent bridge helpers (public, tested): `bridge_script() -> &'static str`, `build_user_property_script(&BTreeMap<String, Value>) -> String` (JS call to `window.__rustpaperApplyUserProperties(...)`), `build_general_property_script(fps_cap: u32, title: &str) -> String` (JS call to apply general properties, e.g. `{fps, project:{title}}`), `build_audio_script(&fe_audio::Spectrum) -> String`.

## JS bridge shim (injected as initialization script before page scripts)
Do not overwrite page-defined `window.wallpaperPropertyListener`; instead provide dispatch functions that read it at call time (so pages can set/change listeners and get queued props when they load/flush).
- `window.__rustpaperApplyUserProperties(propsObj)`: queue latest props; if `window.wallpaperPropertyListener` has `applyUserProperties`, call it (try/catch).
- `window.__rustpaperApplyGeneralProperties(obj)`: same for `applyGeneralProperties`.
- `window.__rustpaperPushAudio(bins)`: call every registered audio callback with the 128-value array (copy), try/catch each.
- `window.wallpaperRegisterAudioListener(cb)`: register function callbacks. Make the shim assign window properties cleanly.
- Best-effort media stubs for Wallpaper Engine web API: `wallpaperRegisterMediaStatusListener`, `wallpaperRegisterMediaPropertiesListener`, `wallpaperRegisterMediaPlaybackListener`, `wallpaperRegisterMediaTimelineListener`, `wallpaperRegisterMediaThumbnailListener` (store callbacks; harmless no-ops), plus mouse position: track pointermove and expose `window.__rustpaperMouse = {x, y, normalizedX, normalizedY}` and dispatch a `rustpaper-mouse` CustomEvent.
- On DOMContentLoaded/load, flush any queued properties. All code must be plain ES5-compatible JS without template-literal collisions; serialize JSON safely (escape `<` as `\u003c`).
- Unit tests verify script contains key names and that serialized payload handles quotes/newlines/`</script>` safely.

## Windows runner
- Load entry HTML from `folder/entry_file` (validate it exists, canonicalize). Use `file:///` URL. Keep all local resources loading (WebView2 file access). Navigation handler should only allow file URLs under the canonical wallpaper folder; deny external/new windows. No network needed.
- wry 0.48 API: research the actual crate source under `~/.cargo/registry/src/.../wry-0.48.*` or docs.rs after `cargo fetch`; do not guess. Build a WebView as a child of the given raw HWND with a wrapper type implementing `raw_window_handle::HasWindowHandle` + `HasDisplayHandle` (raw-window-handle 0.6; add dep if needed) on Windows; wry's WebViewBuilder may accept `&window`/raw window. Use initialization script, `.with_navigation_handler`, new-window deny, devtools off, background color matching dark. If wry requires an EventLoop, create it on the engine thread; otherwise use `new_as_child` and pump Win32 messages yourself (PeekMessageW/TranslateMessage/DispatchMessageW in the loop, with MsgWaitForMultipleObjects or small sleeps).
- After creation, push user properties and general properties (retry a few times over the first ~3 seconds while the page loads). Loop until stop: pump messages; at ~30 Hz (or options.fps_cap clamped) push audio bins via evaluate_script when audio_enabled and audio bus is Some. Respect paused? Web pages should keep animating while paused? For host pause, when control.is_paused() skip audio pushes and sleep briefly; still pump messages. Stop cleanly drops webview. Errors from WebView2 missing -> WebError::WebView with helpful message.
- No unwrap in production paths. Keep bridge module platform-independent and well-tested.
