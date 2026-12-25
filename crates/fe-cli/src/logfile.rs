//! Session log for the `rustpaper` executable.
//!
//! Every run writes a session header and all `log` records to
//! `<data folder>/logs/rustpaper.log` (for example
//! `%APPDATA%\RustPaper\logs\rustpaper.log` on Windows). The file rotates at
//! [`MAX_LOG_BYTES`]: `rustpaper.log` becomes `rustpaper.log.1`, the previous
//! `.1` becomes `.2`, and older files are removed. Only `rustpaper.log` and
//! two rotated files are kept.
//!
//! On Windows the normal (windowed) launch is a GUI-subsystem program without
//! a console; [`crate::launch`] redirects stdout and stderr to this same file
//! so `println!`, `eprintln!` and panics land there. On other platforms stdout
//! and stderr stay on the terminal.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// Name of the active log file inside the `logs` folder.
pub const LOG_FILE_NAME: &str = "rustpaper.log";
/// Rotate before the log grows past this size (1 MiB).
pub const MAX_LOG_BYTES: u64 = 1024 * 1024;
/// Number of rotated files kept next to the active log (`.1`, `.2`).
pub const ROTATED_BACKUPS: usize = 2;

static LOG_FILE: Mutex<Option<File>> = Mutex::new(None);

/// Folder for logs: `<data folder>/logs`, where the data folder is the parent
/// of [`fe_core::config_path`] (so `RUSTPAPER_HOME` is honoured).
pub fn logs_dir() -> PathBuf {
    fe_core::config_path()
        .parent()
        .map(|parent| parent.join("logs"))
        .unwrap_or_else(|| PathBuf::from("logs"))
}

/// Full path of the active log file.
pub fn log_file_path() -> PathBuf {
    logs_dir().join(LOG_FILE_NAME)
}

/// Formats the current UTC time as `YYYY-MM-DDTHH:MM:SSZ` (no external crate).
pub fn timestamp_utc(seconds_since_epoch: u64) -> String {
    let days = (seconds_since_epoch / 86_400) as i64;
    let secs = seconds_since_epoch % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

/// Howard Hinnant's `civil_from_days`: days since 1970-01-01 to (year, month, day).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn now_utc() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    timestamp_utc(secs)
}

/// Rotates `path` when its current size plus `incoming_bytes` would exceed
/// `max_bytes`. Returns `true` when a rotation happened.
///
/// `keep_rotated` is the number of backup files kept: with `2`, the active
/// file is renamed to `<name>.1`, an existing `.1` becomes `.2`, and an
/// existing `.2` is removed. Missing files are not an error.
pub fn rotate_if_needed(
    path: &Path,
    max_bytes: u64,
    keep_rotated: usize,
    incoming_bytes: u64,
) -> io::Result<bool> {
    let size = match fs::metadata(path) {
        Ok(meta) => meta.len(),
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err),
    };
    if size == 0 || size.saturating_add(incoming_bytes) <= max_bytes {
        return Ok(false);
    }
    if keep_rotated == 0 {
        fs::remove_file(path)?;
        return Ok(true);
    }
    let base = path.as_os_str().to_os_string();
    // Delete the oldest backup that would fall off the end.
    let oldest = PathBuf::from({
        let mut name = base.clone();
        name.push(format!(".{keep_rotated}"));
        name
    });
    if oldest.exists() {
        fs::remove_file(&oldest)?;
    }
    // Shift .N-1 -> .N, ..., .1 -> .2.
    for index in (1..keep_rotated).rev() {
        let mut from_name = base.clone();
        from_name.push(format!(".{index}"));
        let from = PathBuf::from(from_name);
        if from.exists() {
            let mut to_name = base.clone();
            to_name.push(format!(".{}", index + 1));
            fs::rename(&from, PathBuf::from(to_name))?;
        }
    }
    // Active log -> .1.
    let mut first_name = base;
    first_name.push(".1");
    fs::rename(path, PathBuf::from(first_name))?;
    Ok(true)
}

/// Parses a `RUST_LOG` style filter (`off`, `error`, `warn`, `info`, `debug`,
/// `trace`, optionally `target=level`). Defaults to `warn`.
pub fn parse_level_filter(spec: Option<&str>) -> log::LevelFilter {
    let Some(spec) = spec else {
        return log::LevelFilter::Warn;
    };
    let word = spec
        .rsplit(['=', ','])
        .next()
        .unwrap_or(spec)
        .trim()
        .to_ascii_lowercase();
    match word.as_str() {
        "off" => log::LevelFilter::Off,
        "error" => log::LevelFilter::Error,
        "warn" | "warning" => log::LevelFilter::Warn,
        "info" => log::LevelFilter::Info,
        "debug" => log::LevelFilter::Debug,
        "trace" => log::LevelFilter::Trace,
        _ => log::LevelFilter::Warn,
    }
}

struct FileLogger;

impl log::Log for FileLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::max_level()
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let line = format!(
            "[{}] [{}] {}: {}\n",
            now_utc(),
            record.level(),
            record.target(),
            record.args()
        );
        let _ = append_raw(&line);
    }

    fn flush(&self) {
        if let Ok(mut guard) = LOG_FILE.lock() {
            if let Some(file) = guard.as_mut() {
                let _ = file.flush();
            }
        }
    }
}

fn append_raw(text: &str) -> io::Result<()> {
    let mut guard = LOG_FILE
        .lock()
        .map_err(|_| io::Error::other("log lock poisoned"))?;
    if let Some(file) = guard.as_mut() {
        file.write_all(text.as_bytes())?;
        file.flush()
    } else {
        Ok(())
    }
}

