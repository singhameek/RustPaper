//! Windows-only video, image, GIF and application-wallpaper runners.
//!
//! * Image: `image` decodes the file, wgpu presents it once and then idles.
//! * GIF: every frame is decoded once and paced by its frame delay (rate,
//!   pause, seek and looping are honoured).
//! * Video: Media Foundation's `IMFSourceReader` decodes to RGB32, frames are
//!   converted to RGBA and paced by their timestamps through
//!   [`crate::PlaybackTimeline`] (rate, seek, pause, looping, FPS cap). When
//!   `VideoOptions::muted` is false the audio stream is played separately.
//! * Application: a matched top-level window is captured with GDI and shown
//!   through the same presenter.
//!
//! All runners are called on the thread that owns the desktop host window, so
//! they pump that thread's Win32 message queue while they run.

use std::ffi::c_void;
use std::num::NonZeroIsize;
use std::path::Path;
use std::time::{Duration, Instant};

use fe_core::{GpuPreference, PlaybackControl};
use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle,
};
use windows::core::{GUID, HSTRING, PROPVARIANT};
use windows::Win32::Foundation::{BOOL, HWND, RECT};
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFMediaType, IMFSourceReader, MFCreateAttributes, MFCreateMediaType,
    MFCreateSourceReaderFromURL, MFMediaType_Video, MFShutdown, MFStartup, MFVideoFormat_RGB32,
    MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READER_ALL_STREAMS,
    MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
    MF_SOURCE_READER_FIRST_VIDEO_STREAM, MFSTARTUP_LITE, MF_VERSION,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetClientRect, MSG, PM_REMOVE, PeekMessageW, TranslateMessage, WM_QUIT,
};

use crate::app_capture::{self, WindowCapture};
use crate::apps::ApplicationOptions;
use crate::audio_player::VideoAudio;
use crate::apps::{is_gif_extension, WindowInfo};
use crate::gif::{advance_gif_position, load_gif};
use crate::presenter::{Presenter, RenderView};
use crate::timeline::{effective_rate, PlaybackTimeline};
use crate::{FramePacer, ImageOptions, VideoError, VideoOptions};

const VIDEO_STREAM_INDEX: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const END_OF_STREAM_FLAG: u32 = MF_SOURCE_READERF_ENDOFSTREAM.0 as u32;
const TYPE_CHANGED_FLAG: u32 = MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32;
/// Fallback frame duration (30 fps, in 100 ns units) for sources whose
/// timestamps are all zero or not monotonic.
const FALLBACK_FRAME_STEP_100NS: i64 = 333_333;

fn decode_err(context: &str, err: impl std::fmt::Display) -> VideoError {
    VideoError::Decode(format!("{context}: {err}"))
}

fn api_err(context: &str, err: windows::core::Error) -> VideoError {
    VideoError::Decode(format!("{context}: {err}"))
}

/// Drains the Win32 message queue of the calling thread (which owns the host
/// window). Returns true when a `WM_QUIT` message arrived.
fn pump_messages() -> bool {
    let mut msg = MSG::default();
    let mut quit = false;
    // SAFETY: standard message pump on the thread that owns the window.
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_QUIT {
                quit = true;
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    quit
}

/// Sleeps for `duration` while keeping the window's message queue pumped and
/// waking early when playback is stopped. Paused playback keeps pumping too.
fn sleep_pumped(control: &PlaybackControl, duration: Duration) -> bool {
    let deadline = Instant::now() + duration;
    loop {
        if pump_messages() {
            return false;
        }
        if control.is_stopped() {
            return false;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        let step = (deadline - now).min(Duration::from_millis(10));
        std::thread::sleep(step);
    }
}

/// RAII guard for per-thread COM initialisation.
struct ComGuard;

impl ComGuard {
    fn new() -> Result<Self, VideoError> {
        // SAFETY: balanced by CoUninitialize in Drop. S_FALSE (already
        // initialised) is a success for `windows::core::Result`.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(|err| VideoError::Gpu(format!("COM initialisation failed: {err}")))?;
        Ok(Self)
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

/// RAII guard for Media Foundation.
struct MfGuard;

impl MfGuard {
    fn new() -> Result<Self, VideoError> {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }
            .map_err(|err| api_err("Media Foundation start failed", err))?;
        Ok(Self)
    }
}

impl Drop for MfGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
        }
    }
}

