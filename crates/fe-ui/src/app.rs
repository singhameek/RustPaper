#![allow(float_literal_f32_fallback)]

//! Native RustPaper window entry point, shared by the single `rustpaper`
//! executable.
//!
//! With no options it opens the library window (live data on Windows, demo
//! data elsewhere). `--snapshot <DIR>` renders the three headless PNGs
//! without opening a window.

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui;

use crate::state::{Action, Page, UiState};
use crate::theme;

/// Options for launching the desktop window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UiOptions {
    /// Use the real config/library even outside Windows.
    pub live: bool,
    /// Do not start the in-process wallpaper host on Windows.
    pub no_host: bool,
    /// Render `library.png`, `monitors.png` and `settings.png` into this
    /// directory instead of opening a window.
    pub snapshot: Option<PathBuf>,
    /// Config file to read and write (defaults to the RustPaper data folder).
    pub config: Option<PathBuf>,
}

/// Prints help for the window mode (used by `rustpaper ui --help`).
pub fn print_help(program: &str) {
    println!("RustPaper {} - desktop window", crate::VERSION);
    println!("Usage:");
    println!("  {program}                    Open the wallpaper library window");
    println!("  {program} --snapshot <DIR>   Render screenshots (headless)");
    println!("  {program} --live             Use the real config/library outside Windows");
    println!("  {program} --no-host          Do not start the in-process host daemon");
    println!("  {program} --config <FILE>    Use a specific config.json");
    println!("  {program} --help             Show this help");
    println!("  {program} --version          Show the version");
    println!();
    println!("Run `rustpaper --help` for import, list, set, export and package commands.");
}

/// Prints the version line for `rustpaper ui --version`.
pub fn print_version() {
    println!("rustpaper {} (desktop window)", crate::VERSION);
}

/// Runs the app in window or snapshot mode. Blocks until the window closes.
pub fn run(options: UiOptions) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(dir) = options.snapshot.as_deref() {
        crate::snapshot::run(dir).map_err(|e| -> Box<dyn std::error::Error> { e.into() })?;
        println!("snapshots written to {}", dir.display());
        return Ok(());
    }
    launch_window(options)
}

struct RustPaperApp {
    state: UiState,
    /// Filled by the in-process host thread when the daemon stops with an
    /// error that is not a lost startup race.
    #[cfg(windows)]
    host_error: Arc<std::sync::Mutex<Option<String>>>,
    /// Last time the host liveness mutex was probed.
    #[cfg(windows)]
    last_host_check: std::time::Instant,
    /// Tray icon and global hotkey agent (Windows only).
    #[cfg(windows)]
    agent: Option<crate::desktop::DesktopAgent>,
    /// Set when the user really wants to quit (tray Quit menu or hotkey).
    #[cfg(windows)]
    quitting: bool,
}

fn handle_shortcuts(ctx: &egui::Context, state: &mut UiState) {
    // A focused text field (search or import path) owns the keyboard: single
    // key shortcuts such as Space or 1/2/3 must not fire while typing. The
    // modal owns Escape and Enter itself.
    let typing = ctx.wants_keyboard_input();
    let modal = state.import_open;
    let (search, import) = ctx.input_mut(|i| {
        (
            i.consume_key(egui::Modifiers::CTRL, egui::Key::F),
            i.consume_key(egui::Modifiers::CTRL, egui::Key::I),
        )
    });
    if search && !modal {
        state.pending_actions.push(Action::Navigate(Page::Library));
        ctx.memory_mut(|m| m.request_focus(egui::Id::new("search-edit")));
    }
    if import && !modal {
        state.pending_actions.push(Action::OpenImport);
        ctx.memory_mut(|m| m.request_focus(egui::Id::new("import-path")));
    }
    if !typing && !modal {
        let (p1, p2, p3, space) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, egui::Key::Num1),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Num2),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Num3),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Space),
            )
        });
        if p1 {
            state.pending_actions.push(Action::Navigate(Page::Library));
        }
        if p2 {
            state.pending_actions.push(Action::Navigate(Page::Monitors));
        }
        if p3 {
            state.pending_actions.push(Action::Navigate(Page::Settings));
        }
        if space {
            state.pending_actions.push(Action::TogglePause);
        }
    }
}

