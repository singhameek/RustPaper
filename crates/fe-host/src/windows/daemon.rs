//! Wallpaper host daemon: single-instance liveness, config watching, pause
//! rules, monitor workers and engine lifecycle.
//!
//! Threading model
//! ---------------
//! * The daemon thread waits on a named reload event (or a short timeout),
//!   reloads the config/library, probes pause rules and pushes the desired
//!   wallpaper, pause flag and FPS cap into one [`MonitorShared`] per monitor.
//! * Each monitor has one worker thread. The worker creates the desktop host
//!   window and runs the wallpaper engine **on that same thread**, so the
//!   window is always pumped and its wgpu surface is used from the thread
//!   that owns it. While an engine runs, a small controller thread watches the
//!   shared state and the host window; it stops the engine's
//!   [`PlaybackControl`] when the assignment changes, the daemon shuts down or
//!   the window is lost. Pause and FPS cap are propagated through the same
//!   control, which every engine polls.
//! * Liveness uses a per-config named mutex and reload event. The operating
//!   system closes both when the daemon process exits (even on a crash), so a
//!   dead daemon can never look alive.

use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use fe_audio::{AudioBus, AudioCaptureConfig, CaptureHandle};
use fe_core::{Config, Library, LibraryEntry, MonitorInfo, PlaybackControl, WallpaperType};
use fe_scene::{run_scene_wallpaper, SceneOptions};
use fe_video::{
    run_application_wallpaper, run_image_wallpaper, run_video_wallpaper, ApplicationOptions,
    ImageOptions, VideoOptions,
};
use fe_web::{run_web_wallpaper, WebOptions};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    BOOL, CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, SetLastError, WAIT_OBJECT_0, WIN32_ERROR,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, OpenEventW, OpenMutexW, SetEvent, WaitForSingleObject,
    EVENT_MODIFY_STATE, SYNCHRONIZATION_ACCESS_RIGHTS,
};

/// `SYNCHRONIZE` (0x00100000): the access right needed to wait on or probe a
/// kernel object. The windows crate only exposes it as a file access right.
const SYNCHRONIZE: SYNCHRONIZATION_ACCESS_RIGHTS = SYNCHRONIZATION_ACCESS_RIGHTS(0x0010_0000);

use super::desktop::{DesktopCheck, DesktopWindow};
use super::probes;
use crate::effective::{effective_state, playback_settings, PlaybackSettings};
use crate::resolve;
use crate::retry::{stable_hash_hex, EngineBackoff};
use crate::{HostError, PauseInput};

/// How often the daemon re-evaluates pause rules and pushes state to workers.
/// It wakes earlier when the UI signals the reload event.
const TICK: Duration = Duration::from_millis(250);
/// How often the daemon rescans the library for imported or removed folders.
const LIBRARY_REFRESH: Duration = Duration::from_secs(2);
/// How often the monitor layout is re-enumerated.
const MONITOR_REFRESH: Duration = Duration::from_secs(2);
/// Worker idle poll interval.
const WORKER_POLL: Duration = Duration::from_millis(100);
/// Controller poll interval while an engine runs.
const CONTROLLER_POLL: Duration = Duration::from_millis(40);
/// How often a running engine verifies that its host window still exists.
const DESKTOP_RECHECK: Duration = Duration::from_secs(2);

// ---------------------------------------------------------------------------
// Kernel objects: liveness and reload signalling
// ---------------------------------------------------------------------------

fn to_wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Stable key for a config path: absolute, symlink-resolved where possible
/// and lower-cased (Windows paths are case-insensitive).
fn config_key(config_path: &Path) -> String {
    let absolute = if config_path.is_absolute() {
        config_path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|dir| dir.join(config_path))
            .unwrap_or_else(|_| config_path.to_path_buf())
    };
    let resolved = std::fs::canonicalize(&absolute).unwrap_or_else(|_| {
        // The file may not exist yet; resolve the parent folder instead.
        match (absolute.parent(), absolute.file_name()) {
            (Some(parent), Some(name)) if !parent.as_os_str().is_empty() => {
                std::fs::canonicalize(parent)
                    .map(|dir| dir.join(name))
                    .unwrap_or_else(|_| absolute.clone())
            }
            _ => absolute.clone(),
        }
    });
    let mut text = resolved.to_string_lossy().replace('/', "\\");
    text.make_ascii_lowercase();
    text
}

/// Names of the kernel mutex (liveness) and reload event for `config_path`.
fn object_names(config_path: &Path) -> (String, String) {
    let suffix = stable_hash_hex(&config_key(config_path));
    (
        format!("Local\\RustPaperHostMutex-{suffix}"),
        format!("Local\\RustPaperHostReload-{suffix}"),
    )
}

/// Owns the daemon's kernel objects for as long as the daemon runs.
struct HostGuard {
    mutex: HANDLE,
    event: HANDLE,
}

