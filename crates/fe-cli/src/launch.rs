//! Console handling for the `rustpaper` executable.
//!
//! On Windows the executable is a GUI-subsystem program
//! (`#![windows_subsystem = "windows"]`), so launching it normally (double
//! click, Start menu, autostart) shows no console window. When it is invoked
//! for a terminal task (any subcommand, `--version`, `--help`, `--snapshot`,
//! `--daemon`, or `--console`) it attaches to the parent console so output is
//! visible in the terminal. `--console` also opens a new console when there is
//! no parent (for example when launched from a shortcut).
//!
//! `rustpaper ui` and a plain `rustpaper` (or window-only flags such as
//! `--live` / `--no-host`) stay in GUI mode: no console is attached.
//!
//! When no console is available, stdout and stderr are redirected to the
//! session log file (`logs/rustpaper.log`), so messages and panics are kept.
//! On other platforms these functions are no-ops and stdout/stderr are never
//! redirected.
//!
//! The Windows AttachConsole/AllocConsole calls are compile-checked only in
//! the Linux build environment.

/// How this process was launched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchMode {
    /// Normal desktop app: no console window.
    Gui,
    /// Terminal task: attach to (or open) a console.
    Console,
}

impl LaunchMode {
    pub fn label(self) -> &'static str {
        match self {
            LaunchMode::Gui => "gui",
            LaunchMode::Console => "console",
        }
    }
}

/// Where stdout and stderr go on Windows after [`prepare`]/[`bind_stdio`].
/// `LogFile` is only produced by the Windows implementation.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StdioMode {
    /// A console window or the parent terminal's handles.
    Console,
    /// The session log file.
    LogFile,
}

const CONSOLE_SUBCOMMANDS: &[&str] = &[
    "import",
    "validate",
    "list",
    "set",
    "export",
    "pkg",
    "run",
    "share",
    "playlist",
    "settings",
    "profile",
    "doctor",
    "weather",
];

/// True when the raw command-line arguments (without argv[0]) ask for a
/// terminal task instead of the normal windowed app.
///
/// `ui` with no output flags is a window launch; any flag that only controls
/// the window (`--live`, `--no-host`, `--config FILE`) does not by itself ask
/// for a console.
pub fn is_console_invocation(args: &[String]) -> bool {
    if args.is_empty() {
        return false;
    }
    if args.iter().any(|arg| arg == "--console") {
        return true;
    }
    if args.iter().any(|arg| {
        matches!(arg.as_str(), "--version" | "-V" | "--help" | "-h" | "--daemon")
            || arg == "--snapshot"
            || arg.starts_with("--snapshot=")
    }) {
        return true;
    }
    for arg in args {
        if CONSOLE_SUBCOMMANDS.contains(&arg.as_str()) {
            return true;
        }
        if arg == "ui" {
            return false;
        }
    }
    false
}

/// Classifies the command line. `--console` is handled inside
/// [`is_console_invocation`].
pub fn detect_mode(args: &[String]) -> LaunchMode {
    if is_console_invocation(args) {
        LaunchMode::Console
    } else {
        LaunchMode::Gui
    }
}

#[cfg(not(windows))]
pub fn prepare(_mode: LaunchMode, _force_console: bool) -> StdioMode {
    StdioMode::Console
}

#[cfg(not(windows))]
pub fn bind_stdio(_stdio: StdioMode, _log_path: &std::path::Path) {}

