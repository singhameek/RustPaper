//! Desktop integration: global hotkey parsing, autostart command line, crash
//! log and last-known-good settings recovery (pure, tested on every platform),
//! plus the Windows-only tray icon, global hotkeys and Run-key helpers.

use std::path::{Path, PathBuf};

/// Modifier bits matching the Win32 `MOD_*` constants.
pub const MOD_ALT: u32 = 0x0001;
pub const MOD_CONTROL: u32 = 0x0002;
pub const MOD_SHIFT: u32 = 0x0004;
pub const MOD_WIN: u32 = 0x0008;

/// A parsed global hotkey: modifier bits plus a Win32 virtual-key code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hotkey {
    pub modifiers: u32,
    pub vk: u32,
}

/// Parses a hotkey string such as `Ctrl+Alt+P`, `Ctrl+Shift+F5` or
/// `Win+Alt+MediaNextTrack`. At least one modifier is required so a wallpaper
/// app never steals a plain key from every application.
pub fn parse_hotkey(text: &str) -> Result<Hotkey, String> {
    let raw_parts: Vec<&str> = text.split('+').map(str::trim).collect();
    if raw_parts.is_empty() || raw_parts.iter().all(|p| p.is_empty()) {
        return Err("hotkey is empty".into());
    }
    if raw_parts.iter().any(|p| p.is_empty()) {
        return Err("hotkey has an empty key or modifier".into());
    }
    let parts: Vec<&str> = raw_parts;
    let (key_parts, mod_parts) = parts.split_last().unwrap();
    let mut modifiers = 0u32;
    for part in mod_parts {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => modifiers |= MOD_CONTROL,
            "alt" => modifiers |= MOD_ALT,
            "shift" => modifiers |= MOD_SHIFT,
            "win" | "super" | "meta" | "cmd" => modifiers |= MOD_WIN,
            other => return Err(format!("unknown modifier '{other}'")),
        }
    }
    if modifiers == 0 {
        return Err("a hotkey needs at least one modifier (Ctrl, Alt, Shift or Win)".into());
    }
    let vk = virtual_key(key_parts).ok_or_else(|| format!("unknown key '{key_parts}'"))?;
    Ok(Hotkey { modifiers, vk })
}

/// Win32 virtual-key code for a key name.
pub fn virtual_key(name: &str) -> Option<u32> {
    let upper = name.trim().to_ascii_uppercase();
    if upper.len() == 1 {
        let ch = upper.as_bytes()[0];
        if ch.is_ascii_uppercase() || ch.is_ascii_digit() {
            return Some(u32::from(ch));
        }
    }
    if let Some(rest) = upper.strip_prefix('F') {
        if let Ok(n) = rest.parse::<u32>() {
            if (1..=24).contains(&n) {
                return Some(0x70 + n - 1);
            }
        }
    }
    Some(match upper.as_str() {
        "SPACE" => 0x20,
        "PAGEUP" | "PGUP" => 0x21,
        "PAGEDOWN" | "PGDN" => 0x22,
        "END" => 0x23,
        "HOME" => 0x24,
        "INSERT" | "INS" => 0x2D,
        "DELETE" | "DEL" => 0x2E,
        "PAUSE" => 0x13,
        "PRINTSCREEN" | "PRTSC" => 0x2C,
        "MEDIANEXT" | "MEDIANEXTTRACK" => 0xB0,
        "MEDIAPREV" | "MEDIAPREVTRACK" => 0xB1,
        "MEDIAPLAYPAUSE" | "MEDIAPLAY" => 0xB3,
        "TAB" => 0x09,
        "ENTER" | "RETURN" => 0x0D,
        "ESC" | "ESCAPE" => 0x1B,
        _ => return None,
    })
}

/// Commands the desktop agent (tray menu and hotkeys) sends to the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopCommand {
    None = 0,
    Open = 1,
    TogglePause = 2,
    NextWallpaper = 3,
    Quit = 4,
}

impl DesktopCommand {
    pub fn from_u8(value: u8) -> Self {
        match value {
            1 => DesktopCommand::Open,
            2 => DesktopCommand::TogglePause,
            3 => DesktopCommand::NextWallpaper,
            4 => DesktopCommand::Quit,
            _ => DesktopCommand::None,
        }
    }
}