impl Drop for HostGuard {
    fn drop(&mut self) {
        // SAFETY: both handles were created by this process and are closed once.
        unsafe {
            let _ = CloseHandle(self.event);
            let _ = CloseHandle(self.mutex);
        }
    }
}

fn acquire_guard(config_path: &Path) -> Result<HostGuard, HostError> {
    let (mutex_name, event_name) = object_names(config_path);
    let mutex_wide = to_wide(&mutex_name);
    let event_wide = to_wide(&event_name);
    // SAFETY: wide strings are null-terminated and outlive the calls.
    unsafe {
        SetLastError(WIN32_ERROR(0));
        let mutex = CreateMutexW(None, BOOL(0), PCWSTR(mutex_wide.as_ptr()))
            .map_err(|e| HostError::Platform(format!("could not create host mutex: {e}")))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(mutex);
            return Err(HostError::Platform(format!(
                "another RustPaper host is already running for {}",
                config_path.display()
            )));
        }
        let event = match CreateEventW(None, BOOL(0), BOOL(0), PCWSTR(event_wide.as_ptr())) {
            Ok(handle) => handle,
            Err(e) => {
                let _ = CloseHandle(mutex);
                return Err(HostError::Platform(format!(
                    "could not create host reload event: {e}"
                )));
            }
        };
        Ok(HostGuard { mutex, event })
    }
}

/// True when a daemon currently owns the liveness mutex for `config_path`.
pub fn is_running(config_path: &Path) -> bool {
    let (mutex_name, _) = object_names(config_path);
    let wide = to_wide(&mutex_name);
    // SAFETY: wide string is null-terminated; the returned handle is closed.
    unsafe {
        match OpenMutexW(SYNCHRONIZE, BOOL(0), PCWSTR(wide.as_ptr())) {
            Ok(handle) => {
                let _ = CloseHandle(handle);
                true
            }
            Err(_) => false,
        }
    }
}

/// Wakes a running daemon for `config_path`. Returns false when none is alive.
pub fn request_reload(config_path: &Path) -> bool {
    if !is_running(config_path) {
        return false;
    }
    let (_, event_name) = object_names(config_path);
    let wide = to_wide(&event_name);
    // SAFETY: wide string is null-terminated; the event handle is closed.
    unsafe {
        if let Ok(handle) = OpenEventW(EVENT_MODIFY_STATE, BOOL(0), PCWSTR(wide.as_ptr())) {
            let _ = SetEvent(handle);
            let _ = CloseHandle(handle);
        }
    }
    // The daemon is alive even if the wake-up could not be signalled: it polls
    // the config on its own timer and rescans the library periodically.
    true
}

// ---------------------------------------------------------------------------
// Shared state
// ---------------------------------------------------------------------------

/// What a monitor should show right now: a wallpaper id and, in span mode,
/// the monitor's normalized slice of the virtual desktop.
#[derive(Debug, Clone, PartialEq)]
struct Desired {
    wallpaper_id: String,
    source_rect: Option<[f32; 4]>,
}

impl Desired {
    /// Key compared by the controller and the retry backoff: a changed
    /// wallpaper id or span crop restarts the engine immediately.
    fn key(&self) -> String {
        match self.source_rect {
            Some(rect) => format!(
                "{}|{:.4},{:.4},{:.4},{:.4}",
                self.wallpaper_id, rect[0], rect[1], rect[2], rect[3]
            ),
            None => format!("{}|full", self.wallpaper_id),
        }
    }
}

/// State shared between the daemon loop, one monitor worker and its
/// controller thread.
struct MonitorShared {
    desired: Mutex<Option<Desired>>,
    paused: AtomicBool,
    fps_cap: AtomicU32,
    /// The monitor worker's desktop host window handle, or 0 when no window
    /// exists. Passed to the fullscreen probe so it can ignore our own window.
    hwnd: AtomicIsize,
    /// Bumped by the daemon whenever a library rescan sees different content,
    /// so a running engine reloads its wallpaper instead of using stale files.
    library_generation: AtomicU64,
    stop: AtomicBool,
    /// Fit, brightness, GPU preference, reduced motion, speed, volume and the
    /// span source rect pushed into the running engine's `PlaybackControl`.
    settings: Mutex<PlaybackSettings>,
}

impl MonitorShared {
    fn new(fps_cap: u32, library_generation: u64, settings: PlaybackSettings) -> Self {
        Self {
            desired: Mutex::new(None),
            paused: AtomicBool::new(false),
            fps_cap: AtomicU32::new(fps_cap.clamp(1, 240)),
            hwnd: AtomicIsize::new(0),
            library_generation: AtomicU64::new(library_generation),
            stop: AtomicBool::new(false),
            settings: Mutex::new(settings),
        }
    }

    fn desired(&self) -> Option<Desired> {
        self.desired.lock().ok().and_then(|guard| guard.clone())
    }

    fn desired_key(&self) -> Option<String> {
        self.desired().map(|desired| desired.key())
    }