fn query_client_size(hwnd: isize, fallback: (u32, u32)) -> (u32, u32) {
    if hwnd == 0 {
        return fallback;
    }
    let mut rect = RECT::default();
    let ok = unsafe { GetClientRect(HWND(hwnd as *mut c_void), &mut rect).is_ok() };
    if ok {
        let width = (rect.right - rect.left).max(0) as u32;
        let height = (rect.bottom - rect.top).max(0) as u32;
        if width > 0 && height > 0 {
            return (width, height);
        }
    }
    fallback
}

fn request_adapter(
    instance: &wgpu::Instance,
    surface: &wgpu::Surface<'static>,
    power: wgpu::PowerPreference,
    fallback: bool,
) -> Option<wgpu::Adapter> {
    let options = wgpu::RequestAdapterOptions {
        power_preference: power,
        compatible_surface: Some(surface),
        force_fallback_adapter: fallback,
    };
    pollster::block_on(instance.request_adapter(&options))
}

/// Creates the swap chain presenter, choosing the adapter from the GPU
/// preference and falling back through high-performance, low-power and
/// software (WARP) adapters. HDR output is requested when `control.hdr()` is
/// set and the surface supports the floating-point HDR format.
fn create_presenter(
    hwnd: isize,
    fallback_size: (u32, u32),
    control: &PlaybackControl,
) -> Result<Presenter, VideoError> {
    let gpu = control.gpu();
    let nonzero = NonZeroIsize::new(hwnd)
        .ok_or_else(|| VideoError::Surface("invalid host window handle".to_string()))?;
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::DX12,
        ..Default::default()
    });
    let surface = unsafe {
        instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: RawDisplayHandle::Windows(WindowsDisplayHandle::new()),
            raw_window_handle: RawWindowHandle::Win32(Win32WindowHandle::new(nonzero)),
        })
    }
    .map_err(|err| VideoError::Surface(err.to_string()))?;

    let high = wgpu::PowerPreference::HighPerformance;
    let low = wgpu::PowerPreference::LowPower;
    let adapter = match gpu {
        GpuPreference::Software => request_adapter(&instance, &surface, low, true)
            .or_else(|| request_adapter(&instance, &surface, high, false))
            .or_else(|| request_adapter(&instance, &surface, low, false)),
        GpuPreference::LowPower => request_adapter(&instance, &surface, low, false)
            .or_else(|| request_adapter(&instance, &surface, high, false))
            .or_else(|| request_adapter(&instance, &surface, low, true)),
        GpuPreference::HighPerformance | GpuPreference::Auto => {
            request_adapter(&instance, &surface, high, false)
                .or_else(|| request_adapter(&instance, &surface, low, false))
                .or_else(|| request_adapter(&instance, &surface, low, true))
        }
    }
    .ok_or_else(|| {
        VideoError::Gpu("no DX12 adapter can present to the desktop host window".to_string())
    })?;

    let size = query_client_size(hwnd, fallback_size);
    let (device, queue) = pollster::block_on(adapter.request_device(
        &wgpu::DeviceDescriptor {
            label: Some("rustpaper-video-device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
        },
        None,
    ))
    .map_err(|err| VideoError::Gpu(format!("GPU device request failed: {err}")))?;

    let presenter = Presenter::new(surface, &adapter, device, queue, size.0, size.1, control.hdr())?;
    if presenter.uses_hdr_surface() {
        log::info!("fe-video: presenting on the HDR floating-point surface");
    }
    Ok(presenter)
}

/// Presentation settings read from the shared playback control each frame.
fn view_from_control(control: &PlaybackControl) -> RenderView {
    RenderView {
        fit: control.fit(),
        align: control.alignment(),
        brightness: control.brightness(),
        saturation: control.saturation(),
        contrast: control.contrast(),
        hdr: control.hdr(),
        source_rect: control.source_rect(),
    }
}

/// Render one frame. Reconfigures and retries after a lost/outdated surface.
fn render_with_recovery(
    presenter: &mut Presenter,
    hwnd: isize,
    view: RenderView,
) -> Result<(), VideoError> {
    for _ in 0..4 {
        match presenter.render([0.0, 0.0, 0.0, 1.0], view) {
            Ok(()) => return Ok(()),
            Err(wgpu::SurfaceError::Lost) | Err(wgpu::SurfaceError::Outdated) => {
                let size = query_client_size(hwnd, presenter.size());
                presenter.reconfigure(size.0, size.1);
            }
            Err(wgpu::SurfaceError::Timeout) => return Ok(()),
            Err(wgpu::SurfaceError::OutOfMemory) => {
                return Err(VideoError::Gpu(
                    "presentation surface ran out of memory".to_string(),
                ));
            }
        }
    }
    Ok(())
}

