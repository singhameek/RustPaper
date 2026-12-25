use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;

use crate::{Fit, GpuPreference, DEFAULT_FPS_CAP, MAX_FPS_CAP};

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
    /// GPU adapter preference encoded as a small integer.
    gpu: Arc<AtomicU8>,
    /// True when engines should reduce motion.
    reduced_motion: Arc<AtomicBool>,
    /// Upper-left corner of the normalized source rectangle in per-mille,
    /// used by span mode to crop one wallpaper across monitors.
    source_origin: Arc<[AtomicU32; 2]>,
    /// Source size in per-mille (1000 x 1000 = the whole frame).
    source_size: Arc<[AtomicU32; 2]>,
    /// Horizontal alignment bias (-1..=1) stored as (value + 1) * 1000.
    align_x_milli: Arc<AtomicU32>,
    /// Vertical alignment bias (-1..=1) stored as (value + 1) * 1000.
    align_y_milli: Arc<AtomicU32>,
    /// Saturation multiplier in thousandths (1000 = 1.0x).
    saturation_milli: Arc<AtomicU32>,
    /// Contrast multiplier in thousandths (1000 = 1.0x).
    contrast_milli: Arc<AtomicU32>,
    /// True when the presenter should prefer an HDR surface and tone-map.
    hdr: Arc<AtomicBool>,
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
            gpu: Arc::new(AtomicU8::new(gpu_to_u8(GpuPreference::Auto))),
            reduced_motion: Arc::new(AtomicBool::new(false)),
            source_origin: Arc::new([AtomicU32::new(0), AtomicU32::new(0)]),
            source_size: Arc::new([AtomicU32::new(1000), AtomicU32::new(1000)]),
            align_x_milli: Arc::new(AtomicU32::new(1000)),
            align_y_milli: Arc::new(AtomicU32::new(1000)),
            saturation_milli: Arc::new(AtomicU32::new(1000)),
            contrast_milli: Arc::new(AtomicU32::new(1000)),
            hdr: Arc::new(AtomicBool::new(false)),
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

    /// Sets the preferred GPU adapter.
    pub fn set_gpu(&self, gpu: GpuPreference) {
        self.gpu.store(gpu_to_u8(gpu), Ordering::Release);
    }

    /// Preferred GPU adapter, [`GpuPreference::Auto`] when never set.
    pub fn gpu(&self) -> GpuPreference {
        gpu_from_u8(self.gpu.load(Ordering::Acquire))
    }

    /// Turns reduced-motion mode on or off.
    pub fn set_reduced_motion(&self, reduced: bool) {
        self.reduced_motion.store(reduced, Ordering::Release);
    }

    pub fn reduced_motion(&self) -> bool {
        self.reduced_motion.load(Ordering::Acquire)
    }

    /// Sets the normalized source rectangle `(u0, v0, u1, v1)` cropped from the
    /// wallpaper frame. Used by span mode: each monitor shows its slice of the
    /// virtual desktop. Values are clamped so `u0 <= u1` and `v0 <= v1` in
    /// 0.0..=1.0; the default is the full frame `(0, 0, 1, 1)`.
    pub fn set_source_rect(&self, u0: f32, v0: f32, u1: f32, v1: f32) {
        let clamp = |v: f32| {
            if v.is_finite() {
                (v.clamp(0.0, 1.0) * 1000.0).round() as u32
            } else {
                0
            }
        };
        let (mut a, mut b) = (clamp(u0), clamp(u1));
        if a > b {
            std::mem::swap(&mut a, &mut b);
        }
        let (mut c, mut d) = (clamp(v0), clamp(v1));
        if c > d {
            std::mem::swap(&mut c, &mut d);
        }
        self.source_origin[0].store(a, Ordering::Release);
        self.source_origin[1].store(c, Ordering::Release);
        self.source_size[0].store(b - a, Ordering::Release);
        self.source_size[1].store(d - c, Ordering::Release);
    }

    /// Sets the alignment bias used by the fit modes. `-1` is left/top,
    /// `0` is centred and `1` is right/bottom. Non-finite values become `0`.
    pub fn set_alignment(&self, align_x: f32, align_y: f32) {
        self.align_x_milli.store(align_to_milli(align_x), Ordering::Release);
        self.align_y_milli.store(align_to_milli(align_y), Ordering::Release);
    }

    /// Current alignment bias as `[align_x, align_y]`; `[0, 0]` by default.
    pub fn alignment(&self) -> [f32; 2] {
        [
            self.align_x_milli.load(Ordering::Acquire) as f32 / 1000.0 - 1.0,
            self.align_y_milli.load(Ordering::Acquire) as f32 / 1000.0 - 1.0,
        ]
    }

    /// Sets the saturation multiplier (0.0 = grey, 1.0 = unchanged, 2.0 = double).
    pub fn set_saturation(&self, saturation: f32) {
        self.saturation_milli
            .store(clamp_milli(saturation, 0.0, 2.0, 1.0), Ordering::Release);
    }

    pub fn saturation(&self) -> f32 {
        self.saturation_milli.load(Ordering::Acquire) as f32 / 1000.0
    }

    /// Sets the contrast multiplier (0.0 = flat grey, 1.0 = unchanged, 2.0 = double).
    pub fn set_contrast(&self, contrast: f32) {
        self.contrast_milli
            .store(clamp_milli(contrast, 0.0, 2.0, 1.0), Ordering::Release);
    }

    pub fn contrast(&self) -> f32 {
        self.contrast_milli.load(Ordering::Acquire) as f32 / 1000.0
    }

    /// Asks the presenter to prefer an HDR surface and apply tone mapping.
    pub fn set_hdr(&self, hdr: bool) {
        self.hdr.store(hdr, Ordering::Release);
    }

    pub fn hdr(&self) -> bool {
        self.hdr.load(Ordering::Acquire)
    }

    /// Current source rectangle `(u0, v0, u1, v1)`; `(0, 0, 1, 1)` by default.
    pub fn source_rect(&self) -> [f32; 4] {
        let u0 = self.source_origin[0].load(Ordering::Acquire);
        let v0 = self.source_origin[1].load(Ordering::Acquire);
        let w = self.source_size[0].load(Ordering::Acquire);
        let h = self.source_size[1].load(Ordering::Acquire);
        [
            u0 as f32 / 1000.0,
            v0 as f32 / 1000.0,
            (u0 + w.min(1000 - u0.min(1000))) as f32 / 1000.0,
            (v0 + h.min(1000 - v0.min(1000))) as f32 / 1000.0,
        ]
    }
}