    fn set_desired(&self, desired: Option<Desired>) {
        if let Ok(mut guard) = self.desired.lock() {
            *guard = desired;
        }
    }

    fn settings(&self) -> PlaybackSettings {
        self.settings
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_else(|_| playback_settings(&Config::default(), None, None))
    }

    fn set_settings(&self, settings: PlaybackSettings) {
        if let Ok(mut guard) = self.settings.lock() {
            *guard = settings;
        }
    }
}

/// Mirrors the pushed settings into an engine's [`PlaybackControl`].
fn apply_settings(control: &PlaybackControl, settings: &PlaybackSettings) {
    control.set_fit(settings.fit);
    control.set_brightness(settings.brightness);
    control.set_alignment(settings.align_x, settings.align_y);
    control.set_saturation(settings.saturation);
    control.set_contrast(settings.contrast);
    control.set_hdr(settings.hdr);
    control.set_gpu(settings.gpu);
    control.set_reduced_motion(settings.reduced_motion);
    control.set_rate(settings.rate);
    control.set_volume(settings.volume);
    let rect = settings.source_rect;
    control.set_source_rect(rect[0], rect[1], rect[2], rect[3]);
}

/// Set by the controller when the host window was lost while an engine ran.
#[derive(Default)]
struct ControllerState {
    invalid: AtomicBool,
    /// Set when the library changed while the engine ran: restart at once with
    /// the fresh library entry (no failure backoff).
    stale: AtomicBool,
}

struct MonitorWorker {
    monitor: MonitorInfo,
    shared: Arc<MonitorShared>,
    handle: Option<JoinHandle<()>>,
}

// ---------------------------------------------------------------------------
// Engine dispatch
// ---------------------------------------------------------------------------

/// Runs one wallpaper engine on the calling thread. Blocks until `control` is
/// stopped or the engine fails.
fn run_engine(
    entry: &LibraryEntry,
    hwnd: isize,
    control: PlaybackControl,
    audio: &AudioBus,
    fps: u32,
    video_muted: bool,
) -> Result<(), String> {
    let kind = entry.wallpaper_type.clone();
    let folder = entry.folder.clone();
    let user_properties: BTreeMap<String, serde_json::Value> = entry.project.general.properties.clone();
    let fps = fps.clamp(10, 240);
    let id = entry.id.clone();
    let content = || {
        entry
            .content_file
            .clone()
            .ok_or_else(|| "wallpaper has no usable content file".to_string())
    };
    let result: Result<(), String> = match kind {
        WallpaperType::Video => {
            let content = content()?;
            run_video_wallpaper(
                hwnd,
                &content,
                control,
                VideoOptions {
                    fps_cap: fps,
                    looping: true,
                    muted: video_muted,
                },
            )
            .map_err(|e| e.to_string())
        }
        WallpaperType::Image => {
            let content = content()?;
            run_image_wallpaper(hwnd, &content, control, ImageOptions { fps_cap: fps })
                .map_err(|e| e.to_string())
        }
        WallpaperType::Web => {
            let content = content()?;
            run_web_wallpaper(
                hwnd,
                &folder,
                &content,
                control,
                Some(audio.clone()),
                WebOptions {
                    fps_cap: fps,
                    audio_enabled: true,
                    user_properties,
                },
            )
            .map_err(|e| e.to_string())
        }
        WallpaperType::Scene => {
            let content = content()?;
            run_scene_wallpaper(
                hwnd,
                &content,
                control,
                Some(audio.clone()),
                SceneOptions {
                    fps_cap: fps,
                    audio_enabled: true,
                },
            )
            .map_err(|e| e.to_string())
        }
        WallpaperType::Application => {
            let Some(target) = entry.project.application.as_ref() else {
                return Err("application wallpaper has no target window".to_string());
            };
            let process = target
                .process
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(str::to_string);
            let title_contains = target
                .title_contains
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string);
            if process.is_none() && title_contains.is_none() {
                return Err("application wallpaper has no target window".to_string());
            }
            run_application_wallpaper(
                hwnd,
                control,
                ApplicationOptions {
                    fps_cap: fps,
                    process,
                    title_contains,
                },
            )
            .map_err(|e| e.to_string())
        }
        WallpaperType::Unknown(kind) => {
            if kind.is_empty() {
                Err("wallpaper has no type".into())
            } else {
                Err(format!("unsupported wallpaper type '{kind}'"))
            }
        }
    };
    if result.is_ok() {
        log::debug!("engine for '{id}' returned");
    }
    result
}

