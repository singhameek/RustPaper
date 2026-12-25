//! WASAPI loopback capture and a 128-bin audio spectrum.
//!
//! The DSP is platform independent and tested on Linux. On Windows a
//! background thread captures the default render endpoint in loopback mode.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const SPECTRUM_BINS: usize = 128;
pub type Spectrum = [f32; SPECTRUM_BINS];

#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("audio loopback capture is only supported on Windows")]
    UnsupportedPlatform,
    #[error("audio device error: {0}")]
    Device(String),
    #[error("audio capture error: {0}")]
    Capture(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Latest spectrum shared between the capture thread and wallpaper renderers.
#[derive(Debug, Clone)]
pub struct AudioBus {
    inner: Arc<Mutex<Spectrum>>,
}

impl Default for AudioBus {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new([0.0; SPECTRUM_BINS])),
        }
    }
}

impl AudioBus {
    pub fn new() -> Self {
        Self::default()
    }

    /// Publishes a spectrum. Non-finite values become zero and every value is
    /// clamped to 0..=1 so consumers never see NaN or infinities.
    pub fn publish(&self, spectrum: Spectrum) {
        let mut clean = [0.0f32; SPECTRUM_BINS];
        for (dst, src) in clean.iter_mut().zip(spectrum.iter()) {
            *dst = if src.is_finite() { src.clamp(0.0, 1.0) } else { 0.0 };
        }
        if let Ok(mut guard) = self.inner.lock() {
            *guard = clean;
        }
    }

    pub fn snapshot(&self) -> Spectrum {
        let raw = self
            .inner
            .lock()
            .map(|guard| *guard)
            .unwrap_or([0.0; SPECTRUM_BINS]);
        let mut out = [0.0f32; SPECTRUM_BINS];
        for (dst, src) in out.iter_mut().zip(raw.iter()) {
            *dst = if src.is_finite() { src.clamp(0.0, 1.0) } else { 0.0 };
        }
        out
    }
}

fn next_power_of_two_le(n: usize) -> usize {
    if n < 2 {
        return 0;
    }
    let mut p = 1usize;
    while p * 2 <= n {
        p *= 2;
    }
    p
}

fn fft_in_place(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    debug_assert_eq!(n, im.len());
    debug_assert!(n.is_power_of_two());
    // Bit-reversal permutation.
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2usize;
    while len <= n {
        let angle = -2.0 * std::f32::consts::PI / len as f32;
        let (w_re, w_im) = (angle.cos(), angle.sin());
        let half = len / 2;
        let mut start = 0;
        while start < n {
            let mut cur_re = 1.0f32;
            let mut cur_im = 0.0f32;
            for k in 0..half {
                let a = start + k;
                let b = a + half;
                let t_re = re[b] * cur_re - im[b] * cur_im;
                let t_im = re[b] * cur_im + im[b] * cur_re;
                re[b] = re[a] - t_re;
                im[b] = im[a] - t_im;
                re[a] += t_re;
                im[a] += t_im;
                let next_re = cur_re * w_re - cur_im * w_im;
                let next_im = cur_re * w_im + cur_im * w_re;
                cur_re = next_re;
                cur_im = next_im;
            }
            start += len;
        }
        len <<= 1;
    }
}

/// Highest usable frequency for a sample rate.
pub fn max_frequency(sample_rate: u32) -> f32 {
    if sample_rate == 0 {
        return 20_000.0;
    }
    (sample_rate as f32 / 2.0).min(20_000.0)
}

/// Log-spaced bin index for a frequency between 20 Hz and `max_hz`,
/// clamped to 0..SPECTRUM_BINS.
pub fn frequency_to_bin(freq_hz: f32) -> usize {
    frequency_to_bin_with_max(freq_hz, 20_000.0)
}