/// Registry value name used under the per-user Run key.
pub const AUTOSTART_VALUE_NAME: &str = "RustPaper";
/// Per-user Run key that Windows evaluates at logon.
pub const AUTOSTART_KEY_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// Command line stored in the Run key: the quoted executable path.
pub fn autostart_command(exe: &Path) -> String {
    format!("\"{}\"", exe.display())
}

/// Crash log location inside the RustPaper data folder.
pub fn crash_log_path() -> PathBuf {
    fe_core::config_dir().join("crash.log")
}

/// Appends a panic report to the crash log (best effort). Returns true when
/// the line was written.
pub fn write_crash_log(message: &str) -> bool {
    use std::io::Write;
    let path = crash_log_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) else {
        return false;
    };
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    writeln!(file, "[{secs}] {message}").is_ok()
}

/// Reads the crash log if it exists and is not empty.
pub fn read_crash_log() -> Option<String> {
    let text = std::fs::read_to_string(crash_log_path()).ok()?;
    let text = text.trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// Removes the crash log (called after the user acknowledges a recovered
/// crash, or after a clean start).
pub fn clear_crash_log() -> bool {
    std::fs::remove_file(crash_log_path()).is_ok()
}

/// Path of the last-known-good config backup (`config.json.good`).
pub fn last_good_path(config_path: &Path) -> PathBuf {
    let name = config_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config.json".into());
    config_path.with_file_name(format!("{name}.good"))
}

/// Copies the current config to the last-known-good backup.
pub fn backup_last_good(config_path: &Path) -> bool {
    if !config_path.is_file() {
        return false;
    }
    std::fs::copy(config_path, last_good_path(config_path)).is_ok()
}

/// Restores the last-known-good backup over `config_path`. Returns true when
/// a backup existed and was copied back.
pub fn restore_last_good(config_path: &Path) -> bool {
    let good = last_good_path(config_path);
    if !good.is_file() {
        return false;
    }
    std::fs::copy(&good, config_path).is_ok()
}

/// Installs a panic hook that writes panics to the crash log and still prints
/// them to stderr. The log is written before the default hook runs.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = write_crash_log(&format!("panic: {info}"));
        previous(info);
    }));
}

