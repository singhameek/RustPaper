//! `rustpaper`: the single RustPaper executable. With no arguments it opens
//! the library window; subcommands import, validate, list, assign, pack and
//! inspect scene packages; flags launch the window, render headless snapshots
//! or run the Windows host daemon.
//!
//! On Windows this is a GUI-subsystem executable (no console window when the
//! app is opened normally). Terminal commands attach to the parent console or
//! take `--console`; normal launches send stdout/stderr to the rotating log
//! file `%APPDATA%\RustPaper\logs\rustpaper.log` (see [`launch`] and
//! [`logfile`]).

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::path::{Component, Path, PathBuf};

use clap::{Parser, Subcommand};
use fe_core::{Config, Library, Playlist, Project, ValidationReport};
use fe_pkg::Package;
use fe_ui::app::{self, UiOptions};
use serde_json::json;

mod launch;
mod logfile;

type AnyError = Box<dyn std::error::Error>;

#[derive(Parser, Debug)]
#[command(
    name = "rustpaper",
    version,
    about = "RustPaper: free, local live wallpapers for Windows 10/11",
    long_about = "RustPaper opens the wallpaper library window when run without a command.\n\nUse a subcommand for scripted library, assignment and scene package tasks, or the top-level flags to control the host daemon and headless snapshots.",
    after_help = "Run with no arguments to open the library window.\n\nExamples:\n  rustpaper                              Open the RustPaper window\n  rustpaper --console                    Open the window with a console for logs (Windows)\n  rustpaper --snapshot docs/screenshots  Render UI screenshots headlessly\n  rustpaper --daemon                     Run only the wallpaper host\n  rustpaper import .\\MyScene\n  rustpaper list\n  rustpaper set aurora --monitor \\\\.\\DISPLAY1"
)]
struct Cli {
    /// Path to config.json (defaults to the RustPaper data folder)
    #[arg(long, global = true, value_name = "FILE")]
    config: Option<PathBuf>,

    /// Run only the wallpaper host daemon (Windows 10/11 only)
    #[arg(long)]
    daemon: bool,

    /// Use the real config/library even outside Windows
    #[arg(long)]
    live: bool,

    /// Do not start the in-process wallpaper host with the window
    #[arg(long)]
    no_host: bool,

    /// Render library.png, monitors.png and settings.png into DIR (headless)
    #[arg(long, value_name = "DIR")]
    snapshot: Option<PathBuf>,

    /// Attach to the parent console or open a new console window (Windows)
    #[arg(long, global = true)]
    console: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug, Clone)]
enum Command {
    /// Import a wallpaper folder, video, image, .pkg scene package or .rpkg share bundle
    Import {
        /// Wallpaper folder (with project.json) or a video/image/.pkg/.rpkg file
        path: PathBuf,
    },
    /// Validate a wallpaper folder or inspect a scene.pkg package
    Validate {
        path: PathBuf,
        /// Print a machine-readable JSON report
        #[arg(long)]
        json: bool,
    },
    /// List wallpapers in the local library
    List {
        /// Print a machine-readable JSON array
        #[arg(long)]
        json: bool,
    },
    /// Assign a wallpaper to a monitor, to all unassigned monitors, or clear
    Set {
        /// Wallpaper id from `rustpaper list`
        wallpaper: Option<String>,
        /// Target monitor id, for example \\.\DISPLAY1
        #[arg(long, value_name = "MONITOR", conflicts_with = "all")]
        monitor: Option<String>,
        /// Assign to every monitor that has no specific assignment
        #[arg(long)]
        all: bool,
        /// Clear the monitor's assignment, or all assignments when no monitor is given
        #[arg(long)]
        clear: bool,
    },
    /// Pack a directory into a scene.pkg package
    Export {
        /// Directory with scene assets
        dir: PathBuf,
        /// Output package path
        #[arg(short, long, value_name = "FILE")]
        out: PathBuf,
    },
    /// Inspect or extract scene packages
    Pkg {
        #[command(subcommand)]
        command: PkgCommand,
    },
    /// Launch the RustPaper window (same as running rustpaper with no command)
    Ui {
        /// Window options: --snapshot DIR, --live, --no-host
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Run the wallpaper host daemon (Windows 10/11 only)
    Run,
    /// Pack a wallpaper folder (or library id) into a shareable .rpkg bundle
    Share {
        /// Wallpaper folder or library wallpaper id
        source: String,
        /// Output bundle path
        #[arg(short, long, value_name = "FILE")]
        out: PathBuf,
    },
    /// Manage playlists (timers, shuffle, tag/type filters, per-monitor)
    Playlist {
        #[command(subcommand)]
        command: PlaylistCommand,
    },
    /// Export, import or show the settings file
    Settings {
        #[command(subcommand)]
        command: SettingsCommand,
    },
    /// Save, apply or list assignment profiles (presets)
    Profile {
        #[command(subcommand)]
        command: ProfileCommand,
    },
    /// Check the configuration and library for problems
    Doctor {
        /// Print a machine-readable JSON report
        #[arg(long)]
        json: bool,
    },
    /// Read or edit the opt-in weather rule (local only, no network)
    Weather {
        #[command(subcommand)]
        command: WeatherCommand,
    },
}

#[derive(Subcommand, Debug, Clone)]
enum PlaylistCommand {
    /// List all playlists
    List {
        #[arg(long)]
        json: bool,
    },
    /// Show one playlist
    Show {
        name: String,
        #[arg(long)]
        json: bool,
    },
    /// Create or update a playlist
    Set {
        name: String,
        /// Comma-separated wallpaper ids (replaces the list when given)
        #[arg(long, value_delimiter = ',', value_name = "ID,ID")]
        items: Vec<String>,
        /// Seconds each item stays on screen (1..=86400)
        #[arg(long)]
        interval: Option<u64>,
        /// Visit items in a deterministic shuffled order
        #[arg(long, conflicts_with = "no_shuffle")]
        shuffle: bool,
        /// Keep the listed order
        #[arg(long)]
        no_shuffle: bool,
        /// Only keep wallpapers with this tag (repeatable; replaces existing tags)
        #[arg(long = "tag", value_name = "TAG")]
        tags: Vec<String>,
        /// Only keep wallpapers of this type: video, web, scene, image, application (repeatable)
        #[arg(long = "type", value_name = "TYPE")]
        types: Vec<String>,
    },
    /// Assign a playlist to a monitor ("*" for every unassigned monitor)
    Assign {
        name: String,
        #[arg(long, value_name = "MONITOR")]
        monitor: String,
    },
    /// Remove a playlist
    Remove { name: String },
    /// Show which item is due at the given elapsed time
    Pick {
        name: String,
        /// Seconds since the playlist started
        #[arg(long, default_value_t = 0)]
        elapsed: u64,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug, Clone)]
enum SettingsCommand {
    /// Write the current settings to a portable JSON file
    Export { file: PathBuf },
    /// Replace settings from an exported or backup JSON file (keeps a .bak)
    Import { file: PathBuf },
    /// Print the current settings
    Show {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug, Clone)]
enum ProfileCommand {
    /// List saved profiles
    List,
    /// Save the current assignments under a name
    Save { name: String },
    /// Apply a saved profile to the current assignments
    Apply { name: String },
}

#[derive(Subcommand, Debug, Clone)]
enum WeatherCommand {
    /// Set the current local condition and enable the weather rule
    Set { condition: String },
    /// Disable the weather rule
    Off,
    /// Map a condition to a wallpaper id or playlist:<name>
    Map { condition: String, wallpaper: String },
    /// Remove one condition mapping, or all mappings when no condition is given
    Clear { condition: Option<String> },
}

#[derive(Subcommand, Debug, Clone)]
enum PkgCommand {
    /// List files inside a .pkg
    List {
        package: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Extract all files to a directory
    Extract { package: PathBuf, out: PathBuf },
}

fn main() {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let mode = launch::detect_mode(&raw_args);
    let force_console = raw_args.iter().any(|arg| arg == "--console");
    // Windows: attach/open a console for terminal tasks, or send stdio to the
    // log file for the normal windowed launch. No-op on other platforms.
    let stdio = launch::prepare(mode, force_console);
    let log_path = logfile::init_session(mode.label(), &raw_args);
    launch::bind_stdio(stdio, &log_path);
    std::panic::set_hook(Box::new(|info| {
        // In GUI mode stderr already points at the log file on Windows.
        let message = format!("panic: {info}");
        eprintln!("{message}");
    }));
    match run() {
        Ok(code) => {
            if code != 0 {
                logfile::append_line(&format!("exit code {code}"));
                std::process::exit(code);
            }
        }
        Err(err) => {
            if stdio == launch::StdioMode::Console {
                eprintln!("error: {err}");
            } else {
                logfile::append_line(&format!("error: {err}"));
            }
            std::process::exit(1);
        }
    }
}

fn run() -> Result<i32, AnyError> {
    let cli = Cli::parse();
    // The flag is handled before parsing from the raw arguments (console
    // attach must happen before clap prints anything).
    let _ = cli.console;
    let cfg_path = cli.config.clone().unwrap_or_else(fe_core::config_path);

    let Some(command) = cli.command.clone() else {
        // No subcommand: the executable behaves as the desktop app.
        if cli.daemon && cli.snapshot.is_some() {
            return Err("--daemon and --snapshot cannot be used together".into());
        }
        if cli.daemon {
            return cmd_run(&cfg_path);
        }
        return cmd_ui(ui_options_from_cli(&cli));
    };

    if cli.daemon || cli.snapshot.is_some() || cli.live || cli.no_host {
        return Err(
            "app flags (--daemon, --snapshot, --live, --no-host) cannot be combined with a subcommand; use `rustpaper ui ...` for window flags"
                .into(),
        );
    }

    match command {
        Command::Import { path } => cmd_import(&cfg_path, &path),
        Command::Validate { path, json } => cmd_validate(&path, json),
        Command::List { json } => cmd_list(&cfg_path, json),
        Command::Set {
            wallpaper,
            monitor,
            all,
            clear,
        } => cmd_set(
            &cfg_path,
            wallpaper.as_deref(),
            monitor.as_deref(),
            all,
            clear,
        ),
        Command::Export { dir, out } => cmd_export(&dir, &out),
        Command::Pkg { command } => match command {
            PkgCommand::List { package, json } => cmd_pkg_list(&package, json),
            PkgCommand::Extract { package, out } => cmd_pkg_extract(&package, &out),
        },
        Command::Ui { args } => run_ui_command(&args, cli.config.as_deref()),
        Command::Run => cmd_run(&cfg_path),
        Command::Share { source, out } => cmd_share(&cfg_path, &source, &out),
        Command::Playlist { command } => cmd_playlist(&cfg_path, &command),
        Command::Settings { command } => cmd_settings(&cfg_path, &command),
        Command::Profile { command } => cmd_profile(&cfg_path, &command),
        Command::Doctor { json } => cmd_doctor(&cfg_path, json),
        Command::Weather { command } => cmd_weather(&cfg_path, &command),
    }
}

/// Top-level window flags, used when no subcommand is given.
fn ui_options_from_cli(cli: &Cli) -> UiOptions {
    UiOptions {
        live: cli.live,
        no_host: cli.no_host,
        snapshot: cli.snapshot.clone(),
        config: cli.config.clone(),
    }
}

/// Parses the trailing arguments of `rustpaper ui [ARGS...]`.
fn parse_ui_args(args: &[String]) -> Result<UiOptions, String> {
    let mut options = UiOptions::default();
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        match arg {
            "--live" => options.live = true,
            "--no-host" => options.no_host = true,
            // Handled from the raw arguments before parsing; accepted here so
            // `rustpaper ui --console` does not fail.
            "--console" => {}
            "--snapshot" => {
                index += 1;
                let Some(dir) = args.get(index) else {
                    return Err("--snapshot needs an output directory".into());
                };
                if dir.is_empty() {
                    return Err("--snapshot needs an output directory".into());
                }
                options.snapshot = Some(PathBuf::from(dir));
            }
            "--config" => {
                index += 1;
                let Some(file) = args.get(index) else {
                    return Err("--config needs a file path".into());
                };
                if file.is_empty() {
                    return Err("--config needs a file path".into());
                }
                options.config = Some(PathBuf::from(file));
            }
            other => {
                if let Some(file) = other.strip_prefix("--config=") {
                    if file.is_empty() {
                        return Err("--config needs a file path".into());
                    }
                    options.config = Some(PathBuf::from(file));
                } else if let Some(dir) = other.strip_prefix("--snapshot=") {
                    if dir.is_empty() {
                        return Err("--snapshot needs an output directory".into());
                    }
                    options.snapshot = Some(PathBuf::from(dir));
                } else {
                    return Err(format!("unknown window argument: {other}"));
                }
            }
        }
        index += 1;
    }
    Ok(options)
}

fn run_ui_command(args: &[String], global_config: Option<&Path>) -> Result<i32, AnyError> {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        app::print_help("rustpaper ui");
        return Ok(0);
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        app::print_version();
        return Ok(0);
    }
    let options = ui_options_from_ui_command(args, global_config)?;
    cmd_ui(options)
}

