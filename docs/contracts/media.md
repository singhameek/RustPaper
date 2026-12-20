# Contract: fe-video and fe-audio

You own `crates/fe-video/**` and `crates/fe-audio/**` only. Do not edit other files or run git.
Rust: `. "$HOME/.cargo/env"`; always `CARGO_BUILD_JOBS=1`; no workspace-wide builds or release builds. Sibling crates are being written concurrently; code against the contract below. Verify Linux: `cargo test -p fe-audio` and `cargo check -p fe-video`; Windows compile checks: `cargo check -p fe-audio --target x86_64-pc-windows-msvc` and `cargo check -p fe-video --target x86_64-pc-windows-msvc` (retry if too heavy / cache busy). No linking on Windows; report honestly what is not runtime-tested. You may add windows feature flags in your own Cargo.toml.

Shared fe-core API available to you: `fe_core::PlaybackControl` (Clone) with `is_paused()`, `is_stopped()`, `stop()`, `fps_cap() -> u32`, `set_*`; fields of PlaybackControl are private.

## fe-audio

`SPECTRUM_BINS = 128`, `pub type Spectrum = [f32; 128]`.
`AudioBus` (Clone, Default, Debug): thread-safe latest spectrum; `new()`, `publish(Spectrum)`, `snapshot() -> Spectrum`.
`spectrum_from_samples(samples: &[f32], sample_rate: u32) -> Spectrum`: pure Rust, Hann window + radix-2 FFT (use last power-of-two <= 4096 samples), 128 log-spaced bins 20 Hz..=min(20000, nyquist), normalized 0..=1, silence => zeros. No extra DSP crates.
`AudioError` (thiserror): UnsupportedPlatform, Device(String), Capture(String), Io(std::io::Error).
`LoopbackCapture`: `start(bus: AudioBus) -> Result<Self, AudioError>`; `stop(&mut self)`; `is_running() -> bool`; Drop stops. On Windows: real WASAPI loopback capture (IMMDeviceEnumerator -> default render endpoint -> IAudioClient shared mode with AUDCLNT_STREAMFLAGS_LOOPBACK -> IAudioCaptureClient -> capture thread converts mix format to mono f32 -> spectrum_from_samples -> bus.publish), COM MTA init on capture thread, clean stop with AtomicBool + join. On non-Windows: `start` returns Err(UnsupportedPlatform). Feature flags for Windows: Win32_System_Com, Win32_Media_Audio, Win32_Media_KernelStreaming, Win32_Foundation etc.
Tests (Linux): bus, silence, sine peak in expected log bin, amplitude scaling, no panics on short/empty input.

## fe-video

Public API:
- `VideoOptions { fps_cap: u32, looping: bool, muted: bool }` Default {60,true,true}.
- `ImageOptions { fps_cap: u32 }` Default {60}.
- `run_video_wallpaper(hwnd: isize, file: &Path, control: PlaybackControl, options: VideoOptions) -> Result<(), VideoError>`: blocks until `control.is_stopped()`, handles paused (sleep, don't advance), fps_cap.
- `run_image_wallpaper(hwnd: isize, file: &Path, control: PlaybackControl, options: ImageOptions) -> Result<(), VideoError>`: blocks until stopped.
- `VideoError` (thiserror): UnsupportedPlatform, Io, Decode(String), Gpu(String), Surface(String), InvalidInput(String).
Non-Windows: both runners return Err(UnsupportedPlatform). Keep fit math and pacing helpers pure and unit-tested.

Windows implementation: create wgpu 0.20 instance (DX12 backend), `unsafe { instance.create_surface_unsafe(SurfaceTargetUnsafe::from_hwnd(hwnd as *mut c_void, null_mut())) }`, request adapter/device/queue, configure surface (sRGB format, AutoVsync/Fifo), WGSL fullscreen textured-quad pipeline with alpha, cover-fit sampling. Static image: `image::open` -> RGBA -> texture. Video: Media Foundation `IMFSourceReader` (`MFCreateSourceReaderFromURL`, request RGB32/BGRA output, decode frames, read MF_SOURCE_READERF_ENDOFSTREAM -> seek to 0 / recreate reader for looping), hardware-accelerated decoder MFTs where Windows provides them, fix bottom-up stride, upload Bgra8UnormSrgb texture, pace on sample timestamps, handle pause/stop/fps cap, clean COM uninit and reader drop. Support mp4/webm/mov/m4v/avi/wmv via Media Foundation (return clear Decode error when codec missing). No unwrap in production paths. Handle surface Lost/Outdated by reconfiguring; clamp sizes. DXGI swapchain cannot target a layered window with alpha? Keep standard surface creation and return Surface error cleanly.
Tests: effective_fps/pacer clamping, cover UV math (no GPU needed). Do not claim runtime playback was verified; only compile checks are possible on Linux.
