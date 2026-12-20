//! Wallpaper host daemon: config watching, pause rules, monitor workers and
//! engine lifecycle.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use fe_audio::{AudioBus, LoopbackCapture};
use fe_core::{Config, Library, LibraryEntry, MonitorInfo, PlaybackControl, WallpaperType};
use fe_scene::{run_scene_wallpaper, SceneOptions};
use fe_video::{run_image_wallpaper, run_video_wallpaper, ImageOptions, VideoOptions};
use fe_web::{run_web_wallpaper, WebOptions};

use super::desktop::DesktopWindow;
use super::probes;
use crate::{evaluate_pause, HostError, PauseInput};

const TICK: Duration = Duration::from_millis(500);
const WORKER_TICK: Duration = Duration::from_millis(100);
const MONITOR_REFRESH: Duration = Duration::from_secs(2);

/// State shared between the daemon loop and one monitor worker thread.
struct MonitorShared {
    desired: Mutex<Option<String>>,
    paused: AtomicBool,
    fps_cap: AtomicU32,
    stop: AtomicBool,
}

impl MonitorShared {
    fn new() -> Self {
        Self {
            desired: Mutex::new(None),
            paused: AtomicBool::new(false),
            fps_cap: AtomicU32::new(60),
            stop: AtomicBool::new(false),
        }
    }
}

struct MonitorWorker {
    monitor: MonitorInfo,
    shared: Arc<MonitorShared>,
    handle: Option<JoinHandle<()>>,
}

struct ActiveEngine {
    wallpaper_id: String,
    control: PlaybackControl,
    handle: Option<JoinHandle<()>>,
}

fn stop_active(active: &mut Option<ActiveEngine>) {
    if let Some(mut engine) = active.take() {
        engine.control.set_stopped(true);
        engine.control.set_paused(true);
        if let Some(handle) = engine.handle.take() {
            if handle.join().is_err() {
                log::warn!("engine thread '{}' panicked", engine.wallpaper_id);
            }
        }
    }
}

fn config_stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

fn pause_input_for(monitor: &MonitorInfo, own_hwnd: Option<windows::Win32::Foundation::HWND>) -> PauseInput {
    use windows::Win32::Foundation::HWND;
    PauseInput {
        fullscreen_on_monitor: probes::fullscreen_on_monitor(monitor, own_hwnd.unwrap_or(HWND::default())),
        session_locked: probes::session_locked(),
        on_battery: probes::on_battery(),
    }
}

fn start_engine(
    entry: &LibraryEntry,
    content: std::path::PathBuf,
    hwnd: isize,
    fps_cap: u32,
    audio: &AudioBus,
) -> Option<(PlaybackControl, JoinHandle<()>)> {
    let control = PlaybackControl::new(fps_cap);
    let thread_control = control.clone();
    let kind = entry.wallpaper_type.clone();
    let folder = entry.folder.clone();
    let user_properties: BTreeMap<String, serde_json::Value> = entry.project.general.properties.clone();
    let audio_bus = audio.clone();
    let id = entry.id.clone();
    let thread_id = id.clone();
    let fps = fps_cap.clamp(10, 240);

    let handle = std::thread::Builder::new()
        .name(format!("rp-{id}"))
        .spawn(move || {
            let result: Result<(), String> = match kind {
                WallpaperType::Video => run_video_wallpaper(
                    hwnd,
                    &content,
                    thread_control,
                    VideoOptions {
                        fps_cap: fps,
                        looping: true,
                        muted: true,
                    },
                )
                .map_err(|e| e.to_string()),
                WallpaperType::Image => run_image_wallpaper(
                    hwnd,
                    &content,
                    thread_control,
                    ImageOptions { fps_cap: fps },
                )
                .map_err(|e| e.to_string()),
                WallpaperType::Web => run_web_wallpaper(
                    hwnd,
                    &folder,
                    &content,
                    thread_control,
                    Some(audio_bus),
                    WebOptions {
                        fps_cap: fps,
                        audio_enabled: true,
                        user_properties,
                    },
                )
                .map_err(|e| e.to_string()),
                WallpaperType::Scene => run_scene_wallpaper(
                    hwnd,
                    &content,
                    thread_control,
                    Some(audio_bus),
                    SceneOptions {
                        fps_cap: fps,
                        audio_enabled: true,
                    },
                )
                .map_err(|e| e.to_string()),
                WallpaperType::Application => {
                    Err("application wallpapers are not supported on purpose".into())
                }
                WallpaperType::Unknown(kind) => Err(format!("unsupported wallpaper type '{kind}'")),
            };
            match result {
                Ok(()) => log::info!("engine for '{thread_id}' stopped"),
                Err(err) => log::warn!("engine for '{thread_id}' failed: {err}"),
            }
        })
        .map_err(|err| log::warn!("could not spawn engine thread for '{id}': {err}"))
        .ok()?;
    Some((control, handle))
}

