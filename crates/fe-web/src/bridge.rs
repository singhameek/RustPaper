//! Platform-independent JavaScript bridge for web wallpapers.
//!
//! The shim is injected before page scripts run. It mirrors the parts of the
//! Wallpaper Engine web API that wallpapers commonly use:
//!
//! - `window.wallpaperPropertyListener.applyUserProperties(props)`
//! - `window.wallpaperPropertyListener.applyGeneralProperties(props)`
//! - `window.wallpaperRegisterAudioListener(callback)` (128 bins, 0..1)
//! - best-effort `wallpaperRegisterMedia*Listener` registration stubs
//! - mouse position through `window.__rustpaperMouse` and a `rustpaper-mouse`
//!   DOM event.
//!
//! Rust pushes data with `__rustpaperApplyUserProperties`,
//! `__rustpaperApplyGeneralProperties` and `__rustpaperPushAudio`.

use std::collections::BTreeMap;

use fe_audio::SPECTRUM_BINS;
use serde_json::{Map, Value};

/// Initialization script. Plain ES5-compatible JavaScript with no dependencies.
pub fn bridge_script() -> &'static str {
    r#"(function () {
  'use strict';
  if (window.__rustpaperBridgeInstalled) { return; }
  window.__rustpaperBridgeInstalled = true;

  var state = {
    user: null,
    general: null,
    audio: [],
    audioCallbacks: [],
    mouseCallbacks: [],
    mediaCallbacks: {},
    media: { status: { state: 'playing' } }
  };

  function safeCall(fn, arg, thisArg) {
    try {
      fn.call(thisArg, arg);
    } catch (err) {
      if (window.console && typeof console.error === 'function') {
        console.error('[RustPaper bridge]', err);
      }
    }
  }

  function cloneJson(v) {
    try { return JSON.parse(JSON.stringify(v)); } catch (err) { return v; }
  }

  var propertyListener = undefined;
  function deliverUser() {
    var l = propertyListener;
    if (l && state.user && typeof l.applyUserProperties === 'function') {
      safeCall(l.applyUserProperties, cloneJson(state.user), l);
    }
  }
  function deliverGeneral() {
    var l = propertyListener;
    if (l && state.general && typeof l.applyGeneralProperties === 'function') {
      safeCall(l.applyGeneralProperties, cloneJson(state.general), l);
    }
  }
  // Catch listeners that a page assigns after the first properties arrived.
  try {
    Object.defineProperty(window, 'wallpaperPropertyListener', {
      configurable: true,
      enumerable: true,
      get: function () { return propertyListener; },
      set: function (v) {
        propertyListener = v;
        if (v) {
          deliverGeneral();
          deliverUser();
        }
      }
    });
  } catch (err) { /* engines without configurable window properties */ }

  window.__rustpaperApplyUserProperties = function (props) {
    state.user = props || {};
    deliverUser();
  };

  window.__rustpaperApplyGeneralProperties = function (props) {
    state.general = props || {};
    deliverGeneral();
  };

  window.__rustpaperPushAudio = function (bins) {
    if (!bins || typeof bins.length !== 'number') { return; }
    var copy = [];
    for (var i = 0; i < bins.length; i++) {
      var v = Number(bins[i]);
      copy.push(isFinite(v) ? v : 0);
    }
    state.audio = copy;
    for (var j = 0; j < state.audioCallbacks.length; j++) {
      safeCall(state.audioCallbacks[j], copy.slice(), window);
    }
  };

  window.__rustpaperFlush = function () {
    if (state.user) { window.__rustpaperApplyUserProperties(state.user); }
    if (state.general) { window.__rustpaperApplyGeneralProperties(state.general); }
  };

  if (typeof window.wallpaperRegisterAudioListener !== 'function') {
    window.wallpaperRegisterAudioListener = function (cb) {
      if (typeof cb !== 'function') { return; }
      state.audioCallbacks.push(cb);
      if (state.audio.length) { safeCall(cb, state.audio.slice(), window); }
    };
  }

  function addMediaStub(name) {
    if (typeof window[name] === 'function') { return; }
    window[name] = function (cb) {
      if (typeof cb !== 'function') { return; }
      if (!state.mediaCallbacks[name]) { state.mediaCallbacks[name] = []; }
      state.mediaCallbacks[name].push(cb);
      // Best effort: tell status listeners that playback is active.
      if (name === 'wallpaperRegisterMediaStatusListener') {
        safeCall(cb, state.media.status, window);
      }
    };
  }

  addMediaStub('wallpaperRegisterMediaStatusListener');
  addMediaStub('wallpaperRegisterMediaPropertiesListener');
  addMediaStub('wallpaperRegisterMediaPlaybackListener');
  addMediaStub('wallpaperRegisterMediaTimelineListener');
  addMediaStub('wallpaperRegisterMediaThumbnailListener');

  if (typeof window.wallpaperRegisterMouseListener !== 'function') {
    window.wallpaperRegisterMouseListener = function (cb) {
      if (typeof cb !== 'function') { return; }
      state.mouseCallbacks.push(cb);
      if (state.mouse) { safeCall(cb, state.mouse, window); }
    };
  }

  var lastPointer = null;
  function onPointerMove(e) {
    // The engine emits pointermove and mousemove for each host mouse move;
    // ignore the second event of the pair so callbacks run once per move.
    if (e.type === 'mousemove' && lastPointer && lastPointer.type === 'pointermove'
        && lastPointer.x === e.clientX && lastPointer.y === e.clientY && lastPointer.t === e.timeStamp) {
      return;
    }
    lastPointer = { type: e.type, x: e.clientX, y: e.clientY, t: e.timeStamp };
    var w = Math.max(1, window.innerWidth || 1);
    var h = Math.max(1, window.innerHeight || 1);
    var mouse = {
      x: e.clientX,
      y: e.clientY,
      normalizedX: e.clientX / w,
      normalizedY: e.clientY / h
    };
    state.mouse = mouse;
    window.__rustpaperMouse = mouse;
    for (var i = 0; i < state.mouseCallbacks.length; i++) {
      safeCall(state.mouseCallbacks[i], mouse, window);
    }
    try {
      window.dispatchEvent(new CustomEvent('rustpaper-mouse', { detail: mouse }));
    } catch (err) { /* old engines without CustomEvent */ }
  }
  window.addEventListener('pointermove', onPointerMove, { passive: true });
  window.addEventListener('mousemove', onPointerMove, { passive: true });

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', window.__rustpaperFlush);
  }
  window.addEventListener('load', window.__rustpaperFlush);
  window.setTimeout(window.__rustpaperFlush, 0);
})();"#
}

