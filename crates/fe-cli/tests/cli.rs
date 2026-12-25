//! End-to-end tests for the `rustpaper` executable. Each test runs the real
//! binary with its own `RUSTPAPER_HOME`, so nothing touches the user's data.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Sandbox {
    dir: tempfile::TempDir,
}

impl Sandbox {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_rustpaper"))
            .args(args)
            .env("RUSTPAPER_HOME", self.home())
            .output()
            .expect("failed to run rustpaper")
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "rustpaper {args:?} failed with {:?}\nstdout: {}\nstderr: {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn code(&self, args: &[&str]) -> i32 {
        self.run(args).status.code().unwrap_or(-1)
    }

    fn config(&self) -> serde_json::Value {
        let text = fs::read_to_string(self.home().join("config.json")).unwrap();
        serde_json::from_str(&text).unwrap()
    }
}

fn write_wallpaper(root: &Path, folder: &str, project: &str, files: &[(&str, &str)]) -> PathBuf {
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

fn web_wallpaper(root: &Path, folder: &str, title: &str, tags: &str) -> PathBuf {
    write_wallpaper(
        root,
        folder,
        &format!(
            r#"{{"title":"{title}","type":"web","file":"index.html","preview":"preview.png","tags":[{tags}]}}"#
        ),
        &[
            ("index.html", "<html><body>hi</body></html>"),
            ("preview.png", "x"),
            ("js/app.js", "console.log(1)"),
        ],
    )
}

#[test]
fn share_import_roundtrip_and_validate_application() {
    let sb = Sandbox::new();
    let src = sb.dir.path().join("src");
    let wall = web_wallpaper(&src, "Aurora Boreal", "Aurora Boreal", "\"calm\",\"night\"");

    // Share a folder into a .rpkg bundle (the bundle file stem becomes the
    // library id when it is imported).
    let bundle = sb.dir.path().join("aurora-boreal.rpkg");
    let out = sb.ok(&["share", wall.to_str().unwrap(), "-o", bundle.to_str().unwrap()]);
    assert!(out.contains("Shared"), "{out}");
    assert!(out.contains("4 file(s)"), "{out}");
    assert!(bundle.is_file());

    // Import the bundle into the library.
    let out = sb.ok(&["import", bundle.to_str().unwrap()]);
    assert!(out.contains("Aurora Boreal"), "{out}");
    let list: serde_json::Value = serde_json::from_str(&sb.ok(&["list", "--json"])).unwrap();
    let entries = list.as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["title"], "Aurora Boreal");
    assert_eq!(entries[0]["type"], "web");
    assert_eq!(entries[0]["valid"], true);

    // Share by library id, then import again (never overwrites).
    let bundle2 = sb.dir.path().join("aurora-copy.rpkg");
    let out = sb.ok(&["share", "aurora-boreal", "-o", bundle2.to_str().unwrap()]);
    assert!(out.contains("Shared"), "{out}");
    sb.ok(&["import", bundle2.to_str().unwrap()]);
    let list: serde_json::Value = serde_json::from_str(&sb.ok(&["list", "--json"])).unwrap();
    assert_eq!(list.as_array().unwrap().len(), 2);

    // Errors: unknown id and a bundle export of an invalid folder.
    assert_eq!(sb.code(&["share", "no-such-id", "-o", bundle.to_str().unwrap()]), 1);
    let broken = write_wallpaper(
        &src,
        "Broken",
        r#"{"title":"Broken","type":"web","file":"missing.html"}"#,
        &[],
    );
    assert_eq!(sb.code(&["share", broken.to_str().unwrap(), "-o", bundle.to_str().unwrap()]), 1);

    // Application wallpaper validation JSON includes the target.
    let app = sb.dir.path().join("Game Wall");
    fs::create_dir_all(&app).unwrap();
    fs::write(
        app.join("project.json"),
        r#"{"title":"Game Wall","type":"application","application":{"process":"game.exe","title_contains":"Main"}}"#,
    )
    .unwrap();
    let out = sb.ok(&["validate", app.to_str().unwrap(), "--json"]);
    let value: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(value["valid"], true);
    assert_eq!(value["type"], "application");
    assert_eq!(value["supported"], true);
    assert_eq!(value["application"]["process"], "game.exe");
    assert_eq!(value["application"]["title_contains"], "Main");
    assert!(sb.ok(&["validate", app.to_str().unwrap()]).contains("process=game.exe"));

    // An application wallpaper without a target stays invalid (exit code 1).
    let bad_app = sb.dir.path().join("Bad App");
    fs::create_dir_all(&bad_app).unwrap();
    fs::write(
        bad_app.join("project.json"),
        r#"{"title":"Bad","type":"application"}"#,
    )
    .unwrap();
    assert_eq!(sb.code(&["validate", bad_app.to_str().unwrap(), "--json"]), 1);
}

