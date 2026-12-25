//! Application wallpaper helpers: which top-level window to mirror. The
//! matching logic is pure and tested on every platform; the Windows capture
//! code uses it to pick a window from `EnumWindows`.

use std::path::Path;

/// A visible top-level window that can be mirrored as a wallpaper.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct WindowInfo {
    /// Window title text (may be empty for untitled windows).
    pub title: String,
    /// Image file name or full path of the owning process (`game.exe`).
    pub process: String,
    /// Window handle as an integer (`HWND`).
    pub hwnd: isize,
}

/// Options for [`crate::run_application_wallpaper`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApplicationOptions {
    /// Frame-rate cap for the capture loop.
    pub fps_cap: u32,
    /// Process name, name without `.exe`, or full path (case-insensitive).
    pub process: Option<String>,
    /// Case-insensitive substring of the window title.
    pub title_contains: Option<String>,
}

impl Default for ApplicationOptions {
    fn default() -> Self {
        Self {
            fps_cap: 60,
            process: None,
            title_contains: None,
        }
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Case-insensitive process match on the file name; a rule without `.exe`
/// also matches the application with `.exe` (and the other way round).
pub fn process_matches(pattern: &str, image_path: &str) -> bool {
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return true;
    }
    let rule = file_name(pattern).to_lowercase();
    let app = file_name(image_path.trim()).to_lowercase();
    if app.is_empty() {
        return false;
    }
    if rule == app {
        return true;
    }
    let rule_stem = rule.strip_suffix(".exe").unwrap_or(&rule);
    let app_stem = app.strip_suffix(".exe").unwrap_or(&app);
    !rule_stem.is_empty() && rule_stem == app_stem
}

/// Case-insensitive substring match; an empty needle matches any title.
pub fn title_matches(pattern: &str, title: &str) -> bool {
    let needle = pattern.trim();
    if needle.is_empty() {
        return true;
    }
    title.to_lowercase().contains(&needle.to_lowercase())
}

/// True when `window` satisfies both configured parts. A window only matches
/// when at least one of `process` / `title_contains` is a non-empty pattern.
pub fn window_matches(
    process: Option<&str>,
    title_contains: Option<&str>,
    window: &WindowInfo,
) -> bool {
    let process = process.map(str::trim).filter(|p| !p.is_empty());
    let title = title_contains.map(str::trim).filter(|t| !t.is_empty());
    if process.is_none() && title.is_none() {
        return false;
    }
    let process_ok = match process {
        Some(pattern) => process_matches(pattern, &window.process),
        None => true,
    };
    let title_ok = match title {
        Some(pattern) => title_matches(pattern, &window.title),
        None => true,
    };
    process_ok && title_ok
}

/// Picks the first window matching the options. A non-empty title is
/// preferred over an untitled window when several match.
pub fn pick_window<'a>(
    windows: &'a [WindowInfo],
    process: Option<&str>,
    title_contains: Option<&str>,
) -> Option<&'a WindowInfo> {
    let matching: Vec<&WindowInfo> = windows
        .iter()
        .filter(|w| window_matches(process, title_contains, w))
        .collect();
    matching
        .iter()
        .find(|w| !w.title.trim().is_empty())
        .copied()
        .or_else(|| matching.first().copied())
}

/// True when the file name looks like a still image (not a GIF or video).
pub fn is_still_image_extension(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "bmp")
}

/// True when the file name has the `.gif` extension.
pub fn is_gif_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("gif"))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(process: &str, title: &str) -> WindowInfo {
        WindowInfo {
            title: title.to_string(),
            process: process.to_string(),
            hwnd: 1,
        }
    }

    #[test]
    fn process_matching_handles_case_stems_and_paths() {
        assert!(process_matches("game", r"C:\Games\Game.EXE"));
        assert!(process_matches("GAME.EXE", "game"));
        assert!(process_matches("c:/games/game.exe", r"D:\Other\Game.exe"));
        assert!(process_matches("  game.exe ", "game.exe"));
        assert!(!process_matches("game", "launcher.exe"));
        assert!(!process_matches("game", ""));
        assert!(!process_matches(".exe", "game"));
        assert!(process_matches("", "anything"), "empty pattern matches");
        assert!(process_matches("   ", ""));
        assert!(process_matches("game", "game.exe"));
        assert!(process_matches("game.exe", "game"));
    }

    #[test]
    fn title_matching_is_substring_and_case_insensitive() {
        assert!(title_matches("game", "My Game - Main Menu"));
        assert!(title_matches("MAIN MENU", "my game - main menu"));
        assert!(title_matches("", "anything"));
        assert!(title_matches("  ", ""));
        assert!(!title_matches("settings", "My Game"));
    }

    #[test]
    fn window_matches_needs_at_least_one_pattern() {
        let w = window("game.exe", "My Game");
        assert!(!window_matches(None, None, &w));
        assert!(!window_matches(Some("  "), Some(""), &w));
        assert!(window_matches(Some("game"), None, &w));
        assert!(window_matches(None, Some("game"), &w));
        assert!(window_matches(Some("game.exe"), Some("My"), &w));
        assert!(!window_matches(Some("game"), Some("settings"), &w));
        assert!(!window_matches(Some("other"), Some("My Game"), &w));
        assert!(window_matches(Some("anything"), None, &window("anything.exe", "Untitled")));
        assert!(!window_matches(Some("anything"), None, &window("", "Untitled")));
    }

    #[test]
    fn pick_window_prefers_titled_matches() {
        let windows = vec![
            window("game.exe", ""),
            window("other.exe", "My Game"),
            window("game.exe", "My Game - Level 1"),
            window("game.exe", "My Game - Level 2"),
        ];
        let picked = pick_window(&windows, Some("game"), Some("My Game")).unwrap();
        assert_eq!(picked.title, "My Game - Level 1");
        assert!(pick_window(&windows, Some("other"), None).is_some());
        assert_eq!(pick_window(&windows, Some("other"), None).unwrap().title, "My Game");
        assert!(pick_window(&windows, Some("missing"), None).is_none());
        assert!(pick_window(&windows, None, None).is_none());
        // Untitled match is still returned when it is the only one.
        let untitled = vec![window("game.exe", "")];
        assert_eq!(pick_window(&untitled, Some("game"), None), Some(&untitled[0]));
        // The generic "other" process does not match a process-only rule.
        assert!(pick_window(&windows, Some("game.exe"), None)
            .unwrap()
            .title
            .starts_with("My Game - Level"));
    }

    #[test]
    fn extension_helpers() {
        assert!(is_gif_extension(Path::new("a.GIF")));
        assert!(is_gif_extension(Path::new("dir/clip.gif")));
        assert!(!is_gif_extension(Path::new("a.png")));
        assert!(!is_gif_extension(Path::new("gif")));
        assert!(is_still_image_extension(Path::new("a.JPG")));
        assert!(is_still_image_extension(Path::new("a.webp")));
        assert!(!is_still_image_extension(Path::new("a.gif")));
        assert!(!is_still_image_extension(Path::new("a.mp4")));
    }
}