/// Window options for `rustpaper ui ...`, taking `--config` either from the
/// subcommand's trailing arguments or from the top-level global flag.
fn ui_options_from_ui_command(args: &[String], global_config: Option<&Path>) -> Result<UiOptions, String> {
    let mut options = parse_ui_args(args)?;
    if options.config.is_none() {
        options.config = global_config.map(Path::to_path_buf);
    }
    Ok(options)
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

fn cmd_import(cfg_path: &Path, source: &Path) -> Result<i32, AnyError> {
    // Loading first fails early when config.json is broken.
    let mut config = Config::load(cfg_path)?;
    let entry = fe_core::import_wallpaper(&mut config, source)?;
    // Report a failed config save instead of pretending the import stuck.
    config
        .save(cfg_path)
        .map_err(|e| format!("imported \"{}\" but could not save {}: {e}", entry.title, cfg_path.display()))?;
    println!("Imported \"{}\" as {}", entry.title, entry.id);
    println!("  type:   {}", entry.wallpaper_type);
    println!("  folder: {}", entry.folder.display());
    for warning in entry.report.warnings() {
        println!("  warning [{}]: {}", warning.code, warning.message);
    }
    Ok(0)
}

fn cmd_validate(path: &Path, json_output: bool) -> Result<i32, AnyError> {
    if path.is_dir() {
        let project_path = path.join("project.json");
        if !project_path.is_file() {
            return Err(format!("{} has no project.json", path.display()).into());
        }
        let project = Project::load(&project_path)?;
        let report = project.validate(path);
        let valid = report.is_valid();
        if json_output {
            let mut value = json!({
                "kind": "folder",
                "path": path.display().to_string(),
                "title": project.title,
                "type": project.wallpaper_type.as_str(),
                "supported": project.wallpaper_type.is_supported(),
                "valid": valid,
                "issues": report.issues,
            });
            if let Some(target) = &project.application {
                value["application"] = json!({
                    "process": target.process,
                    "title_contains": target.title_contains,
                });
            }
            println!("{}", serde_json::to_string_pretty(&value)?);
        } else {
            println!("Wallpaper: {}", project.title.as_deref().unwrap_or("(untitled)"));
            println!("Folder:    {}", path.display());
            println!("Type:      {}", project.wallpaper_type);
            if let Some(target) = &project.application {
                println!(
                    "Target:    process={} title_contains={}",
                    target.process.as_deref().unwrap_or("-"),
                    target.title_contains.as_deref().unwrap_or("-")
                );
            }
            print_report(&report);
            println!("Result:    {}", if valid { "valid" } else { "invalid" });
        }
        Ok(if valid { 0 } else { 1 })
    } else if path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("pkg"))
        .unwrap_or(false)
    {
        let package = Package::open(path)?;
        let total: u64 = package.entries().iter().map(|e| e.size).sum();
        if json_output {
            let entries: Vec<_> = package
                .entries()
                .iter()
                .map(|e| json!({"path": e.path, "size": e.size}))
                .collect();
            let value = json!({
                "kind": "pkg",
                "path": path.display().to_string(),
                "version": package.version(),
                "entries": package.entries().len(),
                "total_bytes": total,
                "valid": true,
                "files": entries,
            });
            println!("{}", serde_json::to_string_pretty(&value)?);
        } else {
            println!("Scene package: {}", path.display());
            println!("Version:       {}", package.version());
            println!("Files:         {} ({})", package.entries().len(), human_size(total));
            println!("Result:        valid");
        }
        Ok(0)
    } else {
        Err(format!(
            "{} is neither a wallpaper folder nor a .pkg package",
            path.display()
        )
        .into())
    }
}