/// Show a still image or animated GIF on the host window until `control`
/// stops the thread.
pub(crate) fn run_image(
    hwnd: isize,
    file: &Path,
    control: PlaybackControl,
    _options: ImageOptions,
) -> Result<(), VideoError> {
    if is_gif_extension(file) {
        return run_gif(hwnd, file, control);
    }
    let decoded = image::open(file)
        .map_err(|err| decode_err(&format!("image decode failed for {}", file.display()), err))?
        .to_rgba8();
    let (width, height) = decoded.dimensions();
    if width == 0 || height == 0 {
        return Err(VideoError::Decode("image has zero size".to_string()));
    }

    let mut presenter = create_presenter(hwnd, (width, height), &control)?;
    presenter.set_texture(width, height, decoded.as_raw())?;

    let mut needs_redraw = true;
    let mut was_paused = false;
    // A wallpaper that is already paused when it starts still paints one frame
    // so the monitor never stays blank while the frozen image waits.
    let mut painted_once = false;
    loop {
        if pump_messages() || control.is_stopped() {
            break;
        }
        if control.is_paused() && painted_once {
            if !was_paused {
                log::debug!("fe-video: image wallpaper paused");
                was_paused = true;
            }
            // Keep pumping while paused so the window stays responsive.
            if !sleep_pumped(&control, Duration::from_millis(30)) {
                break;
            }
            continue;
        }
        if was_paused {
            was_paused = false;
            needs_redraw = true;
        }

        let current = query_client_size(hwnd, presenter.size());
        if current != presenter.size() {
            presenter.reconfigure(current.0, current.1);
            needs_redraw = true;
        }
        if needs_redraw {
            render_with_recovery(&mut presenter, hwnd, view_from_control(&control))?;
            needs_redraw = false;
            painted_once = true;
        }
        if !sleep_pumped(&control, Duration::from_millis(25)) {
            break;
        }
    }
    Ok(())
}

/// Play an animated GIF with frame-delay pacing, rate, pause, seek and looping.
fn run_gif(hwnd: isize, file: &Path, control: PlaybackControl) -> Result<(), VideoError> {
    let clip = load_gif(file)?;
    let first = &clip.frames[0];
    let mut presenter = create_presenter(hwnd, (first.width, first.height), &control)?;

    let mut position_ms = 0u64;
    let mut last_index: Option<usize> = None;
    let mut last_tick = Instant::now();
    let mut pacer = FramePacer::new();
    let mut painted_once = false;
    let mut paused_at: Option<Instant> = None;

    loop {
        if pump_messages() || control.is_stopped() {
            break;
        }
        if let Some(seek_ms) = control.take_seek() {
            position_ms = if clip.total_ms > 0 {
                seek_ms % clip.total_ms
            } else {
                0
            };
            last_index = None;
            last_tick = Instant::now();
            paused_at = None;
        }
        if control.is_paused() && painted_once {
            if paused_at.is_none() {
                paused_at = Some(Instant::now());
            }
            last_tick = Instant::now();
            if !sleep_pumped(&control, Duration::from_millis(15)) {
                break;
            }
            continue;
        }
        if paused_at.take().is_some() {
            last_tick = Instant::now();
        }

        let now = Instant::now();
        let elapsed_ms = now.saturating_duration_since(last_tick).as_millis() as u64;
        if elapsed_ms > 0 {
            match advance_gif_position(
                position_ms,
                elapsed_ms,
                clip.total_ms,
                control.rate(),
                true,
            ) {
                Some(next) => position_ms = next,
                None => break,
            }
            last_tick = now;
        }

        let current = query_client_size(hwnd, presenter.size());
        if current != presenter.size() {
            presenter.reconfigure(current.0, current.1);
            last_index = None;
        }

        let index = clip.frame_at(position_ms).unwrap_or(0);
        if last_index != Some(index) || !painted_once {
            if let Some(frame) = clip.frames.get(index) {
                presenter.set_texture(frame.width, frame.height, &frame.rgba)?;
                render_with_recovery(&mut presenter, hwnd, view_from_control(&control))?;
                painted_once = true;
                last_index = Some(index);
            }
        }

        // Enforce the FPS cap (also sleeps between frame changes).
        if !pacer.wait(&control) {
            if control.is_stopped() {
                break;
            }
            // Paused: re-check at the top of the loop.
        }
    }
    Ok(())
}