fn frequency_to_bin_with_max(freq_hz: f32, max_hz: f32) -> usize {
    if !(freq_hz.is_finite() && max_hz.is_finite()) || freq_hz <= 20.0 || max_hz <= 20.0 {
        return 0;
    }
    let t = (freq_hz.min(max_hz) / 20.0).ln() / (max_hz / 20.0).ln();
    (t * (SPECTRUM_BINS - 1) as f32).round().clamp(0.0, (SPECTRUM_BINS - 1) as f32) as usize
}

/// Converts mono float samples to a normalized 128-bin log spectrum (0..=1).
/// Silence produces all zeros. Uses the last power-of-two window (max 4096).
pub fn spectrum_from_samples(samples: &[f32], sample_rate: u32) -> Spectrum {
    let mut out = [0.0f32; SPECTRUM_BINS];
    if samples.is_empty() || sample_rate == 0 {
        return out;
    }
    let n = next_power_of_two_le(samples.len().min(4096));
    if n < 2 {
        return out;
    }
    let tail = &samples[samples.len() - n..];
    let mut re = vec![0.0f32; n];
    let mut im = vec![0.0f32; n];
    let denom = (n - 1).max(1) as f32;
    let mut any_energy = false;
    for i in 0..n {
        let x = tail[i];
        if !x.is_finite() {
            continue;
        }
        if x != 0.0 {
            any_energy = true;
        }
        let w = 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / denom).cos();
        re[i] = x * w;
    }
    if !any_energy {
        return out;
    }
    fft_in_place(&mut re, &mut im);

    let fmax = max_frequency(sample_rate);
    if fmax <= 20.0 {
        return out;
    }
    let log_span = (fmax / 20.0).ln();
    // 2/N for the single-sided spectrum, times 2 for the Hann coherent gain.
    let norm = 4.0 / n as f32;
    let half = n / 2;
    for k in 1..=half {
        let freq = k as f32 * sample_rate as f32 / n as f32;
        if !freq.is_finite() || freq < 20.0 || freq > fmax {
            continue;
        }
        let t = (freq / 20.0).ln() / log_span;
        let bin = (t * (SPECTRUM_BINS - 1) as f32)
            .round()
            .clamp(0.0, (SPECTRUM_BINS - 1) as f32) as usize;
        let mag = (re[k] * re[k] + im[k] * im[k]).sqrt() * norm;
        if mag.is_finite() && mag > out[bin] {
            out[bin] = mag;
        }
    }
    for v in out.iter_mut() {
        if !v.is_finite() {
            *v = 0.0;
        }
        *v = v.clamp(0.0, 1.0);
    }
    out
}

/// Smooths `next` into `prev` per bin: rising values move by `attack`,
/// falling values by `release` (both clamped to 0..=1; non-finite values use
/// 0.5). The result is always finite and clamped to 0..=1.
pub fn smooth_spectrum(prev: &Spectrum, next: &Spectrum, attack: f32, release: f32) -> Spectrum {
    let attack = if attack.is_finite() { attack.clamp(0.0, 1.0) } else { 0.5 };
    let release = if release.is_finite() { release.clamp(0.0, 1.0) } else { 0.5 };
    let mut out = [0.0f32; SPECTRUM_BINS];
    for i in 0..SPECTRUM_BINS {
        let previous = if prev[i].is_finite() { prev[i].clamp(0.0, 1.0) } else { 0.0 };
        let target = if next[i].is_finite() { next[i].clamp(0.0, 1.0) } else { 0.0 };
        let coeff = if target >= previous { attack } else { release };
        let value = previous + (target - previous) * coeff;
        out[i] = if value.is_finite() { value.clamp(0.0, 1.0) } else { 0.0 };
    }
    out
}

/// Applies an input gain multiplier to mono samples in place. Non-finite
/// samples become zero; non-finite or negative gain silences the buffer;
/// values are clamped to -4..=4 so one bad packet cannot blow up the FFT.
pub fn apply_gain_samples(samples: &mut [f32], gain: f32) {
    let gain = if gain.is_finite() { gain.clamp(0.0, 4.0) } else { 0.0 };
    for sample in samples.iter_mut() {
        let value = if sample.is_finite() { *sample * gain } else { 0.0 };
        *sample = value.clamp(-4.0, 4.0);
    }
}