#[test]
fn playlist_cli_flow() {
    let sb = Sandbox::new();
    let src = sb.dir.path().join("src");
    let alpha = web_wallpaper(&src, "Alpha", "Alpha", "\"calm\",\"night\"");
    let beta = web_wallpaper(&src, "Beta", "Beta", "\"day\"");
    sb.ok(&["import", alpha.to_str().unwrap()]);
    sb.ok(&["import", beta.to_str().unwrap()]);

    let out = sb.ok(&[
        "playlist", "set", "night", "--items", "alpha,beta", "--interval", "5", "--shuffle",
    ]);
    assert!(out.contains("Created playlist"), "{out}");

    let shown: serde_json::Value =
        serde_json::from_str(&sb.ok(&["playlist", "show", "night", "--json"])).unwrap();
    assert_eq!(shown["name"], "night");
    assert_eq!(shown["interval_secs"], 5);
    assert_eq!(shown["shuffle"], true);
    assert_eq!(shown["items"], serde_json::json!(["alpha", "beta"]));

    // Update keeps items, changes interval, adds a tag filter.
    let out = sb.ok(&["playlist", "set", "night", "--interval", "10", "--tag", "calm"]);
    assert!(out.contains("Updated playlist"), "{out}");
    let shown: serde_json::Value =
        serde_json::from_str(&sb.ok(&["playlist", "show", "playlist:night", "--json"])).unwrap();
    assert_eq!(shown["interval_secs"], 10);
    assert_eq!(shown["shuffle"], true);
    assert_eq!(shown["tags"], serde_json::json!(["calm"]));
    assert_eq!(shown["items"], serde_json::json!(["alpha", "beta"]));

    // Assign to a monitor.
    sb.ok(&["playlist", "assign", "night", "--monitor", "D1"]);
    assert_eq!(sb.config()["assignments"]["D1"], "playlist:night");

    // With the "calm" tag filter, beta is filtered out, so alpha is due.
    let picked: serde_json::Value =
        serde_json::from_str(&sb.ok(&["playlist", "pick", "night", "--elapsed", "0", "--json"]))
            .unwrap();
    assert_eq!(picked["items"], serde_json::json!(["alpha"]));
    assert_eq!(picked["picked"], "alpha");
    assert_eq!(sb.ok(&["playlist", "pick", "night", "--elapsed", "123"]).trim(), "alpha");

    // Without filters both items rotate.
    sb.ok(&["playlist", "set", "all", "--items", "alpha,beta", "--interval", "5"]);
    let first: serde_json::Value =
        serde_json::from_str(&sb.ok(&["playlist", "pick", "all", "--elapsed", "0", "--json"]))
            .unwrap();
    let second: serde_json::Value =
        serde_json::from_str(&sb.ok(&["playlist", "pick", "all", "--elapsed", "5", "--json"]))
            .unwrap();
    assert_eq!(first["picked"], "alpha");
    assert_eq!(second["picked"], "beta");
    assert_eq!(first["items"], serde_json::json!(["alpha", "beta"]));

    // List shows both playlists.
    let list: serde_json::Value =
        serde_json::from_str(&sb.ok(&["playlist", "list", "--json"])).unwrap();
    assert_eq!(list.as_array().unwrap().len(), 2);
    let text = sb.ok(&["playlist", "list"]);
    assert!(text.contains("night") && text.contains("all"), "{text}");
    assert!(sb.ok(&["playlist", "show", "night"]).contains("Items:"));

    // `set playlist:<name>` works too.
    sb.ok(&["set", "playlist:night", "--monitor", "D2"]);
    assert_eq!(sb.config()["assignments"]["D2"], "playlist:night");

    // Bad input is rejected with exit code 1 and leaves config unchanged.
    assert_eq!(
        sb.code(&["playlist", "set", "bad", "--items", "alpha", "--type", "hologram"]),
        1
    );
    assert_eq!(sb.code(&["playlist", "set", "noitems"]), 1);
    assert_eq!(sb.code(&["playlist", "set", "bad2", "--items", "alpha", "--interval", "0"]), 1);
    assert_eq!(sb.code(&["playlist", "set", "bad3", "--items", " , "]), 1);
    assert_eq!(sb.code(&["playlist", "assign", "missing", "--monitor", "D1"]), 1);
    assert_eq!(sb.code(&["playlist", "show", "missing"]), 1);
    assert_eq!(sb.code(&["playlist", "remove", "missing"]), 1);
    assert_eq!(sb.code(&["set", "playlist:missing", "--monitor", "D1"]), 1);
    assert!(sb.config()["playlists"].get("bad").is_none());
    assert!(sb.config()["playlists"].get("noitems").is_none());

    // Filter by type.
    sb.ok(&["playlist", "set", "all", "--interval", "7", "--type", "web"]);
    let shown: serde_json::Value =
        serde_json::from_str(&sb.ok(&["playlist", "show", "all", "--json"])).unwrap();
    assert_eq!(shown["types"], serde_json::json!(["web"]));
    assert_eq!(shown["interval_secs"], 7);

    // Remove drops the playlist and its assignments.
    sb.ok(&["playlist", "remove", "night"]);
    let cfg = sb.config();
    assert!(cfg["playlists"].get("night").is_none());
    assert!(cfg["assignments"].get("D1").is_none());
    assert!(cfg["assignments"].get("D2").is_none());
    assert_eq!(sb.code(&["playlist", "show", "night"]), 1);
}