/// Controller thread: mirrors shared pause/FPS state into the engine's
/// `PlaybackControl` and stops the engine when the assignment changes, the
/// library changes, the daemon shuts down or the host window disappears. It
/// never touches the window except through the read-only [`DesktopCheck`]
/// queries.
fn controller_main(
    shared: Arc<MonitorShared>,
    control: PlaybackControl,
    check: DesktopCheck,
    desired_key: String,
    generation: u64,
    state: Arc<ControllerState>,
) {
    let mut last_check = Instant::now();
    loop {
        // The worker sets `stopped` once the engine returned; the daemon sets
        // `shared.stop` on shutdown.
        if control.is_stopped() {
            break;
        }
        if shared.stop.load(Ordering::Acquire) {
            control.set_stopped(true);
            control.set_paused(true);
            break;
        }

        control.set_paused(shared.paused.load(Ordering::Relaxed));
        let fps = shared.fps_cap.load(Ordering::Relaxed).clamp(10, 240);
        if control.fps_cap() != fps {
            control.set_fps_cap(fps);
        }
        // Mirror fit/brightness/GPU/reduced-motion/speed/volume/span crop so
        // config changes reach the running engine without a restart.
        apply_settings(&control, &shared.settings());

        if shared.desired_key().as_deref() != Some(desired_key.as_str()) {
            control.set_stopped(true);
            break;
        }

        if shared.library_generation.load(Ordering::Relaxed) != generation {
            state.stale.store(true, Ordering::Release);
            control.set_stopped(true);
            break;
        }

        if last_check.elapsed() >= DESKTOP_RECHECK {
            last_check = Instant::now();
            if !check.alive() {
                state.invalid.store(true, Ordering::Release);
                control.set_stopped(true);
                break;
            }
        }

        std::thread::sleep(CONTROLLER_POLL);
    }
}

fn sleep_interruptible(shared: &MonitorShared, duration: Duration) {
    let deadline = Instant::now() + duration;
    loop {
        if shared.stop.load(Ordering::Acquire) {
            return;
        }
        let now = Instant::now();
        if now >= deadline {
            return;
        }
        std::thread::sleep((deadline - now).min(Duration::from_millis(50)));
    }
}

