//! Pure helpers shared by the Windows host: retry backoff for wallpapers that
//! fail to start and stable names for the host's kernel objects.
//!
//! Everything here is platform independent so it is unit-tested on Linux.

use std::time::{Duration, Instant};

/// First delay before retrying a wallpaper that failed to start.
pub const MIN_RETRY: Duration = Duration::from_millis(500);
/// Longest delay between two retries of the same failing wallpaper.
pub const MAX_RETRY: Duration = Duration::from_secs(30);
/// An engine that ran at least this long before stopping is treated as healthy:
/// its next retry waits only [`MIN_RETRY`] instead of growing the backoff.
pub const HEALTHY_RUN: Duration = Duration::from_secs(5);

/// Retry state for one monitor worker.
///
/// The backoff is keyed by wallpaper id: switching to another wallpaper (or
/// re-assigning the same one after a change) starts with a clean slate, while
/// a wallpaper that keeps failing is retried with an exponential delay capped
/// at [`MAX_RETRY`].
#[derive(Debug, Default, Clone)]
pub struct EngineBackoff {
    key: Option<String>,
    failures: u32,
    next_attempt: Option<Instant>,
}

impl EngineBackoff {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` when `key` may be started now. A new key always resets
    /// the backoff and is immediately ready.
    pub fn ready(&mut self, key: &str, now: Instant) -> bool {
        if self.key.as_deref() != Some(key) {
            self.key = Some(key.to_string());
            self.failures = 0;
            self.next_attempt = None;
        }
        match self.next_attempt {
            Some(at) => now >= at,
            None => true,
        }
    }

    /// Records that a start attempt for the current key ended after running
    /// for `ran_for`. Schedules the next attempt.
    pub fn ended(&mut self, ran_for: Duration, now: Instant) {
        if ran_for >= HEALTHY_RUN {
            self.failures = 0;
        }
        self.failures = self.failures.saturating_add(1);
        let shift = (self.failures - 1).min(6);
        let delay = MIN_RETRY
            .saturating_mul(1u32 << shift)
            .min(MAX_RETRY);
        self.next_attempt = Some(now + delay);
    }

    /// Clears a scheduled retry without changing the key. Used when an engine
    /// is restarted on purpose (for example after the library changed) so the
    /// restart is immediate instead of waiting for the backoff.
    pub fn reset(&mut self) {
        self.failures = 0;
        self.next_attempt = None;
    }

    /// Time left until the next attempt is allowed, if one is scheduled.
    pub fn wait_for(&self, now: Instant) -> Option<Duration> {
        self.next_attempt
            .map(|at| at.saturating_duration_since(now))
            .filter(|d| !d.is_zero())
    }

    /// Number of consecutive failures recorded for the current key.
    pub fn failures(&self) -> u32 {
        self.failures
    }
}

/// 64-bit FNV-1a hash rendered as 16 lowercase hex digits.
///
/// Used to derive stable kernel-object names from a config path without
/// depending on the standard library's seeded hasher.
pub fn stable_hash_hex(input: &str) -> String {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = OFFSET_BASIS;
    for byte in input.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(PRIME);
    }
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_key_starts_immediately_and_resets_backoff() {
        let mut b = EngineBackoff::new();
        let t0 = Instant::now();
        assert!(b.ready("a", t0));
        b.ended(Duration::from_millis(10), t0);
        assert_eq!(b.failures(), 1);
        assert!(!b.ready("a", t0));
        // A different wallpaper is ready at once and clears the old state.
        assert!(b.ready("b", t0));
        assert_eq!(b.failures(), 0);
        // Switching back to "a" also starts fresh.
        assert!(b.ready("a", t0));
    }

    #[test]
    fn failures_back_off_exponentially_and_cap() {
        let mut b = EngineBackoff::new();
        let mut now = Instant::now();
        assert!(b.ready("w", now));
        let mut delays = Vec::new();
        for _ in 0..10 {
            b.ended(Duration::ZERO, now);
            let wait = b.wait_for(now).expect("a retry is scheduled");
            delays.push(wait);
            now += wait;
            assert!(b.ready("w", now), "ready exactly at the scheduled time");
        }
        assert_eq!(delays[0], MIN_RETRY);
        assert_eq!(delays[1], MIN_RETRY * 2);
        assert_eq!(delays[2], MIN_RETRY * 4);
        assert!(delays.iter().all(|d| *d >= MIN_RETRY && *d <= MAX_RETRY));
        assert_eq!(*delays.last().unwrap(), MAX_RETRY);
    }

    #[test]
    fn healthy_run_restarts_at_the_minimum_delay() {
        let mut b = EngineBackoff::new();
        let t0 = Instant::now();
        assert!(b.ready("w", t0));
        // Several quick failures grow the delay.
        for _ in 0..4 {
            b.ended(Duration::from_millis(5), t0);
        }
        assert!(b.wait_for(t0).unwrap() > MIN_RETRY);
        // A long, healthy run resets the growth.
        b.ended(HEALTHY_RUN + Duration::from_millis(1), t0);
        assert_eq!(b.wait_for(t0), Some(MIN_RETRY));
        assert_eq!(b.failures(), 1);
    }

    #[test]
    fn wait_for_is_none_when_ready_or_elapsed() {
        let mut b = EngineBackoff::new();
        let t0 = Instant::now();
        assert!(b.ready("w", t0));
        assert_eq!(b.wait_for(t0), None);
        b.ended(Duration::ZERO, t0);
        let wait = b.wait_for(t0).unwrap();
        assert_eq!(b.wait_for(t0 + wait), None);
        assert!(b.ready("w", t0 + wait));
    }

    #[test]
    fn stable_hash_is_deterministic_and_well_formed() {
        let a = stable_hash_hex("c:\\users\\demo\\rustpaper\\config.json");
        let b = stable_hash_hex("c:\\users\\demo\\rustpaper\\config.json");
        let c = stable_hash_hex("c:\\users\\other\\config.json");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(a.len(), 16);
        assert!(a.chars().all(|ch| ch.is_ascii_hexdigit() && !ch.is_ascii_uppercase()));
        // Known FNV-1a 64 test vector for "a".
        assert_eq!(stable_hash_hex("a"), "af63dc4c8601ec8c");
    }
}
