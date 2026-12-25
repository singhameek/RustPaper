//! Pure resolution of what should play on each monitor.
//!
//! The Windows daemon reads the clock, scans the library and keeps a timer per
//! playlist, then calls [`resolve_for_monitor`] on every tick. Keeping the
//! decision pure (no Win32, no timers) lets multi-monitor modes, playlists,
//! schedules and the weather rule be tested on every platform.

use fe_core::{Config, Library, MonitorInfo, MultiMonitorMode};

/// The wallpaper a monitor should show, as decided by config and library.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedWallpaper {
    /// Library id of the wallpaper to run.
    pub wallpaper_id: String,
    /// Normalized source rectangle `[u0, v0, u1, v1]` cropped from the
    /// wallpaper frame. `None` means the whole frame; `Some` is used by span
    /// mode so each monitor shows its slice of the virtual desktop.
    pub source_rect: Option<[f32; 4]>,
}

fn clamp01(value: f64) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0) as f32
    } else {
        0.0
    }
}

/// The primary monitor's id, falling back to the first monitor in the list.
fn primary_monitor_id(monitors: &[MonitorInfo]) -> Option<String> {
    monitors
        .iter()
        .find(|m| m.is_primary)
        .or_else(|| monitors.first())
        .map(|m| m.id.clone())
}

/// The monitor whose assignment drives `monitor_id` in the current
/// multi-monitor mode. `Independent` uses the monitor itself; `Clone` and
/// `Span` use the primary monitor (or the first monitor when none is marked
/// primary).
pub fn lookup_monitor_id(config: &Config, monitors: &[MonitorInfo], monitor_id: &str) -> String {
    match config.display.multi_monitor {
        MultiMonitorMode::Independent => monitor_id.to_string(),
        MultiMonitorMode::Clone | MultiMonitorMode::Span => {
            primary_monitor_id(monitors).unwrap_or_else(|| monitor_id.to_string())
        }
    }
}

/// Bounding box of the virtual desktop `(min_x, min_y, max_x, max_y)`, using
/// 64-bit math so extreme monitor coordinates cannot overflow. `None` when the
/// list is empty or contains no monitor with a positive size.
pub fn virtual_bounds(monitors: &[MonitorInfo]) -> Option<(i64, i64, i64, i64)> {
    let mut min_x = i64::MAX;
    let mut min_y = i64::MAX;
    let mut max_x = i64::MIN;
    let mut max_y = i64::MIN;
    for monitor in monitors {
        if monitor.width == 0 || monitor.height == 0 {
            continue;
        }
        let x0 = i64::from(monitor.x);
        let y0 = i64::from(monitor.y);
        let x1 = x0 + i64::from(monitor.width);
        let y1 = y0 + i64::from(monitor.height);
        min_x = min_x.min(x0);
        min_y = min_y.min(y0);
        max_x = max_x.max(x1);
        max_y = max_y.max(y1);
    }
    if min_x == i64::MAX || max_x <= min_x || max_y <= min_y {
        None
    } else {
        Some((min_x, min_y, max_x, max_y))
    }
}

/// Normalized rectangle `[u0, v0, u1, v1]` of `monitor_id` inside the virtual
/// desktop bounding box. Unknown monitors or a degenerate layout give the
/// full frame `[0, 0, 1, 1]`.
pub fn span_source_rect(monitors: &[MonitorInfo], monitor_id: &str) -> [f32; 4] {
    let Some(monitor) = monitors.iter().find(|m| m.id == monitor_id) else {
        return [0.0, 0.0, 1.0, 1.0];
    };
    let Some((min_x, min_y, max_x, max_y)) = virtual_bounds(monitors) else {
        return [0.0, 0.0, 1.0, 1.0];
    };
    let vw = (max_x - min_x) as f64;
    let vh = (max_y - min_y) as f64;
    if vw <= 0.0 || vh <= 0.0 {
        return [0.0, 0.0, 1.0, 1.0];
    }
    let x0 = (i64::from(monitor.x) - min_x) as f64 / vw;
    let y0 = (i64::from(monitor.y) - min_y) as f64 / vh;
    let x1 = (i64::from(monitor.x) + i64::from(monitor.width) - min_x) as f64 / vw;
    let y1 = (i64::from(monitor.y) + i64::from(monitor.height) - min_y) as f64 / vh;
    [clamp01(x0), clamp01(y0), clamp01(x1), clamp01(y1)]
}

