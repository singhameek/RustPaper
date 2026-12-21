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
}

/// Prints help for the window mode (used by `rustpaper ui --help`).
pub fn print_help(program: &str) {
    println!("RustPaper {} - desktop window", crate::VERSION);
    println!("Usage:");
    println!("  {program}                    Open the wallpaper library window");
    println!("  {program} --snapshot <DIR>   Render screenshots (headless)");
    println!("  {program} --live             Use the real config/library outside Windows");
    println!("  {program} --no-host          Do not start the in-process host daemon");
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
}

fn handle_shortcuts(ctx: &egui::Context, state: &mut UiState) {
    let typing = ctx.memory(|m| m.focused().is_some());
    let (search, import) = ctx.input_mut(|i| {
        (
            i.consume_key(egui::Modifiers::CTRL, egui::Key::F),
            i.consume_key(egui::Modifiers::CTRL, egui::Key::I),
        )
    });
    if search {
        state.pending_actions.push(Action::Navigate(Page::Library));
        ctx.memory_mut(|m| m.request_focus(egui::Id::new("search-edit")));
    }
    if import {
        state.import_open = true;
        state.import_error = None;
        ctx.memory_mut(|m| m.request_focus(egui::Id::new("import-path")));
    }
    if !typing && !state.import_open {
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
        handle_shortcuts(ctx, &mut self.state);
        crate::pages::render(ctx, &mut self.state);
    }
}

fn icon_data() -> egui::IconData {
    let (rgba, width, height) = crate::icon_rgba();
    egui::IconData { rgba, width, height }
}

#[cfg(windows)]
fn start_in_process_host(state: &mut UiState) {
    // Reuse a daemon that is already running; otherwise run the host in a
    // background thread for as long as the window is open.
    if fe_host::request_reload() {
        state.host_running = true;
        return;
    }
    let path = fe_core::config_path();
    std::thread::Builder::new()
        .name("rustpaper-host".into())
        .spawn(move || {
            if let Err(err) = fe_host::run_daemon(&path) {
                log::error!("wallpaper host stopped: {err}");
            }
        })
        .ok();
    state.host_running = true;
}

fn launch_window(options: UiOptions) -> Result<(), Box<dyn std::error::Error>> {
    let live = options.live || cfg!(windows);
    let no_host = options.no_host;
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RustPaper")
            .with_inner_size([1360.0, 880.0])
            .with_min_inner_size([1120.0, 720.0])
            .with_icon(Arc::new(icon_data())),
        ..Default::default()
    };

    eframe::run_native(
        "RustPaper",
        native_options,
        Box::new(move |cc| {
            theme::install_fonts(&cc.egui_ctx);
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            let mut state = if live {
                UiState::load_live()
            } else {
                UiState::demo()
            };
            #[cfg(windows)]
            if live && !no_host {
                start_in_process_host(&mut state);
            }
            #[cfg(not(windows))]
            let _ = no_host;
            Ok(Box::new(RustPaperApp { state }))
        }),
    )?;
    Ok(())
}
