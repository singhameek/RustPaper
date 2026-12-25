use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;

use crate::{Fit, DEFAULT_FPS_CAP, MAX_FPS_CAP};

/// Slowest playback rate accepted by [`PlaybackControl::set_rate`].
pub const MIN_PLAYBACK_RATE: f32 = 0.25;
/// Fastest playback rate accepted by [`PlaybackControl::set_rate`].
pub const MAX_PLAYBACK_RATE: f32 = 4.0;
/// Lowest brightness accepted by [`PlaybackControl::set_brightness`].
pub const MIN_BRIGHTNESS: f32 = 0.1;
/// Highest brightness accepted by [`PlaybackControl::set_brightness`].
pub const MAX_BRIGHTNESS: f32 = 1.5;
/// `seek_ms` value that means "no seek request pending".
const SEEK_NONE: u64 = u64::MAX;

/// Shared, cheap-to-clone playback flags used by the host and every renderer.
#[derive(Debug, Clone)]
pub struct PlaybackControl {
    paused: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    fps_cap: Arc<AtomicU32>,
    /// Playback speed in thousandths (1000 = 1.0x). Fixed point so every
    /// engine can read it without locks.
    rate_milli: Arc<AtomicU32>,
    /// Audio volume in thousandths (0..=1000).
    volume_milli: Arc<AtomicU32>,
    /// Pending seek target in milliseconds, or [`SEEK_NONE`].
    seek_ms: Arc<AtomicU64>,
    /// Fit mode encoded as the index used by [`Fit`] (0 = cover).
    fit: Arc<AtomicU8>,
    /// Brightness in thousandths (1000 = 1.0x).
    brightness_milli: Arc<AtomicU32>,
}

impl Default for PlaybackControl {
    fn default() -> Self {
        Self::new(DEFAULT_FPS_CAP)
    }
}

impl PlaybackControl {
    pub fn new(fps_cap: u32) -> Self {
        Self {
            paused: Arc::new(AtomicBool::new(false)),
            stop: Arc::new(AtomicBool::new(false)),
            fps_cap: Arc::new(AtomicU32::new(clamp_fps(fps_cap))),
            rate_milli: Arc::new(AtomicU32::new(1000)),
            volume_milli: Arc::new(AtomicU32::new(1000)),
            seek_ms: Arc::new(AtomicU64::new(SEEK_NONE)),
            fit: Arc::new(AtomicU8::new(fit_to_u8(Fit::Cover))),
            brightness_milli: Arc::new(AtomicU32::new(1000)),
        }
    }

    // Acquire/Release ordering makes flags written by the host thread visible
    // to engine threads on weakly ordered CPUs (ARM64 Windows) as well.
    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Release);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    pub fn set_stopped(&self, stopped: bool) {
        self.stop.store(stopped, Ordering::Release);
    }

    pub fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    /// Clamps the cap to 1..=240. Zero would stall the render loop.
    pub fn set_fps_cap(&self, fps_cap: u32) {
        self.fps_cap.store(clamp_fps(fps_cap), Ordering::Release);
    }

    pub fn fps_cap(&self) -> u32 {
        self.fps_cap.load(Ordering::Acquire).max(1)
    }

    /// Sets the playback speed (0.25x..=4.0x). Non-finite values become 1.0x.
    pub fn set_rate(&self, rate: f32) {
        let rate = if rate.is_finite() {
            rate.clamp(MIN_PLAYBACK_RATE, MAX_PLAYBACK_RATE)
        } else {
            1.0
        };
        self.rate_milli
            .store((rate * 1000.0).round() as u32, Ordering::Release);
    }

    /// Current playback speed, 1.0 when never set.
    pub fn rate(&self) -> f32 {
        self.rate_milli.load(Ordering::Acquire) as f32 / 1000.0
    }

    /// Sets the sound volume (0.0..=1.0). Non-finite values become 0.0.
    pub fn set_volume(&self, volume: f32) {
        let volume = if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.volume_milli
            .store((volume * 1000.0).round() as u32, Ordering::Release);
    }

    /// Current volume, 1.0 when never set.
    pub fn volume(&self) -> f32 {
        self.volume_milli.load(Ordering::Acquire) as f32 / 1000.0
    }

    /// Asks the running engine to jump to `position_ms` milliseconds. Multiple
    /// requests before the engine consumes them keep only the latest one.
    pub fn request_seek(&self, position_ms: u64) {
        self.seek_ms
            .store(position_ms.min(SEEK_NONE - 1), Ordering::Release);
    }

    /// Returns the pending seek target once and clears it.
    pub fn take_seek(&self) -> Option<u64> {
        let value = self.seek_ms.swap(SEEK_NONE, Ordering::AcqRel);
        (value != SEEK_NONE).then_some(value)
    }

    /// Sets how the frame is fitted into the monitor.
    pub fn set_fit(&self, fit: Fit) {
        self.fit.store(fit_to_u8(fit), Ordering::Release);
    }

    /// Current fit mode, [`Fit::Cover`] when never set.
    pub fn fit(&self) -> Fit {
        fit_from_u8(self.fit.load(Ordering::Acquire))
    }

    /// Sets the brightness multiplier (0.1..=1.5). Non-finite values become 1.0.
    pub fn set_brightness(&self, brightness: f32) {
        let value = if brightness.is_finite() {
            brightness.clamp(MIN_BRIGHTNESS, MAX_BRIGHTNESS)
        } else {
            1.0
        };
        self.brightness_milli
            .store((value * 1000.0).round() as u32, Ordering::Release);
    }

    /// Current brightness multiplier, 1.0 when never set.
    pub fn brightness(&self) -> f32 {
        self.brightness_milli.load(Ordering::Acquire) as f32 / 1000.0
    }
}

