//! Windows WASAPI capture: system loopback, microphone, or both combined.
//!
//! The DSP and smoothing helpers live in the parent module and are tested on
//! Linux; this module is compile-checked for Windows only.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use windows::core::HSTRING;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDevice,
    IMMDeviceCollection, IMMDeviceEnumerator, MMDeviceEnumerator, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_LOOPBACK, DEVICE_STATE_ACTIVE, WAVEFORMATEX,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED, STGM_READ,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;

use super::*;

const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
/// Attack/release smoothing coefficient used by the capture threads.
const SMOOTH_COEFF: f32 = 0.45;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Endpoint {
    /// System playback mix (render endpoint in loopback mode).
    Loopback,
    /// Microphone (capture endpoint).
    Microphone,
}

impl Endpoint {
    fn thread_name(self) -> &'static str {
        match self {
            Endpoint::Loopback => "rustpaper-loopback",
            Endpoint::Microphone => "rustpaper-microphone",
        }
    }
}

fn clamp_gain(gain: f32) -> f32 {
    if gain.is_finite() {
        gain.clamp(0.0, 4.0)
    } else {
        1.0
    }
}

/// Starts the legacy loopback-only capture on the default playback device.
pub fn start(bus: AudioBus) -> Result<LoopbackCapture, AudioError> {
    let stop = Arc::new(AtomicBool::new(false));
    let running = Arc::new(AtomicBool::new(true));
    let join = spawn_endpoint(
        bus,
        Endpoint::Loopback,
        None,
        None,
        1.0,
        stop.clone(),
        Some(running.clone()),
    )?;
    Ok(LoopbackCapture {
        stop,
        running,
        join: Some(join),
    })
}

/// Starts capture for the configuration's selected inputs.
pub fn start_capture(config: AudioCaptureConfig, bus: AudioBus) -> Result<CaptureHandle, AudioError> {
    let source = selected_source(&config).ok_or_else(|| {
        AudioError::Device("no audio source selected (enable loopback and/or microphone)".into())
    })?;
    let gain = clamp_gain(config.gain);
    let stop = Arc::new(AtomicBool::new(false));
    let running = Arc::new(AtomicBool::new(true));

    match source {
        AudioSource::Loopback => {
            let join = spawn_endpoint(
                bus,
                Endpoint::Loopback,
                config.device.clone(),
                None,
                gain,
                stop.clone(),
                Some(running.clone()),
            )?;
            Ok(CaptureHandle {
                stop,
                running,
                joins: vec![join],
            })
        }
        AudioSource::Microphone => {
            let join = spawn_endpoint(
                bus,
                Endpoint::Microphone,
                None,
                config.microphone_device.clone(),
                gain,
                stop.clone(),
                Some(running.clone()),
            )?;
            Ok(CaptureHandle {
                stop,
                running,
                joins: vec![join],
            })
        }
        AudioSource::Both => {
            // Each endpoint publishes into its own bus; a mixer thread merges
            // the two spectra into the caller's bus.
            let bus_loop = AudioBus::new();
            let bus_mic = AudioBus::new();
            let loop_join = spawn_endpoint(
                bus_loop.clone(),
                Endpoint::Loopback,
                config.device.clone(),
                None,
                gain,
                stop.clone(),
                None,
            )?;
            let mic_join = match spawn_endpoint(
                bus_mic.clone(),
                Endpoint::Microphone,
                None,
                config.microphone_device.clone(),
                gain,
                stop.clone(),
                None,
            ) {
                Ok(join) => join,
                Err(err) => {
                    // Stop the loopback thread before reporting the failure.
                    stop.store(true, Ordering::Relaxed);
                    let _ = loop_join.join();
                    return Err(err);
                }
            };
            let target = bus;
            let mixer_stop = stop.clone();
            let mixer_running = running.clone();
            let mixer = std::thread::Builder::new()
                .name("rustpaper-audio-mixer".into())
                .spawn(move || {
                    let mut smooth = [0.0f32; SPECTRUM_BINS];
                    while !mixer_stop.load(Ordering::Relaxed) {
                        let mixed = mix_spectra(&bus_loop.snapshot(), &bus_mic.snapshot());
                        smooth = smooth_spectrum(&smooth, &mixed, SMOOTH_COEFF, SMOOTH_COEFF);
                        target.publish(smooth);
                        std::thread::sleep(Duration::from_millis(16));
                    }
                    mixer_running.store(false, Ordering::Relaxed);
                })
                .map_err(AudioError::Io)?;
            Ok(CaptureHandle {
                stop,
                running,
                joins: vec![loop_join, mic_join, mixer],
            })
        }
    }
}

