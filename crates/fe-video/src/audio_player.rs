//! Optional video audio playback on Windows.
//!
//! When `VideoOptions::muted` is false, a background thread decodes the
//! file's audio stream with Media Foundation as 32-bit float PCM and renders
//! it through WASAPI shared mode. The audio engine converts the stream to the
//! device mix format (`AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM`). Volume follows
//! `PlaybackControl::volume()` and pauses follow `PlaybackControl::is_paused()`.
//!
//! Playback speed (`rate()`) is applied to the decoded PCM through the pure
//! [`RateResampler`] so audio follows the video speed (faster = shorter and
//! higher-pitched, slower = longer and lower-pitched). Seeking restarts this
//! audio thread at the new position. This module is compile-checked only in
//! the Linux build environment; the resampler itself is tested on Linux.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use fe_core::PlaybackControl;
use windows::core::{GUID, HSTRING, PROPVARIANT};
use windows::Win32::Foundation::BOOL;
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, WAVEFORMATEX,
};
use windows::Win32::Media::MediaFoundation::{
    IMFMediaType, IMFSourceReader, MFAudioFormat_Float, MFCreateMediaType,
    MFCreateSourceReaderFromURL, MFMediaType_Audio, MFShutdown, MFStartup, MFSTARTUP_LITE,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READER_ALL_STREAMS,
    MF_SOURCE_READER_FIRST_AUDIO_STREAM, MF_VERSION,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
};

use crate::audio_resample::RateResampler;
use crate::VideoError;

const AUDIO_STREAM_INDEX: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
const END_OF_STREAM_FLAG: u32 = MF_SOURCE_READERF_ENDOFSTREAM.0 as u32;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
/// One second shared-mode buffer in 100 ns units.
const BUFFER_DURATION_100NS: i64 = 10_000_000;

/// Handle to the background audio playback thread. Dropping it stops playback.
pub(crate) struct VideoAudio {
    stop: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl VideoAudio {
    /// Starts audio playback for `file` at `start_ms`. Returns `Ok(None)` when
    /// muted, and an error when the file has no usable audio stream or no
    /// playback device is available (callers treat that as non-fatal).
    pub(crate) fn start(
        file: &Path,
        control: PlaybackControl,
        start_ms: u64,
        muted: bool,
    ) -> Result<Option<Self>, VideoError> {
        if muted {
            return Ok(None);
        }
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let path = file.to_path_buf();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let join = std::thread::Builder::new()
            .name("rustpaper-video-audio".into())
            .spawn(move || {
                let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
                if let Err(err) = run_audio(&path, &control, start_ms, &thread_stop, &ready_tx) {
                    log::warn!("fe-video: audio playback stopped: {err}");
                }
                if com {
                    unsafe { CoUninitialize() };
                }
            })
            .map_err(VideoError::Io)?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Some(Self {
                stop,
                join: Some(join),
            })),
            Ok(Err(message)) => {
                let _ = join.join();
                Err(VideoError::Decode(message))
            }
            Err(_) => {
                let _ = join.join();
                Err(VideoError::Decode(
                    "video audio thread ended before starting".into(),
                ))
            }
        }
    }

    pub(crate) fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for VideoAudio {
    fn drop(&mut self) {
        self.stop();
    }
}

fn seek_reader(reader: &IMFSourceReader, position_ms: u64) -> windows::core::Result<()> {
    let position: PROPVARIANT = (position_ms.min(i64::MAX as u64 / 10_000) as i64 * 10_000).into();
    // SAFETY: valid reader and a stack PROPVARIANT that outlives the call.
    unsafe { reader.SetCurrentPosition(&GUID::from_u128(0), &position) }
}