#[test]
fn settings_profiles_weather_and_doctor() {
    let sb = Sandbox::new();
    let src = sb.dir.path().join("src");
    let alpha = web_wallpaper(&src, "Alpha", "Alpha", "\"calm\"");
    sb.ok(&["import", alpha.to_str().unwrap()]);
    sb.ok(&["set", "alpha", "--monitor", "D1"]);

    // Profiles (presets).
    sb.ok(&["profile", "save", "work"]);
    assert!(sb.ok(&["profile", "list"]).contains("work"));
    sb.ok(&["set", "--clear", "--monitor", "D1"]);
    sb.ok(&["profile", "apply", "work"]);
    let cfg = sb.config();
    assert_eq!(cfg["assignments"]["D1"], "alpha");
    assert_eq!(cfg["presets"]["work"]["D1"], "alpha");
    assert_eq!(sb.code(&["profile", "apply", "missing"]), 1);
    assert_eq!(sb.code(&["profile", "save", "   "]), 1);

    // Settings export, show and import (with a backup of the previous file).
    let export = sb.dir.path().join("backup.json");
    sb.ok(&["settings", "export", export.to_str().unwrap()]);
    let shown: serde_json::Value =
        serde_json::from_str(&sb.ok(&["settings", "show", "--json"])).unwrap();
    assert_eq!(shown["version"], 2);
    assert_eq!(shown["assignments"]["D1"], "alpha");
    assert!(sb.ok(&["settings", "show"]).contains("Config version:  2"));

    sb.ok(&["set", "--clear"]);
    assert!(sb.config()["assignments"].as_object().unwrap().is_empty());
    let out = sb.ok(&["settings", "import", export.to_str().unwrap()]);
    assert!(out.contains("Imported settings"), "{out}");
    let cfg = sb.config();
    assert_eq!(cfg["assignments"]["D1"], "alpha");
    let backup = sb.home().join("config.json.bak");
    assert!(backup.is_file());
    let bak: serde_json::Value = serde_json::from_str(&fs::read_to_string(&backup).unwrap()).unwrap();
    assert!(bak["assignments"].as_object().unwrap().is_empty());
    assert_eq!(
        sb.code(&["settings", "import", sb.dir.path().join("nope.json").to_str().unwrap()]),
        1
    );

    // Weather rule.
    sb.ok(&["weather", "map", "Rain", "alpha"]);
    let out = sb.ok(&["weather", "set", " RAIN "]);
    assert!(out.contains("rain") && !out.contains("no wallpaper mapped"), "{out}");
    let cfg = sb.config();
    assert_eq!(cfg["rules"]["weather"]["enabled"], true);
    assert_eq!(cfg["rules"]["weather"]["current"], "rain");
    assert_eq!(cfg["rules"]["weather"]["conditions"]["rain"], "alpha");

    sb.ok(&["weather", "off"]);
    assert_eq!(sb.config()["rules"]["weather"]["enabled"], false);
    assert!(sb.ok(&["weather", "set", "snow"]).contains("no wallpaper mapped"));
    sb.ok(&["weather", "clear", "rain"]);
    assert!(sb.config()["rules"]["weather"]["conditions"].as_object().unwrap().is_empty());
    sb.ok(&["weather", "map", "rain", "alpha"]);
    sb.ok(&["weather", "map", "snow", "alpha"]);
    assert!(sb.ok(&["weather", "clear"]).contains("Cleared 2"));
    assert!(sb.config()["rules"]["weather"]["conditions"].as_object().unwrap().is_empty());
    assert_eq!(sb.code(&["weather", "map", "rain", "  "]), 1);

    // Doctor JSON and text output.
    let doc: serde_json::Value =
        serde_json::from_str(&sb.ok(&["doctor", "--json"])).unwrap();
    assert_eq!(doc["config_version"], 2);
    assert_eq!(doc["wallpapers"], 1);
    assert_eq!(doc["valid"], 1);
    assert_eq!(doc["invalid"].as_array().unwrap().len(), 0);
    assert_eq!(doc["playlists"], 0);
    assert_eq!(doc["profiles"], 1);
    let text = sb.ok(&["doctor"]);
    assert!(text.contains("Wallpapers: 1 total, 1 valid"), "{text}");
    assert!(text.contains("Result:"), "{text}");

    // An invalid wallpaper in an extra library folder shows up in doctor
    // without failing the command.
    let extra = sb.home().join("extra");
    let bad_entry = extra.join("bad");
    fs::create_dir_all(&bad_entry).unwrap();
    fs::write(
        bad_entry.join("project.json"),
        r#"{"title":"Bad","type":"web","file":"missing.html"}"#,
    )
    .unwrap();
    let mut cfg_value = sb.config();
    cfg_value["library_folders"] = serde_json::json!([extra.display().to_string()]);
    fs::write(
        sb.home().join("config.json"),
        serde_json::to_string_pretty(&cfg_value).unwrap(),
    )
    .unwrap();
    let doc: serde_json::Value =
        serde_json::from_str(&sb.ok(&["doctor", "--json"])).unwrap();
    assert_eq!(doc["wallpapers"], 2);
    assert_eq!(doc["valid"], 1);
    assert_eq!(doc["invalid"].as_array().unwrap().len(), 1);
    assert_eq!(doc["invalid"][0]["id"], "bad");
    assert!(sb.ok(&["doctor"]).contains("invalid [bad]"));
}