/// Applies a gain multiplier to an already computed spectrum (clamped 0..=1).
pub fn apply_gain_spectrum(spectrum: &Spectrum, gain: f32) -> Spectrum {
    let gain = if gain.is_finite() { gain.clamp(0.0, 4.0) } else { 0.0 };
    let mut out = [0.0f32; SPECTRUM_BINS];
    for i in 0..SPECTRUM_BINS {
        let value = if spectrum[i].is_finite() { spectrum[i] * gain } else { 0.0 };
        out[i] = if value.is_finite() { value.clamp(0.0, 1.0) } else { 0.0 };
    }
    out
}

/// Combines two spectra bin by bin with the louder value (used when loopback
/// and microphone capture are both enabled).
pub fn mix_spectra(a: &Spectrum, b: &Spectrum) -> Spectrum {
    let mut out = [0.0f32; SPECTRUM_BINS];
    for i in 0..SPECTRUM_BINS {
        let va = if a[i].is_finite() { a[i].clamp(0.0, 1.0) } else { 0.0 };
        let vb = if b[i].is_finite() { b[i].clamp(0.0, 1.0) } else { 0.0 };
        out[i] = va.max(vb);
    }
    out
}

/// Which capture inputs a configuration selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioSource {
    Loopback,
    Microphone,
    Both,
}

/// Audio capture options shared by the host and the CLI.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioCaptureConfig {
    /// Capture the system playback mix (WASAPI loopback).
    pub loopback: bool,
    /// Capture the default (or named) microphone.
    pub microphone: bool,
    /// Render device id for loopback; `None` uses the default render device.
    pub device: Option<String>,
    /// Capture device id for the microphone; `None` uses the default device.
    pub microphone_device: Option<String>,
    /// Input gain multiplier (0.0..=4.0).
    pub gain: f32,
}

impl Default for AudioCaptureConfig {
    fn default() -> Self {
        Self {
            loopback: true,
            microphone: false,
            device: None,
            microphone_device: None,
            gain: 1.0,
        }
    }
}

/// Resolves which source a configuration selects; `None` when neither input
/// is enabled.
pub fn selected_source(config: &AudioCaptureConfig) -> Option<AudioSource> {
    match (config.loopback, config.microphone) {
        (true, true) => Some(AudioSource::Both),
        (true, false) => Some(AudioSource::Loopback),
        (false, true) => Some(AudioSource::Microphone),
        (false, false) => None,
    }
}

/// Running capture with any combination of loopback and microphone inputs.
/// Dropping it stops all capture threads.
pub struct CaptureHandle {
    stop: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    joins: Vec<std::thread::JoinHandle<()>>,
}

impl std::fmt::Debug for CaptureHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CaptureHandle")
            .field("running", &self.is_running())
            .finish()
    }
}

impl CaptureHandle {
    /// Stops and joins every capture thread. Idempotent.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for join in self.joins.drain(..) {
            let _ = join.join();
        }
        self.running.store(false, Ordering::Relaxed);
    }

    /// True while the capture is running.
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }
}

impl Drop for CaptureHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts capture for the selected loopback and/or microphone inputs.
pub fn start_capture(config: AudioCaptureConfig, bus: AudioBus) -> Result<CaptureHandle, AudioError> {
    platform::start_capture(config, bus)
}

/// Friendly names of the active capture (microphone) endpoints. Returns an
/// empty list outside Windows.
pub fn list_capture_devices() -> Vec<String> {
    platform::list_capture_devices()
}

/// Running WASAPI loopback capture. Dropping it stops the capture thread.
pub struct LoopbackCapture {
    stop: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl std::fmt::Debug for LoopbackCapture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoopbackCapture")
            .field("running", &self.is_running())
            .finish()
    }
}

impl LoopbackCapture {
    /// Starts capturing the default playback device in loopback mode.
    pub fn start(bus: AudioBus) -> Result<Self, AudioError> {
        platform::start(bus)
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
        self.running.store(false, Ordering::Relaxed);
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }
}