fn worker_main(
    monitor: MonitorInfo,
    shared: Arc<MonitorShared>,
    library: Arc<Mutex<Library>>,
    audio: AudioBus,
) {
    // Physical-pixel coordinates for CreateWindowExW on this thread.
    let _dpi = super::ThreadDpiScope::enter();
    log::info!(
        "worker starting for {} ({}) {}x{}{}",
        monitor.name,
        monitor.id,
        monitor.width,
        monitor.height,
        if monitor.is_primary { " primary" } else { "" }
    );

    let mut desktop: Option<DesktopWindow> = None;
    let mut backoff = EngineBackoff::new();
    // Last logged (wallpaper id, message) so a missing or invalid wallpaper is
    // reported once instead of on every retry.
    let mut last_problem: Option<(String, String)> = None;

    'outer: while !shared.stop.load(Ordering::Acquire) {
        // (Re)create the host window when it is missing, destroyed or no
        // longer attached to the desktop parent it was created for.
        let needs_window = match &desktop {
            Some(window) => !window.is_valid() || !window.parent_is_current(),
            None => true,
        };
        if needs_window {
            if desktop.is_some() {
                // Clear the published handle before the old window is dropped
                // so the daemon's fullscreen probe never reads a dead HWND.
                shared.hwnd.store(0, Ordering::Release);
                desktop = None;
                log::info!(
                    "desktop host for {} was lost (Explorer restart?); rebuilding",
                    monitor.id
                );
            }
            match DesktopWindow::create(&monitor) {
                Ok(window) => {
                    log::info!("host window for {} ready ({:?})", monitor.id, window.mode());
                    // Publish the handle for the daemon's fullscreen probe. The
                    // worker is the only writer; 0 means "no window".
                    shared.hwnd.store(window.hwnd(), Ordering::Release);
                    desktop = Some(window);
                    last_problem = None;
                }
                Err(err) => {
                    log::warn!("could not create desktop host for {}: {err}", monitor.id);
                    sleep_interruptible(&shared, Duration::from_millis(800));
                    continue;
                }
            }
        }
        let Some(window) = desktop.as_ref() else {
            continue;
        };

        let Some(desired) = shared.desired() else {
            // Nothing assigned: idle, but keep the window pumped and alive.
            if super::pump_thread_messages() {
                break;
            }
            sleep_interruptible(&shared, WORKER_POLL);
            continue;
        };
        let id = desired.wallpaper_id.clone();
        // The retry key includes the span crop: changing only the crop (for
        // example after a monitor moves) restarts the engine immediately.
        let key = desired.key();

        let now = Instant::now();
        if !backoff.ready(&key, now) {
            if super::pump_thread_messages() {
                break;
            }
            let wait = backoff.wait_for(Instant::now()).unwrap_or(WORKER_POLL);
            sleep_interruptible(&shared, wait.min(WORKER_POLL));
            continue;
        }

        let report_problem = |last_problem: &mut Option<(String, String)>, message: &str| {
            let already = last_problem
                .as_ref()
                .map(|(problem_id, text)| problem_id == &id && text == message)
                .unwrap_or(false);
            if !already {
                log::warn!("wallpaper '{id}' on {}: {message}", monitor.id);
                *last_problem = Some((id.clone(), message.to_string()));
            }
        };

        let entry = library
            .lock()
            .ok()
            .and_then(|library| library.find(&id).cloned());
        let entry = match entry {
            Some(entry) => entry,
            None => {
                report_problem(&mut last_problem, "not found in the library");
                backoff.ended(Duration::ZERO, Instant::now());
                continue;
            }
        };
        if !entry.valid || !entry.wallpaper_type.is_supported() {
            report_problem(&mut last_problem, "the wallpaper is invalid or unsupported");
            backoff.ended(Duration::ZERO, Instant::now());
            continue;
        }
        // Application wallpapers name a target window instead of a content file.
        if entry.wallpaper_type != WallpaperType::Application && entry.content_file.is_none() {
            report_problem(&mut last_problem, "no usable content file");
            backoff.ended(Duration::ZERO, Instant::now());
            continue;
        }
        if entry.wallpaper_type == WallpaperType::Application
            && entry
                .project
                .application
                .as_ref()
                .map(|target| !target.is_valid())
                .unwrap_or(true)
        {
            report_problem(&mut last_problem, "no target window for the application wallpaper");
            backoff.ended(Duration::ZERO, Instant::now());
            continue;
        }

        // The window may have died between the check above and starting the
        // engine; re-check cheaply so wgpu never sees a dead HWND.
        if !window.is_valid() {
            shared.hwnd.store(0, Ordering::Release);
            desktop = None;
            continue;
        }

        let fps = shared.fps_cap.load(Ordering::Relaxed).clamp(10, 240);
        let generation = shared.library_generation.load(Ordering::Relaxed);
        let control = PlaybackControl::new(fps);
        // Apply the current pause state and playback settings before the first
        // frame is drawn. Every engine still presents one frame before it
        // freezes, so the monitor never stays blank while paused.
        control.set_paused(shared.paused.load(Ordering::Relaxed));
        let settings = shared.settings();
        apply_settings(&control, &settings);
        let check = window.controller_check();
        let controller_state = Arc::new(ControllerState::default());
        let controller = {
            let shared_controller = shared.clone();
            let control_controller = control.clone();
            let key_controller = key.clone();
            let state_controller = controller_state.clone();
            std::thread::Builder::new()
                .name(format!("rp-ctl-{}", monitor.id))
                .spawn(move || {
                    controller_main(
                        shared_controller,
                        control_controller,
                        check,
                        key_controller,
                        generation,
                        state_controller,
                    )
                })
        };
        if let Err(err) = &controller {
            log::warn!("could not spawn controller for {}: {err}", monitor.id);
        }

        let started = Instant::now();
        let result = run_engine(
            &entry,
            window.hwnd(),
            control.clone(),
            &audio,
            fps,
            settings.video_muted,
        );
        let ran_for = started.elapsed();

        // Stop the controller and wait for it before touching the window.
        control.set_stopped(true);
        if let Ok(handle) = controller {
            let _ = handle.join();
        }
        let _ = super::pump_thread_messages();

        match &result {
            Ok(()) => log::info!(
                "engine for '{}' on {} stopped after {:.1}s",
                entry.title,
                monitor.name,
                ran_for.as_secs_f32()
            ),
            Err(err) => log::warn!(
                "engine for '{}' on {} failed after {:.1}s: {err}",
                entry.title,
                monitor.name,
                ran_for.as_secs_f32()
            ),
        }

        if shared.stop.load(Ordering::Acquire) {
            break 'outer;
        }
        if controller_state.invalid.load(Ordering::Acquire) {
            // Window or desktop parent is gone: rebuild on the next iteration.
            shared.hwnd.store(0, Ordering::Release);
            desktop = None;
            continue;
        }
        if controller_state.stale.load(Ordering::Acquire) {
            // A fixed, replaced or re-imported wallpaper (or an edited web
            // page): reload it immediately with the fresh library entry.
            log::info!("library changed; reloading '{}' on {}", id, monitor.name);
            backoff.reset();
            continue;
        }
        // A changed resolution (other wallpaper, playlist item or span crop)
        // ends the loop immediately; any other exit is a failure and backs off
        // before the same wallpaper is tried again.
        if shared.desired_key().as_deref() == Some(key.as_str()) {
            backoff.ended(ran_for, Instant::now());
        }
    }

    shared.hwnd.store(0, Ordering::Release);
    drop(desktop);
    log::info!("worker stopped for {}", monitor.id);
}

fn stop_workers(workers: &mut Vec<MonitorWorker>) {
    for worker in workers.iter() {
        worker.shared.stop.store(true, Ordering::Release);
    }
    for worker in workers.iter_mut() {
        if let Some(handle) = worker.handle.take() {
            let _ = handle.join();
        }
    }
    workers.clear();
}

