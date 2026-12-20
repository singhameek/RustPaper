#![allow(float_literal_f32_fallback)]

//! RustPaper desktop app.
//!
//! `rustpaper-ui` opens the library window. `rustpaper-ui --daemon` runs only
//! the wallpaper host on Windows. `rustpaper-ui --snapshot <dir>` renders the
//! UI to PNG files without a display server.

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui;
use fe_ui::state::{Action, Page, UiState};
use fe_ui::theme;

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
        fe_ui::pages::render(ctx, &mut self.state);
    }
}

fn icon_data() -> egui::IconData {
    let (rgba, width, height) = fe_ui::icon_rgba();
    egui::IconData { rgba, width, height }
}

fn print_help() {
    println!("RustPaper {}", fe_ui::VERSION);
    println!("Usage:");
    println!("  rustpaper-ui                 Open the wallpaper library window");
    println!("  rustpaper-ui --daemon        Run only the wallpaper host (Windows 10/11)");
    println!("  rustpaper-ui --snapshot DIR  Render library.png, monitors.png, settings.png (headless)");
    println!("  rustpaper-ui --live          Use the real config/library even outside Windows");
    println!("  rustpaper-ui --no-host       Do not start the in-process host daemon on Windows");
    println!("  rustpaper-ui --help          Show this help");
    println!("  rustpaper-ui --version       Show the version");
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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args: Vec<String> = std::env::args().skip(1).collect();

    let mut daemon = false;
    let mut live_flag = false;
    let mut no_host = false;
    let mut snapshot: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--help" | "-h" => {
                print_help();
                return Ok(());
            }
            "--version" | "-V" => {
                println!("rustpaper-ui {}", fe_ui::VERSION);
                return Ok(());
            }
            "--daemon" => daemon = true,
            "--live" => live_flag = true,
            "--no-host" => no_host = true,
            "--snapshot" => {
                i += 1;
                match args.get(i) {
                    Some(dir) => snapshot = Some(PathBuf::from(dir)),
                    None => {
                        eprintln!("--snapshot needs an output directory");
                        std::process::exit(2);
                    }
                }
            }
            other => {
                eprintln!("unknown argument: {other}");
                print_help();
                std::process::exit(2);
            }
        }
        i += 1;
    }

    if let Some(dir) = snapshot {
        fe_ui::snapshot::run(&dir).map_err(|e| -> Box<dyn std::error::Error> { e.into() })?;
        println!("snapshots written to {}", dir.display());
        return Ok(());
    }

    if daemon {
        #[cfg(windows)]
        {
            let path = fe_core::config_path();
            println!("RustPaper host daemon starting. Config: {}", path.display());
            fe_host::run_daemon(&path)?;
            return Ok(());
        }
        #[cfg(not(windows))]
        {
            eprintln!("The live wallpaper host runs only on Windows 10/11. Use --snapshot or the demo UI on this system.");
            std::process::exit(1);
        }
    }

    let live = live_flag || cfg!(windows);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RustPaper")
            .with_inner_size([1360.0, 880.0])
            .with_min_inner_size([1120.0, 720.0])
            .with_icon(Arc::new(icon_data())),
        ..Default::default()
    };

    eframe::run_native(
        "RustPaper",
        options,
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