#[test]
fn config_flag_and_broken_config_are_handled() {
    let sb = Sandbox::new();
    let custom = sb.dir.path().join("custom").join("my-config.json");
    fs::create_dir_all(custom.parent().unwrap()).unwrap();
    // `--config` before the subcommand is honoured.
    let out = sb.ok(&["--config", custom.to_str().unwrap(), "list", "--json"]);
    assert_eq!(out.trim(), "[]");
    assert!(!custom.exists(), "listing does not create a config file");

    let out = sb.ok(&["--config", custom.to_str().unwrap(), "weather", "set", "clear"]);
    assert!(out.contains("clear"), "{out}");
    assert!(custom.is_file());
    let cfg: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&custom).unwrap()).unwrap();
    assert_eq!(cfg["version"], 2);
    assert_eq!(cfg["rules"]["weather"]["current"], "clear");

    // A broken config makes commands fail with exit code 1 and a clear message.
    let broken = sb.dir.path().join("broken.json");
    fs::write(&broken, "{not json").unwrap();
    let res = sb.run(&["--config", broken.to_str().unwrap(), "list"]);
    assert_eq!(res.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&res.stderr).contains("error:"));
    assert_eq!(sb.code(&["--config", broken.to_str().unwrap(), "doctor"]), 1);
    assert_eq!(sb.code(&["--config", broken.to_str().unwrap(), "settings", "show"]), 1);
}

