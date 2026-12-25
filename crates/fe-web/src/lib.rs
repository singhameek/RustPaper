//! Web wallpapers for RustPaper: local HTML/CSS/JS pages shown by the
//! built-in pure-Rust engine, plus a compatibility shim for Wallpaper
//! Engine's web API.
//!
//! The engine parses HTML, computes CSS styles, lays out and paints the page
//! with tiny-skia, runs page scripts with Boa, and implements a Canvas 2D
//! context. On Windows, [`run_web_wallpaper`] attaches the rendered frames to
//! the desktop host window with wgpu and blocks until
//! `PlaybackControl::is_stopped()`. Other platforms get the pure bridge
//! builders and an [`WebError::UnsupportedPlatform`] result.
//!
//! Network access is not supported. Canvas 2D, DOM manipulation, CSS layout
//! (block, inline, flexbox, CSS grid, absolute/fixed positioning), CSS `calc()`,
//! `@keyframes` animations, transitions, local `@font-face` fonts (TTF/OTF and
//! WOFF 1.0), local images, local ES modules (`<script type="module">`), local
//! `<video>`/`<audio>` elements (animated GIF/stills everywhere; other video
//! and audio files use the Media Foundation/WASAPI paths on Windows), and a
//! software WebGL 1 subset (GLSL ES interpreter + CPU triangle rasteriser) are
//! supported. `prefers-reduced-motion` follows the host's reduced-motion
//! setting.

use std::collections::BTreeMap;
use std::path::Path;

use fe_audio::AudioBus;
use fe_core::PlaybackControl;

mod animation;
mod bridge;
mod canvas;
pub mod crop;
mod css;
mod engine;
mod fonts;
mod html;
mod prelude;
mod render;
mod webgl;

#[cfg(windows)]
mod present;
#[cfg(windows)]
mod windows_host;

pub use animation::{
    AnimationDirection, AnimationFill, AnimationSpec, FontFace, KeyframeStop, Keyframes,
    Stylesheet, TimingFunction, TransitionSpec,
};
pub use bridge::{
    bridge_script, build_audio_script, build_general_property_script, build_user_property_script,
    general_properties_script,
};
pub use crop::{crop_pixels, crop_pixmap, is_full_frame, normalize_rect};
pub use engine::{FrameOutcome, WebEngine};

#[derive(Debug, thiserror::Error)]
pub enum WebError {
    #[error("web wallpapers are only available on Windows")]
    UnsupportedPlatform,
    #[error("web engine error: {0}")]
    Render(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid entry page: {0}")]
    InvalidEntry(String),
    #[error("bridge error: {0}")]
    Bridge(String),
}

/// Options for a web wallpaper runner.
#[derive(Debug, Clone)]
pub struct WebOptions {
    pub fps_cap: u32,
    pub audio_enabled: bool,
    pub user_properties: BTreeMap<String, serde_json::Value>,
}

impl Default for WebOptions {
    fn default() -> Self {
        Self {
            fps_cap: 60,
            audio_enabled: true,
            user_properties: BTreeMap::new(),
        }
    }
}

/// Runs a local HTML wallpaper in the host window `hwnd`.
///
/// Blocks the calling thread until `control.is_stopped()` or a fatal error.
/// User properties are pushed to `wallpaperPropertyListener.applyUserProperties`,
/// general properties to `applyGeneralProperties`, and the loopback audio
/// spectrum (128 bins, 0..1) to callbacks registered with
/// `wallpaperRegisterAudioListener`.
///
/// On non-Windows platforms this returns [`WebError::UnsupportedPlatform`].
pub fn run_web_wallpaper(
    hwnd: isize,
    folder: &Path,
    entry_file: &Path,
    control: PlaybackControl,
    audio: Option<AudioBus>,
    options: WebOptions,
) -> Result<(), WebError> {
    #[cfg(windows)]
    {
        windows_host::run(hwnd, folder, entry_file, control, audio, options)
    }
    #[cfg(not(windows))]
    {
        let _ = (hwnd, folder, entry_file, control, audio, options);
        Err(WebError::UnsupportedPlatform)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_options_and_unsupported_platform() {
        let opts = WebOptions::default();
        assert_eq!(opts.fps_cap, 60);
        assert!(opts.audio_enabled);
        assert!(opts.user_properties.is_empty());

        #[cfg(not(windows))]
        {
            let control = PlaybackControl::new(60);
            let err = run_web_wallpaper(
                0,
                Path::new("."),
                Path::new("index.html"),
                control,
                None,
                opts,
            );
            assert!(matches!(err, Err(WebError::UnsupportedPlatform)));
        }
    }
}