/// Appends one free-form line to the session log (used for startup/exit
/// messages that are not `log` records). Does nothing when the log is closed.
pub fn append_line(text: &str) {
    let line = format!("[{}] {}\n", now_utc(), text);
    let _ = append_raw(&line);
}

/// Starts a log session: creates the logs folder, rotates an oversized log,
/// writes a session header and installs the file logger. Returns the log file
/// path even when the file cannot be opened (the app then runs without a log).
pub fn init_session(mode: &str, args: &[String]) -> PathBuf {
    let path = log_file_path();
    let header = format!(
        "=== rustpaper {} session start {} mode={} args={:?} ===\n",
        env!("CARGO_PKG_VERSION"),
        now_utc(),
        mode,
        args
    );
    let opened = (|| -> io::Result<File> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        rotate_if_needed(&path, MAX_LOG_BYTES, ROTATED_BACKUPS, header.len() as u64)?;
        let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
        file.write_all(header.as_bytes())?;
        file.flush()?;
        Ok(file)
    })();
    match opened {
        Ok(file) => {
            if let Ok(mut guard) = LOG_FILE.lock() {
                *guard = Some(file);
            }
            static LOGGER: FileLogger = FileLogger;
            let _ = log::set_logger(&LOGGER);
            log::set_max_level(parse_level_filter(std::env::var("RUST_LOG").ok().as_deref()));
        }
        Err(err) => {
            eprintln!("warning: could not open log file {}: {err}", path.display());
        }
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_formatting_is_utc_civil_time() {
        assert_eq!(timestamp_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(timestamp_utc(86_399), "1970-01-01T23:59:59Z");
        assert_eq!(timestamp_utc(86_400), "1970-01-02T00:00:00Z");
        // 2026-12-25T21:29:00Z (verified with `date -u -d @1798234140`).
        assert_eq!(timestamp_utc(1_798_234_140), "2026-12-25T21:29:00Z");
        // Leap day.
        assert_eq!(timestamp_utc(1_709_164_800), "2024-02-29T00:00:00Z");
    }

    #[test]
    fn level_filter_parses_rust_log() {
        assert_eq!(parse_level_filter(None), log::LevelFilter::Warn);
        assert_eq!(parse_level_filter(Some("debug")), log::LevelFilter::Debug);
        assert_eq!(parse_level_filter(Some("INFO")), log::LevelFilter::Info);
        assert_eq!(parse_level_filter(Some("fe_host=trace")), log::LevelFilter::Trace);
        assert_eq!(parse_level_filter(Some("off")), log::LevelFilter::Off);
        assert_eq!(parse_level_filter(Some("nonsense")), log::LevelFilter::Warn);
    }

    #[test]
    fn rotate_if_needed_keeps_newest_backups_and_prunes_oldest() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("rustpaper.log");
        // Missing file: no rotation.
        assert!(!rotate_if_needed(&log, 100, 2, 50).unwrap());
        assert!(!log.exists());

        // Small file: stays.
        fs::write(&log, b"a".repeat(60)).unwrap();
        assert!(!rotate_if_needed(&log, 100, 2, 30).unwrap());
        assert_eq!(fs::read(&log).unwrap().len(), 60);

        // Would overflow (60 + 50 > 100): rotates to .1 and leaves no active
        // file yet.
        assert!(rotate_if_needed(&log, 100, 2, 50).unwrap());
        assert!(!log.exists());
        assert_eq!(fs::read(dir.path().join("rustpaper.log.1")).unwrap(), b"a".repeat(60));

        // Two more cycles: .1 shifts to .2, oldest is removed.
        fs::write(&log, b"b".repeat(60)).unwrap();
        assert!(rotate_if_needed(&log, 100, 2, 50).unwrap());
        assert_eq!(fs::read(dir.path().join("rustpaper.log.1")).unwrap(), b"b".repeat(60));
        assert_eq!(fs::read(dir.path().join("rustpaper.log.2")).unwrap(), b"a".repeat(60));

        fs::write(&log, b"c".repeat(60)).unwrap();
        assert!(rotate_if_needed(&log, 100, 2, 50).unwrap());
        assert_eq!(fs::read(dir.path().join("rustpaper.log.1")).unwrap(), b"c".repeat(60));
        assert_eq!(fs::read(dir.path().join("rustpaper.log.2")).unwrap(), b"b".repeat(60));
        assert!(!dir.path().join("rustpaper.log.3").exists());
        assert!(!log.exists());

        // A zero-byte active log never rotates.
        fs::write(&log, b"").unwrap();
        assert!(!rotate_if_needed(&log, 100, 2, 1000).unwrap());
    }

    #[test]
    fn rotate_with_no_backups_removes_active_file() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("rustpaper.log");
        fs::write(&log, b"x".repeat(10)).unwrap();
        assert!(rotate_if_needed(&log, 4, 0, 1).unwrap());
        assert!(!log.exists());
        assert!(!dir.path().join("rustpaper.log.1").exists());
    }

    #[test]
    fn log_path_uses_data_folder_under_rustpaper_home() {
        // log_file_path() derives from fe_core::config_path(); changing env in
        // a unit test would race other tests, so check the shape only.
        let path = log_file_path();
        assert_eq!(path.file_name().unwrap(), LOG_FILE_NAME);
        assert_eq!(path.parent().unwrap().file_name().unwrap(), "logs");
    }
}
