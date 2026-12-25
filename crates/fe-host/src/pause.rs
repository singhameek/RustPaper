//! Pause rules shared by the Windows host and the unit tests on every platform.
//!
//! The host fills a [`PauseInput`] from Win32 probes (foreground fullscreen
//! window, locked input desktop, battery state) and combines it with the user's
//! [`PauseRules`]. Rules are ordered by importance so logs and the UI can show
//! one clear reason.

use std::fmt;

use fe_core::PauseRules;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PauseInput {
    /// A foreground window covers this monitor completely.
    pub fullscreen_on_monitor: bool,
    /// The workstation is locked (input desktop is not accessible).
    pub session_locked: bool,
    /// The machine runs on battery power.
    pub on_battery: bool,
    /// A normal (not fullscreen) window covers this monitor.
    pub covered_by_window: bool,
    /// No keyboard or mouse input for a while (`IDLE_AFTER_SECS`). The
    /// wallpaper keeps playing at `performance.idle_fps`.
    pub machine_idle: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseReason {
    Manual,
    /// A per-application rule paused wallpapers.
    App,
    Fullscreen,
    SessionLocked,
    /// A normal window covers the monitor and `pause_on_covered` is on.
    Covered,
    Battery,
}

impl fmt::Display for PauseReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            PauseReason::Manual => "paused by the user",
            PauseReason::App => "an application rule paused wallpapers",
            PauseReason::Fullscreen => "a fullscreen app is on this monitor",
            PauseReason::SessionLocked => "the session is locked",
            PauseReason::Covered => "a window covers this monitor",
            PauseReason::Battery => "the machine is on battery",
        })
    }
}

/// Returns the active pause reason, or `None` when wallpapers should play.
/// Priority: manual > fullscreen > lock > battery.
pub fn evaluate_pause(
    rules: &PauseRules,
    manual_pause: bool,
    input: &PauseInput,
) -> Option<PauseReason> {
    if manual_pause {
        return Some(PauseReason::Manual);
    }
    if rules.on_fullscreen && input.fullscreen_on_monitor {
        return Some(PauseReason::Fullscreen);
    }
    if rules.on_lock && input.session_locked {
        return Some(PauseReason::SessionLocked);
    }
    if rules.on_battery && input.on_battery {
        return Some(PauseReason::Battery);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(on_fullscreen: bool, on_lock: bool, on_battery: bool) -> PauseRules {
        PauseRules {
            on_fullscreen,
            on_lock,
            on_battery,
        }
    }

    #[test]
    fn playing_by_default() {
        assert_eq!(
            evaluate_pause(&PauseRules::default(), false, &PauseInput::default()),
            None
        );
    }

    #[test]
    fn manual_pause_ignores_rules() {
        let r = rules(false, false, false);
        assert_eq!(
            evaluate_pause(&r, true, &PauseInput::default()),
            Some(PauseReason::Manual)
        );
    }

    #[test]
    fn fullscreen_respects_rule_and_monitor_input() {
        let input = PauseInput {
            fullscreen_on_monitor: true,
            ..Default::default()
        };
        assert_eq!(
            evaluate_pause(&rules(true, true, false), false, &input),
            Some(PauseReason::Fullscreen)
        );
        assert_eq!(evaluate_pause(&rules(false, true, false), false, &input), None);
        let other_monitor = PauseInput {
            fullscreen_on_monitor: false,
            session_locked: false,
            on_battery: false,
            covered_by_window: false,
            machine_idle: false,
        };
        assert_eq!(evaluate_pause(&rules(true, true, true), false, &other_monitor), None);
    }

    #[test]
    fn session_lock_respects_rule() {
        let input = PauseInput {
            session_locked: true,
            ..Default::default()
        };
        assert_eq!(
            evaluate_pause(&PauseRules::default(), false, &input),
            Some(PauseReason::SessionLocked)
        );
        assert_eq!(evaluate_pause(&rules(true, false, true), false, &input), None);
    }

    #[test]
    fn battery_is_opt_in() {
        let input = PauseInput {
            on_battery: true,
            ..Default::default()
        };
        assert_eq!(evaluate_pause(&PauseRules::default(), false, &input), None);
        assert_eq!(
            evaluate_pause(&rules(true, true, true), false, &input),
            Some(PauseReason::Battery)
        );
    }

    #[test]
    fn priority_order_is_stable() {
        let all = PauseInput {
            fullscreen_on_monitor: true,
            session_locked: true,
            on_battery: true,
            covered_by_window: true,
            machine_idle: false,
        };
        let r = rules(true, true, true);
        assert_eq!(evaluate_pause(&r, true, &all), Some(PauseReason::Manual));
        assert_eq!(evaluate_pause(&r, false, &all), Some(PauseReason::Fullscreen));

        let lock_and_battery = PauseInput {
            fullscreen_on_monitor: false,
            session_locked: true,
            on_battery: true,
            covered_by_window: false,
            machine_idle: false,
        };
        assert_eq!(
            evaluate_pause(&r, false, &lock_and_battery),
            Some(PauseReason::SessionLocked)
        );

        let battery_only = PauseInput {
            on_battery: true,
            ..Default::default()
        };
        assert_eq!(evaluate_pause(&r, false, &battery_only), Some(PauseReason::Battery));
        assert!(PauseReason::Manual.to_string().contains("user"));
    }

    #[test]
    fn disabled_rules_never_pause() {
        let none = rules(false, false, false);
        let all = PauseInput {
            fullscreen_on_monitor: true,
            session_locked: true,
            on_battery: true,
            covered_by_window: true,
            machine_idle: false,
        };
        assert_eq!(evaluate_pause(&none, false, &all), None);
    }

    #[test]
    fn new_reasons_have_readable_text() {
        assert!(PauseReason::App.to_string().contains("application rule"));
        assert!(PauseReason::Covered.to_string().contains("covers this monitor"));
    }
}