/// Resolves what `monitor_id` should show at the given local time.
///
/// 1. The lookup monitor depends on `config.display.multi_monitor`
///    (`Independent`: this monitor; `Clone`/`Span`: the primary monitor).
/// 2. `Config::resolve_assignment` applies schedules, the weather rule and the
///    monitor assignment (including the `"*"` wildcard).
/// 3. An assignment of `"playlist:<name>"` is expanded with the playlist's
///    filters and deterministic rotation at `playlist_elapsed_secs`.
/// 4. In span mode the monitor's slice of the virtual desktop is returned as
///    `source_rect`.
///
/// Returns `None` when nothing is assigned, the playlist does not exist, or
/// the playlist has no playable item.
pub fn resolve_for_monitor(
    config: &Config,
    library: &Library,
    monitors: &[MonitorInfo],
    monitor_id: &str,
    weekday: u8,
    minute_of_day: u16,
    playlist_elapsed_secs: u64,
) -> Option<ResolvedWallpaper> {
    let lookup = lookup_monitor_id(config, monitors, monitor_id);
    let assignment = config.resolve_assignment(&lookup, weekday, minute_of_day)?;
    let source_rect = match config.display.multi_monitor {
        MultiMonitorMode::Span => Some(span_source_rect(monitors, monitor_id)),
        MultiMonitorMode::Independent | MultiMonitorMode::Clone => None,
    };
    let wallpaper_id = match fe_core::playlist_name(&assignment) {
        Some(name) => config
            .playlist_for(name)?
            .pick_from_library(library, playlist_elapsed_secs)?,
        None => assignment.trim().to_string(),
    };
    if wallpaper_id.is_empty() {
        return None;
    }
    Some(ResolvedWallpaper {
        wallpaper_id,
        source_rect,
    })
}

