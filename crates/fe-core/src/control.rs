use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

use crate::{DEFAULT_FPS_CAP, MAX_FPS_CAP};

/// Shared, cheap-to-clone playback flags used by the host and every renderer.
#[derive(Debug, Clone)]
pub struct PlaybackControl {
    paused: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    fps_cap: Arc<AtomicU32>,
}

impl Default for PlaybackControl {
    fn default() -> Self {
        Self::new(DEFAULT_FPS_CAP)
    }
}

impl PlaybackControl {
    pub fn new(fps_cap: u32) -> Self {
        Self {
            paused: Arc::new(AtomicBool::new(false)),
            stop: Arc::new(AtomicBool::new(false)),
            fps_cap: Arc::new(AtomicU32::new(clamp_fps(fps_cap))),
        }
    }

    // Acquire/Release ordering makes flags written by the host thread visible
    // to engine threads on weakly ordered CPUs (ARM64 Windows) as well.
    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Release);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    pub fn set_stopped(&self, stopped: bool) {
        self.stop.store(stopped, Ordering::Release);
    }

    pub fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    /// Clamps the cap to 1..=240. Zero would stall the render loop.
    pub fn set_fps_cap(&self, fps_cap: u32) {
        self.fps_cap.store(clamp_fps(fps_cap), Ordering::Release);
    }

    pub fn fps_cap(&self) -> u32 {
        self.fps_cap.load(Ordering::Acquire).max(1)
    }
}

fn clamp_fps(fps: u32) -> u32 {
    fps.clamp(1, MAX_FPS_CAP)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_roundtrip() {
        let c = PlaybackControl::new(60);
        assert_eq!(c.fps_cap(), 60);
        assert!(!c.is_paused());
        assert!(!c.is_stopped());
        c.set_paused(true);
        assert!(c.is_paused());
        c.set_paused(false);
        assert!(!c.is_paused());
        c.set_fps_cap(0);
        assert_eq!(c.fps_cap(), 1);
        c.set_fps_cap(999);
        assert_eq!(c.fps_cap(), MAX_FPS_CAP);
        c.stop();
        assert!(c.is_stopped());
        let d = c.clone();
        assert!(d.is_stopped());
        d.set_stopped(false);
        assert!(!c.is_stopped());
    }
}