fn spawn_endpoint(
    bus: AudioBus,
    endpoint: Endpoint,
    render_device_id: Option<String>,
    capture_device_id: Option<String>,
    gain: f32,
    stop: Arc<AtomicBool>,
    running: Option<Arc<AtomicBool>>,
) -> Result<std::thread::JoinHandle<()>, AudioError> {
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
    let join = std::thread::Builder::new()
        .name(endpoint.thread_name().into())
        .spawn(move || {
            let com_initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
            let device_id = match endpoint {
                Endpoint::Loopback => render_device_id.as_deref(),
                Endpoint::Microphone => capture_device_id.as_deref(),
            };
            if let Err(err) = capture_loop(&bus, endpoint, device_id, gain, &stop, &ready_tx) {
                log::warn!("WASAPI {:?} capture stopped: {err}", endpoint);
            }
            if let Some(flag) = &running {
                flag.store(false, Ordering::Relaxed);
            }
            if com_initialized {
                unsafe { CoUninitialize() };
            }
        })
        .map_err(AudioError::Io)?;
    match ready_rx.recv() {
        Ok(Ok(())) => Ok(join),
        Ok(Err(message)) => {
            let _ = join.join();
            Err(AudioError::Device(message))
        }
        Err(_) => {
            let _ = join.join();
            Err(AudioError::Capture(
                "capture thread ended before starting".into(),
            ))
        }
    }
}

fn device_for(
    enumerator: &IMMDeviceEnumerator,
    endpoint: Endpoint,
    device_id: Option<&str>,
) -> windows::core::Result<IMMDevice> {
    // SAFETY: enumerator is a valid COM interface for the duration of the call.
    unsafe {
        if let Some(id) = device_id.map(str::trim).filter(|id| !id.is_empty()) {
            let wanted = HSTRING::from(id);
            // Prefer the requested device; fall back to the default endpoint
            // when the id is stale (unplugged device).
            if let Ok(device) = enumerator.GetDevice(&wanted) {
                return Ok(device);
            }
        }
        let flow = match endpoint {
            Endpoint::Loopback => eRender,
            Endpoint::Microphone => eCapture,
        };
        enumerator.GetDefaultAudioEndpoint(flow, eConsole)
    }
}