/// Starts the optional video audio thread; failures are logged and ignored so
/// a file without audio still plays silently.
fn start_audio(
    file: &Path,
    control: &PlaybackControl,
    start_ms: u64,
    muted: bool,
) -> Option<VideoAudio> {
    match VideoAudio::start(file, control.clone(), start_ms, muted) {
        Ok(handle) => handle,
        Err(err) => {
            log::debug!("fe-video: audio not started for {}: {err}", file.display());
            None
        }
    }
}

struct VideoFrame {
    /// Presentation time relative to the first frame of the current pass.
    media_time: Duration,
    /// Tightly packed RGBA8 pixels, top-down.
    rgba: Vec<u8>,
}

enum ReadOutcome {
    Frame(VideoFrame),
    EndOfStream,
    Skipped,
}

/// Thin wrapper around `IMFSourceReader` that outputs RGBA frames.
struct VideoReader {
    reader: IMFSourceReader,
    width: u32,
    height: u32,
    /// Stride in bytes from one row to the next. Positive means top-down
    /// rows, negative means bottom-up rows (Media Foundation convention).
    stride: i32,
    first_timestamp: Option<i64>,
    last_timestamp: i64,
}

/// Reads width, height and stride from an RGB32 media type. A missing or
/// inconsistent stride falls back to a tightly packed top-down image, which is
/// what the Media Foundation video processor produces.
///
/// SAFETY: `media_type` must be a valid interface pointer.
unsafe fn media_type_dims(media_type: &IMFMediaType) -> windows::core::Result<(u32, u32, i32)> {
    let packed = media_type.GetUINT64(&MF_MT_FRAME_SIZE)?;
    let width = (packed >> 32) as u32;
    let height = (packed & 0xFFFF_FFFF) as u32;
    if width == 0 || height == 0 {
        return Err(windows::core::Error::from(windows::Win32::Foundation::E_FAIL));
    }
    let Some(min_stride_i64) = (width as i64).checked_mul(4) else {
        return Err(windows::core::Error::from(windows::Win32::Foundation::E_FAIL));
    };
    let min_stride = min_stride_i64 as i32;
    let mut stride = media_type
        .GetUINT32(&MF_MT_DEFAULT_STRIDE)
        .map(|raw| raw as i32)
        .unwrap_or(min_stride);
    if stride == 0 || stride.unsigned_abs() < min_stride.unsigned_abs() {
        stride = min_stride;
    }
    Ok((width, height, stride))
}

fn ensure_rgb32(media_type: &IMFMediaType) -> windows::core::Result<()> {
    // SAFETY: valid interface pointer owned by this reader.
    let subtype = unsafe { media_type.GetGUID(&MF_MT_SUBTYPE) }?;
    if subtype == MFVideoFormat_RGB32 {
        Ok(())
    } else {
        Err(windows::core::Error::from(windows::Win32::Foundation::E_FAIL))
    }
}