/// JSON that is safe to embed in a script or `evaluate_script` call.
fn safe_json(value: &Value) -> String {
    let raw = serde_json::to_string(value).unwrap_or_else(|_| "null".to_string());
    raw.replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// JS call that forwards Wallpaper Engine style user properties.
/// Each property value is already the `{ "value": ... }` wrapper the page
/// expects, so the map is passed through unchanged.
pub fn build_user_property_script(props: &BTreeMap<String, Value>) -> String {
    let mut map = Map::new();
    for (key, value) in props {
        map.insert(key.clone(), value.clone());
    }
    format!(
        "window.__rustpaperApplyUserProperties({});",
        safe_json(&Value::Object(map))
    )
}

/// JS call with general properties (`fps` and the project title).
pub fn build_general_property_script(fps_cap: u32, title: &str) -> String {
    let mut project = Map::new();
    project.insert("title".into(), Value::String(title.to_string()));
    let mut general = Map::new();
    general.insert("fps".into(), Value::from(fps_cap.clamp(1, 240)));
    general.insert("project".into(), Value::Object(project));
    format!(
        "window.__rustpaperApplyGeneralProperties({});",
        safe_json(&Value::Object(general))
    )
}

/// Alias kept for callers that use the older helper name.
pub fn general_properties_script(fps_cap: u32, title: &str) -> String {
    build_general_property_script(fps_cap, title)
}

/// JS call that pushes a 128-bin spectrum to registered audio listeners.
/// Values are clamped to 0..1 and rounded to three decimals to keep the script
/// small.
pub fn build_audio_script(spectrum: &fe_audio::Spectrum) -> String {
    let mut out = String::with_capacity(SPECTRUM_BINS * 6 + 44);
    out.push_str("window.__rustpaperPushAudio([");
    for (i, value) in spectrum.iter().take(SPECTRUM_BINS).enumerate() {
        if i > 0 {
            out.push(',');
        }
        let v = if value.is_finite() {
            value.clamp(0.0, 1.0)
        } else {
            0.0
        };
        use std::fmt::Write;
        let _ = write!(out, "{v:.3}");
    }
    out.push_str("]);");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spectrum_with(values: &[(usize, f32)]) -> fe_audio::Spectrum {
        let mut s = [0.0f32; SPECTRUM_BINS];
        for (i, v) in values {
            s[*i] = *v;
        }
        s
    }

    #[test]
    fn bridge_defines_all_we_api_hooks() {
        let js = bridge_script();
        for needle in [
            "__rustpaperApplyUserProperties",
            "__rustpaperApplyGeneralProperties",
            "__rustpaperPushAudio",
            "wallpaperPropertyListener",
            "applyUserProperties",
            "applyGeneralProperties",
            "wallpaperRegisterAudioListener",
            "wallpaperRegisterMediaStatusListener",
            "wallpaperRegisterMediaPropertiesListener",
            "wallpaperRegisterMediaPlaybackListener",
            "wallpaperRegisterMediaTimelineListener",
            "wallpaperRegisterMediaThumbnailListener",
            "wallpaperRegisterMouseListener",
            "__rustpaperMouse",
            "normalizedX",
            "rustpaper-mouse",
            "CustomEvent",
            "DOMContentLoaded",
        ] {
            assert!(js.contains(needle), "bridge is missing {needle}");
        }
        // The page owns wallpaperPropertyListener; the shim must never assign it.
        assert!(!js.contains("window.wallpaperPropertyListener ="));
    }

    #[test]
    fn user_property_script_serializes_and_escapes() {
        let mut props = BTreeMap::new();
        props.insert(
            "greeting".to_string(),
            serde_json::json!({"value": "hi \"there\"\n</script><script>alert(1)</script>"}),
        );
        props.insert("speed".to_string(), serde_json::json!({"value": 0.5, "type": "slider"}));
        let script = build_user_property_script(&props);
        assert!(script.starts_with("window.__rustpaperApplyUserProperties("));
        assert!(script.ends_with(");"));
        // No raw angle brackets can break out of a script context.
        assert!(!script.contains('<'));
        assert!(!script.contains('>'));
        assert!(script.contains("\\\"there\\\""));
        assert!(script.contains("\\n"));
        assert!(script.contains("\\u003c/script\\u003e"));
        assert!(script.contains("\"speed\""));
        assert!(script.contains("slider"));

        let empty = build_user_property_script(&BTreeMap::new());
        assert_eq!(empty, "window.__rustpaperApplyUserProperties({});");
    }

    #[test]
    fn general_property_script_has_fps_and_title() {
        let script = build_general_property_script(75, "Aurora \"Drift\"");
        assert!(script.starts_with("window.__rustpaperApplyGeneralProperties("));
        assert!(script.contains("\"fps\":75"));
        assert!(script.contains("\"project\":{\"title\":\"Aurora \\\"Drift\\\"\"}"));
        assert_eq!(general_properties_script(0, "x"), build_general_property_script(1, "x"));
        assert!(build_general_property_script(999, "x").contains("\"fps\":240"));
    }

    #[test]
    fn audio_script_rounds_clamps_and_has_128_bins() {
        let spectrum = spectrum_with(&[
            (0, 0.12345),
            (1, 2.5),
            (2, -1.0),
            (3, f32::NAN),
            (127, 0.999),
        ]);
        let script = build_audio_script(&spectrum);
        assert!(script.starts_with("window.__rustpaperPushAudio(["));
        assert!(script.ends_with("]);"));
        let inner = &script["window.__rustpaperPushAudio([".len()..script.len() - 3];
        let parts: Vec<&str> = inner.split(',').collect();
        assert_eq!(parts.len(), 128);
        assert_eq!(parts[0], "0.123");
        assert_eq!(parts[1], "1.000");
        assert_eq!(parts[2], "0.000");
        assert_eq!(parts[3], "0.000");
        assert_eq!(parts[127], "0.999");
        for p in &parts {
            let v: f32 = p.parse().unwrap();
            assert!((0.0..=1.0).contains(&v));
        }
    }
}
