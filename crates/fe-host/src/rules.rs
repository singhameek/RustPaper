//! Per-application rules: pause, resume or throttle wallpapers depending on the
//! foreground application.
//!
//! Everything in this module is pure: the Windows host reads the foreground
//! process name and window title and passes them in as a [`ForegroundApp`].
//! That keeps the matching rules unit-tested on every platform.

use serde::{Deserialize, Serialize};

/// Lowest frame-rate cap a [`AppAction::Throttle`] rule can request.
pub const MIN_THROTTLE_FPS: u32 = 10;
/// Highest frame-rate cap a [`AppAction::Throttle`] rule can request.
pub const MAX_THROTTLE_FPS: u32 = 240;

/// What the host should do while a matching application is in the foreground.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AppAction {
    /// Pause wallpapers while the application is in the foreground.
    Pause,
    /// Keep wallpapers playing even when a fullscreen-pause rule would apply.
    Play,
    /// Keep playing but cap the frame rate at the given value (10..=240).
    Throttle(u32),
}

impl Default for AppAction {
    fn default() -> Self {
        AppAction::Pause
    }
}

impl AppAction {
    /// Builds a throttle action with the frame-rate cap clamped to the
    /// supported range.
    pub fn throttle(fps: u32) -> Self {
        AppAction::Throttle(fps.clamp(MIN_THROTTLE_FPS, MAX_THROTTLE_FPS))
    }

    /// The frame-rate cap for [`AppAction::Throttle`], clamped to 10..=240.
    /// `None` for [`AppAction::Pause`] and [`AppAction::Play`].
    pub fn throttle_fps(&self) -> Option<u32> {
        match self {
            AppAction::Throttle(fps) => Some(fps.clamp(MIN_THROTTLE_FPS, MAX_THROTTLE_FPS)),
            AppAction::Pause | AppAction::Play => None,
        }
    }
}

/// One rule. An empty `process` matches every process; an empty
/// `title_contains` matches every window title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AppRule {
    /// Process name (`game.exe`), name without `.exe` (`game`) or a full path.
    /// Compared case-insensitively on the file name.
    pub process: String,
    /// Case-insensitive substring of the window title.
    pub title_contains: String,
    pub action: AppAction,
}

impl AppRule {
    /// True when both the process and title parts of this rule match `app`.
    pub fn matches(&self, app: &ForegroundApp) -> bool {
        process_matches(&self.process, &app.process) && title_matches(&self.title_contains, &app.title)
    }
}

/// The foreground application the rules are evaluated against.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ForegroundApp {
    /// Process name or full image path, for example `game.exe` or
    /// `C:\Games\game.exe`.
    pub process: String,
    /// Window title text.
    pub title: String,
}

impl ForegroundApp {
    pub fn new(process: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            process: process.into(),
            title: title.into(),
        }
    }
}