impl VideoReader {
    fn open(path: &Path) -> Result<Self, VideoError> {
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let url = HSTRING::from(canonical.to_string_lossy().as_ref());

        // Enable the source reader's video processor so codecs that output
        // YUV only can still deliver RGB32 frames, ask for hardware
        // transforms (decoders fall back to software when unavailable), and
        // enable advanced video processing where the driver supports it.
        let mut attributes: Option<IMFAttributes> = None;
        unsafe {
            MFCreateAttributes(&mut attributes, 3)
                .map_err(|err| api_err("could not create Media Foundation attributes", err))?;
            if let Some(attrs) = attributes.as_ref() {
                let _ = attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);
                let _ = attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);
                let _ = attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1);
            }
        }

        let reader = unsafe { MFCreateSourceReaderFromURL(&url, attributes.as_ref()) }
            .map_err(|err| decode_err(&format!("could not open {}", path.display()), err))?;

        let result: windows::core::Result<()> = (|| unsafe {
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, BOOL(0))?;
            reader.SetStreamSelection(VIDEO_STREAM_INDEX, BOOL(1))?;

            let wanted: IMFMediaType = MFCreateMediaType()?;
            wanted.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            wanted.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            reader.SetCurrentMediaType(VIDEO_STREAM_INDEX, None, &wanted)?;
            Ok(())
        })();

        let (width, height, stride) = match result {
            Ok(()) => match unsafe {
                reader
                    .GetCurrentMediaType(VIDEO_STREAM_INDEX)
                    .and_then(|actual| {
                        ensure_rgb32(&actual)?;
                        media_type_dims(&actual)
                    })
            } {
                Ok(values) => values,
                Err(err) => {
                    // The decoder refused RGB32 or produced something else
                    // (for example YUY2); refuse to draw misinterpreted bytes.
                    return Err(decode_err(
                        &format!(
                            "no decodable RGB32 video stream in {} (codec installed?)",
                            path.display()
                        ),
                        err,
                    ));
                }
            },
            Err(err) => {
                return Err(decode_err(
                    &format!(
                        "no decodable RGB32 video stream in {} (codec installed?)",
                        path.display()
                    ),
                    err,
                ));
            }
        };

        Ok(Self {
            reader,
            width,
            height,
            stride,
            first_timestamp: None,
            last_timestamp: i64::MIN,
        })
    }

    fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn refresh_media_type(&mut self) {
        let result = unsafe {
            self.reader.GetCurrentMediaType(VIDEO_STREAM_INDEX).and_then(|actual| {
                ensure_rgb32(&actual)?;
                media_type_dims(&actual)
            })
        };
        if let Ok((width, height, stride)) = result {
            self.width = width;
            self.height = height;
            self.stride = stride;
        }
    }

    /// Jumps the decoder to `position_ms`. The next frame read becomes media
    /// time zero so the playback timeline restarts at the seek target.
    fn seek(&mut self, position_ms: u64) -> Result<(), VideoError> {
        let ticks = (position_ms as i128 * 10_000).min(i64::MAX as i128) as i64;
        let position: PROPVARIANT = ticks.into();
        // SAFETY: GUID_NULL means "100 ns units"; PROPVARIANT holds the offset.
        let result: windows::core::Result<()> = unsafe {
            self.reader
                .SetCurrentPosition(&GUID::from_u128(0), &position)
        };
        self.first_timestamp = None;
        self.last_timestamp = i64::MIN;
        result.map_err(|err| decode_err("video seek failed", err))
    }

    fn read_next(&mut self) -> Result<ReadOutcome, VideoError> {
        let mut flags: u32 = 0;
        let mut timestamp: i64 = 0;
        let mut sample: Option<windows::Win32::Media::MediaFoundation::IMFSample> = None;
        unsafe {
            self.reader
                .ReadSample(
                    VIDEO_STREAM_INDEX,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut timestamp),
                    Some(&mut sample),
                )
                .map_err(|err| decode_err("video decode failed", err))?;
        }

        if flags & TYPE_CHANGED_FLAG != 0 {
            self.refresh_media_type();
        }
        if flags & END_OF_STREAM_FLAG != 0 && sample.is_none() {
            return Ok(ReadOutcome::EndOfStream);
        }
        let Some(sample) = sample else {
            return Ok(ReadOutcome::Skipped);
        };

        let width = self.width;
        let height = self.height;
        let stride = self.stride;
        let abs_stride = stride.unsigned_abs() as usize;
        let row_bytes = (width as usize).saturating_mul(4);
        if width == 0 || height == 0 || abs_stride < row_bytes {
            return Err(VideoError::Decode(
                "decoder returned an invalid frame size".to_string(),
            ));
        }
        let required = (height as usize - 1)
            .saturating_mul(abs_stride)
            .saturating_add(row_bytes);

        let buffer = unsafe { sample.ConvertToContiguousBuffer() }
            .map_err(|err| api_err("could not access decoded video buffer", err))?;
        let mut data_ptr: *mut u8 = std::ptr::null_mut();
        let mut current_len: u32 = 0;
        unsafe { buffer.Lock(&mut data_ptr, None, Some(&mut current_len)) }
            .map_err(|err| api_err("could not lock decoded video buffer", err))?;

        let copy_result: Result<Vec<u8>, VideoError> = (|| {
            if data_ptr.is_null() {
                return Err(VideoError::Decode(
                    "decoder returned an empty video buffer".to_string(),
                ));
            }
            let length = if current_len == 0 {
                (unsafe { buffer.GetCurrentLength().unwrap_or(0) }) as usize
            } else {
                current_len as usize
            };
            if length < required {
                return Err(VideoError::Decode(format!(
                    "decoded frame is too small: {length} bytes, need {required}"
                )));
            }
            let frame_bytes = row_bytes.saturating_mul(height as usize);
            let mut rgba = vec![0u8; frame_bytes];
            // Media Foundation: positive stride = top-down rows, negative =
            // bottom-up rows.
            let bottom_up = stride < 0;
            for y in 0..height as usize {
                let src_row_index = if bottom_up { height as usize - 1 - y } else { y };
                let src_row = unsafe { data_ptr.add(src_row_index * abs_stride) };
                let dst_row = &mut rgba[y * row_bytes..(y + 1) * row_bytes];
                for x in 0..width as usize {
                    // RGB32 is B, G, R, X in memory.
                    let src = unsafe { src_row.add(x * 4) };
                    let (b, g, r) = unsafe { (*src, *src.add(1), *src.add(2)) };
                    dst_row[x * 4] = r;
                    dst_row[x * 4 + 1] = g;
                    dst_row[x * 4 + 2] = b;
                    dst_row[x * 4 + 3] = 255;
                }
            }
            Ok(rgba)
        })();

        let unlock_result = unsafe { buffer.Unlock() };
        let rgba = copy_result?;
        unlock_result.map_err(|err| api_err("could not unlock decoded video buffer", err))?;

        // Normalise timestamps so the first frame defines media time zero and
        // broken/duplicate timestamps still advance smoothly.
        let raw_ts = timestamp.max(0);
        let effective_ts = match self.first_timestamp {
            None => {
                self.first_timestamp = Some(raw_ts);
                raw_ts
            }
            Some(_) => {
                if raw_ts > self.last_timestamp {
                    raw_ts
                } else {
                    self.last_timestamp.saturating_add(FALLBACK_FRAME_STEP_100NS)
                }
            }
        };
        self.last_timestamp = effective_ts;
        let delta_100ns = (effective_ts - self.first_timestamp.unwrap_or(effective_ts)).max(0) as u64;
        let media_time = Duration::from_nanos(delta_100ns.saturating_mul(100));

        Ok(ReadOutcome::Frame(VideoFrame { media_time, rgba }))
    }
}

