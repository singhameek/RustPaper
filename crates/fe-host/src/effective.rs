//! Combined playback decisions for one monitor: pause state, effective frame
//! rate cap and the playback settings pushed to the running engine.
//!
//! Everything here is pure so it is unit-tested on every platform. The Windows
//! daemon fills [`PauseInput`] and the foreground application from Win32
//! probes and feeds the result into each monitor worker.

use fe_core::{AppAction, Config, Fit, ForegroundApp, GpuPreference};

use crate::pause::{PauseInput, PauseReason};
use crate::rules::app_rule_action;

/// Seconds without keyboard or mouse input after which the machine counts as
/// idle and wallpapers drop to `performance.idle_fps`.
pub const IDLE_AFTER_SECS: u32 = 60;

/// What a monitor worker should do right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectiveState {
    /// True when the engine should freeze on its current frame.
    pub paused: bool,
    /// Why it is paused (for logs and the UI); `None` while playing.
    pub reason: Option<PauseReason>,
    /// Frame rate cap to use: the config cap, lowered by a throttle rule
    /// and/or by `performance.idle_fps` while the machine is idle or a window
    /// covers the monitor.
    pub fps_cap: u32,
}

/// Combines the user's pause rules, the performance options and the per-app
/// rules into one decision for a monitor.
///
/// Precedence:
/// 1. manual pause (always wins);
/// 2. a matching per-app [`AppAction::Pause`] rule;
/// 3. a fullscreen app on this monitor when `pause.on_fullscreen` is on, unless
///    a matching [`AppAction::Play`] rule keeps wallpapers playing;
/// 4. the session lock when `pause.on_lock` is on (an app rule never bypasses
///    the lock screen);
/// 5. a window covering the monitor when `performance.pause_on_covered` is on;
/// 6. battery power when `pause.on_battery` is on.
///
/// An [`AppAction::Throttle`] rule keeps playing and caps the frame rate at
/// `min(config.fps_cap, rule fps)`; it does not suppress the fullscreen, lock,
/// covered or battery pauses.
///
/// The frame rate cap starts at `config.fps_cap`. A matching throttle rule
/// lowers it first, then `input.machine_idle` or `input.covered_by_window`
/// lowers it to `min(fps, performance.idle_fps)` (clamped to 1..=60). The
/// wallpaper keeps playing at that idle rate; it only freezes when a pause
/// reason above applies (for example `pause_on_covered` turns the covered
/// window into a pause instead).
pub fn effective_state(
    config: &Config,
    input: &PauseInput,
    app: Option<&ForegroundApp>,
) -> EffectiveState {
    let action = app_rule_action(&config.rules.apps, app);
    let base_fps = config.effective_fps_cap();
    let mut fps_cap = match action.as_ref().and_then(AppAction::throttle_fps) {
        Some(rule_fps) => base_fps.min(rule_fps),
        None => base_fps,
    };
    if input.machine_idle || input.covered_by_window {
        let idle_fps = config.performance.idle_fps.clamp(1, 60);
        fps_cap = fps_cap.min(idle_fps);
    }
    let app_play = action == Some(AppAction::Play);

    let reason = if config.manual_pause {
        Some(PauseReason::Manual)
    } else if action == Some(AppAction::Pause) {
        Some(PauseReason::App)
    } else if config.pause.on_fullscreen && input.fullscreen_on_monitor && !app_play {
        Some(PauseReason::Fullscreen)
    } else if config.pause.on_lock && input.session_locked {
        Some(PauseReason::SessionLocked)
    } else if config.performance.pause_on_covered && input.covered_by_window {
        Some(PauseReason::Covered)
    } else if config.pause.on_battery && input.on_battery {
        Some(PauseReason::Battery)
    } else {
        None
    };

    EffectiveState {
        paused: reason.is_some(),
        reason,
        fps_cap,
    }
}

/// Playback settings pushed into a running engine's `PlaybackControl`.
#[derive(Debug, Clone, PartialEq)]
pub struct PlaybackSettings {
    pub fit: Fit,
    pub brightness: f32,
    pub align_x: f32,
    pub align_y: f32,
    pub saturation: f32,
    pub contrast: f32,
    pub hdr: bool,
    pub gpu: GpuPreference,
    pub reduced_motion: bool,
    pub rate: f32,
    pub volume: f32,
    /// Normalized source crop `[u0, v0, u1, v1]`; `[0, 0, 1, 1]` is the full frame.
    pub source_rect: [f32; 4],
    /// True unless a per-wallpaper override explicitly unmutes the video.
    pub video_muted: bool,
}