fn capture_loop(
    bus: &AudioBus,
    endpoint: Endpoint,
    device_id: Option<&str>,
    gain: f32,
    stop: &Arc<AtomicBool>,
    ready: &mpsc::Sender<Result<(), String>>,
) -> Result<(), String> {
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
    // SAFETY: every COM pointer below is created and released in this scope.
    unsafe {
        let enumerator: IMMDeviceEnumerator = match CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) {
            Ok(e) => e,
            Err(e) => fail!("no audio device enumerator: {e}"),
        };
        let device = match device_for(&enumerator, endpoint, device_id) {
            Ok(d) => d,
            Err(e) => match endpoint {
                Endpoint::Loopback => fail!("no playback device: {e}"),
                Endpoint::Microphone => fail!("no microphone device: {e}"),
            },
        };
        let client: IAudioClient = match device.Activate(CLSCTX_ALL, None) {
            Ok(c) => c,
            Err(e) => fail!("cannot open audio device: {e}"),
        };
        let mix_format: *mut WAVEFORMATEX = match client.GetMixFormat() {
            Ok(f) => f,
            Err(e) => fail!("cannot read mix format: {e}"),
        };
        if mix_format.is_null() {
            fail!("audio device returned no mix format");
        }
        let fmt = *mix_format;
        // WAVEFORMATEXTENSIBLE stores its real sample format in a sub-format
        // GUID after the base WAVEFORMATEX. Read it before freeing the format.
        let mut subformat: Option<[u8; 16]> = None;
        if fmt.wFormatTag == WAVE_FORMAT_EXTENSIBLE && fmt.cbSize >= 22 {
            let raw = std::slice::from_raw_parts(mix_format as *const u8, 40);
            let mut guid = [0u8; 16];
            guid.copy_from_slice(&raw[24..40]);
            subformat = Some(guid);
        }
        let flags: u32 = match endpoint {
            Endpoint::Loopback => AUDCLNT_STREAMFLAGS_LOOPBACK,
            Endpoint::Microphone => 0,
        };
        let init = client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            flags,
            0,
            0,
            mix_format,
            None,
        );
        CoTaskMemFree(Some(mix_format as *const c_void));
        if let Err(e) = init {
            fail!("cannot start the audio stream: {e}");
        }
        let capture: IAudioCaptureClient = match client.GetService() {
            Ok(c) => c,
            Err(e) => fail!("cannot get capture client: {e}"),
        };
        if let Err(e) = client.Start() {
            fail!("cannot start the audio client: {e}");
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
                std::thread::sleep(Duration::from_millis(8));
                continue;
            }
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut pkt_flags = 0u32;
            if let Err(err) = capture.GetBuffer(&mut data, &mut frames, &mut pkt_flags, None, None)
            {
                log::warn!("GetBuffer failed: {err}");
                break;
            }
            if frames > 0 {
                mono.clear();
                let silent = pkt_flags & 0x2 != 0; // AUDCLNT_BUFFERFLAGS_SILENT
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
                apply_gain_samples(&mut mono, gain);
                let spectrum = spectrum_from_samples(&mono, rate);
                smooth = smooth_spectrum(&smooth, &spectrum, SMOOTH_COEFF, SMOOTH_COEFF);
                bus.publish(smooth);
            }
            if let Err(err) = capture.ReleaseBuffer(frames) {
                log::warn!("ReleaseBuffer failed: {err}");
                break;
            }
        }
        let _ = client.Stop();
        Ok(())
    }
}

fn enumerate_endpoints(flow: windows::Win32::Media::Audio::EDataFlow) -> Vec<String> {
    let mut names = Vec::new();
    // SAFETY: COM is initialised for the duration of the enumeration.
    unsafe {
        let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        if let Ok(enumerator) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        {
            if let Ok(collection) = enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) {
                collect_device_names(&collection, &mut names);
            }
        }
        if com {
            CoUninitialize();
        }
    }
    names
}

unsafe fn collect_device_names(collection: &IMMDeviceCollection, names: &mut Vec<String>) {
    let count = match collection.GetCount() {
        Ok(c) => c,
        Err(_) => return,
    };
    for index in 0..count {
        if let Ok(device) = collection.Item(index) {
            if let Ok(store) = device.OpenPropertyStore(STGM_READ) {
                if let Ok(value) = store.GetValue(&PKEY_Device_FriendlyName) {
                    if let Ok(text) = PropVariantToStringAlloc(&value) {
                        let name = text.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(text.0 as *const c_void));
                        let name = name.trim().to_string();
                        if !name.is_empty() {
                            names.push(name);
                        }
                    }
                }
            }
        }
    }
}

/// Friendly names of the active capture (microphone) endpoints.
pub fn list_capture_devices() -> Vec<String> {
    enumerate_endpoints(eCapture)
}
