//! `rustpaper`: the single RustPaper executable. With no arguments it opens
//! the library window; subcommands import, validate, list, assign, pack and
//! inspect scene packages; flags launch the window, render headless snapshots
//! or run the Windows host daemon.

use std::path::{Component, Path, PathBuf};

use clap::{Parser, Subcommand};
use fe_core::{Config, Library, Project, ValidationReport, WallpaperType};
use fe_pkg::Package;
use fe_ui::app::{self, UiOptions};
use serde_json::json;

type AnyError = Box<dyn std::error::Error>;

#[derive(Parser, Debug)]
#[command(
    name = "rustpaper",
    version,
    about = "RustPaper: free, local live wallpapers for Windows 10/11",
    long_about = "RustPaper opens the wallpaper library window when run without a command.\n\nUse a subcommand for scripted library, assignment and scene package tasks, or the top-level flags to control the host daemon and headless snapshots.",
    after_help = "Run with no arguments to open the library window.\n\nExamples:\n  rustpaper                              Open the RustPaper window\n  rustpaper --snapshot docs/screenshots  Render UI screenshots headlessly\n  rustpaper --daemon                     Run only the wallpaper host\n  rustpaper import .\\MyScene\n  rustpaper list\n  rustpaper set aurora --monitor \\\\.\\DISPLAY1"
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

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug, Clone)]
enum Command {
    /// Import a wallpaper folder, video or image into the local library
    Import {
        /// Wallpaper folder (with project.json) or a video/image file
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
    match run() {
        Ok(code) => {
            if code != 0 {
                std::process::exit(code);
            }
        }
        Err(err) => {
            eprintln!("error: {err}");
            std::process::exit(1);
        }
    }
}

fn run() -> Result<i32, AnyError> {
    // `try_init` keeps repeated initialisation harmless (for example when the
    // window launches the host in-process).
    let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn"))
        .try_init();
    let cli = Cli::parse();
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
            let value = json!({
                "kind": "folder",
                "path": path.display().to_string(),
                "title": project.title,
                "type": project.wallpaper_type.as_str(),
                "supported": project.wallpaper_type.is_supported(),
                "valid": valid,
                "issues": report.issues,
            });
            println!("{}", serde_json::to_string_pretty(&value)?);
        } else {
            println!("Wallpaper: {}", project.title.as_deref().unwrap_or("(untitled)"));
            println!("Folder:    {}", path.display());
            println!("Type:      {}", project.wallpaper_type);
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
        .max(5)
        .min(32);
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
    let entry = library
        .find(id)
        .ok_or_else(|| format!("wallpaper '{id}' is not in the library (try: rustpaper list)"))?;
    if !entry.valid {
        return Err(format!(
            "wallpaper '{id}' is invalid; run: rustpaper validate {}",
            entry.folder.display()
        ));
    }
    if entry.wallpaper_type == WallpaperType::Application || !entry.wallpaper_type.is_supported() {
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
}