#[cfg(windows)]
mod windows_impl {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, GetFileType, FILE_APPEND_DATA, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FILE_TYPE_UNKNOWN, OPEN_ALWAYS, OPEN_EXISTING,
    };
    use windows::Win32::System::Console::{
        AllocConsole, AttachConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS,
        STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };

    use super::{LaunchMode, StdioMode};

    const GENERIC_READ_WRITE: u32 = 0xC000_0000;
    const GENERIC_READ_ONLY: u32 = 0x8000_0000;

    fn to_wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn path_to_wide(path: &Path) -> Vec<u16> {
        OsStr::new(path).encode_wide().chain(std::iter::once(0)).collect()
    }

    fn handle_is_usable(handle: HANDLE) -> bool {
        let raw = handle.0 as isize;
        if raw == 0 || raw == -1 {
            return false;
        }
        // SAFETY: `handle` came from GetStdHandle; GetFileType only reads it.
        let kind = unsafe { GetFileType(handle) };
        kind != FILE_TYPE_UNKNOWN
    }

    /// Opens a console device (`CONOUT$` or `CONIN$`) for reading/writing.
    fn open_console_device(name: &str, access: u32) -> Option<HANDLE> {
        let wide = to_wide(name);
        // SAFETY: `wide` is null-terminated and lives for the call.
        unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .ok()
    }

    /// Makes sure stdin/stdout/stderr point at the attached console when they
    /// were not inherited as valid handles. Redirected pipes stay untouched.
    pub(super) fn ensure_console_handles() {
        let slots = [
            (STD_INPUT_HANDLE, "CONIN$", GENERIC_READ_ONLY),
            (STD_OUTPUT_HANDLE, "CONOUT$", GENERIC_READ_WRITE),
            (STD_ERROR_HANDLE, "CONOUT$", GENERIC_READ_WRITE),
        ];
        for (slot, device, access) in slots {
            // SAFETY: GetStdHandle only queries the process handle table.
            let usable = unsafe { GetStdHandle(slot) }.map(handle_is_usable).unwrap_or(false);
            if usable {
                continue;
            }
            if let Some(handle) = open_console_device(device, access) {
                // SAFETY: `handle` is a fresh console handle kept by the
                // process until exit; SetStdHandle only updates the slot.
                let _ = unsafe { SetStdHandle(slot, handle) };
            }
        }
    }

    /// Opens the session log file for append and returns the raw handle.
    pub(super) fn open_log_handle(path: &Path) -> Option<HANDLE> {
        let wide = path_to_wide(path);
        // SAFETY: `wide` is null-terminated and lives for the call. The
        // returned handle is stored in a std handle slot by the caller.
        unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                FILE_APPEND_DATA.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .ok()
    }

    pub(super) fn prepare(mode: LaunchMode, force_console: bool) -> StdioMode {
        match mode {
            LaunchMode::Gui => StdioMode::LogFile,
            LaunchMode::Console => {
                // SAFETY: AttachConsole/AllocConsole take no pointers.
                let attached = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }.is_ok();
                let mut have_console = attached;
                if !have_console && force_console {
                    have_console = unsafe { AllocConsole() }.is_ok();
                }
                if have_console {
                    ensure_console_handles();
                    StdioMode::Console
                } else {
                    // No parent terminal (for example a shortcut or a
                    // scheduled task): keep the output in the log file.
                    StdioMode::LogFile
                }
            }
        }
    }

    pub(super) fn bind_stdio(stdio: StdioMode, log_path: &Path) {
        match stdio {
            StdioMode::Console => ensure_console_handles(),
            StdioMode::LogFile => {
                if let Some(out) = open_log_handle(log_path) {
                    // SAFETY: handle is valid until process exit and owned by
                    // the std handle table afterwards.
                    let _ = unsafe { SetStdHandle(STD_OUTPUT_HANDLE, out) };
                }
                if let Some(err) = open_log_handle(log_path) {
                    // SAFETY: as above.
                    let _ = unsafe { SetStdHandle(STD_ERROR_HANDLE, err) };
                }
            }
        }
    }
}

#[cfg(windows)]
pub fn prepare(mode: LaunchMode, force_console: bool) -> StdioMode {
    windows_impl::prepare(mode, force_console)
}

/// Binds stdout/stderr for this launch: to the console (Console mode) or to
/// the log file (GUI / no-console mode).
#[cfg(windows)]
pub fn bind_stdio(stdio: StdioMode, log_path: &std::path::Path) {
    windows_impl::bind_stdio(stdio, log_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn plain_launch_and_window_flags_are_gui_mode() {
        assert!(!is_console_invocation(&args(&[])));
        assert!(!is_console_invocation(&args(&["ui"])));
        assert!(!is_console_invocation(&args(&["ui", "--live", "--no-host"])));
        assert!(!is_console_invocation(&args(&["--live"])));
        assert!(!is_console_invocation(&args(&["--no-host"])));
        assert!(!is_console_invocation(&args(&["--config", "my.json"])));
    }

    #[test]
    fn cli_tasks_and_console_flag_are_console_mode() {
        for command in [
            "import", "validate", "list", "set", "export", "pkg", "run", "share", "playlist",
            "settings", "profile", "doctor", "weather",
        ] {
            assert!(is_console_invocation(&args(&[command])), "{command}");
        }
        assert!(is_console_invocation(&args(&["--version"])));
        assert!(is_console_invocation(&args(&["-V"])));
        assert!(is_console_invocation(&args(&["--help"])));
        assert!(is_console_invocation(&args(&["-h"])));
        assert!(is_console_invocation(&args(&["--console"])));
        assert!(is_console_invocation(&args(&["--daemon"])));
        assert!(is_console_invocation(&args(&["--snapshot", "out"])));
        assert!(is_console_invocation(&args(&["ui", "--snapshot", "out"])));
        assert!(is_console_invocation(&args(&["ui", "--version"])));
        assert!(is_console_invocation(&args(&["--config", "x.json", "list"])));
        assert_eq!(detect_mode(&args(&["doctor"])), LaunchMode::Console);
        assert_eq!(detect_mode(&args(&[])), LaunchMode::Gui);
        assert_eq!(LaunchMode::Gui.label(), "gui");
        assert_eq!(LaunchMode::Console.label(), "console");
    }
}