fn spawn_worker(
    monitor: MonitorInfo,
    library: Arc<Mutex<Library>>,
    audio: AudioBus,
    fps_cap: u32,
    library_generation: u64,
    settings: PlaybackSettings,
) -> Option<MonitorWorker> {
    let shared = Arc::new(MonitorShared::new(fps_cap, library_generation, settings));
    let thread_shared = shared.clone();
    let thread_monitor = monitor.clone();
    match std::thread::Builder::new()
        .name(format!("rp-host-{}", monitor.id))
        .spawn(move || worker_main(thread_monitor, thread_shared, library, audio))
    {
        Ok(handle) => Some(MonitorWorker {
            monitor,
            shared,
            handle: Some(handle),
        }),
        Err(err) => {
            log::error!("could not spawn worker for {}: {err}", monitor.id);
            None
        }
    }
}

fn spawn_workers(
    monitors: &[MonitorInfo],
    library: &Arc<Mutex<Library>>,
    audio: &AudioBus,
    config: &Config,
    library_generation: u64,
) -> Vec<MonitorWorker> {
    let mut workers = Vec::with_capacity(monitors.len());
    // The daemon's first tick runs immediately and pushes the resolved
    // wallpaper, pause state and settings; the worker waits for it.
    for monitor in monitors {
        if let Some(worker) = spawn_worker(
            monitor.clone(),
            library.clone(),
            audio.clone(),
            config.effective_fps_cap(),
            library_generation,
            playback_settings(config, None, None),
        ) {
            workers.push(worker);
        }
    }
    workers
}

// ---------------------------------------------------------------------------
// Audio capture and clock helpers
// ---------------------------------------------------------------------------

/// Per-monitor playlist rotation timer: restarted whenever the playlist
/// signature (name, items, interval, order, filters) changes.
struct PlaylistTimer {
    signature: Option<String>,
    started: Instant,
}

fn capture_config(config: &Config) -> AudioCaptureConfig {
    AudioCaptureConfig {
        loopback: config.audio.loopback,
        microphone: config.audio.microphone,
        device: config.audio.device.clone(),
        microphone_device: config.audio.microphone_device.clone(),
        gain: config.audio.gain,
    }
}

fn start_capture_for(config: &Config, bus: &AudioBus) -> Option<CaptureHandle> {
    let wanted = capture_config(config);
    if fe_audio::selected_source(&wanted).is_none() {
        return None;
    }
    match fe_audio::start_capture(wanted, bus.clone()) {
        Ok(handle) => Some(handle),
        Err(err) => {
            log::warn!("audio capture is unavailable: {err}");
            None
        }
    }
}

/// Local time as `(weekday 0 = Sunday, minute of day)` for schedules.
fn local_clock() -> (u8, u16) {
    // SAFETY: GetLocalTime only fills and returns a SYSTEMTIME value.
    let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    let weekday = (now.wDayOfWeek % 7) as u8;
    let minute = now.wHour.min(23) * 60 + now.wMinute.min(59);
    (weekday, minute)
}

/// Fingerprint of a scanned library, used to notice when a rescan returned
/// different content. Paths alone are not enough: a wallpaper can be fixed or
/// re-imported in place with the same id and folder, so the folder, project
/// file, content file and preview timestamps and sizes are included.
fn library_signature(library: &Library) -> Vec<String> {
    fn stamp(path: &Path) -> String {
        match std::fs::metadata(path) {
            Ok(meta) => {
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                format!("{}:{modified}:{}", meta.len(), meta.is_dir())
            }
            Err(_) => "missing".to_string(),
        }
    }
    library
        .entries
        .iter()
        .map(|entry| {
            let content = entry
                .content_file
                .as_deref()
                .map(|p| format!("{} {}", p.display(), stamp(p)))
                .unwrap_or_default();
            let preview = entry
                .preview
                .as_deref()
                .map(|p| format!("{} {}", p.display(), stamp(p)))
                .unwrap_or_default();
            format!(
                "{}|{}|{}|{:?}|{}|{}|{}|{}|{}|{}",
                entry.id,
                entry.folder.display(),
                stamp(&entry.folder),
                entry.wallpaper_type,
                entry.title,
                entry.description,
                entry.valid,
                content,
                preview,
                stamp(&entry.folder.join("project.json")),
            )
        })
        .collect()
}

/// Legacy marker file written by older versions. It is never trusted for
/// liveness any more; the daemon removes a leftover copy.
fn legacy_marker_path(config_path: &Path) -> PathBuf {
    config_path.with_file_name("host.running")
}

// ---------------------------------------------------------------------------
// Daemon loop
// ---------------------------------------------------------------------------