/// Clip wrapper behind [`crate::media::VideoClip`]: keeps COM/Media
/// Foundation alive for the lifetime of the reader and steps frames forward
/// with the existing [`VideoReader`].
pub(crate) struct VideoClipInner {
    _com: ComGuard,
    _mf: MfGuard,
    reader: VideoReader,
    /// Media time (ms) at which the current reader stream starts.
    base_ms: u64,
    /// Look-ahead frame read from the reader but not yet consumed.
    pending: Option<VideoFrame>,
    /// Last consumed frame.
    current: Option<VideoFrame>,
    last_target_ms: Option<u64>,
}

impl VideoClipInner {
    pub(crate) fn open(path: &Path) -> Result<Self, VideoError> {
        if !path.is_file() {
            return Err(VideoError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("video file not found: {}", path.display()),
            )));
        }
        let com = ComGuard::new()?;
        let mf = MfGuard::new()?;
        let reader = VideoReader::open(path)?;
        Ok(Self {
            _com: com,
            _mf: mf,
            reader,
            base_ms: 0,
            pending: None,
            current: None,
            last_target_ms: None,
        })
    }

    pub(crate) fn dimensions(&self) -> (u32, u32) {
        self.reader.dimensions()
    }

    /// Frame at `time_ms`; jumps seek, sequential reads step the reader.
    pub(crate) fn frame_at(
        &mut self,
        time_ms: u64,
    ) -> Result<Option<crate::media::VideoFrame>, VideoError> {
        // First call or a backwards/far jump: seek. Media Foundation seeks to
        // the keyframe before the target and the reader restarts media time at
        // zero from there.
        if self
            .last_target_ms
            .map_or(true, |last| time_ms < last || time_ms.saturating_sub(last) > 2_000)
        {
            self.reader.seek(time_ms)?;
            self.base_ms = time_ms;
            self.pending = None;
            self.current = None;
        }
        self.last_target_ms = Some(time_ms);
        loop {
            if self.pending.is_none() {
                match self.reader.read_next()? {
                    ReadOutcome::Frame(frame) => self.pending = Some(frame),
                    ReadOutcome::EndOfStream => break,
                    ReadOutcome::Skipped => continue,
                }
            }
            let Some(next) = self.pending.as_ref() else { break };
            let next_ms = self
                .base_ms
                .saturating_add(next.media_time.as_millis().min(u64::MAX as u128) as u64);
            if next_ms > time_ms && self.current.is_some() {
                break;
            }
            let Some(frame) = self.pending.take() else { break };
            self.current = Some(frame);
            if next_ms > time_ms {
                // Consumed the first frame at/after the target; read one frame
                // ahead so later sequential calls advance without seeking.
                match self.reader.read_next()? {
                    ReadOutcome::Frame(frame) => self.pending = Some(frame),
                    ReadOutcome::EndOfStream | ReadOutcome::Skipped => {}
                }
                break;
            }
        }
        let (width, height) = self.reader.dimensions();
        Ok(self.current.as_ref().map(|frame| crate::media::VideoFrame {
            width,
            height,
            rgba: frame.rgba.clone(),
        }))
    }
}