impl Drop for LoopbackCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(not(windows))]
mod platform {
    use super::*;

    pub fn start(_bus: AudioBus) -> Result<LoopbackCapture, AudioError> {
        Err(AudioError::UnsupportedPlatform)
    }

    pub fn start_capture(_config: AudioCaptureConfig, _bus: AudioBus) -> Result<CaptureHandle, AudioError> {
        Err(AudioError::UnsupportedPlatform)
    }

    pub fn list_capture_devices() -> Vec<String> {
        Vec::new()
    }
}

#[cfg(windows)]
#[path = "windows_capture.rs"]
mod platform;

#[cfg(test)]
mod tests {
    use super::*;

    fn peak_bin(s: &Spectrum) -> usize {
        let mut idx = 0;
        for i in 1..SPECTRUM_BINS {
            if s[i] > s[idx] {
                idx = i;
            }
        }
        idx
    }

    #[test]
    fn silence_is_all_zero() {
        assert_eq!(spectrum_from_samples(&[], 48_000), [0.0; SPECTRUM_BINS]);
        assert_eq!(spectrum_from_samples(&vec![0.0; 4096], 48_000), [0.0; SPECTRUM_BINS]);
        assert_eq!(spectrum_from_samples(&[0.5; 16], 0), [0.0; SPECTRUM_BINS]);
    }

    #[test]
    fn sine_peaks_in_expected_log_bin() {
        let sr = 48_000u32;
        for freq in [110.0f32, 440.0, 1000.0, 4000.0] {
            let samples: Vec<f32> = (0..4096)
                .map(|i| (2.0 * std::f32::consts::PI * freq * i as f32 / sr as f32).sin() * 0.8)
                .collect();
            let s = spectrum_from_samples(&samples, sr);
            let expected = frequency_to_bin(freq);
            let peak = peak_bin(&s);
            assert!(
                peak.abs_diff(expected) <= 1,
                "freq {freq}: peak {peak}, expected {expected}"
            );
            assert!(s[peak] > 0.35, "freq {freq}: peak value {}", s[peak]);
            assert!(s.iter().all(|v| (0.0..=1.0).contains(v)));
            assert!(s.iter().all(|v| v.is_finite()));
        }
    }

    #[test]
    fn amplitude_scales_spectrum() {
        let sr = 48_000u32;
        let make = |amp: f32| -> Vec<f32> {
            (0..2048)
                .map(|i| (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / sr as f32).sin() * amp)
                .collect()
        };
        let quiet = spectrum_from_samples(&make(0.1), sr);
        let loud = spectrum_from_samples(&make(0.8), sr);
        let q = quiet[peak_bin(&quiet)];
        let l = loud[peak_bin(&loud)];
        assert!(q > 0.0);
        assert!(l > q * 3.0, "quiet {q}, loud {l}");
    }

