//! Video and still-image wallpaper playback for RustPaper.
//!
//! Windows uses Media Foundation for hardware-accelerated decoding and wgpu
//! (DX12) to present frames to the desktop host window. Other platforms get
//! compile-safe stubs that return [`VideoError::UnsupportedPlatform`].
//!
//! The pure helpers ([`cover_uv`], FPS clamping and frame pacing) are compiled
//! and tested on every platform.

use std::path::Path;
use std::time::{Duration, Instant};

use fe_core::PlaybackControl;

mod presenter;
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) use presenter::cover_uv;
#[cfg(windows)]
mod windows_impl;

/// Hard upper bound for the FPS cap accepted by the runners.
pub const MAX_FPS_CAP: u32 = 240;
/// Lower bound for the FPS cap accepted by the runners.
pub const MIN_FPS_CAP: u32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum VideoError {
    #[error("video and image wallpapers are only available on Windows")]
    UnsupportedPlatform,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("could not decode media: {0}")]
    Decode(String),
    #[error("GPU error: {0}")]
    Gpu(String),
    #[error("could not create or configure the presentation surface: {0}")]
    Surface(String),
    #[error("unsupported media format: {0}")]
    UnsupportedFormat(String),
}

/// Options for looped video playback.
#[derive(Clone, Debug)]
pub struct VideoOptions {
    /// Maximum presentation rate. `0` is clamped to [`MIN_FPS_CAP`].
    pub fps_cap: u32,
    /// Restart from the beginning when the end of the stream is reached.
    pub looping: bool,
    /// Sound is never played by RustPaper video wallpapers. Kept for clarity.
    pub muted: bool,
}

impl Default for VideoOptions {
    fn default() -> Self {
        Self {
            fps_cap: 60,
            looping: true,
            muted: true,
        }
    }
}

/// Options for still-image wallpapers.
#[derive(Clone, Debug)]
pub struct ImageOptions {
    /// Maximum redraw rate used when reacting to resume/resize events.
    pub fps_cap: u32,
}

impl Default for ImageOptions {
    fn default() -> Self {
        Self { fps_cap: 60 }
    }
}

/// Clamp an FPS cap to the supported range.
pub fn effective_fps_cap(fps_cap: u32) -> u32 {
    fps_cap.clamp(MIN_FPS_CAP, MAX_FPS_CAP)
}

/// Paces frames and reacts to pause/stop requests while waiting.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) struct FramePacer {
    next_frame: Option<Instant>,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl FramePacer {
    pub(crate) fn new() -> Self {
        Self { next_frame: None }
    }

    /// Forget the previous frame deadline, e.g. after a loop restart.
    pub(crate) fn reset(&mut self) {
        self.next_frame = None;
    }

    /// Wait until the next frame may be presented.
    ///
    /// Returns `true` when the caller should render now. Returns `false` if
    /// playback was stopped or paused while waiting; in that case the caller
    /// must keep its pending frame and poll again.
    pub(crate) fn wait(&mut self, control: &PlaybackControl) -> bool {
        loop {
            if control.is_stopped() || control.is_paused() {
                return false;
            }
            let now = Instant::now();
            let interval = Duration::from_secs_f64(1.0 / effective_fps_cap(control.fps_cap()) as f64);
            let deadline = match self.next_frame {
                Some(previous) => {
                    // If the FPS cap was lowered while running, do not wait
                    // longer than one new interval.
                    std::cmp::min(previous, now + interval)
                }
                None => now,
            };
            if now >= deadline {
                self.next_frame = Some(now + interval);
                return true;
            }
            let remaining = deadline - now;
            if remaining > Duration::from_millis(4) {
                std::thread::sleep(Duration::from_millis(2));
            } else {
                std::thread::sleep(remaining);
            }
        }
    }
}

/// Play a video file as a looping wallpaper on the given host window.
///
/// Blocks the calling thread until `control.is_stopped()` becomes true or a
/// fatal decode/GPU error occurs. `hwnd` must be a valid window handle on
/// Windows and the window must outlive this call.
pub fn run_video_wallpaper(
    hwnd: isize,
    file: &Path,
    control: PlaybackControl,
    options: VideoOptions,
) -> Result<(), VideoError> {
    #[cfg(windows)]
    {
        windows_impl::run_video(hwnd, file, control, options)
    }
    #[cfg(not(windows))]
    {
        let _ = (hwnd, file, control, options);
        Err(VideoError::UnsupportedPlatform)
    }
}

/// Show a still image as a wallpaper on the given host window.
///
/// Blocks the calling thread until `control.is_stopped()` becomes true or a
/// fatal decode/GPU error occurs.
pub fn run_image_wallpaper(
    hwnd: isize,
    file: &Path,
    control: PlaybackControl,
    options: ImageOptions,
) -> Result<(), VideoError> {
    #[cfg(windows)]
    {
        windows_impl::run_image(hwnd, file, control, options)
    }
    #[cfg(not(windows))]
    {
        let _ = (hwnd, file, control, options);
        Err(VideoError::UnsupportedPlatform)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fps_cap_is_clamped() {
        assert_eq!(effective_fps_cap(0), 1);
        assert_eq!(effective_fps_cap(30), 30);
        assert_eq!(effective_fps_cap(240), 240);
        assert_eq!(effective_fps_cap(5000), 240);
    }

    #[test]
    fn options_have_sensible_defaults() {
        let video = VideoOptions::default();
        assert_eq!(video.fps_cap, 60);
        assert!(video.looping);
        assert!(video.muted);
        assert_eq!(ImageOptions::default().fps_cap, 60);
    }

    #[test]
    fn pacer_returns_immediately_when_stopped_or_paused() {
        let control = PlaybackControl::new(60);
        let mut pacer = FramePacer::new();

        control.set_paused(true);
        assert!(!pacer.wait(&control));

        control.set_paused(false);
        control.set_stopped(true);
        assert!(!pacer.wait(&control));
    }

    #[test]
    fn pacer_releases_frames_and_honours_stop_during_wait() {
        let control = PlaybackControl::new(240); // ~4 ms per frame
        let mut pacer = FramePacer::new();
        let start = Instant::now();
        assert!(pacer.wait(&control));
        assert!(pacer.wait(&control));
        assert!(start.elapsed() >= Duration::from_millis(2));

        // Stopping from another thread wakes a long wait quickly (60 -> 1 fps).
        let slow = PlaybackControl::new(1);
        let stopper = slow.clone();
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            stopper.set_stopped(true);
        });
        let mut slow_pacer = FramePacer::new();
        assert!(slow_pacer.wait(&slow));
        let wait_start = Instant::now();
        assert!(!slow_pacer.wait(&slow));
        assert!(wait_start.elapsed() < Duration::from_millis(400));
        handle.join().unwrap();
    }

    #[cfg(not(windows))]
    #[test]
    fn runners_report_unsupported_platform() {
        let control = PlaybackControl::new(60);
        let path = std::path::Path::new("does-not-exist.mp4");
        assert!(matches!(
            run_video_wallpaper(0, path, control.clone(), VideoOptions::default()),
            Err(VideoError::UnsupportedPlatform)
        ));
        assert!(matches!(
            run_image_wallpaper(0, path, control, ImageOptions::default()),
            Err(VideoError::UnsupportedPlatform)
        ));
    }
}
