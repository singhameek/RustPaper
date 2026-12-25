//! Additive public media helpers used by the built-in web engine's
//! `<video>` and `<audio>` elements.
//!
//! These wrap the *existing* playback paths instead of adding a decoder:
//! - Video frames use the Media Foundation `IMFSourceReader` pipeline from
//!   `windows_impl` on Windows. Other platforms return
//!   [`VideoError::UnsupportedPlatform`] (the web engine falls back to its
//!   local GIF/image decode path there).
//! - Audio playback uses the existing Media Foundation audio decode +
//!   WASAPI render thread from `audio_player.rs` (`VideoAudio`), controlled
//!   through a [`PlaybackControl`] for pause and volume.
//!
//! The Windows implementations are compile-checked only in the Linux build
//! environment; on other platforms the types still exist and their methods
//! return `UnsupportedPlatform` or do nothing.

use std::path::Path;

#[cfg(windows)]
use fe_core::PlaybackControl;

use crate::VideoError;

/// One decoded video frame, tightly packed RGBA8, top-down.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// An opened video file that can decode the frame at a given media time.
///
/// Uses the existing Media Foundation video reader on Windows. On other
/// platforms [`VideoClip::open`] returns [`VideoError::UnsupportedPlatform`].
pub struct VideoClip {
    #[cfg(windows)]
    inner: crate::windows_impl::VideoClipInner,
    #[cfg(not(windows))]
    _private: (),
}

impl VideoClip {
    /// Opens `path` with Media Foundation (Windows only).
    pub fn open(path: &Path) -> Result<Self, VideoError> {
        #[cfg(windows)]
        {
            Ok(Self {
                inner: crate::windows_impl::VideoClipInner::open(path)?,
            })
        }
        #[cfg(not(windows))]
        {
            let _ = path;
            Err(VideoError::UnsupportedPlatform)
        }
    }

    /// Coded frame size in pixels (valid after a successful open).
    pub fn dimensions(&self) -> (u32, u32) {
        #[cfg(windows)]
        {
            self.inner.dimensions()
        }
        #[cfg(not(windows))]
        {
            (0, 0)
        }
    }

    /// Decodes the frame shown at `time_ms` milliseconds from the start of the
    /// clip. Seeks when `time_ms` jumps backwards or far ahead; sequential
    /// calls read the existing reader forward. Returns `Ok(None)` at the end
    /// of a stream with no decoded frame yet.
    pub fn frame_at(&mut self, time_ms: u64) -> Result<Option<VideoFrame>, VideoError> {
        #[cfg(windows)]
        {
            self.inner.frame_at(time_ms)
        }
        #[cfg(not(windows))]
        {
            let _ = time_ms;
            Err(VideoError::UnsupportedPlatform)
        }
    }
}

/// Audio-only playback of a local file through the existing Media Foundation
/// decode + WASAPI render path (Windows only).
pub struct AudioPlayer {
    #[cfg(windows)]
    inner: AudioPlayerInner,
    #[cfg(not(windows))]
    _private: (),
}

#[cfg(windows)]
struct AudioPlayerInner {
    control: PlaybackControl,
    handle: Option<crate::audio_player::VideoAudio>,
    volume: f32,
    muted: bool,
}

#[cfg(windows)]
impl AudioPlayerInner {
    fn apply_volume(&self) {
        let effective = if self.muted { 0.0 } else { self.volume };
        self.control.set_volume(effective);
    }
}

impl AudioPlayer {
    /// Starts audio playback of `path` at `start_ms`.
    ///
    /// `volume` is clamped to `0..=1`; `muted` starts the renderer silent
    /// (volume 0) so unmuting later works without restarting the stream.
    /// Only Windows implements this; other platforms return
    /// [`VideoError::UnsupportedPlatform`].
    pub fn play(path: &Path, volume: f32, muted: bool, start_ms: u64) -> Result<Self, VideoError> {
        #[cfg(windows)]
        {
            let volume = if volume.is_finite() { volume.clamp(0.0, 1.0) } else { 1.0 };
            let control = PlaybackControl::new(60);
            let mut inner = AudioPlayerInner {
                control,
                handle: None,
                volume,
                muted,
            };
            inner.apply_volume();
            // Start the existing decode/render thread; it reads volume and
            // pause state from the shared `PlaybackControl`.
            inner.handle = crate::audio_player::VideoAudio::start(path, inner.control.clone(), start_ms, false)?;
            Ok(Self { inner })
        }
        #[cfg(not(windows))]
        {
            let _ = (path, volume, muted, start_ms);
            Err(VideoError::UnsupportedPlatform)
        }
    }

    /// Pauses or resumes playback.
    pub fn set_paused(&mut self, paused: bool) {
        #[cfg(windows)]
        {
            self.inner.control.set_paused(paused);
        }
        #[cfg(not(windows))]
        {
            let _ = paused;
        }
    }

    /// Sets the volume multiplier (`0..=1`). Ignored while muted.
    pub fn set_volume(&mut self, volume: f32) {
        #[cfg(windows)]
        {
            let volume = if volume.is_finite() { volume.clamp(0.0, 1.0) } else { 1.0 };
            self.inner.volume = volume;
            self.inner.apply_volume();
        }
        #[cfg(not(windows))]
        {
            let _ = volume;
        }
    }

    /// Mutes or unmutes without stopping the stream.
    pub fn set_muted(&mut self, muted: bool) {
        #[cfg(windows)]
        {
            self.inner.muted = muted;
            self.inner.apply_volume();
        }
        #[cfg(not(windows))]
        {
            let _ = muted;
        }
    }

    /// Stops playback and joins the audio thread.
    pub fn stop(&mut self) {
        #[cfg(windows)]
        {
            if let Some(mut handle) = self.inner.handle.take() {
                handle.stop();
            }
        }
    }
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}