fn run_audio(
    file: &Path,
    control: &PlaybackControl,
    start_ms: u64,
    stop: &Arc<AtomicBool>,
    ready: &std::sync::mpsc::Sender<Result<(), String>>,
) -> Result<(), String> {
    macro_rules! fail {
        ($($arg:tt)*) => {{
            let msg = format!($($arg)*);
            let _ = ready.send(Err(msg.clone()));
            return Err(msg);
        }};
    }

    // SAFETY: every COM/Media Foundation interface is released when this
    // function returns; MFStartup/MFShutdown are balanced.
    unsafe {
        if let Err(err) = MFStartup(MF_VERSION, MFSTARTUP_LITE) {
            fail!("Media Foundation start failed: {err}");
        }
        let result = run_audio_inner(file, control, start_ms, stop, ready);
        let _ = MFShutdown();
        result
    }
}

unsafe fn run_audio_inner(
    file: &Path,
    control: &PlaybackControl,
    start_ms: u64,
    stop: &Arc<AtomicBool>,
    ready: &std::sync::mpsc::Sender<Result<(), String>>,
) -> Result<(), String> {
    macro_rules! fail {
        ($($arg:tt)*) => {{
            let msg = format!($($arg)*);
            let _ = ready.send(Err(msg.clone()));
            return Err(msg);
        }};
    }

    // `canonicalize` returns a verbatim path (`\\?\...`) on Windows, which
    // Media Foundation's URL reader misreads as a network name. Use the plain
    // form for the URL.
    let canonical = std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    let media_path = crate::media_path::media_foundation_path(&canonical);
    let url = HSTRING::from(media_path.to_string_lossy().as_ref());
    let reader = match MFCreateSourceReaderFromURL(&url, None) {
        Ok(r) => r,
        Err(err) => fail!("could not open {} for audio: {err}", file.display()),
    };

    let setup: windows::core::Result<(u32, u32)> = (|| {
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, BOOL(0))?;
        reader.SetStreamSelection(AUDIO_STREAM_INDEX, BOOL(1))?;
        let wanted: IMFMediaType = MFCreateMediaType()?;
        wanted.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        wanted.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)?;
        reader.SetCurrentMediaType(AUDIO_STREAM_INDEX, None, &wanted)?;
        let actual = reader.GetCurrentMediaType(AUDIO_STREAM_INDEX)?;
        let subtype = actual.GetGUID(&MF_MT_SUBTYPE)?;
        if subtype != MFAudioFormat_Float {
            return Err(windows::core::Error::from(windows::Win32::Foundation::E_FAIL));
        }
        let channels = actual.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)?.clamp(1, 8);
        let rate = actual.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?.clamp(8_000, 192_000);
        Ok((channels, rate))
    })();
    let (channels, sample_rate) = match setup {
        Ok(values) => values,
        Err(err) => fail!("no usable audio stream in {}: {err}", file.display()),
    };
    let block_align = channels * 4;
    let mut resampler = RateResampler::new(channels as usize);
    let mut format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_IEEE_FLOAT,
        nChannels: channels as u16,
        nSamplesPerSec: sample_rate,
        nAvgBytesPerSec: sample_rate * block_align,
        nBlockAlign: block_align as u16,
        wBitsPerSample: 32,
        cbSize: 0,
    };

    let enumerator: IMMDeviceEnumerator = match CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) {
        Ok(e) => e,
        Err(err) => fail!("no audio device enumerator: {err}"),
    };
    let device = match enumerator.GetDefaultAudioEndpoint(eRender, eConsole) {
        Ok(d) => d,
        Err(err) => fail!("no default playback device: {err}"),
    };
    let client: IAudioClient = match device.Activate(CLSCTX_ALL, None) {
        Ok(c) => c,
        Err(err) => fail!("cannot open playback device: {err}"),
    };
    // AUTOCONVERTPCM lets the audio engine resample our float stream to the
    // device mix format, so any sample rate/channel count works.
    let init = client.Initialize(
        AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
        BUFFER_DURATION_100NS,
        0,
        &format,
        None,
    );
    if let Err(err) = init {
        fail!("cannot start the audio stream: {err}");
    }
    let buffer_frames = match client.GetBufferSize() {
        Ok(n) if n > 0 => n,
        Ok(_) => fail!("audio device returned a zero buffer"),
        Err(err) => fail!("cannot read the audio buffer size: {err}"),
    };
    let render: IAudioRenderClient = match client.GetService() {
        Ok(r) => r,
        Err(err) => fail!("cannot get the audio render client: {err}"),
    };
    if let Err(err) = client.Start() {
        fail!("cannot start audio playback: {err}");
    }
    if start_ms > 0 {
        let _ = seek_reader(&reader, start_ms);
    }

    let _ = ready.send(Ok(()));
    let _ = &mut format; // format stays alive for the stream lifetime.

    let result: Result<(), String> = (|| {
        while !stop.load(Ordering::Relaxed) {
            if control.is_paused() {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            let mut flags = 0u32;
            let mut timestamp = 0i64;
            let mut sample: Option<windows::Win32::Media::MediaFoundation::IMFSample> = None;
            reader
                .ReadSample(
                    AUDIO_STREAM_INDEX,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut timestamp),
                    Some(&mut sample),
                )
                .map_err(|err| format!("audio decode failed: {err}"))?;
            if flags & END_OF_STREAM_FLAG != 0 && sample.is_none() {
                // Loop the audio back to its start.
                let _ = seek_reader(&reader, 0);
                resampler.reset();
                continue;
            }
            let Some(sample) = sample else {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            };
            let buffer = sample
                .ConvertToContiguousBuffer()
                .map_err(|err| format!("audio buffer failed: {err}"))?;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            let mut len: u32 = 0;
            buffer
                .Lock(&mut ptr, None, Some(&mut len))
                .map_err(|err| format!("audio lock failed: {err}"))?;
            let copied: Result<Vec<u8>, String> = (|| {
                if ptr.is_null() {
                    return Ok(Vec::new());
                }
                let length = if len == 0 {
                    buffer.GetCurrentLength().unwrap_or(0) as usize
                } else {
                    len as usize
                };
                let slice = std::slice::from_raw_parts(ptr, length);
                // Media Foundation float PCM is interleaved little-endian f32.
                let mut samples: Vec<f32> = slice
                    .chunks_exact(4)
                    .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                    .collect();
                let volume = control.volume();
                if (volume - 1.0).abs() > 1e-3 {
                    for s in &mut samples {
                        *s *= volume;
                    }
                }
                // Follow the playback speed: 2x consumes samples twice as fast.
                let resampled = resampler.process(&samples, control.rate());
                let mut data = Vec::with_capacity(resampled.len() * 4);
                for s in resampled {
                    data.extend_from_slice(&s.to_le_bytes());
                }
                Ok(data)
            })();
            let unlock = buffer.Unlock();
            let data = copied?;
            unlock.map_err(|err| format!("audio unlock failed: {err}"))?;

            let bytes_per_frame = block_align as usize;
            let total_frames = data.len() / bytes_per_frame.max(1);
            if total_frames == 0 {
                continue;
            }
            let mut written_frames = 0usize;
            while written_frames < total_frames && !stop.load(Ordering::Relaxed) {
                if control.is_paused() {
                    break;
                }
                let padding = client
                    .GetCurrentPadding()
                    .map_err(|err| format!("audio padding failed: {err}"))?;
                let available = buffer_frames.saturating_sub(padding);
                if available == 0 {
                    std::thread::sleep(Duration::from_millis(4));
                    continue;
                }
                let frames = available.min((total_frames - written_frames) as u32);
                let dst = render
                    .GetBuffer(frames)
                    .map_err(|err| format!("audio device buffer failed: {err}"))?;
                let src = data.as_ptr().add(written_frames * bytes_per_frame);
                std::ptr::copy_nonoverlapping(src, dst, frames as usize * bytes_per_frame);
                render
                    .ReleaseBuffer(frames, 0)
                    .map_err(|err| format!("audio release failed: {err}"))?;
                written_frames += frames as usize;
            }
        }
        Ok(())
    })();
    let _ = client.Stop();
    result
}

/// Keeps the unused `PathBuf` import meaningful for future refactors.
#[allow(dead_code)]
fn _type_check(_p: PathBuf) {}