#[test]
fn version_log_file_and_doctor_report_the_log_path() {
    let sb = Sandbox::new();
    // --version still prints to stdout.
    let version = sb.ok(&["--version"]);
    assert_eq!(version.trim(), "rustpaper 1.0.0");

    // The session log exists under <RUSTPAPER_HOME>/logs/rustpaper.log.
    let log_path = sb.home().join("logs").join("rustpaper.log");
    assert!(log_path.is_file(), "missing log file {}", log_path.display());
    let log = fs::read_to_string(&log_path).unwrap();
    assert!(log.contains("session start"), "{log}");
    assert!(log.contains("mode=console"), "{log}");
    assert!(log.contains("rustpaper 1.0.0"), "{log}");

    // doctor text and JSON report the log path.
    let text = sb.ok(&["doctor"]);
    assert!(text.contains("Log file:"), "{text}");
    assert!(text.contains(&log_path.display().to_string()), "{text}");
    let doc: serde_json::Value = serde_json::from_str(&sb.ok(&["doctor", "--json"])).unwrap();
    assert_eq!(doc["log_file"].as_str().unwrap(), log_path.display().to_string());
}

#[test]
fn console_flag_is_accepted_and_log_rotates() {
    let sb = Sandbox::new();
    // --console is accepted on every platform (a no-op on Linux) in both
    // positions: before and after the subcommand.
    assert!(sb.ok(&["--console", "doctor"]).contains("Result:"));
    assert!(sb.ok(&["doctor", "--console"]).contains("Result:"));
    assert!(sb.ok(&["ui", "--console", "--version"]).contains("rustpaper 1.0.0"));

    // An oversized log rotates to rustpaper.log.1 before the new session.
    let logs = sb.home().join("logs");
    fs::create_dir_all(&logs).unwrap();
    let log_path = logs.join("rustpaper.log");
    let old = vec![b'x'; 1_100_000];
    fs::write(&log_path, &old).unwrap();
    sb.ok(&["list", "--json"]);
    let rotated = logs.join("rustpaper.log.1");
    assert!(rotated.is_file(), "expected rotated log at {}", rotated.display());
    assert_eq!(fs::read(&rotated).unwrap(), old);
    let fresh = fs::read_to_string(&log_path).unwrap();
    assert!(fresh.contains("session start"), "{fresh}");
    assert!(fresh.len() < 4096, "fresh log should be small, got {}", fresh.len());
}