impl eframe::App for RustPaperApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        #[cfg(windows)]
        {
            // Tray menu and global hotkey commands wake the window once per
            // frame; the agent runs on its own message-only window thread.
            if let Some(agent) = &self.agent {
                match agent.take_command() {
                    crate::desktop::DesktopCommand::TogglePause => {
                        self.state.pending_actions.push(Action::TogglePause);
                        ctx.request_repaint();
                    }
                    crate::desktop::DesktopCommand::NextWallpaper => {
                        self.state.pending_actions.push(Action::NextWallpaper);
                        ctx.request_repaint();
                    }
                    crate::desktop::DesktopCommand::Quit => {
                        self.quitting = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    crate::desktop::DesktopCommand::Open => {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                    crate::desktop::DesktopCommand::None => {}
                }
            }
            // Close-to-tray: hide the window but keep the host in the tray.
            if !self.quitting
                && self.state.live
                && self.state.config.desktop.tray
                && self.state.config.desktop.close_to_tray
                && ctx.input(|i| i.viewport().close_requested())
            {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                self.state
                    .notify(true, "RustPaper is still running in the tray");
            }
            if self.agent.is_some() || self.state.config.desktop.tray {
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            }
        }
        #[cfg(windows)]
        if self.state.live {
            // Surface a host failure and re-check liveness once per second, so
            // the sidebar can never claim a host is active after it stopped.
            if let Some(message) = self
                .host_error
                .lock()
                .ok()
                .and_then(|mut slot| slot.take())
            {
                self.state.host_running = false;
                self.state
                    .notify(false, format!("Wallpaper host stopped: {message}"));
            }
            if self.last_host_check.elapsed() >= std::time::Duration::from_secs(1) {
                self.last_host_check = std::time::Instant::now();
                let path = self.state.host_config_path();
                self.state.host_running = crate::state::host_is_running(&path);
            }
            // Keep the poll ticking while the window is otherwise idle.
            ctx.request_repaint_after(std::time::Duration::from_millis(1000));
        }
        handle_shortcuts(ctx, &mut self.state);
        crate::pages::render(ctx, &mut self.state);
    }
}

fn icon_data() -> egui::IconData {
    let (rgba, width, height) = crate::icon_rgba();
    egui::IconData { rgba, width, height }
}

#[cfg(windows)]
fn start_in_process_host(
    state: &mut UiState,
    config_path: std::path::PathBuf,
    errors: Arc<std::sync::Mutex<Option<String>>>,
) {
    // Reuse a daemon that is already running for this config file (for
    // example one started with `rustpaper --daemon`); otherwise run the host
    // in a background thread for as long as the window is open. Liveness is
    // the daemon's kernel mutex, so a crashed daemon never blocks startup.
    if fe_host::request_reload_for(&config_path) {
        state.host_running = true;
        return;
    }
    let spawn_path = config_path.clone();
    let spawned = std::thread::Builder::new()
        .name("rustpaper-host".into())
        .spawn(move || {
            if let Err(err) = fe_host::run_daemon(&spawn_path) {
                // Losing a startup race to another instance is not an error to
                // show; that daemon now owns the host for this config file.
                if fe_host::is_running_for(&spawn_path) {
                    log::info!("wallpaper host is already running: {err}");
                } else {
                    log::error!("wallpaper host stopped: {err}");
                    if let Ok(mut slot) = errors.lock() {
                        *slot = Some(err.to_string());
                    }
                }
            }
        });
    match spawned {
        Ok(_) => state.host_running = true,
        Err(err) => {
            log::error!("could not start the in-process wallpaper host: {err}");
            state.host_running = false;
            state.notify(false, format!("Could not start the wallpaper host: {err}"));
        }
    }
}

fn launch_window(options: UiOptions) -> Result<(), Box<dyn std::error::Error>> {
    let live = options.live || cfg!(windows);
    let no_host = options.no_host;
    let config = options.config.clone();
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RustPaper")
            .with_inner_size([1360.0, 880.0])
            .with_min_inner_size([1120.0, 720.0])
            .with_icon(Arc::new(icon_data())),
        ..Default::default()
    };

    #[cfg(windows)]
    let host_errors: Arc<std::sync::Mutex<Option<String>>> = Arc::new(std::sync::Mutex::new(None));

    eframe::run_native(
        "RustPaper",
        native_options,
        Box::new(move |cc| {
            theme::install_fonts(&cc.egui_ctx);
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            #[allow(unused_mut)]
            let mut state = if live {
                UiState::load_live_at(config.clone().unwrap_or_else(fe_core::config_path))
            } else {
                UiState::demo()
            };
            #[cfg(windows)]
            if live && !no_host {
                let host_config = state
                    .config_path
                    .clone()
                    .unwrap_or_else(fe_core::config_path);
                start_in_process_host(&mut state, host_config, host_errors.clone());
            }
            // Crash log + last-known-good recovery, then the tray/hotkey agent.
            #[cfg(windows)]
            let agent = if live {
                let cfg_path = state.host_config_path();
                if let Some(note) = crate::desktop::startup_recovery(&cfg_path) {
                    state.notify(false, note);
                }
                crate::desktop::spawn(&state.config.desktop)
            } else {
                None
            };
            #[cfg(windows)]
            {
                Ok(Box::new(RustPaperApp {
                    state,
                    host_error: host_errors,
                    last_host_check: std::time::Instant::now(),
                    agent,
                    quitting: false,
                }))
            }
            #[cfg(not(windows))]
            {
                let _ = no_host;
                Ok(Box::new(RustPaperApp { state }))
            }
        }),
    )?;
    Ok(())
}