/// File name part of a Windows or Unix path (the input itself when it has no
/// separator).
fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Case-insensitive process comparison. A rule matches when its file name
/// equals the application's file name, either as written (`game.exe`) or
/// without the `.exe` suffix on both sides (`game` matches `game.exe`).
fn process_matches(rule_process: &str, app_process: &str) -> bool {
    let rule = rule_process.trim();
    if rule.is_empty() {
        return true;
    }
    let rule = file_name(rule).to_lowercase();
    let app = file_name(app_process.trim()).to_lowercase();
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

/// Case-insensitive substring comparison; an empty needle matches any title.
fn title_matches(needle: &str, title: &str) -> bool {
    let needle = needle.trim();
    if needle.is_empty() {
        return true;
    }
    title.to_lowercase().contains(&needle.to_lowercase())
}

/// Returns the action of the first rule that matches `app`.
pub fn evaluate_app_rules(rules: &[AppRule], app: &ForegroundApp) -> Option<AppAction> {
    rules
        .iter()
        .find(|rule| rule.matches(app))
        .map(|rule| rule.action.clone())
}

/// Like [`evaluate_app_rules`] for a foreground application that may be
/// unknown (for example while the desktop is locked).
pub fn app_rule_action(rules: &[AppRule], app: Option<&ForegroundApp>) -> Option<AppAction> {
    app.and_then(|app| evaluate_app_rules(rules, app))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(process: &str, title: &str, action: AppAction) -> AppRule {
        AppRule {
            process: process.to_string(),
            title_contains: title.to_string(),
            action,
        }
    }

    #[test]
    fn empty_rules_and_empty_rules_never_match() {
        let app = ForegroundApp::new("game.exe", "Game");
        assert_eq!(evaluate_app_rules(&[], &app), None);
        let empty = AppRule::default();
        // Default rule: empty process + empty title matches everything and pauses.
        assert!(empty.matches(&app));
        assert_eq!(empty.action, AppAction::Pause);
        assert_eq!(evaluate_app_rules(&[empty], &app), Some(AppAction::Pause));
        assert_eq!(app_rule_action(&[rule("", "", AppAction::Play)], None), None);
    }

    #[test]
    fn process_matches_name_stem_and_full_path_case_insensitively() {
        let app = ForegroundApp::new(r"C:\Games\MyGame.EXE", "My Game");
        assert!(process_matches("mygame.exe", &app.process));
        assert!(process_matches("MYGAME.EXE", &app.process));
        assert!(process_matches("mygame", &app.process));
        assert!(process_matches("c:/games/mygame.exe", &app.process));
        assert!(process_matches(r"D:\Other\MyGame.exe", &app.process));
        assert!(!process_matches("other.exe", &app.process));
        assert!(!process_matches("mygame", ""));
        assert!(!process_matches("my", &app.process));
        // A bare application name also matches a rule that spells `.exe`.
        assert!(process_matches("game.exe", "game"));
        assert!(process_matches("game", "game.exe"));
        // An empty rule process matches anything, even an unknown process.
        assert!(process_matches("  ", ""));
        // A lone ".exe" rule must not match an empty application name's stem.
        assert!(!process_matches(".exe", "game"));
    }

    #[test]
    fn title_match_is_case_insensitive_substring() {
        let app = ForegroundApp::new("game.exe", "My Game — Main Menu");
        assert!(title_matches("game", &app.title));
        assert!(title_matches("MAIN MENU", &app.title));
        assert!(title_matches("", &app.title));
        assert!(title_matches("   ", &app.title));
        assert!(!title_matches("settings", &app.title));
        // A process-only rule ignores the title entirely.
        let r = rule("game", "", AppAction::Pause);
        assert!(r.matches(&ForegroundApp::new("game.exe", "")));
        // A title-only rule matches every process.
        let r = rule("", "video", AppAction::Play);
        assert!(r.matches(&ForegroundApp::new("chrome.exe", "YouTube Video")));
        assert!(!r.matches(&ForegroundApp::new("chrome.exe", "News")));
        // Both parts must match when both are set.
        let r = rule("chrome", "video", AppAction::Play);
        assert!(!r.matches(&ForegroundApp::new("firefox.exe", "Video")));
        assert!(!r.matches(&ForegroundApp::new("chrome.exe", "News")));
        assert!(r.matches(&ForegroundApp::new("chrome.exe", "Video")));
    }

    #[test]
    fn first_matching_rule_wins_and_actions_are_returned() {
        let rules = vec![
            rule("game.exe", "", AppAction::Play),
            rule("game", "", AppAction::Pause),
            rule("", "video", AppAction::Throttle(30)),
        ];
        assert_eq!(
            evaluate_app_rules(&rules, &ForegroundApp::new("game.exe", "x")),
            Some(AppAction::Play)
        );
        let rules = vec![
            rule("game", "", AppAction::Pause),
            rule("game.exe", "", AppAction::Play),
        ];
        assert_eq!(
            evaluate_app_rules(&rules, &ForegroundApp::new("game.exe", "x")),
            Some(AppAction::Pause),
            "the first matching rule wins, not the most specific one"
        );
        assert_eq!(
            evaluate_app_rules(&rules, &ForegroundApp::new("browser.exe", "Video")),
            None
        );
    }

    #[test]
    fn throttle_actions_clamp_the_cap() {
        assert_eq!(AppAction::throttle(0).throttle_fps(), Some(MIN_THROTTLE_FPS));
        assert_eq!(AppAction::throttle(5).throttle_fps(), Some(10));
        assert_eq!(AppAction::throttle(30).throttle_fps(), Some(30));
        assert_eq!(AppAction::throttle(999).throttle_fps(), Some(MAX_THROTTLE_FPS));
        // A raw enum variant is clamped on use as well.
        assert_eq!(AppAction::Throttle(0).throttle_fps(), Some(10));
        assert_eq!(AppAction::Throttle(u32::MAX).throttle_fps(), Some(240));
        assert_eq!(AppAction::Pause.throttle_fps(), None);
        assert_eq!(AppAction::Play.throttle_fps(), None);
        assert_eq!(AppAction::throttle(30), AppAction::Throttle(30));
    }

    #[test]
    fn fork_ground_app_helper_handles_none_and_some() {
        let rules = vec![rule("game", "", AppAction::throttle(24))];
        assert_eq!(app_rule_action(&rules, None), None);
        let app = ForegroundApp::new("game.exe", "");
        assert_eq!(
            app_rule_action(&rules, Some(&app)),
            Some(AppAction::Throttle(24))
        );
    }

    #[test]
    fn serde_round_trip_and_partial_json_defaults() {
        let r = rule("chrome", "video", AppAction::Throttle(20));
        let json = serde_json::to_string(&r).unwrap();
        let back: AppRule = serde_json::from_str(&json).unwrap();
        assert_eq!(back, r);
        assert_eq!(serde_json::to_string(&AppAction::Pause).unwrap(), "\"Pause\"");
        assert_eq!(serde_json::to_string(&AppAction::Play).unwrap(), "\"Play\"");

        // Missing fields fall back to defaults: empty matchers, action Pause.
        let partial: AppRule = serde_json::from_str(r#"{"process":"game"}"#).unwrap();
        assert_eq!(partial.process, "game");
        assert_eq!(partial.title_contains, "");
        assert_eq!(partial.action, AppAction::Pause);
        let empty: AppRule = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, AppRule::default());
        // Unknown fields are ignored.
        let extra: AppRule = serde_json::from_str(r#"{"process":"a","future":true}"#).unwrap();
        assert_eq!(extra.process, "a");
    }
}