fn fit_to_u8(fit: Fit) -> u8 {
    match fit {
        Fit::Cover => 0,
        Fit::Contain => 1,
        Fit::Fill => 2,
        Fit::Tile => 3,
    }
}

fn fit_from_u8(value: u8) -> Fit {
    match value {
        1 => Fit::Contain,
        2 => Fit::Fill,
        3 => Fit::Tile,
        _ => Fit::Cover,
    }
}

fn clamp_fps(fps: u32) -> u32 {
    fps.clamp(1, MAX_FPS_CAP)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_roundtrip() {
        let c = PlaybackControl::new(60);
        assert_eq!(c.fps_cap(), 60);
        assert!(!c.is_paused());
        assert!(!c.is_stopped());
        c.set_paused(true);
        assert!(c.is_paused());
        c.set_paused(false);
        assert!(!c.is_paused());
        c.set_fps_cap(0);
        assert_eq!(c.fps_cap(), 1);
        c.set_fps_cap(999);
        assert_eq!(c.fps_cap(), MAX_FPS_CAP);
        c.stop();
        assert!(c.is_stopped());
        let d = c.clone();
        assert!(d.is_stopped());
        d.set_stopped(false);
        assert!(!c.is_stopped());
    }

    #[test]
    fn rate_volume_and_seek_roundtrip_with_clamps() {
        let c = PlaybackControl::new(60);
        assert!((c.rate() - 1.0).abs() < 1e-6);
        assert!((c.volume() - 1.0).abs() < 1e-6);
        assert_eq!(c.take_seek(), None);

        c.set_rate(2.5);
        assert!((c.rate() - 2.5).abs() < 1e-3);
        c.set_rate(99.0);
        assert!((c.rate() - MAX_PLAYBACK_RATE).abs() < 1e-6);
        c.set_rate(-3.0);
        assert!((c.rate() - MIN_PLAYBACK_RATE).abs() < 1e-6);
        c.set_rate(f32::NAN);
        assert!((c.rate() - 1.0).abs() < 1e-6);

        c.set_volume(0.4);
        assert!((c.volume() - 0.4).abs() < 1e-3);
        c.set_volume(7.0);
        assert!((c.volume() - 1.0).abs() < 1e-6);
        c.set_volume(-1.0);
        assert_eq!(c.volume(), 0.0);
        c.set_volume(f32::INFINITY);
        assert_eq!(c.volume(), 0.0);

        c.request_seek(1234);
        c.request_seek(4321);
        let copy = c.clone();
        assert_eq!(copy.take_seek(), Some(4321), "only the latest request survives");
        assert_eq!(c.take_seek(), None, "taking clears the request for every clone");
        c.request_seek(u64::MAX);
        assert_eq!(c.take_seek(), Some(u64::MAX - 1), "the sentinel is never a seek target");
    }

    #[test]
    fn fit_and_brightness_roundtrip_with_clamps() {
        let c = PlaybackControl::new(60);
        assert_eq!(c.fit(), Fit::Cover);
        assert!((c.brightness() - 1.0).abs() < 1e-6);
        for fit in [Fit::Contain, Fit::Fill, Fit::Tile, Fit::Cover] {
            c.set_fit(fit);
            assert_eq!(c.clone().fit(), fit);
            assert_eq!(fit.to_string(), fit.as_str());
            assert_eq!(fit.as_str().parse::<Fit>().unwrap(), fit);
        }
        c.set_brightness(1.25);
        assert!((c.brightness() - 1.25).abs() < 1e-3);
        c.set_brightness(99.0);
        assert!((c.brightness() - MAX_BRIGHTNESS).abs() < 1e-6);
        c.set_brightness(-5.0);
        assert!((c.brightness() - MIN_BRIGHTNESS).abs() < 1e-6);
        c.set_brightness(f32::NAN);
        assert!((c.brightness() - 1.0).abs() < 1e-6);
    }
}
