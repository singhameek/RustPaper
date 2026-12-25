//! Automation rules: per-application actions, time schedules and the opt-in
//! weather rule. Everything here is pure so it can be unit-tested on every
//! platform. The Windows host reads the foreground process, the clock and the
//! local weather condition and passes them in.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Lowest frame-rate cap an [`AppAction::Throttle`] rule can request.
pub const MIN_THROTTLE_FPS: u32 = 10;
/// Highest frame-rate cap an [`AppAction::Throttle`] rule can request.
pub const MAX_THROTTLE_FPS: u32 = 240;
/// Most application rules, schedules and weather mappings kept in config.
pub const MAX_RULES: usize = 256;

/// What the host should do while a matching application is in the foreground.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum AppAction {
    /// Pause wallpapers while the application is in the foreground.
    #[default]
    Pause,
    /// Keep wallpapers playing even when a fullscreen-pause rule would apply.
    Play,
    /// Keep playing but cap the frame rate at the given value (10..=240).
    Throttle(u32),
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
            AppAction::Throttle(fps) => Some((*fps).clamp(MIN_THROTTLE_FPS, MAX_THROTTLE_FPS)),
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
        process_matches(&self.process, &app.process)
            && title_matches(&self.title_contains, &app.title)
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

/// A time schedule: while active it overrides the assignment of one monitor
/// (or every monitor when `monitor` is empty or `"*"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ScheduleRule {
    /// Days of the week the rule may fire, `0` = Sunday .. `6` = Saturday.
    /// Empty means every day.
    pub days: Vec<u8>,
    /// Minute of day when the rule starts (inclusive), 0..1439.
    pub start_minute: u16,
    /// Minute of day when the rule ends (exclusive), 0..1440. When it is not
    /// greater than `start_minute` the window wraps over midnight.
    pub end_minute: u16,
    /// Monitor id, or empty / `"*"` for every monitor.
    pub monitor: String,
    /// Wallpaper id or `"playlist:<name>"`.
    pub wallpaper: String,
}

impl ScheduleRule {
    /// True when the rule covers `minute_of_day` on `weekday` (0 = Sunday).
    /// A zero-length window (`start == end`) is never active.
    pub fn active_at(&self, weekday: u8, minute_of_day: u16) -> bool {
        let day = weekday % 7;
        let day_ok = self.days.is_empty() || self.days.iter().any(|d| d % 7 == day);
        if !day_ok {
            return false;
        }
        let start = self.start_minute.min(1439) as u32;
        let end = self.end_minute.min(1440) as u32;
        if start == end {
            return false;
        }
        let m = minute_of_day.min(1439) as u32;
        if start < end {
            m >= start && m < end
        } else {
            // Overnight window. The `days` check applies to the current day.
            m >= start || m < end
        }
    }
}

/// Opt-in weather rule. RustPaper makes no network requests: `current` is set
/// locally by a script or `rustpaper weather set <condition>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct WeatherRule {
    /// The rule only applies when this is true. Off by default.
    pub enabled: bool,
    /// Current local condition, for example `"rain"` or `"clear"`.
    pub current: Option<String>,
    /// Condition name (case-insensitive) -> wallpaper id or `"playlist:<name>"`.
    pub conditions: BTreeMap<String, String>,
}

/// Lower-cases and trims a weather condition name.
pub fn normalize_condition(condition: &str) -> String {
    condition.trim().to_ascii_lowercase()
}

impl WeatherRule {
    /// Wallpaper mapped to `condition` while the rule is enabled.
    pub fn wallpaper_for(&self, condition: &str) -> Option<&str> {
        if !self.enabled {
            return None;
        }
        let key = normalize_condition(condition);
        if key.is_empty() {
            return None;
        }
        self.conditions.get(&key).map(String::as_str)
    }

    /// Wallpaper for the stored `current` condition, if any.
    pub fn active_wallpaper(&self) -> Option<&str> {
        let current = self.current.as_deref()?;
        self.wallpaper_for(current)
    }
}

/// All automation rules in one block of the config.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AutomationRules {
    pub apps: Vec<AppRule>,
    pub schedules: Vec<ScheduleRule>,
    pub weather: WeatherRule,
}