fn align_to_milli(value: f32) -> u32 {
    let clamped = if value.is_finite() {
        value.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    ((clamped + 1.0) * 1000.0).round() as u32
}

fn clamp_milli(value: f32, min: f32, max: f32, fallback: f32) -> u32 {
    let value = if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    };
    (value * 1000.0).round() as u32
}

fn gpu_to_u8(gpu: GpuPreference) -> u8 {
    match gpu {
        GpuPreference::Auto => 0,
        GpuPreference::HighPerformance => 1,
        GpuPreference::LowPower => 2,
        GpuPreference::Software => 3,
    }
}

fn gpu_from_u8(value: u8) -> GpuPreference {
    match value {
        1 => GpuPreference::HighPerformance,
        2 => GpuPreference::LowPower,
        3 => GpuPreference::Software,
        _ => GpuPreference::Auto,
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

    #[test]
    fn gpu_reduced_motion_and_source_rect_roundtrip() {
        let c = PlaybackControl::new(60);
        assert_eq!(c.gpu(), GpuPreference::Auto);
        assert!(!c.reduced_motion());
        assert_eq!(c.source_rect(), [0.0, 0.0, 1.0, 1.0]);
        for gpu in [
            GpuPreference::HighPerformance,
            GpuPreference::LowPower,
            GpuPreference::Software,
            GpuPreference::Auto,
        ] {
            c.set_gpu(gpu);
            assert_eq!(c.clone().gpu(), gpu);
        }
        c.set_reduced_motion(true);
        assert!(c.clone().reduced_motion());
        c.set_reduced_motion(false);
        assert!(!c.reduced_motion());

        // Span slice: right half of the virtual desktop.
        c.set_source_rect(0.5, 0.0, 1.0, 1.0);
        let rect = c.source_rect();
        assert!((rect[0] - 0.5).abs() < 1e-3 && rect[1].abs() < 1e-3);
        assert!((rect[2] - 1.0).abs() < 1e-3 && (rect[3] - 1.0).abs() < 1e-3);

        // Reversed and out-of-range values are clamped and ordered.
        c.set_source_rect(2.0, 0.75, -1.0, 0.25);
        let rect = c.source_rect();
        assert!((rect[0] - 0.0).abs() < 1e-3 && (rect[1] - 0.25).abs() < 1e-3);
        assert!((rect[2] - 1.0).abs() < 1e-3 && (rect[3] - 0.75).abs() < 1e-3);
        c.set_source_rect(f32::NAN, f32::NAN, f32::NAN, f32::NAN);
        assert_eq!(c.source_rect(), [0.0, 0.0, 0.0, 0.0]);
        c.set_source_rect(0.0, 0.0, 1.0, 1.0);
        assert_eq!(c.source_rect(), [0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn alignment_colour_and_hdr_roundtrip_with_clamps() {
        let c = PlaybackControl::new(60);
        assert_eq!(c.alignment(), [0.0, 0.0]);
        assert!((c.saturation() - 1.0).abs() < 1e-6);
        assert!((c.contrast() - 1.0).abs() < 1e-6);
        assert!(!c.hdr());

        c.set_alignment(-1.0, 1.0);
        let a = c.clone().alignment();
        assert!((a[0] + 1.0).abs() < 1e-3 && (a[1] - 1.0).abs() < 1e-3);
        c.set_alignment(-9.0, 9.0);
        let a = c.alignment();
        assert!((a[0] + 1.0).abs() < 1e-3 && (a[1] - 1.0).abs() < 1e-3);
        c.set_alignment(f32::NAN, f32::INFINITY);
        assert_eq!(c.alignment(), [0.0, 0.0]);

        c.set_saturation(1.6);
        assert!((c.saturation() - 1.6).abs() < 1e-3);
        c.set_saturation(9.0);
        assert!((c.saturation() - 2.0).abs() < 1e-3);
        c.set_saturation(-1.0);
        assert_eq!(c.saturation(), 0.0);
        c.set_saturation(f32::NAN);
        assert!((c.saturation() - 1.0).abs() < 1e-3);

        c.set_contrast(0.4);
        assert!((c.contrast() - 0.4).abs() < 1e-3);
        c.set_contrast(9.0);
        assert!((c.contrast() - 2.0).abs() < 1e-3);
        c.set_contrast(f32::INFINITY);
        assert!((c.contrast() - 1.0).abs() < 1e-3);

        c.set_hdr(true);
        assert!(c.clone().hdr());
        c.set_hdr(false);
        assert!(!c.hdr());
    }
}