fn clamp_unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Normalizes a source rectangle so corners are ordered and inside 0..=1.
pub fn normalize_rect(rect: [f32; 4]) -> [f32; 4] {
    let mut u0 = clamp_unit(rect[0]);
    let mut u1 = clamp_unit(rect[2]);
    if u0 > u1 {
        std::mem::swap(&mut u0, &mut u1);
    }
    let mut v0 = clamp_unit(rect[1]);
    let mut v1 = clamp_unit(rect[3]);
    if v0 > v1 {
        std::mem::swap(&mut v0, &mut v1);
    }
    [u0, v0, u1, v1]
}

/// Derives the engine settings from the config, applying the selected
/// wallpaper's overrides (speed, volume, muted, fit, brightness) on top of the
/// global display and performance options.
pub fn playback_settings(
    config: &Config,
    wallpaper_id: Option<&str>,
    source_rect: Option<[f32; 4]>,
) -> PlaybackSettings {
    let over = wallpaper_id.and_then(|id| config.overrides.get(id));
    let fit = over.and_then(|o| o.fit).unwrap_or(config.display.fit);
    let brightness = over
        .and_then(|o| o.brightness)
        .unwrap_or(config.display.brightness);
    let rate = over.and_then(|o| o.speed).unwrap_or(1.0);
    // Video sound stays off unless the wallpaper's override explicitly turns
    // muting off; the captured system audio is unaffected.
    let video_muted = over.and_then(|o| o.muted).unwrap_or(true);
    let volume = if video_muted {
        0.0
    } else {
        over.and_then(|o| o.volume).unwrap_or(1.0)
    };
    let rect = source_rect.map(normalize_rect).unwrap_or([0.0, 0.0, 1.0, 1.0]);
    PlaybackSettings {
        fit,
        brightness,
        align_x: config.display.align_x,
        align_y: config.display.align_y,
        saturation: config.display.saturation,
        contrast: config.display.contrast,
        hdr: config.display.hdr,
        gpu: config.performance.gpu,
        reduced_motion: config.performance.reduced_motion,
        rate,
        volume,
        source_rect: rect,
        video_muted,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fe_core::{AppRule, WallpaperOverride};

    fn app(process: &str, title: &str) -> ForegroundApp {
        ForegroundApp::new(process, title)
    }

    fn rule(process: &str, title: &str, action: AppAction) -> AppRule {
        AppRule {
            process: process.to_string(),
            title_contains: title.to_string(),
            action,
        }
    }

    fn input(fullscreen: bool, locked: bool, battery: bool, covered: bool) -> PauseInput {
        PauseInput {
            fullscreen_on_monitor: fullscreen,
            session_locked: locked,
            on_battery: battery,
            covered_by_window: covered,
            machine_idle: false,
        }
    }

    fn idle_input() -> PauseInput {
        PauseInput {
            machine_idle: true,
            ..PauseInput::default()
        }
    }

    #[test]
    fn plays_by_default_at_the_configured_fps() {
        let config = Config::default();
        let state = effective_state(&config, &input(false, false, false, false), None);
        assert!(!state.paused);
        assert_eq!(state.reason, None);
        assert_eq!(state.fps_cap, 60);

        let slow = Config {
            fps_cap: 30,
            ..Config::default()
        };
        assert_eq!(
            effective_state(&slow, &PauseInput::default(), None).fps_cap,
            30
        );
    }

    #[test]
    fn manual_pause_beats_every_rule() {
        let mut config = Config {
            manual_pause: true,
            ..Config::default()
        };
        config.pause.on_battery = true;
        config.performance.pause_on_covered = true;
        config.rules.apps.push(rule("game", "", AppAction::Play));
        let state = effective_state(
            &config,
            &input(true, true, true, true),
            Some(&app("game.exe", "Game")),
        );
        assert!(state.paused);
        assert_eq!(state.reason, Some(PauseReason::Manual));
    }

    #[test]
    fn app_pause_rule_pauses_for_matching_apps_only() {
        let mut config = Config::default();
        config.rules.apps.push(rule("game.exe", "", AppAction::Pause));
        // Playing app with the same title is not affected.
        let other = effective_state(&config, &input(false, false, false, false), Some(&app("notes.exe", "Game")));
        assert!(!other.paused);
        assert_eq!(other.reason, None);
        // Matching process (case-insensitive, without .exe) pauses.
        let matched = effective_state(&config, &input(false, false, false, false), Some(&app("C:\\Games\\GAME.EXE", "Anything")));
        assert!(matched.paused);
        assert_eq!(matched.reason, Some(PauseReason::App));
        // Unknown foreground app never matches.
        assert!(!effective_state(&config, &input(false, false, false, false), None).paused);
        // An app Pause rule beats the fullscreen reason.
        let fullscreen = effective_state(&config, &input(true, false, false, false), Some(&app("game", "")));
        assert_eq!(fullscreen.reason, Some(PauseReason::App));
    }

    #[test]
    fn app_play_rule_suppresses_fullscreen_but_not_the_lock_screen() {
        let mut config = Config::default();
        config.pause.on_fullscreen = true;
        config.rules.apps.push(rule("game", "My Game", AppAction::Play));
        let game = app("game.exe", "My Game v1.0");
        // Fullscreen game with a Play rule keeps playing.
        let state = effective_state(&config, &input(true, false, false, true), Some(&game));
        assert!(!state.paused, "Play rule suppresses the fullscreen pause");
        assert_eq!(state.reason, None);
        // Without the rule the same input pauses as fullscreen.
        let plain = effective_state(&config, &input(true, false, false, true), Some(&app("other.exe", "Other")));
        assert_eq!(plain.reason, Some(PauseReason::Fullscreen));
        // The lock screen always pauses, even for the game.
        let locked = effective_state(&config, &input(true, true, false, false), Some(&game));
        assert!(locked.paused);
        assert_eq!(locked.reason, Some(PauseReason::SessionLocked));
    }

    #[test]
    fn throttle_rule_caps_fps_without_pausing() {
        let mut config = Config {
            fps_cap: 90,
            ..Config::default()
        };
        config.rules.apps.push(rule("browser.exe", "Video", AppAction::Throttle(24)));
        let throttled = effective_state(&config, &input(false, false, false, false), Some(&app("browser.exe", "Video site")));
        assert!(!throttled.paused);
        assert_eq!(throttled.fps_cap, 24);
        // A rule cap above the config cap does not raise it.
        config.rules.apps[0].action = AppAction::Throttle(200);
        assert_eq!(
            effective_state(&config, &input(false, false, false, false), Some(&app("browser.exe", "Video site"))).fps_cap,
            90
        );
        // Raw out-of-range caps are clamped to 10..=240 before the minimum.
        config.rules.apps[0].action = AppAction::Throttle(0);
        assert_eq!(
            effective_state(&config, &input(false, false, false, false), Some(&app("browser.exe", "Video site"))).fps_cap,
            10
        );
        // Throttling does not suppress the fullscreen pause.
        let fullscreen = effective_state(&config, &input(true, false, false, false), Some(&app("browser.exe", "Video site")));
        assert!(fullscreen.paused);
        assert_eq!(fullscreen.reason, Some(PauseReason::Fullscreen));
        // And it does not affect other apps.
        let other = effective_state(&config, &input(false, false, false, false), Some(&app("notes.exe", "Note")));
        assert_eq!(other.fps_cap, 90);
    }

    #[test]
    fn covered_pause_is_opt_in_and_ordered_before_battery() {
        let mut config = Config::default();
        config.pause.on_battery = true;
        // Covered pause is off by default.
        assert!(!effective_state(&config, &input(false, false, false, true), None).paused);
        config.performance.pause_on_covered = true;
        let covered = effective_state(&config, &input(false, false, false, true), None);
        assert!(covered.paused);
        assert_eq!(covered.reason, Some(PauseReason::Covered));
        // Fullscreen wins over covered; covered wins over battery.
        assert_eq!(
            effective_state(&config, &input(true, false, false, true), None).reason,
            Some(PauseReason::Fullscreen)
        );
        config.pause.on_fullscreen = false;
        assert_eq!(
            effective_state(&config, &input(true, false, true, true), None).reason,
            Some(PauseReason::Covered)
        );
        // Without a covering window the battery rule applies.
        assert_eq!(
            effective_state(&config, &input(false, false, true, false), None).reason,
            Some(PauseReason::Battery)
        );
        // Covered honours a Play rule's fullscreen bypass? No: covered still applies.
        config.rules.apps.push(rule("game", "", AppAction::Play));
        assert_eq!(
            effective_state(&config, &input(false, false, false, true), Some(&app("game.exe", ""))).reason,
            Some(PauseReason::Covered)
        );
    }

    #[test]
    fn battery_lock_and_disabled_rules() {
        let mut config = Config::default();
        let all = input(true, true, true, true);
        // Defaults: fullscreen and lock on, battery and covered off.
        assert_eq!(effective_state(&config, &all, None).reason, Some(PauseReason::Fullscreen));
        config.pause.on_fullscreen = false;
        assert_eq!(effective_state(&config, &all, None).reason, Some(PauseReason::SessionLocked));
        config.pause.on_lock = false;
        assert!(!effective_state(&config, &all, None).paused, "battery is opt-in");
        config.pause.on_battery = true;
        assert_eq!(effective_state(&config, &all, None).reason, Some(PauseReason::Battery));
        config.pause.on_battery = false;
        assert!(!effective_state(&config, &all, None).paused);
        // Without any rules an app Pause rule still works.
        config.rules.apps.push(rule("game", "", AppAction::Pause));
        assert_eq!(
            effective_state(&config, &all, Some(&app("game.exe", ""))).reason,
            Some(PauseReason::App)
        );
    }

    #[test]
    fn idle_fps_caps_fps_when_machine_idle_or_covered() {
        let mut config = Config {
            fps_cap: 120,
            ..Config::default()
        };
        config.performance.idle_fps = 12;
        // Machine idle: still playing, capped to idle_fps.
        let idle = effective_state(&config, &idle_input(), None);
        assert!(!idle.paused);
        assert_eq!(idle.reason, None);
        assert_eq!(idle.fps_cap, 12);
        // Covered window with pause_on_covered off: capped, not paused.
        assert!(!config.performance.pause_on_covered);
        let covered = effective_state(&config, &input(false, false, false, true), None);
        assert!(!covered.paused);
        assert_eq!(covered.fps_cap, 12);
        // Covered window with pause_on_covered on: paused (the pause wins).
        config.performance.pause_on_covered = true;
        let paused = effective_state(&config, &input(false, false, false, true), None);
        assert!(paused.paused);
        assert_eq!(paused.reason, Some(PauseReason::Covered));
        assert_eq!(paused.fps_cap, 12);
        // Fullscreen pause still pauses even while the machine is idle.
        config.pause.on_fullscreen = true;
        let full = effective_state(&config, &PauseInput { fullscreen_on_monitor: true, ..idle_input() }, None);
        assert!(full.paused);
        assert_eq!(full.reason, Some(PauseReason::Fullscreen));
        // Not idle and not covered: full configured fps.
        assert_eq!(effective_state(&config, &PauseInput::default(), None).fps_cap, 120);
        // idle_fps clamps to 1..=60 and never raises the cap; the idle cap is
        // a minimum with the configured cap.
        config.performance.idle_fps = 200;
        assert_eq!(effective_state(&config, &idle_input(), None).fps_cap, 60);
        config.performance.idle_fps = 60;
        config.fps_cap = 30;
        assert_eq!(effective_state(&config, &idle_input(), None).fps_cap, 30);
        config.performance.idle_fps = 0;
        assert_eq!(effective_state(&config, &idle_input(), None).fps_cap, 1);
        config.performance.idle_fps = 999;
        config.fps_cap = 240;
        assert_eq!(effective_state(&config, &idle_input(), None).fps_cap, 60);
    }

    #[test]
    fn idle_fps_combines_with_throttle_rules_by_minimum() {
        let mut config = Config {
            fps_cap: 90,
            ..Config::default()
        };
        config.performance.idle_fps = 15;
        config
            .rules
            .apps
            .push(rule("browser.exe", "", AppAction::Throttle(20)));
        let browser = app("browser.exe", "");
        // Throttle 20 beats idle 15? No: minimum of both = 15.
        assert_eq!(
            effective_state(&config, &idle_input(), Some(&browser)).fps_cap,
            15
        );
        // A lower throttle rule wins while idle.
        config
            .rules
            .apps
            .push(rule("other.exe", "", AppAction::Throttle(8)));
        assert_eq!(
            effective_state(&config, &idle_input(), Some(&app("other.exe", ""))).fps_cap,
            10,
            "throttle clamps to 10, then min(90, 10, 15) = 10"
        );
        // Idle cap also applies to a Play rule.
        config
            .rules
            .apps
            .push(rule("game.exe", "", AppAction::Play));
        assert_eq!(
            effective_state(&config, &idle_input(), Some(&app("game.exe", ""))).fps_cap,
            15
        );
    }

    #[test]
    fn playback_settings_apply_overrides_over_global_options() {
        let mut config = Config::default();
        config.display.fit = Fit::Contain;
        config.display.brightness = 0.8;
        config.display.align_x = -0.5;
        config.display.align_y = 0.25;
        config.display.saturation = 1.3;
        config.display.contrast = 0.9;
        config.display.hdr = true;
        config.performance.gpu = GpuPreference::LowPower;
        config.performance.reduced_motion = true;
        config.overrides.insert(
            "aurora".into(),
            WallpaperOverride {
                speed: Some(1.5),
                volume: Some(0.4),
                muted: Some(false),
                fit: Some(Fit::Fill),
                brightness: Some(1.2),
            },
        );
        let s = playback_settings(&config, Some("aurora"), Some([0.5, 0.0, 1.0, 1.0]));
        assert_eq!(s.fit, Fit::Fill);
        assert!((s.brightness - 1.2).abs() < 1e-6);
        assert!((s.rate - 1.5).abs() < 1e-6);
        assert!((s.volume - 0.4).abs() < 1e-6);
        assert!(!s.video_muted);
        assert_eq!(s.gpu, GpuPreference::LowPower);
        assert!(s.reduced_motion);
        assert_eq!(s.source_rect, [0.5, 0.0, 1.0, 1.0]);
        assert!((s.align_x + 0.5).abs() < 1e-6);
        assert!((s.align_y - 0.25).abs() < 1e-6);
        assert!((s.saturation - 1.3).abs() < 1e-6);
        assert!((s.contrast - 0.9).abs() < 1e-6);
        assert!(s.hdr);

        // Wallpapers without overrides inherit global options; video is muted by default.
        let plain = playback_settings(&config, Some("moon"), None);
        assert_eq!(plain.fit, Fit::Contain);
        assert!((plain.brightness - 0.8).abs() < 1e-6);
        assert!((plain.rate - 1.0).abs() < 1e-6);
        assert_eq!(plain.volume, 0.0);
        assert!(plain.video_muted);
        assert_eq!(plain.source_rect, [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(plain.gpu, GpuPreference::LowPower);
        assert!(plain.reduced_motion);
        // Global colour/alignment/HDR settings are not overridden per wallpaper.
        assert!((plain.align_x + 0.5).abs() < 1e-6);
        assert!((plain.align_y - 0.25).abs() < 1e-6);
        assert!((plain.saturation - 1.3).abs() < 1e-6);
        assert!((plain.contrast - 0.9).abs() < 1e-6);
        assert!(plain.hdr);

        // No wallpaper id (nothing assigned) still yields valid global settings.
        let idle = playback_settings(&config, None, None);
        assert_eq!(idle.fit, Fit::Contain);
        assert!(idle.video_muted);

        // An override that mutes keeps the volume at zero even if volume is set.
        config.overrides.get_mut("aurora").unwrap().muted = Some(true);
        let muted = playback_settings(&config, Some("aurora"), None);
        assert!(muted.video_muted);
        assert_eq!(muted.volume, 0.0);
    }

    #[test]
    fn normalize_rect_orders_and_clamps() {
        assert_eq!(normalize_rect([0.25, 0.5, 0.75, 1.0]), [0.25, 0.5, 0.75, 1.0]);
        assert_eq!(normalize_rect([1.0, 1.0, 0.0, 0.0]), [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(normalize_rect([2.0, -1.0, -0.5, 0.25]), [0.0, 0.0, 1.0, 0.25]);
        assert_eq!(normalize_rect([f32::NAN, 0.0, 0.5, 1.0]), [0.0, 0.0, 0.5, 1.0]);
    }
}