/// Play a video file in a loop on the host window until `control` stops it.
pub(crate) fn run_video(
    hwnd: isize,
    file: &Path,
    control: PlaybackControl,
    options: VideoOptions,
) -> Result<(), VideoError> {
    if !file.is_file() {
        return Err(VideoError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("video file not found: {}", file.display()),
        )));
    }

    let _com = ComGuard::new()?;
    let _mf = MfGuard::new()?;

    let mut reader = VideoReader::open(file)?;
    let mut presenter = create_presenter(hwnd, (1280, 720), &control)?;
    log::info!(
        "fe-video: playing {} ({}x{})",
        file.display(),
        reader.width,
        reader.height
    );

    let mut pending: Option<VideoFrame> = None;
    let mut timeline = PlaybackTimeline::new();
    let mut pacer = FramePacer::new();
    let mut paused_at: Option<Instant> = None;
    let mut last_rate = effective_rate(control.rate());
    let mut painted_once = false;
    // Video sound is optional: only when the caller did not mute the video.
    let mut audio: Option<VideoAudio> = start_audio(file, &control, 0, options.muted);

    'outer: loop {
        if pump_messages() || control.is_stopped() {
            break;
        }
        // Seeking works while playing and while paused; restarts audio too.
        if let Some(seek_ms) = control.take_seek() {
            if let Err(err) = reader.seek(seek_ms) {
                log::warn!("fe-video: seek to {seek_ms} ms failed: {err}");
            }
            pending = None;
            timeline.clear();
            paused_at = None;
            pacer.reset();
            last_rate = effective_rate(control.rate());
            audio = start_audio(file, &control, seek_ms, options.muted);
            continue;
        }
        if control.is_paused() && painted_once {
            if paused_at.is_none() {
                paused_at = Some(Instant::now());
            }
            // Keep pumping while paused so the window stays responsive.
            if !sleep_pumped(&control, Duration::from_millis(10)) {
                break;
            }
            continue;
        }
        if let Some(paused) = paused_at.take() {
            timeline.shift_pause(paused.elapsed());
        }

        // A speed change rebases the timeline at the pending frame so the
        // stream continues from where it is at the new speed.
        let rate = effective_rate(control.rate());
        if (rate - last_rate).abs() > 1e-3 {
            let media_now = pending
                .as_ref()
                .map(|frame| frame.media_time)
                .unwrap_or(Duration::ZERO);
            timeline.rebase(Instant::now(), media_now);
            last_rate = rate;
        }

        if pending.is_none() {
            match reader.read_next()? {
                ReadOutcome::Frame(frame) => {
                    pending = Some(frame);
                }
                ReadOutcome::EndOfStream => {
                    if options.looping {
                        reader = VideoReader::open(file)?;
                        pending = None;
                        timeline.clear();
                        paused_at = None;
                        pacer.reset();
                        last_rate = effective_rate(control.rate());
                        audio = start_audio(file, &control, 0, options.muted);
                        continue;
                    }
                    break;
                }
                ReadOutcome::Skipped => {
                    if !sleep_pumped(&control, Duration::from_millis(1)) {
                        break;
                    }
                    continue;
                }
            }
        }

        let Some(media_time) = pending.as_ref().map(|frame| frame.media_time) else {
            continue;
        };

        // The very first frame bypasses pacing and pause so a wallpaper that
        // starts paused is still visible (frozen) instead of blank.
        let show_first = !painted_once && control.is_paused();
        if !show_first {
            if !timeline.is_started() {
                timeline.start(Instant::now(), media_time);
            }
            // Hold the pending frame until its presentation time. Pauses shift
            // the timeline so playback resumes exactly where it stopped.
            loop {
                if pump_messages() || control.is_stopped() {
                    break 'outer;
                }
                if let Some(seek_ms) = control.take_seek() {
                    // Re-issue the request for the outer loop (which resets
                    // the reader, timeline and audio) and stop waiting here.
                    control.request_seek(seek_ms);
                    paused_at = None;
                    continue 'outer;
                }
                if control.is_paused() {
                    if paused_at.is_none() {
                        paused_at = Some(Instant::now());
                    }
                    std::thread::sleep(Duration::from_millis(8));
                    continue;
                }
                if let Some(paused) = paused_at.take() {
                    timeline.shift_pause(paused.elapsed());
                }
                let rate = effective_rate(control.rate());
                if (rate - last_rate).abs() > 1e-3 {
                    timeline.rebase(Instant::now(), media_time);
                    last_rate = rate;
                }
                let now = Instant::now();
                let deadline = timeline.deadline(media_time, rate, now);
                if now >= deadline {
                    break;
                }
                let remaining = deadline - now;
                if remaining > Duration::from_millis(3) {
                    std::thread::sleep(Duration::from_millis(2));
                } else {
                    std::thread::sleep(remaining);
                }
            }

            // Enforce the per-monitor FPS cap. If this returns false because of
            // a pause or stop, keep the pending frame for the next iteration.
            if !pacer.wait(&control) {
                if control.is_stopped() {
                    break;
                }
                continue 'outer;
            }
            if pump_messages() {
                break;
            }
        }

        let Some(frame) = pending.take() else {
            continue;
        };
        let current = query_client_size(hwnd, presenter.size());
        if current != presenter.size() {
            presenter.reconfigure(current.0, current.1);
        }
        let (width, height) = reader.dimensions();
        presenter.set_texture(width, height, &frame.rgba)?;
        render_with_recovery(&mut presenter, hwnd, view_from_control(&control))?;
        painted_once = true;
    }

    // Stops (and joins) the audio thread before the COM/MF guards release.
    if let Some(mut audio) = audio.take() {
        audio.stop();
    }
    Ok(())
}

