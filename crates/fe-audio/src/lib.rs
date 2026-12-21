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
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::ffi::c_void;
    use windows::core::GUID;
    use windows::Win32::Media::Audio::{
        eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator,
        AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, WAVEFORMATEX,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_MULTITHREADED,
    };

    const WAVE_FORMAT_PCM: u16 = 1;
    const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
    const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;

    pub fn start(bus: AudioBus) -> Result<LoopbackCapture, AudioError> {
        let stop = Arc::new(AtomicBool::new(false));
        let running = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let thread_stop = stop.clone();
        let thread_running = running.clone();
        let join = std::thread::Builder::new()
            .name("rustpaper-audio".into())
            .spawn(move || {
                capture_thread(bus, thread_stop, thread_running, ready_tx);
            })
            .map_err(|e| AudioError::Io(e))?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(LoopbackCapture {
                stop,
                running,
                join: Some(join),
            }),
            Ok(Err(message)) => {
                let _ = join.join();
                Err(AudioError::Device(message))
            }
            Err(_) => {
                let _ = join.join();
                Err(AudioError::Capture("capture thread ended before starting".into()))
            }
        }
    }

    fn capture_thread(
        bus: AudioBus,
        stop: Arc<AtomicBool>,
        running: Arc<AtomicBool>,
        ready: std::sync::mpsc::Sender<Result<(), String>>,
    ) {
        let com_initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        let result = run_capture(&bus, &stop, &running, &ready);
        if let Err(err) = result {
            log::warn!("WASAPI loopback capture stopped: {err}");
        }
        running.store(false, Ordering::Relaxed);
        if com_initialized {
            unsafe { CoUninitialize() };
        }
    }

    fn run_capture(
        bus: &AudioBus,
        stop: &Arc<AtomicBool>,
        running: &Arc<AtomicBool>,
        ready: &std::sync::mpsc::Sender<Result<(), String>>,
    ) -> Result<(), String> {
        // Reports the failure to `start()` as well as the log, so callers get
        // the real cause instead of a generic thread-exit message.
        macro_rules! fail {
            ($($arg:tt)*) => {{
                let msg = format!($($arg)*);
                let _ = ready.send(Err(msg.clone()));
                return Err(msg);
            }};
        }
        // KSDATAFORMAT_SUBTYPE_* GUIDs in their in-memory byte layout.
        const SUBTYPE_PCM: [u8; 16] = [
            0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B,
            0x71,
        ];
        const SUBTYPE_IEEE_FLOAT: [u8; 16] = [
            0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B,
            0x71,
        ];
        unsafe {
            let enumerator: IMMDeviceEnumerator =
                match CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) {
                    Ok(e) => e,
                    Err(e) => fail!("no audio device enumerator: {e}"),
                };
            let device = match enumerator.GetDefaultAudioEndpoint(eRender, eConsole) {
                Ok(d) => d,
                Err(e) => fail!("no default playback device: {e}"),
            };
            let client: IAudioClient = match device.Activate(CLSCTX_ALL, None) {
                Ok(c) => c,
                Err(e) => fail!("cannot open playback device: {e}"),
            };
            let mix_format: *mut WAVEFORMATEX = match client.GetMixFormat() {
                Ok(f) => f,
                Err(e) => fail!("cannot read mix format: {e}"),
            };
            if mix_format.is_null() {
                fail!("audio device returned no mix format");
            }
            let fmt = *mix_format;
            // WAVEFORMATEXTENSIBLE stores its real sample format in a
            // sub-format GUID after the base WAVEFORMATEX (18 bytes), a
            // 2-byte sample union and a 4-byte channel mask. Read it before
            // the mix format is freed.
            let mut subformat: Option<[u8; 16]> = None;
            if fmt.wFormatTag == WAVE_FORMAT_EXTENSIBLE && fmt.cbSize >= 22 {
                let raw = std::slice::from_raw_parts(mix_format as *const u8, 40);
                let mut guid = [0u8; 16];
                guid.copy_from_slice(&raw[24..40]);
                subformat = Some(guid);
            }
            let init = client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK,
                0,
                0,
                mix_format,
                None,
            );
            CoTaskMemFree(Some(mix_format as *const c_void));
            if let Err(e) = init {
                fail!("cannot start loopback stream: {e}");
            }
            let capture: IAudioCaptureClient = match client.GetService() {
                Ok(c) => c,
                Err(e) => fail!("cannot get capture client: {e}"),
            };
            if let Err(e) = client.Start() {
                fail!("cannot start audio client: {e}");
            }

            let channels = fmt.nChannels.max(1) as usize;
            let rate = fmt.nSamplesPerSec;
            let bits = fmt.wBitsPerSample;
            let block_align = fmt.nBlockAlign.max(1) as usize;
            let tag = fmt.wFormatTag;
            let (is_float, is_pcm16) = match tag {
                WAVE_FORMAT_IEEE_FLOAT => (bits == 32, false),
                WAVE_FORMAT_PCM => (false, bits == 16),
                WAVE_FORMAT_EXTENSIBLE => match subformat {
                    Some(guid) if guid == SUBTYPE_IEEE_FLOAT => (bits == 32, false),
                    Some(guid) if guid == SUBTYPE_PCM => (false, bits == 16),
                    _ => (false, false),
                },
                _ => (false, false),
            };
            if !is_float && !is_pcm16 {
                fail!("unsupported audio mix format (tag {tag}, {bits} bits)");
            }

            running.store(true, Ordering::Relaxed);
            let _ = ready.send(Ok(()));

            let mut mono: Vec<f32> = Vec::with_capacity(8192);
            let mut smooth = [0.0f32; SPECTRUM_BINS];
            while !stop.load(Ordering::Relaxed) {
                let packet_frames = match capture.GetNextPacketSize() {
                    Ok(n) => n,
                    Err(err) => {
                        log::warn!("GetNextPacketSize failed: {err}");
                        break;
                    }
                };
                if packet_frames == 0 {
                    std::thread::sleep(std::time::Duration::from_millis(8));
                    continue;
                }
                let mut data: *mut u8 = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut flags = 0u32;
                if let Err(err) = capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None) {
                    log::warn!("GetBuffer failed: {err}");
                    break;
                }
                if frames > 0 {
                    mono.clear();
                    let silent = flags & 0x2 != 0; // AUDCLNT_BUFFERFLAGS_SILENT
                    if silent || data.is_null() {
                        mono.resize(frames as usize, 0.0);
                    } else {
                        let bytes = (frames as usize).saturating_mul(block_align);
                        let slice = std::slice::from_raw_parts(data, bytes);
                        mono.reserve(frames as usize);
                        if is_float {
                            for frame in slice.chunks_exact(block_align) {
                                let mut sum = 0.0f32;
                                for ch in 0..channels {
                                    let off = ch * 4;
                                    if off + 4 <= frame.len() {
                                        let v = f32::from_le_bytes([
                                            frame[off],
                                            frame[off + 1],
                                            frame[off + 2],
                                            frame[off + 3],
                                        ]);
                                        sum += if v.is_finite() { v } else { 0.0 };
                                    }
                                }
                                mono.push(sum / channels as f32);
                            }
                        } else {
                            for frame in slice.chunks_exact(block_align) {
                                let mut sum = 0.0f32;
                                for ch in 0..channels {
                                    let off = ch * 2;
                                    if off + 2 <= frame.len() {
                                        let v = i16::from_le_bytes([frame[off], frame[off + 1]]);
                                        sum += v as f32 / 32768.0;
                                    }
                                }
                                mono.push(sum / channels as f32);
                            }
                        }
                    }
                    let spectrum = spectrum_from_samples(&mono, rate);
                    // Light temporal smoothing makes visualizers less jittery.
                    for i in 0..SPECTRUM_BINS {
                        smooth[i] = (smooth[i] * 0.55 + spectrum[i] * 0.45).clamp(0.0, 1.0);
                    }
                    bus.publish(smooth);
                }
                if let Err(err) = capture.ReleaseBuffer(frames) {
                    log::warn!("ReleaseBuffer failed: {err}");
                    break;
                }
            }
            let _ = client.Stop();
            // Keep these types referenced on all windows crate versions.
            let _: Option<GUID> = None;
            Ok(())
        }
    }
}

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
}