fn print_report(report: &ValidationReport) {
    if report.issues.is_empty() {
        println!("Issues:    none");
        return;
    }
    for issue in &report.issues {
        let level = match issue.severity {
            fe_core::IssueSeverity::Error => "error",
            fe_core::IssueSeverity::Warning => "warning",
        };
        println!("  {level:<8} [{}] {}", issue.code, issue.message);
    }
}

fn cmd_list(cfg_path: &Path, json_output: bool) -> Result<i32, AnyError> {
    let config = Config::load(cfg_path)?;
    let library = Library::scan(&config.library_folders);
    if json_output {
        let items: Vec<_> = library
            .entries
            .iter()
            .map(|e| {
                json!({
                    "id": e.id,
                    "title": e.title,
                    "type": e.wallpaper_type.as_str(),
                    "valid": e.valid,
                    "description": e.description,
                    "folder": e.folder.display().to_string(),
                    "assigned_to": assigned_monitors(&config, &e.id),
                    "issues": e.report.issues,
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&items)?);
        return Ok(0);
    }
    if library.entries.is_empty() {
        println!("No wallpapers found in {}", fe_core::library_dir().display());
        println!("Import one with: rustpaper import <folder-or-file>");
        return Ok(0);
    }
    let id_w = library
        .entries
        .iter()
        .map(|e| e.id.len())
        .max()
        .unwrap_or(2)
        .max(2);
    let title_w = library
        .entries
        .iter()
        .map(|e| e.title.chars().count())
        .max()
        .unwrap_or(5)
        .clamp(5, 32);
    println!("{:<id_w$}  {:<6}  {:<title_w$}  {:<8}  ASSIGNED TO", "ID", "TYPE", "TITLE", "STATUS");
    for e in &library.entries {
        let status = if e.valid { "ok" } else { "invalid" };
        let assigned = assigned_monitors(&config, &e.id).join(", ");
        let title: String = if e.title.chars().count() > title_w {
            let mut s: String = e.title.chars().take(title_w.saturating_sub(1)).collect();
            s.push('…');
            s
        } else {
            e.title.clone()
        };
        let width = title.chars().count();
        println!(
            "{:<id_w$}  {:<6}  {}{}  {:<8}  {}",
            e.id,
            e.wallpaper_type.as_str(),
            title,
            " ".repeat(title_w.saturating_sub(width)),
            status,
            if assigned.is_empty() { "-" } else { &assigned }
        );
        if !e.valid {
            for issue in e.report.errors() {
                println!("    error [{}]: {}", issue.code, issue.message);
            }
        }
    }
    let valid = library.entries.iter().filter(|e| e.valid).count();
    println!(
        "\n{} wallpaper(s), {} valid · config: {}",
        library.entries.len(),
        valid,
        cfg_path.display()
    );
    Ok(0)
}

fn assigned_monitors(config: &Config, wallpaper_id: &str) -> Vec<String> {
    let mut keys: Vec<String> = config
        .assignments
        .iter()
        .filter(|(_, v)| v.as_str() == wallpaper_id)
        .map(|(k, _)| {
            if k == "*" {
                "* (unassigned monitors)".to_string()
            } else {
                k.clone()
            }
        })
        .collect();
    keys.sort();
    keys
}

fn cmd_set(
    cfg_path: &Path,
    wallpaper: Option<&str>,
    monitor: Option<&str>,
    all: bool,
    clear: bool,
) -> Result<i32, AnyError> {
    let mut config = Config::load(cfg_path)?;
    let library = Library::scan(&config.library_folders);
    let message = apply_set(&mut config, &library, wallpaper, monitor, all, clear)?;
    config.save(cfg_path)?;
    println!("{message}");
    Ok(0)
}

/// Pure assignment logic, shared by `set` and unit tests.
fn apply_set(
    config: &mut Config,
    library: &Library,
    wallpaper: Option<&str>,
    monitor: Option<&str>,
    all: bool,
    clear: bool,
) -> Result<String, String> {
    if all && monitor.is_some() {
        return Err("--all and --monitor cannot be used together".into());
    }
    if let Some(m) = monitor {
        if m.trim().is_empty() {
            return Err("--monitor needs a non-empty monitor id".into());
        }
    }
    if clear {
        if wallpaper.is_some() {
            return Err("--clear does not take a wallpaper id".into());
        }
        if let Some(m) = monitor {
            config.clear_assignment(m);
            return Ok(format!("Cleared the assignment for monitor {m}"));
        }
        let n = config.assignments.len();
        config.assignments.clear();
        return Ok(format!("Cleared {n} assignment(s)"));
    }
    let id = wallpaper.ok_or_else(|| "missing wallpaper id (or use --clear)".to_string())?;
    if let Some(name) = fe_core::playlist_name(id) {
        let name = normalize_playlist_name(name)?;
        if !config.playlists.contains_key(&name) {
            return Err(format!("playlist '{name}' does not exist"));
        }
        let value = format!("{}{name}", fe_core::PLAYLIST_PREFIX);
        if let Some(m) = monitor {
            config.set_assignment(m, &value);
            Ok(format!("Assigned playlist \"{name}\" to monitor {m}"))
        } else if all {
            config.assign_all(&value);
            Ok(format!(
                "Assigned playlist \"{name}\" to every monitor without its own assignment"
            ))
        } else {
            Err("choose a target: --monitor <id> or --all".into())
        }
    } else {
        let entry = library
            .find(id)
            .ok_or_else(|| format!("wallpaper '{id}' is not in the library (try: rustpaper list)"))?;
        if !entry.valid {
            return Err(format!(
                "wallpaper '{id}' is invalid; run: rustpaper validate {}",
                entry.folder.display()
            ));
        }
        if !entry.wallpaper_type.is_supported() {
            return Err(format!("wallpaper '{id}' is not a supported type"));
        }
        if let Some(m) = monitor {
            config.set_assignment(m, id);
            Ok(format!("Assigned \"{}\" to monitor {m}", entry.title))
        } else if all {
            config.assign_all(id);
            Ok(format!(
                "Assigned \"{}\" to every monitor without its own assignment",
                entry.title
            ))
        } else {
            Err("choose a target: --monitor <id> or --all".into())
        }
    }
}

fn cmd_export(dir: &Path, out: &Path) -> Result<i32, AnyError> {
    if !dir.is_dir() {
        return Err(format!("{} is not a directory", dir.display()).into());
    }
    let count = fe_pkg::pack_directory(dir, out)?;
    let bytes = std::fs::metadata(out).map(|m| m.len()).unwrap_or(0);
    println!(
        "Packed {} file(s) from {} into {} ({})",
        count,
        dir.display(),
        out.display(),
        human_size(bytes)
    );
    Ok(0)
}

fn cmd_pkg_list(package: &Path, json_output: bool) -> Result<i32, AnyError> {
    let pkg = Package::open(package)?;
    let total: u64 = pkg.entries().iter().map(|e| e.size).sum();
    if json_output {
        let entries: Vec<_> = pkg
            .entries()
            .iter()
            .map(|e| json!({"path": e.path, "size": e.size, "offset": e.offset}))
            .collect();
        let value = json!({
            "package": package.display().to_string(),
            "version": pkg.version(),
            "total_bytes": total,
            "files": entries,
        });
        println!("{}", serde_json::to_string_pretty(&value)?);
        return Ok(0);
    }
    println!("Package: {}", package.display());
    println!("Version: {}", pkg.version());
    println!("Files:   {} ({})", pkg.entries().len(), human_size(total));
    let size_w = pkg
        .entries()
        .iter()
        .map(|e| human_size(e.size).len())
        .max()
        .unwrap_or(4)
        .max(4);
    for e in pkg.entries() {
        let size = human_size(e.size);
        println!("{:>size_w$}  {}", size, e.path);
    }
    Ok(0)
}

fn cmd_pkg_extract(package: &Path, out: &Path) -> Result<i32, AnyError> {
    let pkg = Package::open(package)?;
    std::fs::create_dir_all(out)?;
    // Write every file fresh: never overwrite an existing file (or follow an
    // existing symlink) inside the output folder.
    let mut written: Vec<PathBuf> = Vec::with_capacity(pkg.entries().len());
    let mut total: u64 = 0;
    for (index, entry) in pkg.entries().iter().enumerate() {
        let target = safe_join(out, &entry.path)?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let data = pkg.read_entry_by_index(index)?;
        let result = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .and_then(|mut file| std::io::Write::write_all(&mut file, &data));
        if let Err(err) = result {
            for path in &written {
                let _ = std::fs::remove_file(path);
            }
            if err.kind() == std::io::ErrorKind::AlreadyExists {
                return Err(format!(
                    "{} already exists; extract into an empty folder",
                    target.display()
                )
                .into());
            }
            return Err(format!("cannot write {}: {err}", target.display()).into());
        }
        written.push(target);
        total += data.len() as u64;
    }
    println!(
        "Extracted {} file(s) ({}) into {}",
        pkg.entries().len(),
        human_size(total),
        out.display()
    );
    Ok(0)
}

/// Joins a package-relative path under `root`, rejecting any non-normal
/// component so a hostile package cannot write outside the output folder.
fn safe_join(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let rel = Path::new(relative);
    if rel.as_os_str().is_empty() || rel.is_absolute() {
        return Err(format!("unsafe package path: {relative:?}"));
    }
    let mut out = root.to_path_buf();
    let mut components = 0usize;
    for component in rel.components() {
        match component {
            Component::Normal(segment) => {
                out.push(segment);
                components += 1;
            }
            _ => return Err(format!("unsafe package path: {relative:?}")),
        }
    }
    if components == 0 {
        return Err(format!("unsafe package path: {relative:?}"));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// v2 commands: share, playlist, settings, profile, doctor, weather
// ---------------------------------------------------------------------------

const PLAYLIST_TYPES: [&str; 5] = ["video", "web", "scene", "image", "application"];

/// Trims a playlist name and strips an optional `playlist:` prefix.
fn normalize_playlist_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    let name = name
        .strip_prefix(fe_core::PLAYLIST_PREFIX)
        .unwrap_or(name)
        .trim();
    if name.is_empty() {
        return Err("playlist name cannot be empty".into());
    }
    if name.len() > 128 {
        return Err("playlist name is too long (max 128 characters)".into());
    }
    if name.chars().any(char::is_control) {
        return Err("playlist name cannot contain control characters".into());
    }
    Ok(name.to_string())
}

fn playlist_json(config: &Config, name: &str, playlist: &Playlist) -> serde_json::Value {
    let value = format!("{}{name}", fe_core::PLAYLIST_PREFIX);
    let assigned: Vec<&str> = config
        .assignments
        .iter()
        .filter(|(_, v)| v.as_str() == value)
        .map(|(k, _)| k.as_str())
        .collect();
    json!({
        "name": name,
        "items": playlist.items,
        "interval_secs": playlist.interval_secs,
        "shuffle": playlist.shuffle,
        "tags": playlist.tags,
        "types": playlist.types,
        "assigned_to": assigned,
    })
}

/// Creates or updates a playlist in `config`. `None` arguments keep the
/// existing value (or the default for a new playlist).
fn apply_playlist_set(
    config: &mut Config,
    name: &str,
    items: Option<Vec<String>>,
    interval: Option<u64>,
    shuffle: Option<bool>,
    tags: Option<Vec<String>>,
    types: Option<Vec<String>>,
) -> Result<String, String> {
    let name = normalize_playlist_name(name)?;
    let created = !config.playlists.contains_key(&name);
    let mut playlist = config.playlists.get(&name).cloned().unwrap_or_default();
    if let Some(items) = items {
        let items: Vec<String> = items
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if items.is_empty() {
            return Err("--items needs at least one wallpaper id".into());
        }
        playlist.items = items;
    }
    if let Some(interval) = interval {
        if interval == 0 || interval > fe_core::MAX_INTERVAL_SECS {
            return Err(format!(
                "--interval must be between 1 and {} seconds",
                fe_core::MAX_INTERVAL_SECS
            ));
        }
        playlist.interval_secs = interval;
    }
    if let Some(shuffle) = shuffle {
        playlist.shuffle = shuffle;
    }
    if let Some(tags) = tags {
        playlist.tags = tags
            .into_iter()
            .map(|t| t.trim().to_ascii_lowercase())
            .filter(|t| !t.is_empty())
            .collect();
    }
    if let Some(types) = types {
        let mut clean = Vec::new();
        for kind in types {
            let kind = kind.trim().to_ascii_lowercase();
            if kind.is_empty() {
                continue;
            }
            if !PLAYLIST_TYPES.contains(&kind.as_str()) {
                return Err(format!(
                    "unknown wallpaper type '{kind}' (expected video, web, scene, image or application)"
                ));
            }
            clean.push(kind);
        }
        playlist.types = clean;
    }
    if playlist.items.is_empty() {
        return Err("a playlist needs at least one item: pass --items id1,id2".into());
    }
    playlist.sanitize();
    if playlist.items.is_empty() {
        return Err("the playlist has no usable wallpaper ids".into());
    }
    let summary = format!(
        "{} playlist \"{}\" ({} item(s), every {}s{}{}{})",
        if created { "Created" } else { "Updated" },
        name,
        playlist.items.len(),
        playlist.interval_secs,
        if playlist.shuffle { ", shuffled" } else { "" },
        if playlist.tags.is_empty() {
            String::new()
        } else {
            format!(", tags: {}", playlist.tags.join(", "))
        },
        if playlist.types.is_empty() {
            String::new()
        } else {
            format!(", types: {}", playlist.types.join(", "))
        }
    );
    config.playlists.insert(name, playlist);
    Ok(summary)
}

fn apply_playlist_assign(config: &mut Config, name: &str, monitor: &str) -> Result<String, String> {
    let name = normalize_playlist_name(name)?;
    if !config.playlists.contains_key(&name) {
        return Err(format!(
            "playlist '{name}' does not exist (create it with: rustpaper playlist set {name} --items ...)"
        ));
    }
    let monitor = monitor.trim();
    if monitor.is_empty() {
        return Err("--monitor needs a non-empty monitor id (or \"*\" for all unassigned monitors)".into());
    }
    config.set_assignment(
        monitor,
        &format!("{}{name}", fe_core::PLAYLIST_PREFIX),
    );
    Ok(format!("Assigned playlist \"{name}\" to monitor {monitor}"))
}

fn cmd_share(cfg_path: &Path, source: &str, out: &Path) -> Result<i32, AnyError> {
    let path = Path::new(source);
    let folder = if path.is_dir() {
        path.to_path_buf()
    } else {
        let config = Config::load(cfg_path)?;
        let library = Library::scan(&config.library_folders);
        library
            .find(source)
            .map(|entry| entry.folder.clone())
            .ok_or_else(|| {
                format!("'{source}' is neither a wallpaper folder nor a library wallpaper id (try: rustpaper list)")
            })?
    };
    let count = fe_core::export_share_bundle(&folder, out)?;
    let bytes = std::fs::metadata(out).map(|m| m.len()).unwrap_or(0);
    println!(
        "Shared {} -> {} ({} file(s), {})",
        folder.display(),
        out.display(),
        count,
        human_size(bytes)
    );
    Ok(0)
}

fn cmd_playlist(cfg_path: &Path, command: &PlaylistCommand) -> Result<i32, AnyError> {
    let mut config = Config::load(cfg_path)?;
    match command {
        PlaylistCommand::List { json: json_output } => {
            if *json_output {
                let list: Vec<_> = config
                    .playlists
                    .iter()
                    .map(|(name, p)| playlist_json(&config, name, p))
                    .collect();
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else if config.playlists.is_empty() {
                println!("No playlists yet. Create one with: rustpaper playlist set <name> --items id1,id2");
            } else {
                for (name, p) in &config.playlists {
                    println!(
                        "{:<title_w$}  {} item(s)  every {}s  {}{}",
                        name,
                        p.items.len(),
                        p.interval_secs,
                        if p.shuffle { "shuffle" } else { "in order" },
                        if p.tags.is_empty() && p.types.is_empty() {
                            String::new()
                        } else {
                            format!(
                                "  filters: {}{}{}",
                                p.tags.join(","),
                                if p.tags.is_empty() || p.types.is_empty() { "" } else { " " },
                                p.types.join(",")
                            )
                        },
                        title_w = 16
                    );
                }
            }
            Ok(0)
        }
        PlaylistCommand::Show { name, json: json_output } => {
            let name = normalize_playlist_name(name)?;
            let Some(p) = config.playlists.get(&name) else {
                return Err(format!("playlist '{name}' does not exist").into());
            };
            if *json_output {
                let value = playlist_json(&config, &name, p);
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else {
                println!("Playlist: {name}");
                println!("Interval: {}s", p.interval_secs);
                println!("Order:    {}", if p.shuffle { "deterministic shuffle" } else { "as listed" });
                println!("Items:    {}", p.items.join(", "));
                if !p.tags.is_empty() {
                    println!("Tags:     {}", p.tags.join(", "));
                }
                if !p.types.is_empty() {
                    println!("Types:    {}", p.types.join(", "));
                }
            }
            Ok(0)
        }
        PlaylistCommand::Set {
            name,
            items,
            interval,
            shuffle,
            no_shuffle,
            tags,
            types,
        } => {
            let items = (!items.is_empty()).then(|| items.clone());
            let tags = (!tags.is_empty()).then(|| tags.clone());
            let types = (!types.is_empty()).then(|| types.clone());
            let shuffle = if *shuffle {
                Some(true)
            } else if *no_shuffle {
                Some(false)
            } else {
                None
            };
            let message = apply_playlist_set(
                &mut config,
                name,
                items,
                *interval,
                shuffle,
                tags,
                types,
            )?;
            config.save(cfg_path)?;
            println!("{message}");
            Ok(0)
        }
        PlaylistCommand::Assign { name, monitor } => {
            let message = apply_playlist_assign(&mut config, name, monitor)?;
            config.save(cfg_path)?;
            println!("{message}");
            Ok(0)
        }
        PlaylistCommand::Remove { name } => {
            let name = normalize_playlist_name(name)?;
            if config.playlists.remove(&name).is_none() {
                return Err(format!("playlist '{name}' does not exist").into());
            }
            // Drop assignments that pointed at the removed playlist.
            let value = format!("{}{name}", fe_core::PLAYLIST_PREFIX);
            config.assignments.retain(|_, v| v.as_str() != value);
            config.save(cfg_path)?;
            println!("Removed playlist \"{name}\"");
            Ok(0)
        }
        PlaylistCommand::Pick {
            name,
            elapsed,
            json: json_output,
        } => {
            let name = normalize_playlist_name(name)?;
            let Some(playlist) = config.playlists.get(&name).cloned() else {
                return Err(format!("playlist '{name}' does not exist").into());
            };
            let library = Library::scan(&config.library_folders);
            let items = playlist.resolve_items(&library);
            let picked = playlist.pick(&items, *elapsed);
            if *json_output {
                let value = json!({
                    "playlist": name,
                    "elapsed_secs": elapsed,
                    "items": items,
                    "picked": picked,
                });
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else {
                match picked {
                    Some(id) => println!("{id}"),
                    None => {
                        println!("Playlist \"{name}\" has no playable items at {elapsed}s");
                    }
                }
            }
            Ok(0)
        }
    }
}

fn settings_backup_path(cfg_path: &Path) -> PathBuf {
    let mut name = cfg_path.as_os_str().to_os_string();
    name.push(".bak");
    PathBuf::from(name)
}

fn settings_summary(config: &Config) -> String {
    let mut lines = Vec::new();
    lines.push(format!("Config version:  {}", config.version));
    lines.push(format!("FPS cap:         {}", config.fps_cap));
    lines.push(format!(
        "Pause rules:     fullscreen={} lock={} battery={} manual={}",
        config.pause.on_fullscreen, config.pause.on_lock, config.pause.on_battery, config.manual_pause
    ));
    lines.push(format!("Library folders: {}", config.library_folders.len()));
    lines.push(format!("Assignments:     {}", config.assignments.len()));
    lines.push(format!("Playlists:       {}", config.playlists.len()));
    lines.push(format!("Profiles:        {}", config.presets.len()));
    lines.push(format!(
        "Display:         fit={} brightness={} align=({}, {}) hdr={} multi-monitor={}",
        config.display.fit,
        config.display.brightness,
        config.display.align_x,
        config.display.align_y,
        config.display.hdr,
        config.display.multi_monitor
    ));
    lines.push(format!(
        "Performance:     gpu={} reduced_motion={} pause_on_covered={} idle_fps={}",
        config.performance.gpu,
        config.performance.reduced_motion,
        config.performance.pause_on_covered,
        config.performance.idle_fps
    ));
    lines.push(format!(
        "Audio:           loopback={} microphone={} gain={}",
        config.audio.loopback, config.audio.microphone, config.audio.gain
    ));
    lines.push(format!(
        "Rules:           app_rules={} schedules={} weather_enabled={} weather_current={}",
        config.rules.apps.len(),
        config.rules.schedules.len(),
        config.rules.weather.enabled,
        config.rules.weather.current.as_deref().unwrap_or("-")
    ));
    lines.push(format!(
        "Desktop:         tray={} close_to_tray={} autostart={} hotkeys={}",
        config.desktop.tray, config.desktop.close_to_tray, config.desktop.autostart, config.desktop.hotkeys
    ));
    lines.push(format!("Theme accent:    {}", config.theme.accent));
    lines.push(format!("Overrides:       {}", config.overrides.len()));
    lines.join("\n")
}

fn cmd_settings(cfg_path: &Path, command: &SettingsCommand) -> Result<i32, AnyError> {
    match command {
        SettingsCommand::Export { file } => {
            let config = Config::load(cfg_path)?;
            config.export_settings(file)?;
            println!("Exported settings to {}", file.display());
            Ok(0)
        }
        SettingsCommand::Import { file } => {
            let imported = Config::import_settings(file)?;
            let backup = settings_backup_path(cfg_path);
            let mut backed_up = false;
            if cfg_path.is_file() {
                std::fs::copy(cfg_path, &backup)?;
                backed_up = true;
            }
            imported.save(cfg_path)?;
            println!("Imported settings from {}", file.display());
            if backed_up {
                println!("  previous settings kept at {}", backup.display());
            }
            println!("  {} assignment(s), {} playlist(s), {} profile(s)", imported.assignments.len(), imported.playlists.len(), imported.presets.len());
            Ok(0)
        }
        SettingsCommand::Show { json: json_output } => {
            let config = Config::load(cfg_path)?;
            if *json_output {
                println!("{}", serde_json::to_string_pretty(&config)?);
            } else {
                println!("Settings: {}", cfg_path.display());
                println!("{}", settings_summary(&config));
            }
            Ok(0)
        }
    }
}

fn cmd_profile(cfg_path: &Path, command: &ProfileCommand) -> Result<i32, AnyError> {
    let mut config = Config::load(cfg_path)?;
    match command {
        ProfileCommand::List => {
            if config.presets.is_empty() {
                println!("No profiles saved. Save one with: rustpaper profile save <name>");
            } else {
                for (name, saved) in &config.presets {
                    println!("{:<20}  {} assignment(s)", name, saved.len());
                }
            }
            Ok(0)
        }
        ProfileCommand::Save { name } => {
            let name = name.trim();
            if name.is_empty() {
                return Err("profile name cannot be empty".into());
            }
            config.save_preset(name);
            let Some(saved) = config.presets.get(name) else {
                return Err(format!("could not save profile '{name}' (invalid name or too many profiles)").into());
            };
            let count = saved.len();
            config.save(cfg_path)?;
            println!("Saved profile \"{name}\" ({count} assignment(s))");
            Ok(0)
        }
        ProfileCommand::Apply { name } => {
            let name = name.trim();
            if !config.apply_preset(name) {
                return Err(format!("profile '{name}' does not exist (see: rustpaper profile list)").into());
            }
            config.save(cfg_path)?;
            println!("Applied profile \"{name}\"");
            Ok(0)
        }
    }
}

fn apply_weather(config: &mut Config, command: &WeatherCommand) -> Result<String, String> {
    match command {
        WeatherCommand::Set { condition } => {
            let condition = fe_core::normalize_condition(condition);
            if condition.is_empty() || condition.len() > 64 {
                return Err("weather condition must be 1..=64 characters".into());
            }
            config.rules.weather.enabled = true;
            config.rules.weather.current = Some(condition.clone());
            let mapped = config.rules.weather.conditions.contains_key(&condition);
            Ok(format!(
                "Weather rule enabled: current condition is \"{condition}\"{}",
                if mapped {
                    ""
                } else {
                    " (no wallpaper mapped yet; use: rustpaper weather map <condition> <wallpaper>)"
                }
            ))
        }
        WeatherCommand::Off => {
            config.rules.weather.enabled = false;
            Ok("Weather rule disabled".into())
        }
        WeatherCommand::Map { condition, wallpaper } => {
            let condition = fe_core::normalize_condition(condition);
            if condition.is_empty() || condition.len() > 64 {
                return Err("weather condition must be 1..=64 characters".into());
            }
            let wallpaper = wallpaper.trim();
            if wallpaper.is_empty() {
                return Err("wallpaper id cannot be empty".into());
            }
            config
                .rules
                .weather
                .conditions
                .insert(condition.clone(), wallpaper.to_string());
            Ok(format!("Mapped weather \"{condition}\" to {wallpaper}"))
        }
        WeatherCommand::Clear { condition } => match condition {
            Some(condition) => {
                let condition = fe_core::normalize_condition(condition);
                if config.rules.weather.conditions.remove(&condition).is_some() {
                    Ok(format!("Removed the weather mapping for \"{condition}\""))
                } else {
                    Ok(format!("No weather mapping for \"{condition}\""))
                }
            }
            None => {
                let count = config.rules.weather.conditions.len();
                config.rules.weather.conditions.clear();
                Ok(format!("Cleared {count} weather mapping(s)"))
            }
        },
    }
}

fn cmd_weather(cfg_path: &Path, command: &WeatherCommand) -> Result<i32, AnyError> {
    let mut config = Config::load(cfg_path)?;
    let message = apply_weather(&mut config, command)?;
    config.save(cfg_path)?;
    println!("{message}");
    Ok(0)
}

fn doctor_value(cfg_path: &Path) -> Result<serde_json::Value, AnyError> {
    let config = Config::load(cfg_path)?;
    let library = Library::scan(&config.library_folders);
    let total = library.entries.len();
    let valid = library.entries.iter().filter(|e| e.valid).count();
    let invalid: Vec<_> = library
        .entries
        .iter()
        .filter(|e| !e.valid)
        .map(|e| {
            let errors: Vec<_> = e
                .report
                .errors()
                .map(|i| json!({"code": i.code, "message": i.message}))
                .collect();
            json!({
                "id": e.id,
                "title": e.title,
                "folder": e.folder.display().to_string(),
                "errors": errors,
            })
        })
        .collect();
    Ok(json!({
        "config": cfg_path.display().to_string(),
        "config_version": config.version,
        "library_dir": fe_core::library_dir().display().to_string(),
        "log_file": logfile::log_file_path().display().to_string(),
        "library_folders": config.library_folders.len(),
        "wallpapers": total,
        "valid": valid,
        "invalid": invalid,
        "playlists": config.playlists.len(),
        "profiles": config.presets.len(),
        "app_rules": config.rules.apps.len(),
        "schedules": config.rules.schedules.len(),
        "weather_enabled": config.rules.weather.enabled,
        "assignments": config.assignments.len(),
    }))
}

fn cmd_doctor(cfg_path: &Path, json_output: bool) -> Result<i32, AnyError> {
    let value = doctor_value(cfg_path)?;
    if json_output {
        println!("{}", serde_json::to_string_pretty(&value)?);
        return Ok(0);
    }
    println!("Config:     {} (version {})", value["config"].as_str().unwrap_or("?"), value["config_version"]);
    println!("Library:    {}", value["library_dir"].as_str().unwrap_or("?"));
    println!("Log file:   {}", value["log_file"].as_str().unwrap_or("?"));
    println!(
        "Wallpapers: {} total, {} valid, {} invalid",
        value["wallpapers"], value["valid"], value["invalid"].as_array().map(|a| a.len()).unwrap_or(0)
    );
    println!(
        "Features:   {} playlist(s), {} profile(s), {} app rule(s), {} schedule(s), weather {}",
        value["playlists"],
        value["profiles"],
        value["app_rules"],
        value["schedules"],
        if value["weather_enabled"].as_bool().unwrap_or(false) { "enabled" } else { "off" }
    );
    if let Some(invalid) = value["invalid"].as_array() {
        for entry in invalid {
            let id = entry["id"].as_str().unwrap_or("?");
            let first = entry["errors"]
                .as_array()
                .and_then(|a| a.first())
                .and_then(|e| e["message"].as_str())
                .unwrap_or("invalid");
            println!("  invalid [{id}]: {first}");
        }
    }
    println!("Result:     ok");
    Ok(0)
}

fn cmd_ui(options: UiOptions) -> Result<i32, AnyError> {
    // The window runs in this same process; there is no second executable.
    app::run(options)?;
    Ok(0)
}

fn cmd_run(cfg_path: &Path) -> Result<i32, AnyError> {
    #[cfg(windows)]
    {
        fe_host::run_daemon(cfg_path)?;
        Ok(0)
    }
    #[cfg(not(windows))]
    {
        let _ = cfg_path;
        Err("the live wallpaper host runs only on Windows 10/11".into())
    }
}

fn human_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if (bytes as f64) < MB {
        format!("{:.1} KB", bytes as f64 / KB)
    } else {
        format!("{:.2} MB", bytes as f64 / MB)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write_wallpaper(root: &Path, folder: &str, project: &str, files: &[(&str, &[u8])]) -> PathBuf {
        let dir = root.join(folder);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("project.json"), project).unwrap();
        for (name, data) in files {
            let path = dir.join(name);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(path, data).unwrap();
        }
        dir
    }

    #[test]
    fn parses_all_subcommands() {
        let cli = Cli::try_parse_from(["rustpaper", "--config", "c.json", "list", "--json"]).unwrap();
        assert_eq!(cli.config, Some(PathBuf::from("c.json")));
        assert!(matches!(cli.command, Some(Command::List { json: true })));

        let cli = Cli::try_parse_from(["rustpaper", "set", "aurora", "--monitor", "D1"]).unwrap();
        match cli.command {
            Some(Command::Set { wallpaper, monitor, all, clear }) => {
                assert_eq!(wallpaper.as_deref(), Some("aurora"));
                assert_eq!(monitor.as_deref(), Some("D1"));
                assert!(!all && !clear);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let cli = Cli::try_parse_from(["rustpaper", "set", "--clear", "--all"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Set { clear: true, all: true, .. })));

        let cli = Cli::try_parse_from(["rustpaper", "export", "scene", "-o", "out.pkg"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Export { .. })));

        let cli = Cli::try_parse_from(["rustpaper", "pkg", "extract", "a.pkg", "out"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Pkg { command: PkgCommand::Extract { .. } })
        ));

        let cli = Cli::try_parse_from(["rustpaper", "validate", "x", "--json"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Validate { json: true, .. })));

        assert!(Cli::try_parse_from(["rustpaper", "import"]).is_err());
        assert!(Cli::try_parse_from(["rustpaper", "set", "a", "--monitor", "x", "--all"]).is_err());
        assert!(Cli::try_parse_from(["rustpaper", "nonsense"]).is_err());
    }

    #[test]
    fn no_arguments_selects_the_window_mode() {
        let cli = Cli::try_parse_from(["rustpaper"]).unwrap();
        assert!(cli.command.is_none());
        assert!(!cli.daemon && !cli.live && !cli.no_host);
        assert!(cli.snapshot.is_none());
        assert_eq!(ui_options_from_cli(&cli), UiOptions::default());
    }

    #[test]
    fn top_level_app_flags_parse_without_a_subcommand() {
        let cli = Cli::try_parse_from([
            "rustpaper",
            "--daemon",
        ])
        .unwrap();
        assert!(cli.daemon);
        assert!(cli.command.is_none());

        let cli = Cli::try_parse_from([
            "rustpaper",
            "--snapshot",
            "out",
            "--live",
            "--no-host",
        ])
        .unwrap();
        assert!(cli.command.is_none());
        let options = ui_options_from_cli(&cli);
        assert_eq!(options.snapshot, Some(PathBuf::from("out")));
        assert!(options.live && options.no_host);

        // `--config` stays global and works in front of window flags.
        let cli = Cli::try_parse_from(["rustpaper", "--config", "c.json", "--snapshot", "o"]).unwrap();
        assert_eq!(cli.config, Some(PathBuf::from("c.json")));
        assert!(matches!(cli.snapshot, Some(ref p) if p == Path::new("o")));
    }

    #[test]
    fn ui_subcommand_takes_window_flags_in_process() {
        let cli = Cli::try_parse_from([
            "rustpaper",
            "ui",
            "--live",
            "--no-host",
            "--snapshot",
            "shots",
        ])
        .unwrap();
        match cli.command {
            Some(Command::Ui { args }) => {
                let options = parse_ui_args(&args).unwrap();
                assert!(options.live && options.no_host);
                assert_eq!(options.snapshot, Some(PathBuf::from("shots")));
            }
            other => panic!("unexpected command: {other:?}"),
        }
        assert_eq!(parse_ui_args(&[]).unwrap(), UiOptions::default());
        assert!(parse_ui_args(&["--snapshot".to_string()]).is_err());
        assert!(parse_ui_args(&["--snapshot".to_string(), String::new()]).is_err());
        assert!(parse_ui_args(&["--bogus".to_string()]).is_err());
    }

    #[test]
    fn config_flag_reaches_window_options() {
        // Top-level: `rustpaper --config custom.json`
        let cli = Cli::try_parse_from(["rustpaper", "--config", "custom.json"]).unwrap();
        let options = ui_options_from_cli(&cli);
        assert_eq!(options.config, Some(PathBuf::from("custom.json")));
        assert!(!options.live && !options.no_host && options.snapshot.is_none());

        // `rustpaper ui --config custom.json --no-host`: clap treats the
        // global `--config` as a top-level flag, so it reaches the window via
        // the global fallback.
        let cli = Cli::try_parse_from(["rustpaper", "ui", "--config", "custom.json", "--no-host"]).unwrap();
        let global = cli.config.clone();
        assert_eq!(global, Some(PathBuf::from("custom.json")));
        match cli.command {
            Some(Command::Ui { args }) => {
                let options = ui_options_from_ui_command(&args, global.as_deref()).unwrap();
                assert_eq!(options.config, Some(PathBuf::from("custom.json")));
                assert!(options.no_host);
                // Trailing `--config` still works when it lands in `args`.
                let options = ui_options_from_ui_command(
                    &["--config".to_string(), "other.json".to_string(), "--live".to_string()],
                    global.as_deref(),
                )
                .unwrap();
                assert_eq!(options.config, Some(PathBuf::from("other.json")));
                assert!(options.live);
                let options = ui_options_from_ui_command(&["--live".to_string()], None).unwrap();
                assert_eq!(options.config, None);
            }
            other => panic!("unexpected command: {other:?}"),
        }
        let options = parse_ui_args(&["--config=custom.json".to_string(), "--live".to_string()]).unwrap();
        assert_eq!(options.config, Some(PathBuf::from("custom.json")));
        assert!(options.live);
        assert!(parse_ui_args(&["--config".to_string()]).is_err());
        assert!(parse_ui_args(&["--config=".to_string()]).is_err());
        let dir = parse_ui_args(&["--snapshot=out".to_string()]).unwrap();
        assert_eq!(dir.snapshot, Some(PathBuf::from("out")));
    }

    #[test]
    fn extract_refuses_to_overwrite_existing_files() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("scene");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("scene.json"), br#"{"objects":[]}"#).unwrap();
        fs::write(src.join("notes.txt"), b"new").unwrap();
        let pkg = tmp.path().join("scene.pkg");
        assert_eq!(cmd_export(&src, &pkg).unwrap(), 0);

        let out = tmp.path().join("out");
        fs::create_dir_all(&out).unwrap();
        fs::write(out.join("notes.txt"), b"keep me").unwrap();
        let err = cmd_pkg_extract(&pkg, &out).unwrap_err().to_string();
        assert!(err.contains("already exists"), "unexpected error: {err}");
        assert_eq!(fs::read(out.join("notes.txt")).unwrap(), b"keep me");
        // Files written before the clash are rolled back.
        assert!(!out.join("scene.json").exists());
    }

    fn sample_library() -> (tempfile::TempDir, Library) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let scenes = root.join("scenes");
        write_wallpaper(
            &scenes,
            "aurora",
            r#"{"title":"Aurora","type":"web","file":"index.html"}"#,
            &[("index.html", b"<html></html>")],
        );
        write_wallpaper(
            &scenes,
            "bad-app",
            r#"{"title":"Bad App","type":"application","file":"x.exe"}"#,
            &[("x.exe", b"MZ")],
        );
        let library = Library::scan_dirs(&[scenes]);
        (tmp, library)
    }

    #[test]
    fn apply_set_assigns_wildcard_and_clears() {
        let (_tmp, library) = sample_library();
        let mut config = Config::default();
        let msg = apply_set(&mut config, &library, Some("aurora"), Some("D1"), false, false).unwrap();
        assert!(msg.contains("Aurora") && msg.contains("D1"));
        assert_eq!(config.assignment_for("D1"), Some("aurora"));
        assert_eq!(config.assignment_for("D2"), None);

        apply_set(&mut config, &library, Some("aurora"), None, true, false).unwrap();
        assert_eq!(config.assignment_for("D2"), Some("aurora"));
        assert_eq!(config.assignments.get("*").map(String::as_str), Some("aurora"));

        apply_set(&mut config, &library, None, Some("D1"), false, true).unwrap();
        assert_eq!(config.assignment_for("D1"), Some("aurora")); // still via wildcard
        apply_set(&mut config, &library, None, None, true, true).unwrap();
        assert!(config.assignments.is_empty());
        assert_eq!(config.assignment_for("D1"), None);
    }

    #[test]
    fn apply_set_rejects_bad_input() {
        let (_tmp, library) = sample_library();
        let mut config = Config::default();
        assert!(apply_set(&mut config, &library, Some("missing"), Some("D1"), false, false).is_err());
        assert!(apply_set(&mut config, &library, Some("bad-app"), Some("D1"), false, false).is_err());
        assert!(apply_set(&mut config, &library, Some("aurora"), None, false, false).is_err());
        assert!(apply_set(&mut config, &library, None, Some("D1"), false, false).is_err());
        assert!(apply_set(&mut config, &library, Some("aurora"), Some("D1"), false, true).is_err());
        assert!(apply_set(&mut config, &library, Some("aurora"), Some("D1"), true, false).is_err());
        assert!(apply_set(&mut config, &library, Some("aurora"), Some("  "), false, false).is_err());
        assert!(apply_set(&mut config, &library, Some("aurora"), Some("  "), false, true).is_err());
        assert!(config.assignments.is_empty());
    }

    #[test]
    fn safe_join_rejects_traversal_and_absolute_paths() {
        let root = Path::new("out");
        assert_eq!(safe_join(root, "textures/a.png").unwrap(), root.join("textures").join("a.png"));
        assert!(safe_join(root, "../evil.txt").is_err());
        assert!(safe_join(root, "a/../../evil.txt").is_err());
        assert!(safe_join(root, "/etc/passwd").is_err());
        assert!(safe_join(root, "a//b").is_ok());
        assert!(safe_join(root, "").is_err());
        assert!(safe_join(root, "C:\\Windows\\x").is_err() || cfg!(not(windows)));
    }

    #[test]
    fn validate_folder_and_pkg_report_exit_codes() {
        let tmp = tempfile::tempdir().unwrap();
        let good = write_wallpaper(
            tmp.path(),
            "good",
            r#"{"title":"Good","type":"web","file":"index.html"}"#,
            &[("index.html", b"<html></html>")],
        );
        assert_eq!(cmd_validate(&good, true).unwrap(), 0);
        assert_eq!(cmd_validate(&good, false).unwrap(), 0);

        let bad = write_wallpaper(
            tmp.path(),
            "bad",
            r#"{"title":"Bad","type":"application","file":"x.exe"}"#,
            &[("x.exe", b"MZ")],
        );
        assert_eq!(cmd_validate(&bad, true).unwrap(), 1);
        assert_eq!(cmd_validate(&bad, false).unwrap(), 1);

        let empty = tmp.path().join("empty");
        fs::create_dir_all(&empty).unwrap();
        assert!(cmd_validate(&empty, false).is_err());
        let txt = tmp.path().join("notes.txt");
        fs::write(&txt, b"x").unwrap();
        assert!(cmd_validate(&txt, false).is_err());
    }

    #[test]
    fn export_list_and_extract_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("scene");
        fs::create_dir_all(src.join("textures")).unwrap();
        fs::write(src.join("scene.json"), br#"{"objects":[]}"#).unwrap();
        fs::write(src.join("textures").join("paper.tex"), vec![7u8; 2048]).unwrap();
        let pkg = tmp.path().join("scene.pkg");
        assert_eq!(cmd_export(&src, &pkg).unwrap(), 0);
        assert!(pkg.is_file());

        assert_eq!(cmd_pkg_list(&pkg, false).unwrap(), 0);
        assert_eq!(cmd_pkg_list(&pkg, true).unwrap(), 0);
        assert_eq!(cmd_validate(&pkg, true).unwrap(), 0);

        let out = tmp.path().join("extracted");
        assert_eq!(cmd_pkg_extract(&pkg, &out).unwrap(), 0);
        assert_eq!(fs::read(out.join("scene.json")).unwrap(), br#"{"objects":[]}"#);
        assert_eq!(fs::read(out.join("textures").join("paper.tex")).unwrap(), vec![7u8; 2048]);

        assert!(cmd_export(&tmp.path().join("missing"), &pkg).is_err());
    }

    #[test]
    fn human_sizes() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(3 * 1024 * 1024), "3.00 MB");
    }

    #[test]
    fn list_reads_config_assignments_without_touching_env() {
        let (_tmp, library) = sample_library();
        let mut config = Config::default();
        config.assignments.insert("D2".into(), "aurora".into());
        config.assignments.insert("D1".into(), "aurora".into());
        config.assignments.insert("*".into(), "aurora".into());
        let mut assigned = assigned_monitors(&config, "aurora");
        assert_eq!(assigned.remove(0), "* (unassigned monitors)");
        assert_eq!(assigned, vec!["D1", "D2"]);
        assert!(assigned_monitors(&config, "bad-app").is_empty());
        assert!(library.find("aurora").unwrap().valid);
    }

    #[test]
    fn playlist_helpers_validate_input() {
        assert_eq!(normalize_playlist_name(" night ").unwrap(), "night");
        assert_eq!(normalize_playlist_name("playlist:night").unwrap(), "night");
        assert!(normalize_playlist_name("   ").is_err());
        assert!(normalize_playlist_name("playlist:").is_err());
        assert!(normalize_playlist_name(&"a".repeat(129)).is_err());
        assert!(normalize_playlist_name("bad\u{1}").is_err());

        let mut config = Config::default();
        let msg = apply_playlist_set(
            &mut config,
            "night",
            Some(vec!["a".into(), " b ".into(), "".into()]),
            Some(30),
            Some(true),
            Some(vec![" Calm ".into(), "".into()]),
            Some(vec![" SCENE ".into(), "video".into()]),
        )
        .unwrap();
        assert!(msg.contains("Created playlist"), "{msg}");
        let expected = config.playlists["night"].clone();
        assert_eq!(expected.items, vec!["a", "b"]);
        assert_eq!(expected.interval_secs, 30);
        assert!(expected.shuffle);
        assert_eq!(expected.tags, vec!["calm"]);
        assert_eq!(expected.types, vec!["scene", "video"]);

        // Updating without arguments keeps items, interval, shuffle and filters.
        let msg = apply_playlist_set(&mut config, "night", None, None, None, None, None).unwrap();
        assert!(msg.contains("Updated playlist"), "{msg}");
        assert_eq!(config.playlists["night"], expected);

        // Validation errors leave the stored playlist untouched.
        assert!(apply_playlist_set(&mut config, "night", None, Some(0), None, None, None).is_err());
        assert!(apply_playlist_set(&mut config, "night", None, Some(fe_core::MAX_INTERVAL_SECS + 1), None, None, None).is_err());
        assert!(apply_playlist_set(&mut config, "night", None, None, None, None, Some(vec!["hologram".into()])).is_err());
        assert!(apply_playlist_set(&mut config, "new", Some(vec![" ".into()]), None, None, None, None).is_err());
        assert!(apply_playlist_set(&mut config, "new", None, None, None, None, None).is_err());
        assert_eq!(config.playlists.len(), 1);
        assert_eq!(config.playlists["night"].interval_secs, 30);

        let msg = apply_playlist_assign(&mut config, "playlist:night", "D1").unwrap();
        assert!(msg.contains("night") && msg.contains("D1"));
        assert_eq!(config.assignment_for("D1"), Some("playlist:night"));
        assert!(apply_playlist_assign(&mut config, "missing", "D1").is_err());
        assert!(apply_playlist_assign(&mut config, "night", "  ").is_err());
    }

    #[test]
    fn playlist_json_lists_assignments() {
        let mut config = Config::default();
        apply_playlist_set(
            &mut config,
            "night",
            Some(vec!["a".into(), "b".into()]),
            Some(12),
            Some(false),
            None,
            None,
        )
        .unwrap();
        apply_playlist_assign(&mut config, "night", "D1").unwrap();
        apply_playlist_assign(&mut config, "night", "*").unwrap();
        let value = playlist_json(&config, "night", &config.playlists["night"]);
        assert_eq!(value["name"], "night");
        assert_eq!(value["items"], serde_json::json!(["a", "b"]));
        assert_eq!(value["interval_secs"], 12);
        assert_eq!(value["shuffle"], false);
        assert_eq!(value["assigned_to"], serde_json::json!(["*", "D1"]));
    }

    #[test]
    fn weather_helpers_cover_set_map_clear_and_errors() {
        let mut config = Config::default();
        assert!(!config.rules.weather.enabled);
        let msg = apply_weather(&mut config, &WeatherCommand::Set { condition: " RAIN ".into() }).unwrap();
        assert!(msg.contains("rain") && msg.contains("no wallpaper mapped"));
        assert!(config.rules.weather.enabled);
        assert_eq!(config.rules.weather.current.as_deref(), Some("rain"));

        apply_weather(&mut config, &WeatherCommand::Map { condition: "Rain".into(), wallpaper: " rain-wall ".into() }).unwrap();
        assert_eq!(config.rules.weather.conditions.get("rain").map(String::as_str), Some("rain-wall"));
        assert_eq!(config.rules.weather.active_wallpaper(), Some("rain-wall"));
        let msg = apply_weather(&mut config, &WeatherCommand::Set { condition: "rain".into() }).unwrap();
        assert!(!msg.contains("no wallpaper mapped"), "{msg}");

        apply_weather(&mut config, &WeatherCommand::Off).unwrap();
        assert!(!config.rules.weather.enabled);
        let msg = apply_weather(&mut config, &WeatherCommand::Clear { condition: Some("rain".into()) }).unwrap();
        assert!(msg.contains("Removed"));
        assert!(config.rules.weather.conditions.is_empty());
        let msg = apply_weather(&mut config, &WeatherCommand::Clear { condition: Some("rain".into()) }).unwrap();
        assert!(msg.contains("No weather mapping"));
        apply_weather(&mut config, &WeatherCommand::Map { condition: "snow".into(), wallpaper: "s".into() }).unwrap();
        apply_weather(&mut config, &WeatherCommand::Map { condition: "fog".into(), wallpaper: "f".into() }).unwrap();
        let msg = apply_weather(&mut config, &WeatherCommand::Clear { condition: None }).unwrap();
        assert!(msg.contains("Cleared 2"));
        assert!(config.rules.weather.conditions.is_empty());

        assert!(apply_weather(&mut config, &WeatherCommand::Set { condition: "  ".into() }).is_err());
        assert!(apply_weather(&mut config, &WeatherCommand::Map { condition: "rain".into(), wallpaper: "  ".into() }).is_err());
    }

    #[test]
    fn settings_backup_and_summary_helpers() {
        assert_eq!(settings_backup_path(Path::new("/tmp/x/config.json")), PathBuf::from("/tmp/x/config.json.bak"));
        let config = Config::default();
        let summary = settings_summary(&config);
        assert!(summary.contains("Config version:  2"));
        assert!(summary.contains("fit=cover"));
        assert!(summary.contains("weather_enabled=false"));
    }
}
