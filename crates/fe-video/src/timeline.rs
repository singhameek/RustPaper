//! Playback timeline for video frames: playback rate, pause compensation and
//! rebasing after a rate change or a seek. Pure and tested on every platform.

use std::time::{Duration, Instant};

/// Clamps a playback rate to the supported 0.25..=4.0 range. Non-finite values
/// become 1.0.
pub fn effective_rate(rate: f32) -> f32 {
    if rate.is_finite() {
        rate.clamp(fe_core::MIN_PLAYBACK_RATE, fe_core::MAX_PLAYBACK_RATE)
    } else {
        1.0
    }
}

/// Converts a media-time offset into the real time it takes at `rate`.
pub fn scaled_offset(media_offset: Duration, rate: f32) -> Duration {
    let rate = effective_rate(rate) as f64;
    Duration::from_secs_f64(media_offset.as_secs_f64() / rate)
}

/// Maps media timestamps to wall-clock deadlines.
///
/// An anchor pairs a media time with the real instant it plays at. Every frame
/// is due at `anchor_real + (media_time - anchor_media) / rate`. Pausing shifts
/// the anchor forward by the paused duration, so playback resumes exactly
/// where it stopped. Changing the rate or seeking simply moves the anchor.
#[derive(Clone, Debug, Default)]
pub struct PlaybackTimeline {
    anchor: Option<(Duration, Instant)>,
}

impl PlaybackTimeline {
    pub fn new() -> Self {
        Self { anchor: None }
    }

    /// Forgets the anchor, e.g. when looping or before the first frame.
    pub fn clear(&mut self) {
        self.anchor = None;
    }

    /// Anchors `media_time` to play at `now`.
    pub fn start(&mut self, now: Instant, media_time: Duration) {
        self.anchor = Some((media_time, now));
    }

    /// True once [`Self::start`] has been called.
    pub fn is_started(&self) -> bool {
        self.anchor.is_some()
    }

    /// Shifts the anchor forward by a paused interval so the frame that was
    /// pending when the pause began is still due at the same remaining delay.
    pub fn shift_pause(&mut self, paused: Duration) {
        if let Some((_media, real)) = self.anchor.as_mut() {
            *real += paused;
        }
    }

    /// Moves the anchor so `media_time` plays at `now`. Used when the user
    /// changes the playback speed: frames already shown stay in the past and
    /// the stream continues from the current frame at the new speed.
    pub fn rebase(&mut self, now: Instant, media_time: Duration) {
        self.anchor = Some((media_time, now));
    }

    /// Wall-clock instant at which the frame with `media_time` is due.
    /// Returns `now` when no anchor exists (the frame is due immediately).
    pub fn deadline(&self, media_time: Duration, rate: f32, now: Instant) -> Instant {
        match self.anchor {
            Some((anchor_media, anchor_real)) => {
                let offset = media_time.saturating_sub(anchor_media);
                anchor_real + scaled_offset(offset, rate)
            }
            None => now,
        }
    }

    /// Media position at `now` for a stream that started at media zero with
    /// the given rate (used by image-sequence helpers and tests).
    pub fn media_time_at(&self, rate: f32, now: Instant) -> Duration {
        match self.anchor {
            Some((anchor_media, anchor_real)) => {
                let real = now.saturating_duration_since(anchor_real);
                // Real time -> media time multiplies by the playback rate.
                anchor_media + Duration::from_secs_f64(real.as_secs_f64() * effective_rate(rate) as f64)
            }
            None => Duration::ZERO,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_is_clamped_and_finite() {
        assert_eq!(effective_rate(2.0), 2.0);
        assert_eq!(effective_rate(0.25), 0.25);
        assert_eq!(effective_rate(4.0), 4.0);
        assert_eq!(effective_rate(0.0), fe_core::MIN_PLAYBACK_RATE);
        assert_eq!(effective_rate(100.0), fe_core::MAX_PLAYBACK_RATE);
        assert_eq!(effective_rate(-1.0), fe_core::MIN_PLAYBACK_RATE);
        assert_eq!(effective_rate(f32::NAN), 1.0);
        assert_eq!(effective_rate(f32::INFINITY), 1.0);
    }

    #[test]
    fn scaled_offset_speeds_up_and_slows_down() {
        let one_second = Duration::from_secs(1);
        assert_eq!(scaled_offset(one_second, 1.0), one_second);
        assert_eq!(scaled_offset(one_second, 2.0), Duration::from_millis(500));
        assert_eq!(scaled_offset(one_second, 0.5), Duration::from_secs(2));
        assert_eq!(scaled_offset(one_second, 4.0), Duration::from_millis(250));
        assert_eq!(scaled_offset(Duration::ZERO, 2.0), Duration::ZERO);
    }

    #[test]
    fn deadlines_follow_rate_and_media_time() {
        let t0 = Instant::now();
        let mut timeline = PlaybackTimeline::new();
        assert!(!timeline.is_started());
        // Unanchored frames are due immediately.
        assert_eq!(timeline.deadline(Duration::from_secs(5), 1.0, t0), t0);

        timeline.start(t0, Duration::from_millis(100));
        let due = timeline.deadline(Duration::from_millis(1100), 1.0, t0);
        assert_eq!(due, t0 + Duration::from_secs(1));
        // 2x: half the wait. 0.5x: double.
        let fast = timeline.deadline(Duration::from_millis(1100), 2.0, t0);
        assert_eq!(fast, t0 + Duration::from_millis(500));
        let slow = timeline.deadline(Duration::from_millis(1100), 0.5, t0);
        assert_eq!(slow, t0 + Duration::from_secs(2));
        // Frames earlier than the anchor are due at the anchor.
        assert_eq!(timeline.deadline(Duration::from_millis(50), 1.0, t0), t0);
        // Invalid rates behave like 1x.
        assert_eq!(
            timeline.deadline(Duration::from_millis(1100), f32::NAN, t0),
            t0 + Duration::from_secs(1)
        );
    }

    #[test]
    fn pause_shift_and_rebase_keep_playback_continuous() {
        let t0 = Instant::now();
        let mut timeline = PlaybackTimeline::new();
        timeline.start(t0, Duration::ZERO);
        let due_before_pause = timeline.deadline(Duration::from_secs(2), 1.0, t0);
        assert_eq!(due_before_pause, t0 + Duration::from_secs(2));

        // Paused for 1.5 s: the frame is now due 1.5 s later.
        timeline.shift_pause(Duration::from_millis(1500));
        let due_after_pause = timeline.deadline(Duration::from_secs(2), 1.0, t0);
        assert_eq!(due_after_pause, t0 + Duration::from_millis(3500));

        // Rate change: rebase at the current frame, so it is due right now and
        // later frames run at the new speed.
        timeline.rebase(t0, Duration::from_millis(500));
        assert_eq!(
            timeline.deadline(Duration::from_millis(500), 2.0, t0),
            t0
        );
        assert_eq!(
            timeline.deadline(Duration::from_millis(1500), 2.0, t0),
            t0 + Duration::from_millis(500)
        );
        // Clearing forgets the anchor (loop restart).
        timeline.clear();
        assert!(!timeline.is_started());
        timeline.start(t0, Duration::ZERO);
        assert_eq!(
            timeline.media_time_at(2.0, t0 + Duration::from_secs(1)),
            Duration::from_secs(2)
        );
        assert_eq!(
            timeline.media_time_at(0.5, t0 + Duration::from_secs(1)),
            Duration::from_millis(500)
        );
    }
}