/// Rotation signature for what `resolve_assignment` names on `monitor_id`:
/// `None` when it is a plain wallpaper, or a string that changes whenever the
/// referenced playlist's name, order, interval, filters or item list change.
///
/// The daemon resets its per-monitor playlist timer when this signature
/// changes, so a playlist starts from its first item after an edit while a
/// plain wallpaper keeps its timer state harmlessly.
pub fn playlist_signature(
    config: &Config,
    monitor_id: &str,
    weekday: u8,
    minute_of_day: u16,
) -> Option<String> {
    let assignment = config.resolve_assignment(monitor_id, weekday, minute_of_day)?;
    let name = fe_core::playlist_name(&assignment)?;
    let playlist = config.playlist_for(name)?;
    Some(format!(
        "{}|{}|{}|{}|{}|{}",
        name,
        playlist.interval_secs,
        playlist.shuffle,
        playlist.items.join(","),
        playlist.tags.join(","),
        playlist.types.join(",")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fe_core::{Playlist, Project, WallpaperType};
    use std::path::PathBuf;

    fn monitor(id: &str, x: i32, y: i32, width: u32, height: u32, primary: bool) -> MonitorInfo {
        MonitorInfo {
            id: id.to_string(),
            name: id.to_string(),
            x,
            y,
            width,
            height,
            is_primary: primary,
        }
    }

    fn two_monitors() -> Vec<MonitorInfo> {
        vec![
            monitor("\\\\.\\DISPLAY1", 0, 0, 1920, 1080, true),
            monitor("\\\\.\\DISPLAY2", 1920, 0, 1920, 1080, false),
        ]
    }

    fn entry(id: &str, kind: WallpaperType, tags: &[&str], valid: bool) -> fe_core::LibraryEntry {
        let project = Project {
            wallpaper_type: kind.clone(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
            ..Project::default()
        };
        let mut report = fe_core::ValidationReport::default();
        if !valid {
            report.issues.push(fe_core::ValidationIssue {
                severity: fe_core::IssueSeverity::Error,
                code: "missing_file".into(),
                message: "missing".into(),
            });
        }
        fe_core::LibraryEntry {
            id: id.to_string(),
            folder: PathBuf::from(id),
            project,
            title: id.to_string(),
            description: String::new(),
            wallpaper_type: kind,
            preview: None,
            content_file: None,
            report,
            valid,
        }
    }

    fn library() -> Library {
        Library {
            entries: vec![
                entry("aurora", WallpaperType::Scene, &["calm"], true),
                entry("moon", WallpaperType::Video, &["calm", "night"], true),
                entry("clock", WallpaperType::Web, &["utility"], true),
                entry("broken", WallpaperType::Video, &["calm"], false),
            ],
        }
    }

    #[test]
    fn independent_mode_uses_each_monitors_own_assignment() {
        let monitors = two_monitors();
        let mut config = Config::default();
        config.set_assignment("\\\\.\\DISPLAY1", "aurora");
        config.set_assignment("\\\\.\\DISPLAY2", "moon");
        let lib = library();
        let d1 = resolve_for_monitor(&config, &lib, &monitors, "\\\\.\\DISPLAY1", 3, 600, 0).unwrap();
        assert_eq!(d1.wallpaper_id, "aurora");
        assert_eq!(d1.source_rect, None);
        let d2 = resolve_for_monitor(&config, &lib, &monitors, "\\\\.\\DISPLAY2", 3, 600, 0).unwrap();
        assert_eq!(d2.wallpaper_id, "moon");
        assert_eq!(d2.source_rect, None);

        // Wildcard assignment fills monitors without their own entry.
        let mut wildcard = Config::default();
        wildcard.assign_all("clock");
        assert_eq!(
            resolve_for_monitor(&wildcard, &lib, &monitors, "\\\\.\\DISPLAY2", 0, 0, 0)
                .unwrap()
                .wallpaper_id,
            "clock"
        );
        // Unassigned monitor and no wildcard: nothing plays.
        assert_eq!(resolve_for_monitor(&Config::default(), &lib, &monitors, "\\\\.\\DISPLAY1", 0, 0, 0), None);
        // Unknown monitor id still uses the wildcard when present.
        assert_eq!(
            resolve_for_monitor(&wildcard, &lib, &monitors, "\\\\.\\DISPLAY9", 0, 0, 0)
                .unwrap()
                .wallpaper_id,
            "clock"
        );
    }

    #[test]
    fn clone_mode_shows_the_primary_monitors_wallpaper_everywhere() {
        let monitors = two_monitors();
        let mut config = Config::default();
        config.display.multi_monitor = MultiMonitorMode::Clone;
        config.set_assignment("\\\\.\\DISPLAY1", "aurora");
        config.set_assignment("\\\\.\\DISPLAY2", "moon");
        let lib = library();
        for id in ["\\\\.\\DISPLAY1", "\\\\.\\DISPLAY2"] {
            let resolved = resolve_for_monitor(&config, &lib, &monitors, id, 3, 600, 0).unwrap();
            assert_eq!(resolved.wallpaper_id, "aurora", "clone shows the primary's wallpaper on {id}");
            assert_eq!(resolved.source_rect, None, "clone stretches the full frame on each monitor");
        }

        // No primary marked: the first monitor in lexical layout order drives.
        let monitors_no_primary = vec![
            monitor("A", 0, 0, 1920, 1080, false),
            monitor("B", 1920, 0, 1920, 1080, false),
        ];
        let mut config = Config::default();
        config.display.multi_monitor = MultiMonitorMode::Clone;
        config.set_assignment("A", "aurora");
        config.set_assignment("B", "moon");
        assert_eq!(
            resolve_for_monitor(&config, &lib, &monitors_no_primary, "B", 0, 0, 0)
                .unwrap()
                .wallpaper_id,
            "aurora"
        );

        // Clone with only a wildcard assigned works for every monitor.
        let mut wildcard = Config::default();
        wildcard.display.multi_monitor = MultiMonitorMode::Clone;
        wildcard.assign_all("moon");
        assert_eq!(
            resolve_for_monitor(&wildcard, &lib, &monitors, "\\\\.\\DISPLAY2", 0, 0, 0)
                .unwrap()
                .wallpaper_id,
            "moon"
        );
    }

    #[test]
    fn span_mode_crops_the_virtual_desktop_per_monitor() {
        let monitors = two_monitors();
        let mut config = Config::default();
        config.display.multi_monitor = MultiMonitorMode::Span;
        config.set_assignment("\\\\.\\DISPLAY1", "aurora");
        config.set_assignment("\\\\.\\DISPLAY2", "moon");
        let lib = library();

        let left = resolve_for_monitor(&config, &lib, &monitors, "\\\\.\\DISPLAY1", 0, 0, 0).unwrap();
        assert_eq!(left.wallpaper_id, "aurora");
        let rect = left.source_rect.expect("span returns a crop rect");
        assert!((rect[0] - 0.0).abs() < 1e-6);
        assert!((rect[1] - 0.0).abs() < 1e-6);
        assert!((rect[2] - 0.5).abs() < 1e-6);
        assert!((rect[3] - 1.0).abs() < 1e-6);

        let right = resolve_for_monitor(&config, &lib, &monitors, "\\\\.\\DISPLAY2", 0, 0, 0).unwrap();
        assert_eq!(right.wallpaper_id, "aurora", "span uses one wallpaper across all monitors");
        let rect = right.source_rect.unwrap();
        assert!((rect[0] - 0.5).abs() < 1e-6);
        assert!((rect[1] - 0.0).abs() < 1e-6);
        assert!((rect[2] - 1.0).abs() < 1e-6);
        assert!((rect[3] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn span_rects_handle_negative_coordinates_and_mixed_sizes() {
        // A left monitor at negative x and a taller right monitor.
        let monitors = vec![
            monitor("LEFT", -1280, 0, 1280, 1024, false),
            monitor("MAIN", 0, 0, 1920, 1080, true),
            monitor("TOP", 0, -1080, 1920, 1080, false),
        ];
        assert_eq!(virtual_bounds(&monitors), Some((-1280, -1080, 1920, 1080)));
        let total_w = 3200.0f64;
        let total_h = 2160.0f64;

        let left = span_source_rect(&monitors, "LEFT");
        assert!((left[0] - 0.0).abs() < 1e-6);
        assert!((left[1] - (1080.0 / total_h) as f32).abs() < 1e-6);
        assert!((left[2] - (1280.0 / total_w) as f32).abs() < 1e-6);
        assert!((left[3] - (2104.0 / total_h) as f32).abs() < 1e-6, "left monitor is shorter than the virtual desktop");

        let main = span_source_rect(&monitors, "MAIN");
        assert!((main[0] - (1280.0 / total_w) as f32).abs() < 1e-6);
        assert!((main[1] - (1080.0 / total_h) as f32).abs() < 1e-6);
        assert!((main[2] - (3200.0 / total_w) as f32).abs() < 1e-6, "main reaches the right edge");
        assert!((main[3] - 1.0).abs() < 1e-6);

        let top = span_source_rect(&monitors, "TOP");
        assert!((top[0] - (1280.0 / total_w) as f32).abs() < 1e-6);
        assert!((top[1] - 0.0).abs() < 1e-6);
        assert!((top[2] - 1.0).abs() < 1e-6);
        assert!((top[3] - (1080.0 / total_h) as f32).abs() < 1e-6);

        // Unknown monitor and empty/degenerate layouts give the full frame.
        assert_eq!(span_source_rect(&monitors, "MISSING"), [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(span_source_rect(&[], "MAIN"), [0.0, 0.0, 1.0, 1.0]);
        let zero = vec![monitor("Z", 10, 10, 0, 0, true)];
        assert_eq!(span_source_rect(&zero, "Z"), [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(virtual_bounds(&[]), None);
    }

    #[test]
    fn playlists_rotate_with_the_virtual_clock_and_filters() {
        let monitors = two_monitors();
        let lib = library();
        let mut config = Config::default();
        config.set_assignment("\\\\.\\DISPLAY1", "playlist:night");
        config.playlists.insert(
            "night".into(),
            Playlist {
                items: vec!["aurora".into(), "moon".into(), "clock".into()],
                interval_secs: 10,
                shuffle: false,
                tags: vec!["calm".into()],
                types: Vec::new(),
            },
        );
        let at = |cfg: &Config, elapsed: u64| {
            resolve_for_monitor(cfg, &lib, &monitors, "\\\\.\\DISPLAY1", 3, 600, elapsed)
                .map(|r| r.wallpaper_id)
        };
        assert_eq!(at(&config, 0).as_deref(), Some("aurora"));
        assert_eq!(at(&config, 9).as_deref(), Some("aurora"));
        assert_eq!(at(&config, 10).as_deref(), Some("moon"), "clock is filtered out by the 'calm' tag");
        assert_eq!(at(&config, 20).as_deref(), Some("aurora"), "wraps over the two playable items");
        assert_eq!(at(&config, 25).as_deref(), Some("aurora"));

        // A playlist whose items are all filtered out or invalid plays nothing.
        config.playlists.get_mut("night").unwrap().tags = vec!["missing-tag".into()];
        assert_eq!(at(&config, 0), None);
        config.playlists.get_mut("night").unwrap().tags.clear();
        config.playlists.get_mut("night").unwrap().types = vec!["video".into()];
        assert_eq!(at(&config, 0).as_deref(), Some("moon"), "invalid and non-video entries are dropped");

        // A missing playlist resolves to nothing instead of guessing.
        let mut missing = Config::default();
        missing.set_assignment("\\\\.\\DISPLAY1", "playlist:does-not-exist");
        assert_eq!(
            resolve_for_monitor(&missing, &lib, &monitors, "\\\\.\\DISPLAY1", 0, 0, 0),
            None
        );

        // Shuffle is deterministic and still a permutation of the filtered items.
        let mut shuffled = Config::default();
        shuffled.set_assignment("\\\\.\\DISPLAY1", "playlist:night");
        shuffled.playlists.insert(
            "night".into(),
            Playlist {
                items: vec!["aurora".into(), "moon".into(), "clock".into()],
                interval_secs: 5,
                shuffle: true,
                tags: Vec::new(),
                types: Vec::new(),
            },
        );
        let mut seen: Vec<String> = (0..3)
            .map(|i| {
                resolve_for_monitor(&shuffled, &lib, &monitors, "\\\\.\\DISPLAY1", 0, 0, i * 5)
                    .unwrap()
                    .wallpaper_id
            })
            .collect();
        seen.sort();
        assert_eq!(seen, vec!["aurora", "clock", "moon"]);
    }

    #[test]
    fn schedules_and_weather_override_the_assignment_including_playlists() {
        let monitors = two_monitors();
        let lib = library();
        let mut config = Config::default();
        config.set_assignment("\\\\.\\DISPLAY1", "aurora");
        config.playlists.insert("work".into(), Playlist::new(vec!["moon".into()], 60, false));
        config.rules.schedules.push(fe_core::ScheduleRule {
            days: vec![1, 2, 3, 4, 5],
            start_minute: 9 * 60,
            end_minute: 17 * 60,
            monitor: String::new(),
            wallpaper: "playlist:work".into(),
        });
        // Monday 10:00 -> schedule playlist.
        let work = resolve_for_monitor(&config, &lib, &monitors, "\\\\.\\DISPLAY1", 1, 600, 0).unwrap();
        assert_eq!(work.wallpaper_id, "moon");
        // Monday 20:00 -> normal assignment.
        let evening = resolve_for_monitor(&config, &lib, &monitors, "\\\\.\\DISPLAY1", 1, 1200, 0).unwrap();
        assert_eq!(evening.wallpaper_id, "aurora");

        // Weather applies when enabled and no schedule is active.
        config.rules.weather.enabled = true;
        config.rules.weather.current = Some("rain".into());
        config.rules.weather.conditions.insert("rain".into(), "clock".into());
        let rainy = resolve_for_monitor(&config, &lib, &monitors, "\\\\.\\DISPLAY1", 1, 1200, 0).unwrap();
        assert_eq!(rainy.wallpaper_id, "clock");
        // Schedule still wins over weather.
        let scheduled = resolve_for_monitor(&config, &lib, &monitors, "\\\\.\\DISPLAY1", 1, 600, 0).unwrap();
        assert_eq!(scheduled.wallpaper_id, "moon");

        // Span mode combines a scheduled playlist with the monitor crop.
        config.display.multi_monitor = MultiMonitorMode::Span;
        let span = resolve_for_monitor(&config, &lib, &monitors, "\\\\.\\DISPLAY2", 1, 600, 0).unwrap();
        assert_eq!(span.wallpaper_id, "moon");
        let rect = span.source_rect.unwrap();
        assert!((rect[0] - 0.5).abs() < 1e-6 && (rect[2] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn lookup_monitor_and_playlist_signature_track_mode_and_edits() {
        let monitors = two_monitors();
        let mut config = Config::default();
        assert_eq!(lookup_monitor_id(&config, &monitors, "\\\\.\\DISPLAY2"), "\\\\.\\DISPLAY2");
        config.display.multi_monitor = MultiMonitorMode::Clone;
        assert_eq!(lookup_monitor_id(&config, &monitors, "\\\\.\\DISPLAY2"), "\\\\.\\DISPLAY1");
        config.display.multi_monitor = MultiMonitorMode::Span;
        assert_eq!(lookup_monitor_id(&config, &monitors, "\\\\.\\DISPLAY2"), "\\\\.\\DISPLAY1");
        // No monitors listed: keep the given id.
        assert_eq!(lookup_monitor_id(&config, &[], "\\\\.\\DISPLAY2"), "\\\\.\\DISPLAY2");

        config.display.multi_monitor = MultiMonitorMode::Independent;
        config.set_assignment("\\\\.\\DISPLAY1", "aurora");
        assert_eq!(playlist_signature(&config, "\\\\.\\DISPLAY1", 0, 0), None, "plain wallpapers have no playlist");

        config.set_assignment("\\\\.\\DISPLAY1", "playlist:night");
        assert_eq!(playlist_signature(&config, "\\\\.\\DISPLAY1", 0, 0), None, "missing playlist");
        config.playlists.insert(
            "night".into(),
            Playlist {
                items: vec!["aurora".into(), "moon".into()],
                interval_secs: 30,
                shuffle: false,
                tags: vec!["calm".into()],
                types: Vec::new(),
            },
        );
        let base = playlist_signature(&config, "\\\\.\\DISPLAY1", 0, 0).unwrap();
        assert!(base.starts_with("night|30|false|aurora,moon|calm|"));
        // Same playlist, same signature.
        assert_eq!(playlist_signature(&config, "\\\\.\\DISPLAY1", 3, 600).as_deref(), Some(base.as_str()));

        // Any edit changes the signature so the daemon restarts the timer.
        config.playlists.get_mut("night").unwrap().interval_secs = 45;
        let changed_interval = playlist_signature(&config, "\\\\.\\DISPLAY1", 0, 0).unwrap();
        assert_ne!(changed_interval, base);
        config.playlists.get_mut("night").unwrap().interval_secs = 30;
        config.playlists.get_mut("night").unwrap().shuffle = true;
        assert_ne!(playlist_signature(&config, "\\\\.\\DISPLAY1", 0, 0).unwrap(), base);
        config.playlists.get_mut("night").unwrap().shuffle = false;
        config.playlists.get_mut("night").unwrap().items.push("clock".into());
        assert_ne!(playlist_signature(&config, "\\\\.\\DISPLAY1", 0, 0).unwrap(), base);
    }
}