impl AutomationRules {
    /// Clamps and trims rule values so a hand-edited config cannot store
    /// nonsense. Deterministic: keeps the first `MAX_RULES` rules.
    pub fn sanitize(&mut self) {
        for rule in &mut self.apps {
            rule.process = rule.process.trim().to_string();
            rule.title_contains = rule.title_contains.trim().to_string();
            if let AppAction::Throttle(fps) = &mut rule.action {
                *fps = (*fps).clamp(MIN_THROTTLE_FPS, MAX_THROTTLE_FPS);
            }
        }
        self.apps.truncate(MAX_RULES);

        for rule in &mut self.schedules {
            rule.days.retain(|d| *d < 7);
            rule.days.sort_unstable();
            rule.days.dedup();
            rule.start_minute = rule.start_minute.min(1439);
            rule.end_minute = rule.end_minute.min(1440);
            rule.monitor = rule.monitor.trim().to_string();
            rule.wallpaper = rule.wallpaper.trim().to_string();
        }
        self.schedules.retain(|r| !r.wallpaper.is_empty());
        self.schedules.truncate(MAX_RULES);

        self.weather.conditions.retain(|k, v| {
            !normalize_condition(k).is_empty()
                && !v.trim().is_empty()
                && normalize_condition(k).len() <= 64
                && v.len() <= 256
        });
        let mut normalized = BTreeMap::new();
        for (k, v) in std::mem::take(&mut self.weather.conditions) {
            normalized.insert(normalize_condition(&k), v.trim().to_string());
        }
        self.weather.conditions = normalized;
        if self.weather.conditions.len() > MAX_RULES {
            let extra: Vec<String> = self
                .weather
                .conditions
                .keys()
                .skip(MAX_RULES)
                .cloned()
                .collect();
            for key in extra {
                self.weather.conditions.remove(&key);
            }
        }
        self.weather.current = self
            .weather
            .current
            .take()
            .map(|c| normalize_condition(&c))
            .filter(|c| !c.is_empty() && c.len() <= 64);
    }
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
        let app = ForegroundApp::new("game.exe", "My Game \u{2014} Main Menu");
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
    fn app_rule_action_helper_handles_none_and_some() {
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

    #[test]
    fn schedule_windows_day_filters_and_midnight_wrap() {
        let work = ScheduleRule {
            days: vec![1, 2, 3, 4, 5],
            start_minute: 9 * 60,
            end_minute: 17 * 60,
            monitor: String::new(),
            wallpaper: "work".into(),
        };
        assert!(work.active_at(1, 9 * 60));
        assert!(work.active_at(5, 16 * 60 + 59));
        assert!(!work.active_at(1, 17 * 60), "end is exclusive");
        assert!(!work.active_at(1, 8 * 60 + 59));
        assert!(!work.active_at(6, 10 * 60), "Saturday is not in days");
        assert!(work.active_at(8, 10 * 60), "weekday 8 wraps to Monday 1");
        assert!(!work.active_at(7, 10 * 60), "weekday 7 wraps to Sunday 0");
        assert!(!work.active_at(0, 10 * 60));

        let night = ScheduleRule {
            days: Vec::new(),
            start_minute: 22 * 60,
            end_minute: 6 * 60,
            monitor: "\\\\.\\DISPLAY1".into(),
            wallpaper: "night".into(),
        };
        assert!(night.active_at(3, 23 * 60));
        assert!(night.active_at(0, 0));
        assert!(night.active_at(2, 5 * 60 + 59));
        assert!(!night.active_at(2, 6 * 60));
        assert!(!night.active_at(2, 12 * 60));
        assert!(night.active_at(2, 22 * 60));

        // Zero-length windows never fire; out-of-range values clamp.
        let empty = ScheduleRule {
            days: vec![],
            start_minute: 10,
            end_minute: 10,
            monitor: String::new(),
            wallpaper: "x".into(),
        };
        assert!(!empty.active_at(0, 10));
        let clamped = ScheduleRule {
            start_minute: 2000,
            end_minute: 3000,
            ..ScheduleRule::default()
        };
        assert!(clamped.active_at(0, 1439));
    }

    #[test]
    fn weather_rule_is_opt_in_and_normalizes_conditions() {
        let mut weather = WeatherRule {
            enabled: false,
            current: Some("Rain".into()),
            conditions: BTreeMap::from([("rain".to_string(), "rain-wall".to_string())]),
        };
        assert_eq!(weather.wallpaper_for("rain"), None, "disabled rules never apply");
        assert_eq!(weather.active_wallpaper(), None);
        weather.enabled = true;
        assert_eq!(weather.wallpaper_for("  RAIN "), Some("rain-wall"));
        assert_eq!(weather.active_wallpaper(), Some("rain-wall"));
        assert_eq!(weather.wallpaper_for("snow"), None);
        assert_eq!(weather.wallpaper_for(""), None);
        weather.current = None;
        assert_eq!(weather.active_wallpaper(), None);
        assert_eq!(normalize_condition(" Clear Sky "), "clear sky");
    }

    #[test]
    fn sanitize_clamps_rules_and_normalizes_weather() {
        let mut rules = AutomationRules {
            apps: vec![
                AppRule {
                    process: " game ".into(),
                    title_contains: " main ".into(),
                    action: AppAction::Throttle(999),
                },
                AppRule {
                    process: "  ".into(),
                    title_contains: " ".into(),
                    action: AppAction::Play,
                },
            ],
            schedules: vec![
                ScheduleRule {
                    days: vec![9, 1, 1, 3],
                    start_minute: 5000,
                    end_minute: 6000,
                    monitor: " D1 ".into(),
                    wallpaper: " wall ".into(),
                },
                ScheduleRule {
                    wallpaper: "   ".into(),
                    ..ScheduleRule::default()
                },
            ],
            weather: WeatherRule {
                enabled: true,
                current: Some(" RAIN ".into()),
                conditions: BTreeMap::from([
                    (" Rain ".to_string(), " rain-wall ".to_string()),
                    ("snow".to_string(), "".to_string()),
                ]),
            },
        };
        rules.sanitize();
        assert_eq!(rules.apps.len(), 2);
        assert_eq!(rules.apps[0].process, "game");
        assert_eq!(rules.apps[0].title_contains, "main");
        assert_eq!(rules.apps[0].action, AppAction::Throttle(MAX_THROTTLE_FPS));
        assert_eq!(rules.schedules.len(), 1);
        assert_eq!(rules.schedules[0].days, vec![1, 3]);
        assert_eq!(rules.schedules[0].start_minute, 1439);
        assert_eq!(rules.schedules[0].end_minute, 1440);
        assert_eq!(rules.schedules[0].monitor, "D1");
        assert_eq!(rules.schedules[0].wallpaper, "wall");
        assert_eq!(rules.weather.current.as_deref(), Some("rain"));
        assert_eq!(rules.weather.conditions.len(), 1);
        assert_eq!(rules.weather.conditions.get("rain").map(String::as_str), Some("rain-wall"));
    }
}