/// Installs the crash hook and recovers a broken config from the backup.
/// Returns a user-facing message when a crash log or a restored config was
/// found, so the window can tell the user what happened.
pub fn startup_recovery(config_path: &Path) -> Option<String> {
    install_panic_hook();
    let mut notes = Vec::new();
    if let Some(log) = read_crash_log() {
        let last = log.lines().last().unwrap_or("").to_string();
        notes.push(format!("RustPaper closed unexpectedly last time: {last}"));
    }
    if fe_core::Config::load(config_path).is_err() && restore_last_good(config_path) {
        notes.push("Your settings were damaged; the last good backup was restored.".into());
    }
    if fe_core::Config::load(config_path).is_ok() {
        backup_last_good(config_path);
    }
    if notes.is_empty() {
        None
    } else {
        Some(notes.join(" "))
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicIsize, AtomicU8, Ordering};
    use std::sync::Arc;

    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{
        HINSTANCE, HWND, LPARAM, LRESULT, WPARAM, ERROR_SUCCESS, POINT,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_NOREPEAT,
    };
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
        DispatchMessageW, GetCursorPos, GetMessageW, LoadIconW, PostMessageW, PostQuitMessage,
        RegisterClassW, SetForegroundWindow, TrackPopupMenu, TranslateMessage, UnregisterClassW,
        HMENU, HICON, IDI_APPLICATION, MF_SEPARATOR, MF_STRING, MSG, TPM_NONOTIFY, TPM_RETURNCMD,
        TPM_RIGHTBUTTON, WM_APP, WM_CLOSE, WM_DESTROY, WM_HOTKEY, WM_LBUTTONUP, WM_NULL,
        WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPED, HWND_MESSAGE,
    };

    use super::{parse_hotkey, DesktopCommand, AUTOSTART_KEY_PATH, AUTOSTART_VALUE_NAME};

    static COMMAND: AtomicU8 = AtomicU8::new(0);
    static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);
    const TRAY_CALLBACK: u32 = WM_APP + 1;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn show_tray_menu(hwnd: HWND, paused: bool) {
        let Ok(menu) = CreatePopupMenu() else { return };
        let open = w!("Open RustPaper");
        let toggle = if paused {
            w!("Resume wallpapers")
        } else {
            w!("Pause wallpapers")
        };
        let quit = w!("Quit RustPaper");
        let _ = AppendMenuW(menu, MF_STRING, 1, open);
        let _ = AppendMenuW(menu, MF_STRING, 2, toggle);
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, 3, quit);
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let chosen = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        )
        .0 as i32;
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        let command = match chosen {
            1 => DesktopCommand::Open,
            2 => DesktopCommand::TogglePause,
            3 => DesktopCommand::Quit,
            _ => DesktopCommand::None,
        };
        if command != DesktopCommand::None {
            COMMAND.store(command as u8, Ordering::Release);
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            TRAY_CALLBACK => {
                let mouse = (lparam.0 as u32) & 0xFFFF;
                if mouse == WM_RBUTTONUP || mouse == WM_LBUTTONUP {
                    show_tray_menu(hwnd, false);
                }
                LRESULT(0)
            }
            WM_HOTKEY => {
                let command = match wparam.0 as i32 {
                    1 => DesktopCommand::TogglePause,
                    2 => DesktopCommand::NextWallpaper,
                    3 => DesktopCommand::Quit,
                    _ => DesktopCommand::None,
                };
                if command != DesktopCommand::None {
                    COMMAND.store(command as u8, Ordering::Release);
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    /// Background agent that owns the tray icon and global hotkeys on a
    /// dedicated message-only window thread. The window polls
    /// [`DesktopAgent::take_command`] once per frame.
    pub struct DesktopAgent {
        command: Arc<AtomicU8>,
        hwnd: Arc<AtomicIsize>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl DesktopAgent {
        pub fn take_command(&self) -> DesktopCommand {
            DesktopCommand::from_u8(self.command.swap(0, Ordering::AcqRel))
        }
    }

    impl Drop for DesktopAgent {
        fn drop(&mut self) {
            self.stop();
        }
    }

    impl DesktopAgent {
        pub fn stop(&mut self) {
            let hwnd = self.hwnd.swap(0, Ordering::AcqRel);
            if hwnd != 0 {
                unsafe {
                    let _ = PostMessageW(
                        HWND(hwnd as *mut c_void),
                        WM_CLOSE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
        }
    }

    /// Starts the tray icon and/or global hotkeys described by `options`.
    /// Returns `None` when both are disabled or the window cannot be created.
    pub fn spawn(options: &fe_core::DesktopOptions) -> Option<DesktopAgent> {
        if !options.tray && !options.hotkeys {
            return None;
        }
        let command = Arc::new(AtomicU8::new(0));
        let hwnd_slot = Arc::new(AtomicIsize::new(0));
        let thread_hwnd = hwnd_slot.clone();
        let tray = options.tray;
        let hotkeys = options.hotkeys;
        let pause_key = options.hotkey_pause.clone();
        let next_key = options.hotkey_next.clone();
        let quit_key = options.hotkey_quit.clone();
        let thread = std::thread::Builder::new()
            .name("rustpaper-desktop".into())
            .spawn(move || unsafe {
                let Ok(module) = GetModuleHandleW(PCWSTR::null()) else { return };
                let instance = HINSTANCE(module.0);
                let class_name = w!("RustPaperDesktopAgent");
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(wnd_proc),
                    hInstance: instance,
                    lpszClassName: class_name,
                    ..Default::default()
                };
                RegisterClassW(&wc);
                let Ok(hwnd) = CreateWindowExW(
                    Default::default(),
                    class_name,
                    w!("RustPaper Agent"),
                    WS_OVERLAPPED,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    HMENU::default(),
                    instance,
                    None,
                ) else {
                    return;
                };
                thread_hwnd.store(hwnd.0 as isize, Ordering::Release);
                TRAY_HWND.store(hwnd.0 as isize, Ordering::Release);

                if tray {
                    if let Ok(icon) = LoadIconW(HINSTANCE::default(), IDI_APPLICATION) {
                        add_tray_icon(hwnd, icon);
                    }
                }
                if hotkeys {
                    for (id, text) in [(1, pause_key.as_str()), (2, next_key.as_str()), (3, quit_key.as_str())] {
                        if let Ok(hk) = parse_hotkey(text) {
                            let mods = HOT_KEY_MODIFIERS(hk.modifiers) | MOD_NOREPEAT;
                            let _ = RegisterHotKey(hwnd, id, mods, hk.vk);
                        }
                    }
                }

                let mut msg = MSG::default();
                loop {
                    let result = GetMessageW(&mut msg, HWND::default(), 0, 0);
                    if result.0 <= 0 {
                        break;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                if hotkeys {
                    for id in [1, 2, 3] {
                        let _ = UnregisterHotKey(hwnd, id);
                    }
                }
                remove_tray_icon(hwnd);
                let _ = DestroyWindow(hwnd);
                let _ = UnregisterClassW(class_name, instance);
                thread_hwnd.store(0, Ordering::Release);
                TRAY_HWND.store(0, Ordering::Release);
            });
        let thread = thread.ok()?;
        Some(DesktopAgent {
            command,
            hwnd: hwnd_slot,
            thread: Some(thread),
        })
    }

    unsafe fn add_tray_icon(hwnd: HWND, icon: HICON) {
        let mut data = NOTIFYICONDATAW::default();
        data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = hwnd;
        data.uID = 1;
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        data.uCallbackMessage = TRAY_CALLBACK;
        data.hIcon = icon;
        for (slot, ch) in data
            .szTip
            .iter_mut()
            .take(127)
            .zip("RustPaper".encode_utf16())
        {
            *slot = ch;
        }
        let _ = Shell_NotifyIconW(NIM_ADD, &data);
    }

    unsafe fn remove_tray_icon(hwnd: HWND) {
        let mut data = NOTIFYICONDATAW::default();
        data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = hwnd;
        data.uID = 1;
        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
    }

    /// Writes or removes the per-user Run key entry for the current executable.
    pub fn set_autostart(enabled: bool) -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| format!("cannot find the executable: {e}"))?;
        let command = super::autostart_command(&exe);
        let mut data: Vec<u8> = Vec::new();
        for unit in command.encode_utf16().chain(std::iter::once(0)) {
            data.extend_from_slice(&unit.to_le_bytes());
        }
        let key_path = wide(AUTOSTART_KEY_PATH);
        let value_name = wide(AUTOSTART_VALUE_NAME);
        unsafe {
            let mut key = HKEY::default();
            let status = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(key_path.as_ptr()),
                0,
                KEY_SET_VALUE,
                &mut key,
            );
            if status != ERROR_SUCCESS {
                return Err(format!("cannot open the Run key (Windows error {})", status.0));
            }
            let result = if enabled {
                RegSetValueExW(key, PCWSTR(value_name.as_ptr()), 0, REG_SZ, Some(&data))
            } else {
                let status = RegDeleteValueW(key, PCWSTR(value_name.as_ptr()));
                if status.0 == 2 {
                    ERROR_SUCCESS
                } else {
                    status
                }
            };
            let _ = RegCloseKey(key);
            if result != ERROR_SUCCESS {
                return Err(format!("cannot update autostart (Windows error {})", result.0));
            }
        }
        Ok(())
    }

    /// True when the per-user Run key contains a RustPaper entry.
    pub fn is_autostart_enabled() -> bool {
        let key_path = wide(AUTOSTART_KEY_PATH);
        let value_name = wide(AUTOSTART_VALUE_NAME);
        unsafe {
            let mut key = HKEY::default();
            let status = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(key_path.as_ptr()),
                0,
                KEY_QUERY_VALUE,
                &mut key,
            );
            if status != ERROR_SUCCESS {
                return false;
            }
            let result = RegQueryValueExW(
                key,
                PCWSTR(value_name.as_ptr()),
                None,
                None,
                None,
                None,
            );
            let _ = RegCloseKey(key);
            result == ERROR_SUCCESS
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use super::DesktopCommand;

    /// Stand-in on non-Windows systems: no tray icon or global hotkeys exist.
    pub struct DesktopAgent;

    impl DesktopAgent {
        pub fn take_command(&self) -> DesktopCommand {
            DesktopCommand::None
        }

        pub fn stop(&mut self) {}
    }

    pub fn spawn(_options: &fe_core::DesktopOptions) -> Option<DesktopAgent> {
        None
    }

    pub fn set_autostart(_enabled: bool) -> Result<(), String> {
        Err("autostart is only available on Windows".into())
    }

    pub fn is_autostart_enabled() -> bool {
        false
    }
}

pub use platform::{is_autostart_enabled, set_autostart, spawn, DesktopAgent};

#[cfg(test)]
mod tests {
    use super::*;
    use fe_core::DesktopOptions;

    #[test]
    fn hotkey_parser_handles_modifiers_and_named_keys() {
        assert_eq!(parse_hotkey("Ctrl+Alt+P").unwrap(), Hotkey { modifiers: MOD_CONTROL | MOD_ALT, vk: 0x50 });
        assert_eq!(parse_hotkey(" ctrl + shift + f5 ").unwrap(), Hotkey { modifiers: MOD_CONTROL | MOD_SHIFT, vk: 0x74 });
        assert_eq!(parse_hotkey("Win+Space").unwrap().vk, 0x20);
        assert_eq!(parse_hotkey("Super+Alt+MediaNextTrack").unwrap().modifiers, MOD_WIN | MOD_ALT);
        assert_eq!(parse_hotkey("Ctrl+Alt+MediaNextTrack").unwrap().vk, 0xB0);
        assert_eq!(parse_hotkey("Ctrl+Alt+MediaPrevTrack").unwrap().vk, 0xB1);
        assert_eq!(parse_hotkey("Ctrl+Alt+MediaPlayPause").unwrap().vk, 0xB3);
        assert_eq!(parse_hotkey("Alt+9").unwrap().vk, 0x39);
        assert_eq!(parse_hotkey("Alt+F24").unwrap().vk, 0x87);
        assert_eq!(parse_hotkey("Alt+Delete").unwrap().vk, 0x2E);
        assert_eq!(parse_hotkey("Alt+Pause").unwrap().vk, 0x13);
        // The default config hotkeys all parse.
        let d = DesktopOptions::default();
        assert!(parse_hotkey(&d.hotkey_pause).is_ok());
        assert!(parse_hotkey(&d.hotkey_next).is_ok());
        assert!(parse_hotkey(&d.hotkey_quit).is_ok());
    }

    #[test]
    fn hotkey_parser_rejects_bad_input() {
        assert!(parse_hotkey("").is_err());
        assert!(parse_hotkey("P").is_err(), "needs a modifier");
        assert!(parse_hotkey("Ctrl+").is_err());
        assert!(parse_hotkey("Hyper+P").is_err());
        assert!(parse_hotkey("Ctrl+Nope").is_err());
        assert!(parse_hotkey("Ctrl+F0").is_err());
        assert!(parse_hotkey("Ctrl+F25").is_err());
        assert!(parse_hotkey("Ctrl+++P").is_err());
    }

    #[test]
    fn autostart_command_quotes_the_executable() {
        let cmd = autostart_command(Path::new(r"C:\Program Files\RustPaper\rustpaper.exe"));
        assert_eq!(cmd, "\"C:\\Program Files\\RustPaper\\rustpaper.exe\"");
        assert!(AUTOSTART_KEY_PATH.contains("CurrentVersion\\Run"));
        assert_eq!(AUTOSTART_VALUE_NAME, "RustPaper");
    }

    #[test]
    fn desktop_command_roundtrip() {
        for (n, cmd) in [
            (0, DesktopCommand::None),
            (1, DesktopCommand::Open),
            (2, DesktopCommand::TogglePause),
            (3, DesktopCommand::NextWallpaper),
            (4, DesktopCommand::Quit),
            (200, DesktopCommand::None),
        ] {
            assert_eq!(DesktopCommand::from_u8(n), cmd);
        }
    }

    #[test]
    fn crash_log_and_backup_helpers_use_rustpaper_home() {
        // These helpers build paths from RUSTPAPER_HOME; exercise the pure
        // path helpers and the copy logic in a temp directory instead of
        // changing process-wide env vars.
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        assert_eq!(last_good_path(&config), dir.path().join("config.json.good"));
        assert!(!backup_last_good(&config), "no config yet");
        assert!(!restore_last_good(&config));
        std::fs::write(&config, "{\"version\":2}").unwrap();
        assert!(backup_last_good(&config));
        std::fs::write(&config, "{broken").unwrap();
        assert!(restore_last_good(&config));
        assert_eq!(std::fs::read_to_string(&config).unwrap(), "{\"version\":2}");
        // Backups of custom-named config files stay next to that file.
        let custom = dir.path().join("work.json");
        assert_eq!(last_good_path(&custom), dir.path().join("work.json.good"));

        assert!(crash_log_path().ends_with("crash.log"));
    }

    #[test]
    fn non_windows_platform_reports_no_tray_and_refuses_autostart() {
        #[cfg(not(windows))]
        {
            let agent = spawn(&DesktopOptions::default());
            assert!(agent.is_none());
            assert_eq!(set_autostart(true).unwrap_err(), "autostart is only available on Windows");
            assert!(!is_autostart_enabled());
        }
    }
}