/// Runs the host daemon until the process exits.
pub fn run(config_path: &Path) -> Result<(), HostError> {
    let guard = acquire_guard(config_path)?;
    // Remove the stale marker used by older builds so it cannot confuse users
    // or tools that still look for it.
    let _ = std::fs::remove_file(legacy_marker_path(config_path));

    super::enable_process_dpi_awareness();

    let mut config = match Config::load(config_path) {
        Ok(config) => config,
        Err(err) => {
            log::warn!(
                "could not read config ({}): {err}; using defaults",
                config_path.display()
            );
            Config::default()
        }
    };
    let mut config_bytes = std::fs::read(config_path).ok();
    let initial_library = Library::scan(&config.library_folders);
    let mut library_sig = library_signature(&initial_library);
    let mut library_generation: u64 = 0;
    let library = Arc::new(Mutex::new(initial_library));

    let audio_bus = AudioBus::new();
    // Held for as long as the daemon runs; dropping it stops the capture
    // threads. Restarted when the audio options change.
    let mut audio_config = capture_config(&config);
    let mut capture = start_capture_for(&config, &audio_bus);

    let mut monitors = super::enumerate_monitors();
    let mut workers = spawn_workers(&monitors, &library, &audio_bus, &config, library_generation);

    let mut last_monitor_refresh = Instant::now();
    let mut last_library_refresh = Instant::now();
    let mut last_pause: Vec<(String, bool)> = Vec::new();
    let mut playlist_timers: HashMap<String, PlaylistTimer> = HashMap::new();

    log::info!(
        "host daemon running with {} monitor(s), config {}",
        monitors.len(),
        config_path.display()
    );

    // The first tick runs immediately so workers get the initial pause state
    // and assignments without waiting for the reload event or the tick timer.
    let mut woken = true;
    loop {
        // 1. Reload config when its contents changed (or the UI asked).
        let bytes = std::fs::read(config_path).ok();
        if woken || bytes != config_bytes {
            config_bytes = bytes;
            match Config::load(config_path) {
                Ok(new_config) => {
                    log::info!("config reloaded from {}", config_path.display());
                    let new_library = Library::scan(&new_config.library_folders);
                    let new_signature = library_signature(&new_library);
                    if new_signature != library_sig {
                        library_sig = new_signature;
                        library_generation = library_generation.wrapping_add(1);
                        log::info!("wallpaper library changed; reloading active wallpapers");
                    }
                    if let Ok(mut guard) = library.lock() {
                        *guard = new_library;
                    }
                    last_library_refresh = Instant::now();
                    config = new_config;
                    // Restart audio capture when its options changed.
                    let wanted_audio = capture_config(&config);
                    if wanted_audio != audio_config {
                        if let Some(mut handle) = capture.take() {
                            handle.stop();
                        }
                        audio_config = wanted_audio;
                        capture = start_capture_for(&config, &audio_bus);
                    }
                }
                Err(err) => log::warn!(
                    "keeping previous config; could not parse {}: {err}",
                    config_path.display()
                ),
            }
        } else if last_library_refresh.elapsed() >= LIBRARY_REFRESH {
            // 2. Periodic library rescan so new imports work even without a
            // config change (and when the wake-up event was missed).
            last_library_refresh = Instant::now();
            let fresh = Library::scan(&config.library_folders);
            let fresh_signature = library_signature(&fresh);
            if fresh_signature != library_sig {
                library_sig = fresh_signature;
                library_generation = library_generation.wrapping_add(1);
                log::info!("wallpaper library changed; reloading active wallpapers");
            }
            if let Ok(mut guard) = library.lock() {
                *guard = fresh;
            }
        }

        // 3. Reconcile monitor workers when displays change.
        if last_monitor_refresh.elapsed() >= MONITOR_REFRESH {
            last_monitor_refresh = Instant::now();
            let current = super::enumerate_monitors();
            if current != monitors {
                log::info!(
                    "monitor layout changed ({} -> {} monitors); rebuilding workers",
                    monitors.len(),
                    current.len()
                );
                stop_workers(&mut workers);
                workers = spawn_workers(&current, &library, &audio_bus, &config, library_generation);
                monitors = current;
                last_pause.clear();
            }
        }

        // 4. Push resolved wallpapers, pause/FPS and playback settings to every
        // worker. Schedules use the local clock, playlists a per-monitor timer
        // that restarts when the playlist or its contents change, and
        // multi-monitor modes decide which monitor drives the resolution.
        let (weekday, minute_of_day) = local_clock();
        let library_snapshot = library
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        let session_locked = probes::session_locked();
        let on_battery = probes::on_battery();
        let foreground = probes::foreground_app();
        // No keyboard or mouse input for a minute: wallpapers keep playing
        // but drop to `performance.idle_fps`.
        let machine_idle = probes::machine_idle(crate::effective::IDLE_AFTER_SECS);
        let now = Instant::now();
        let mut pause_now: Vec<(String, bool)> = Vec::with_capacity(workers.len());
        let mut active_timers: Vec<String> = Vec::with_capacity(workers.len());
        for worker in &workers {
            let lookup = resolve::lookup_monitor_id(&config, &monitors, &worker.monitor.id);
            let signature = resolve::playlist_signature(&config, &lookup, weekday, minute_of_day);
            let timer = playlist_timers
                .entry(lookup.clone())
                .or_insert_with(|| PlaylistTimer {
                    signature: None,
                    started: now,
                });
            if timer.signature != signature {
                // A different playlist or an edited playlist starts from its
                // first item.
                timer.signature = signature;
                timer.started = now;
            }
            let elapsed = timer.started.elapsed().as_secs();
            active_timers.push(lookup);

            let resolved = resolve::resolve_for_monitor(
                &config,
                &library_snapshot,
                &monitors,
                &worker.monitor.id,
                weekday,
                minute_of_day,
                elapsed,
            );
            worker.shared.set_desired(resolved.as_ref().map(|r| Desired {
                wallpaper_id: r.wallpaper_id.clone(),
                source_rect: r.source_rect,
            }));
            worker.shared.set_settings(playback_settings(
                &config,
                resolved.as_ref().map(|r| r.wallpaper_id.as_str()),
                resolved.as_ref().and_then(|r| r.source_rect),
            ));

            // Pass this monitor's own host window to the probe (0 = the worker
            // has not created its window yet). The probe ignores RustPaper's
            // windows in any case; the real handle also covers the case of a
            // probe seeing the host window as the foreground window.
            let published_hwnd = worker.shared.hwnd.load(Ordering::Acquire);
            let own_hwnd = if published_hwnd != 0 {
                windows::Win32::Foundation::HWND(published_hwnd as *mut c_void)
            } else {
                windows::Win32::Foundation::HWND::default()
            };
            // The probe is needed even when `pause_on_covered` is off: a
            // covered monitor still drops to `performance.idle_fps`. The
            // pause itself is gated inside `effective_state`.
            let covered_by_window = probes::covered_by_window(&worker.monitor);
            let input = PauseInput {
                fullscreen_on_monitor: probes::fullscreen_on_monitor(&worker.monitor, own_hwnd),
                session_locked,
                on_battery,
                covered_by_window,
                machine_idle,
            };
            let state = effective_state(&config, &input, foreground.as_ref());
            worker.shared.paused.store(state.paused, Ordering::Relaxed);
            worker.shared.fps_cap.store(state.fps_cap, Ordering::Relaxed);
            worker
                .shared
                .library_generation
                .store(library_generation, Ordering::Relaxed);
            pause_now.push((worker.monitor.id.clone(), state.paused));

            let previous = last_pause
                .iter()
                .find(|(id, _)| id == &worker.monitor.id)
                .map(|(_, paused)| *paused);
            if previous != Some(state.paused) {
                match state.reason {
                    Some(reason) => log::info!("{} paused: {reason}", worker.monitor.name),
                    None => log::info!("{} playing", worker.monitor.name),
                }
            }
        }
        playlist_timers.retain(|id, _| active_timers.iter().any(|active| active == id));
        last_pause = pause_now;

        // Sleep until the UI asks for a reload or the tick expires.
        let wait_ms = TICK.as_millis().min(u32::MAX as u128) as u32;
        // SAFETY: `guard.event` is an auto-reset event owned by this daemon.
        woken = unsafe { WaitForSingleObject(guard.event, wait_ms) } == WAIT_OBJECT_0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_names_are_stable_distinct_and_local() {
        let a = object_names(Path::new("C:\\Users\\Demo\\AppData\\Roaming\\RustPaper\\config.json"));
        let b = object_names(Path::new("c:\\users\\demo\\appdata\\roaming\\rustpaper\\config.json"));
        let c = object_names(Path::new("C:\\Users\\Demo\\Other\\config.json"));
        assert_eq!(a, b, "Windows paths are case-insensitive");
        assert_ne!(a, c);
        assert!(a.0.starts_with("Local\\RustPaperHostMutex-"));
        assert!(a.1.starts_with("Local\\RustPaperHostReload-"));
        assert!(a.0.len() < 64 && a.1.len() < 64);
        assert!(a.0.is_ascii());
    }

    #[test]
    fn config_key_normalizes_forward_slashes_and_relative_paths() {
        let from_slashes = config_key(Path::new("walls/config.json"));
        let from_backslashes = config_key(Path::new("walls\\config.json"));
        // On Windows both separators name the same file; on Linux they differ.
        #[cfg(windows)]
        assert_eq!(from_slashes, from_backslashes);
        #[cfg(not(windows))]
        let _ = (from_slashes, from_backslashes);
        let key = config_key(Path::new("walls/config.json"));
        assert!(!key.contains('/'));
        assert_eq!(key, key.to_ascii_lowercase());
    }

    #[test]
    fn legacy_marker_sits_next_to_config() {
        let marker = legacy_marker_path(Path::new("data/config.json"));
        assert_eq!(marker, PathBuf::from("data/host.running"));
    }
}