fn worker_main(
    monitor: MonitorInfo,
    shared: Arc<MonitorShared>,
    library: Arc<Mutex<Library>>,
    audio: AudioBus,
) {
    log::info!(
        "worker starting for {} ({}) {}x{}{}",
        monitor.name,
        monitor.id,
        monitor.width,
        monitor.height,
        if monitor.is_primary { " primary" } else { "" }
    );
    while !shared.stop.load(Ordering::Acquire) {
        let desktop = match DesktopWindow::create(&monitor) {
            Ok(d) => d,
            Err(err) => {
                log::warn!("could not create desktop host for {}: {err}", monitor.id);
                std::thread::sleep(Duration::from_millis(800));
                continue;
            }
        };
        log::info!("host window for {} ready ({:?})", monitor.id, desktop.mode());

        let mut active: Option<ActiveEngine> = None;
        // Tracks the last desired assignment we tried to start, including
        // failures, so a missing wallpaper does not retry every tick.
        let mut last_attempt: Option<Option<String>> = None;

        loop {
            if shared.stop.load(Ordering::Acquire) {
                break;
            }
            if !desktop.is_valid() || !desktop.parent_is_current() {
                log::info!(
                    "desktop host for {} was lost (Explorer restart?); rebuilding",
                    monitor.id
                );
                break;
            }

            let desired = shared.desired.lock().ok().and_then(|g| g.clone());
            let fps = shared.fps_cap.load(Ordering::Relaxed).clamp(10, 240);
            let paused = shared.paused.load(Ordering::Relaxed);

            if last_attempt.as_ref() != Some(&desired) {
                stop_active(&mut active);
                if let Some(id) = desired.as_ref() {
                    let entry = library
                        .lock()
                        .ok()
                        .and_then(|lib| lib.find(id).cloned());
                    match entry {
                        Some(entry) if entry.valid => match entry.content_file.clone() {
                            Some(content) => {
                                if let Some((control, handle)) =
                                    start_engine(&entry, content, desktop.hwnd(), fps, &audio)
                                {
                                    log::info!("'{}' started on {}", entry.title, monitor.name);
                                    active = Some(ActiveEngine {
                                        wallpaper_id: id.clone(),
                                        control,
                                        handle: Some(handle),
                                    });
                                }
                            }
                            None => log::warn!("wallpaper '{id}' has no usable content file"),
                        },
                        Some(entry) => {
                            log::warn!("wallpaper '{}' is not valid; skipping it", entry.id)
                        }
                        None => log::debug!("assigned wallpaper '{id}' is not in the library"),
                    }
                }
                last_attempt = Some(desired);
            }

            if let Some(engine) = &active {
                engine.control.set_fps_cap(fps);
                engine.control.set_paused(paused);
            } else {
                // No engine: still track state for the next attempt.
            }

            std::thread::sleep(WORKER_TICK);
        }

        stop_active(&mut active);
        drop(desktop);
        if !shared.stop.load(Ordering::Acquire) {
            // Let Explorer settle before rebuilding the window.
            std::thread::sleep(Duration::from_millis(350));
        }
    }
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
) -> Option<MonitorWorker> {
    let shared = Arc::new(MonitorShared::new());
    shared.fps_cap.store(fps_cap, Ordering::Relaxed);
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

fn marker_path_for(config_path: &Path) -> std::path::PathBuf {
    config_path.with_file_name("host.running")
}

/// True when a daemon marker exists next to the default config file.
pub fn notify_reload() -> bool {
    marker_path_for(&fe_core::config_path()).is_file()
}

/// Runs the host daemon until the process exits or no monitors can be
/// enumerated (which is retried, not fatal).
pub fn run(config_path: &Path) -> Result<(), HostError> {
    // Marker used by the UI to tell whether a daemon is running. The daemon
    // reloads config.json whenever its modification stamp changes.
    let marker = marker_path_for(config_path);
    if let Some(parent) = marker.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&marker, format!("{}\n", std::process::id()));
    // Per-monitor DPI awareness so monitor rects and child positions match
    // physical pixels on scaled displays.
    // SAFETY: process-wide setting, called once before any window exists.
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::SetProcessDPIAware();
    }

    let mut config = match Config::load(config_path) {
        Ok(c) => c,
        Err(err) => {
            log::warn!("could not read config ({}): {err}", config_path.display());
            Config::default()
        }
    };
    let library = Arc::new(Mutex::new(Library::scan(&config.library_folders)));

    let audio_bus = AudioBus::new();
    let mut capture = match LoopbackCapture::start(audio_bus.clone()) {
        Ok(c) => Some(c),
        Err(err) => {
            log::warn!("audio loopback capture is unavailable: {err}");
            None
        }
    };
    let _ = capture.as_mut().map(|c| c.is_running());

    let mut monitors = super::enumerate_monitors();
    let mut workers: Vec<MonitorWorker> = Vec::new();
    for monitor in &monitors {
        if let Some(worker) = spawn_worker(
            monitor.clone(),
            library.clone(),
            audio_bus.clone(),
            config.effective_fps_cap(),
        ) {
            workers.push(worker);
        }
    }

    let mut last_stamp = config_stamp(config_path);
    let mut last_monitor_refresh = Instant::now();
    let mut last_pause_log: Option<(String, bool)> = None;

    log::info!(
        "host daemon running with {} monitor(s), config {}",
        monitors.len(),
        config_path.display()
    );

    loop {
        std::thread::sleep(TICK);

        // 1. Reload config + library when the file changes.
        let stamp = config_stamp(config_path);
        if stamp != last_stamp {
            match Config::load(config_path) {
                Ok(new_config) => {
                    log::info!("config reloaded from {}", config_path.display());
                    let new_library = Library::scan(&new_config.library_folders);
                    if let Ok(mut guard) = library.lock() {
                        *guard = new_library;
                    }
                    config = new_config;
                }
                Err(err) => log::warn!(
                    "keeping previous config; could not parse {}: {err}",
                    config_path.display()
                ),
            }
            last_stamp = stamp;
        }

        // 2. Reconcile monitor workers when displays change.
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
                for monitor in &current {
                    if let Some(worker) = spawn_worker(
                        monitor.clone(),
                        library.clone(),
                        audio_bus.clone(),
                        config.effective_fps_cap(),
                    ) {
                        workers.push(worker);
                    }
                }
                monitors = current;
            }
        }

        // 3. Push assignment, pause and FPS state to every worker.
        let session_locked = probes::session_locked();
        let on_battery = probes::on_battery();
        for worker in &workers {
            if let Ok(mut desired) = worker.shared.desired.lock() {
                *desired = config.assignment_for(&worker.monitor.id).map(str::to_string);
            }
            let input = PauseInput {
                fullscreen_on_monitor: probes::fullscreen_on_monitor(
                    &worker.monitor,
                    windows::Win32::Foundation::HWND::default(),
                ),
                session_locked,
                on_battery,
            };
            let reason = evaluate_pause(&config.pause, config.manual_pause, &input);
            let paused = reason.is_some();
            worker
                .shared
                .paused
                .store(paused, Ordering::Relaxed);
            worker
                .shared
                .fps_cap
                .store(config.effective_fps_cap(), Ordering::Relaxed);

            let pause_key = (worker.monitor.id.clone(), paused);
            if last_pause_log.as_ref() != Some(&pause_key) {
                match reason {
                    Some(r) => log::info!("{} paused: {r}", worker.monitor.name),
                    None => log::info!("{} playing", worker.monitor.name),
                }
                if last_pause_log.as_ref().map(|(id, _)| id) == Some(&worker.monitor.id) {
                    last_pause_log = Some(pause_key);
                } else {
                    // Log transitions per monitor; keep a single last entry
                    // for the common single-monitor case and accept an extra
                    // log line on multi-monitor transitions.
                    last_pause_log = Some(pause_key);
                }
            }
        }
    }
}

#[allow(dead_code)]
fn _pause_input_helper_unused(_: &MonitorInfo, _: Option<windows::Win32::Foundation::HWND>) {
    let _ = pause_input_for;
}