    #[test]
    fn short_and_non_finite_inputs_do_not_panic() {
        let s = spectrum_from_samples(&[1.0], 44_100);
        assert_eq!(s, [0.0; SPECTRUM_BINS]);
        let s = spectrum_from_samples(&[f32::NAN, f32::INFINITY, -1.0, 2.0, 0.5], 44_100);
        assert!(s.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
    }

    #[test]
    fn bus_publishes_and_snapshots() {
        let bus = AudioBus::new();
        assert_eq!(bus.snapshot(), [0.0; SPECTRUM_BINS]);
        let mut s = [0.0f32; SPECTRUM_BINS];
        s[7] = 0.75;
        bus.publish(s);
        let cloned = bus.clone();
        assert_eq!(cloned.snapshot()[7], 0.75);
    }

    #[test]
    fn frequency_bins_are_monotonic() {
        let mut last = 0;
        for f in [20.0, 50.0, 200.0, 1000.0, 5000.0, 20000.0] {
            let b = frequency_to_bin(f);
            assert!(b >= last);
            last = b;
        }
        assert_eq!(frequency_to_bin(20_000.0), SPECTRUM_BINS - 1);
    }

    #[test]
    fn non_windows_capture_is_reported_unsupported() {
        #[cfg(not(windows))]
        {
            assert!(matches!(
                LoopbackCapture::start(AudioBus::new()),
                Err(AudioError::UnsupportedPlatform)
            ));
        }
    }

    #[test]
    fn bus_sanitizes_non_finite_and_out_of_range_values() {
        let bus = AudioBus::new();
        let mut dirty = [0.0f32; SPECTRUM_BINS];
        dirty[0] = f32::NAN;
        dirty[1] = f32::INFINITY;
        dirty[2] = f32::NEG_INFINITY;
        dirty[3] = 7.5;
        dirty[4] = -2.0;
        dirty[5] = 0.25;
        bus.publish(dirty);
        let snap = bus.snapshot();
        assert!(snap.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
        assert_eq!(snap[0], 0.0);
        assert_eq!(snap[1], 0.0);
        assert_eq!(snap[2], 0.0);
        assert_eq!(snap[3], 1.0);
        assert_eq!(snap[4], 0.0);
        assert_eq!(snap[5], 0.25);
    }

    #[test]
    fn low_sample_rate_uses_its_own_nyquist_log_span() {
        let sr = 8000u32;
        let samples: Vec<f32> = (0..2048)
            .map(|i| (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / sr as f32).sin() * 0.8)
            .collect();
        let s = spectrum_from_samples(&samples, sr);
        let peak = peak_bin(&s);
        // 20 Hz..4 kHz log span, 128 bins.
        let t = (1000.0f32 / 20.0).ln() / (4000.0f32 / 20.0).ln();
        let expected = (t * (SPECTRUM_BINS - 1) as f32).round() as usize;
        assert!(
            peak.abs_diff(expected) <= 1,
            "peak {peak}, expected {expected} (fixed 20 kHz mapping would say {})",
            frequency_to_bin(1000.0)
        );
        assert!(s[peak] > 0.35);
    }

    #[test]
    fn extreme_rates_and_non_finite_bins_are_safe() {
        let sine: Vec<f32> = (0..2048)
            .map(|i| (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 48_000.0).sin())
            .collect();
        for rate in [0u32, 1, 20, 30, 39, 40, 41, u32::MAX] {
            let s = spectrum_from_samples(&sine, rate);
            assert!(s.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
        }
        // Only 30 Hz..nyquist(15 Hz) exists: nothing can be mapped.
        assert_eq!(spectrum_from_samples(&sine, 30), [0.0; SPECTRUM_BINS]);
        assert_eq!(frequency_to_bin(f32::NAN), 0);
        assert_eq!(frequency_to_bin(f32::INFINITY), 0);
        assert_eq!(frequency_to_bin(-5.0), 0);
        assert_eq!(frequency_to_bin(1.0e9), SPECTRUM_BINS - 1);
        let _ = max_frequency(0);
    }

    #[test]
    fn smoothing_uses_attack_when_rising_and_release_when_falling() {
        let prev = [0.2f32; SPECTRUM_BINS];
        let mut next = [0.2f32; SPECTRUM_BINS];
        next[0] = 0.8; // rising
        next[1] = 0.0; // falling
        let out = smooth_spectrum(&prev, &next, 0.5, 0.25);
        assert!((out[0] - 0.5).abs() < 1e-5, "0.2 + (0.8-0.2)*0.5");
        assert!((out[1] - 0.15).abs() < 1e-5, "0.2 + (0.0-0.2)*0.25");
        assert!((out[2] - 0.2).abs() < 1e-6);

        // Coefficients are clamped; 0 keeps prev, 1 jumps to next.
        let hold = smooth_spectrum(&prev, &next, 0.0, 0.0);
        assert!((hold[0] - 0.2).abs() < 1e-6 && (hold[1] - 0.2).abs() < 1e-6);
        let jump = smooth_spectrum(&prev, &next, 9.0, 9.0);
        assert!((jump[0] - 0.8).abs() < 1e-6 && jump[1].abs() < 1e-6);
        // Non-finite coefficients use 0.5; dirty inputs are sanitized.
        let mut dirty_prev = prev;
        dirty_prev[3] = f32::NAN;
        let mut dirty_next = next;
        dirty_next[3] = f32::INFINITY;
        dirty_next[4] = 9.0;
        let out = smooth_spectrum(&dirty_prev, &dirty_next, f32::NAN, f32::NAN);
        assert!(out.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
        assert!((out[3] - 0.0).abs() < 1e-6);
        assert!((out[4] - 0.6).abs() < 1e-5, "clamped target 1.0 -> 0.2 + 0.8*0.5");
    }

    #[test]
    fn gain_scales_samples_and_spectrum() {
        let mut samples = vec![0.25f32, -0.5, 0.0, 3.0, f32::NAN];
        apply_gain_samples(&mut samples, 2.0);
        assert_eq!(samples[0], 0.5);
        assert_eq!(samples[1], -1.0);
        assert_eq!(samples[2], 0.0);
        assert_eq!(samples[3], 4.0, "clamped to the safe range");
        assert_eq!(samples[4], 0.0);
        let mut quiet = vec![0.5f32, -0.5];
        apply_gain_samples(&mut quiet, 0.0);
        assert_eq!(quiet, vec![0.0, 0.0]);
        let mut dirty = vec![1.0f32];
        apply_gain_samples(&mut dirty, f32::NAN);
        assert_eq!(dirty, vec![0.0]);
        let mut negative = vec![1.0f32];
        apply_gain_samples(&mut negative, -2.0);
        assert_eq!(negative, vec![0.0]);

        let mut spectrum = [0.0f32; SPECTRUM_BINS];
        spectrum[0] = 0.3;
        spectrum[1] = 0.9;
        spectrum[2] = f32::NAN;
        let boosted = apply_gain_spectrum(&spectrum, 2.0);
        assert!((boosted[0] - 0.6).abs() < 1e-6);
        assert_eq!(boosted[1], 1.0, "clamped to 0..=1");
        assert_eq!(boosted[2], 0.0);
        assert_eq!(apply_gain_spectrum(&spectrum, 0.0)[0], 0.0);
        assert_eq!(apply_gain_spectrum(&spectrum, f32::NAN)[0], 0.0);
    }

    #[test]
    fn mixing_takes_the_louder_bin_and_sanitizes() {
        let mut a = [0.0f32; SPECTRUM_BINS];
        let mut b = [0.0f32; SPECTRUM_BINS];
        a[0] = 0.8;
        b[0] = 0.3;
        a[1] = 0.1;
        b[1] = 0.9;
        a[2] = f32::NAN;
        b[2] = 0.4;
        let mixed = mix_spectra(&a, &b);
        assert_eq!(mixed[0], 0.8);
        assert_eq!(mixed[1], 0.9);
        assert_eq!(mixed[2], 0.4);
        assert!(mixed.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
    }

    #[test]
    fn source_selection_and_capture_config_defaults() {
        let config = AudioCaptureConfig::default();
        assert!(config.loopback && !config.microphone);
        assert_eq!(config.device, None);
        assert_eq!(config.microphone_device, None);
        assert_eq!(config.gain, 1.0);
        assert_eq!(selected_source(&config), Some(AudioSource::Loopback));
        assert_eq!(
            selected_source(&AudioCaptureConfig { loopback: false, microphone: true, ..config.clone() }),
            Some(AudioSource::Microphone)
        );
        assert_eq!(
            selected_source(&AudioCaptureConfig { loopback: true, microphone: true, ..config.clone() }),
            Some(AudioSource::Both)
        );
        assert_eq!(
            selected_source(&AudioCaptureConfig { loopback: false, microphone: false, ..config }),
            None
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn non_windows_capture_api_is_safe() {
        assert!(list_capture_devices().is_empty());
        assert!(matches!(
            start_capture(AudioCaptureConfig::default(), AudioBus::new()),
            Err(AudioError::UnsupportedPlatform)
        ));
    }
}