/// Mirror a running application window on the host window.
pub(crate) fn run_application(
    hwnd: isize,
    control: PlaybackControl,
    options: ApplicationOptions,
) -> Result<(), VideoError> {
    let Some(capture) = WindowCapture::open(&options)? else {
        return Err(VideoError::Decode(
            "no running window matches the application wallpaper target".to_string(),
        ));
    };
    let mut presenter = create_presenter(hwnd, (1280, 720), &control)?;
    let mut pacer = FramePacer::new();
    let mut painted_once = false;
    let mut black_painted = false;

    loop {
        if pump_messages() || control.is_stopped() {
            break;
        }
        if !capture.is_alive() {
            log::info!("fe-video: application window closed; stopping capture");
            break;
        }
        if control.is_paused() && painted_once {
            if !sleep_pumped(&control, Duration::from_millis(30)) {
                break;
            }
            continue;
        }
        if capture.is_minimized() {
            // Minimized windows cannot be captured; keep the last frame while
            // they are hidden.
            if !painted_once && !black_painted {
                black_painted = true;
                if presenter.set_texture(1, 1, &[0, 0, 0, 255]).is_ok() {
                    render_with_recovery(&mut presenter, hwnd, view_from_control(&control))?;
                }
            }
            if !sleep_pumped(&control, Duration::from_millis(50)) {
                break;
            }
            continue;
        }
        match capture.capture() {
            Ok((width, height, rgba)) => {
                let current = query_client_size(hwnd, presenter.size());
                if current != presenter.size() {
                    presenter.reconfigure(current.0, current.1);
                }
                presenter.set_texture(width, height, &rgba)?;
                render_with_recovery(&mut presenter, hwnd, view_from_control(&control))?;
                painted_once = true;
            }
            Err(err) => {
                log::debug!("fe-video: application capture skipped a frame: {err}");
            }
        }
        if !pacer.wait(&control) && control.is_stopped() {
            break;
        }
    }
    Ok(())
}

/// Lists visible top-level windows for application wallpapers.
pub(crate) fn list_windows() -> Vec<WindowInfo> {
    app_capture::list_windows()
}
