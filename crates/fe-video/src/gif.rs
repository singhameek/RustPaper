//! Animated GIF decoding and timeline helpers. Decoding uses the `image`
//! crate and works on every platform, so the animation logic is unit-tested on
//! Linux.

use std::io::BufReader;
use std::path::Path;

use image::AnimationDecoder;

use crate::timeline::effective_rate;
use crate::VideoError;

/// Longest frame delay accepted (60 s); corrupt files sometimes store huge
/// or zero delays.
pub const MAX_FRAME_DELAY_MS: u32 = 60_000;
/// Delay used when a GIF frame stores zero (browsers treat 0 as 100 ms).
pub const ZERO_DELAY_REPLACEMENT_MS: u32 = 100;

/// One decoded animation frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GifFrame {
    /// Tightly packed RGBA8 pixels.
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub delay_ms: u32,
}

/// Decoded GIF clip with per-frame delays.
#[derive(Clone, Debug, Default)]
pub struct GifClip {
    pub frames: Vec<GifFrame>,
    /// Effective delay of each frame in milliseconds (>= 1).
    pub delays_ms: Vec<u32>,
    /// Sum of all delays.
    pub total_ms: u64,
}

impl GifClip {
    /// Builds a clip from frames, normalising delays.
    pub fn from_frames(frames: Vec<GifFrame>) -> Self {
        let delays_ms: Vec<u32> = frames
            .iter()
            .map(|f| {
                if f.delay_ms == 0 {
                    ZERO_DELAY_REPLACEMENT_MS
                } else {
                    f.delay_ms.min(MAX_FRAME_DELAY_MS)
                }
            })
            .collect();
        let total_ms = delays_ms.iter().map(|&d| d.max(1) as u64).sum();
        Self {
            frames,
            delays_ms,
            total_ms,
        }
    }

    /// Index of the frame shown at `position_ms` (wraps around).
    pub fn frame_at(&self, position_ms: u64) -> Option<usize> {
        gif_frame_at(&self.delays_ms, position_ms)
    }

    /// True when the clip animates (more than one frame).
    pub fn is_animated(&self) -> bool {
        self.frames.len() > 1
    }
}

/// Index of the frame at `position_ms`, wrapping around the total duration.
pub fn gif_frame_at(delays_ms: &[u32], position_ms: u64) -> Option<usize> {
    if delays_ms.is_empty() {
        return None;
    }
    let total: u64 = delays_ms.iter().map(|&d| d.max(1) as u64).sum();
    if total == 0 {
        return Some(0);
    }
    let mut pos = position_ms % total;
    for (index, &delay) in delays_ms.iter().enumerate() {
        let delay = delay.max(1) as u64;
        if pos < delay {
            return Some(index);
        }
        pos -= delay;
    }
    Some(delays_ms.len() - 1)
}

/// Advances the media position by `elapsed_ms` of real time at `rate`.
/// Returns `None` when a non-looping clip reached its end.
pub fn advance_gif_position(
    position_ms: u64,
    elapsed_ms: u64,
    total_ms: u64,
    rate: f32,
    looping: bool,
) -> Option<u64> {
    if total_ms == 0 {
        return None;
    }
    let rate = effective_rate(rate) as f64;
    let scaled = (elapsed_ms as f64 * rate).round().max(0.0) as u64;
    let next = position_ms.saturating_add(scaled);
    if looping {
        Some(next % total_ms)
    } else if next >= total_ms {
        None
    } else {
        Some(next)
    }
}

/// Decodes a GIF file into frames. Animated GIFs keep every frame; single
/// frame GIFs produce a one-frame clip.
pub fn load_gif(path: &Path) -> Result<GifClip, VideoError> {
    let file = std::fs::File::open(path)?;
    let decoder = image::codecs::gif::GifDecoder::new(BufReader::new(file))
        .map_err(|err| VideoError::Decode(format!("GIF decode failed for {}: {err}", path.display())))?;
    let decoded = decoder
        .into_frames()
        .collect_frames()
        .map_err(|err| VideoError::Decode(format!("GIF decode failed for {}: {err}", path.display())))?;
    let mut frames = Vec::with_capacity(decoded.len());
    for frame in decoded {
        let (numer, denom) = frame.delay().numer_denom_ms();
        let delay_ms = numer.checked_div(denom).unwrap_or(ZERO_DELAY_REPLACEMENT_MS);
        let buffer = frame.into_buffer();
        let (width, height) = buffer.dimensions();
        frames.push(GifFrame {
            rgba: buffer.into_raw(),
            width,
            height,
            delay_ms,
        });
    }
    if frames.is_empty() {
        return Err(VideoError::Decode(format!(
            "GIF {} contains no frames",
            path.display()
        )));
    }
    Ok(GifClip::from_frames(frames))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::GifEncoder;
    use image::{Delay, Frame, Rgba, RgbaImage};

    fn write_test_gif(path: &Path, frames: &[(u8, u32)]) {
        let file = std::fs::File::create(path).unwrap();
        let mut encoder = GifEncoder::new(file);
        for (shade, delay_ms) in frames {
            let image = RgbaImage::from_pixel(4, 3, Rgba([*shade, 10, 20, 255]));
            let frame = Frame::from_parts(image, 0, 0, Delay::from_numer_denom_ms(*delay_ms, 1));
            encoder.encode_frame(frame).unwrap();
        }
    }

    #[test]
    fn frame_lookup_wraps_in_time() {
        let delays = [100u32, 50, 250];
        assert_eq!(gif_frame_at(&delays, 0), Some(0));
        assert_eq!(gif_frame_at(&delays, 99), Some(0));
        assert_eq!(gif_frame_at(&delays, 100), Some(1));
        assert_eq!(gif_frame_at(&delays, 149), Some(1));
        assert_eq!(gif_frame_at(&delays, 150), Some(2));
        assert_eq!(gif_frame_at(&delays, 399), Some(2));
        assert_eq!(gif_frame_at(&delays, 400), Some(0), "wraps");
        assert_eq!(gif_frame_at(&delays, 400 * 1000 + 160), Some(2));
        assert_eq!(gif_frame_at(&[], 0), None);
        assert_eq!(gif_frame_at(&[0, 0], 0), Some(0), "zero delays count as 1 ms");
        assert_eq!(gif_frame_at(&[0, 0], 1), Some(1));
    }

    #[test]
    fn advance_applies_rate_and_loop_policy() {
        // 1 s elapsed at 2x advances 2 s.
        assert_eq!(advance_gif_position(0, 1000, 3000, 2.0, true), Some(2000));
        // Wrap when looping; clips at the end when not.
        assert_eq!(advance_gif_position(2000, 1000, 3000, 1.0, true), Some(0));
        assert_eq!(advance_gif_position(2000, 1000, 3000, 1.0, false), None);
        assert_eq!(advance_gif_position(2000, 999, 3000, 1.0, false), Some(2999));
        // Slow motion and invalid rates.
        assert_eq!(advance_gif_position(0, 1000, 3000, 0.5, true), Some(500));
        assert_eq!(advance_gif_position(0, 1000, 3000, f32::NAN, true), Some(1000));
        assert_eq!(advance_gif_position(0, 1000, 3000, 0.0, true), Some(250));
        assert_eq!(advance_gif_position(0, 1000, 0, 1.0, true), None);
    }

    #[test]
    fn clip_normalizes_zero_and_huge_delays() {
        let frame = |delay_ms| GifFrame {
            rgba: vec![0; 4],
            width: 1,
            height: 1,
            delay_ms,
        };
        let clip = GifClip::from_frames(vec![frame(0), frame(40), frame(999_999)]);
        assert_eq!(clip.delays_ms, vec![100, 40, MAX_FRAME_DELAY_MS]);
        assert_eq!(clip.total_ms, 100 + 40 + MAX_FRAME_DELAY_MS as u64);
        assert!(clip.is_animated());
        assert_eq!(clip.frame_at(100), Some(1));
        let single = GifClip::from_frames(vec![frame(50)]);
        assert!(!single.is_animated());
        assert_eq!(single.frame_at(9999), Some(0));
        assert!(!GifClip::default().is_animated());
        assert_eq!(GifClip::default().frame_at(0), None);
    }

    #[test]
    fn animated_gif_decodes_all_frames_with_delays() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("anim.gif");
        write_test_gif(&path, &[(255, 80), (128, 120), (0, 200)]);
        let clip = load_gif(&path).unwrap();
        assert_eq!(clip.frames.len(), 3);
        assert_eq!(clip.frames[0].width, 4);
        assert_eq!(clip.frames[0].height, 3);
        assert_eq!(clip.frames[0].rgba.len(), 4 * 3 * 4);
        assert_eq!(clip.delays_ms.len(), 3);
        assert!(clip.delays_ms.iter().all(|&d| (20..=1000).contains(&d)), "{:?}", clip.delays_ms);
        assert_eq!(clip.total_ms, clip.delays_ms.iter().map(|&d| d as u64).sum::<u64>());
        assert!(clip.is_animated());
        // Frames differ in their red channel.
        assert_ne!(clip.frames[0].rgba[0], clip.frames[2].rgba[0]);
        let first_nonzero = clip.delays_ms[0] as u64;
        assert_eq!(clip.frame_at(first_nonzero), Some(1));
    }

    #[test]
    fn single_frame_gif_and_broken_file() {
        let dir = tempfile::tempdir().unwrap();
        let single = dir.path().join("one.gif");
        write_test_gif(&single, &[(200, 0)]);
        let clip = load_gif(&single).unwrap();
        assert_eq!(clip.frames.len(), 1);
        assert!(!clip.is_animated());
        assert_eq!(clip.delays_ms, vec![ZERO_DELAY_REPLACEMENT_MS]);

        let broken = dir.path().join("broken.gif");
        std::fs::write(&broken, b"not a gif").unwrap();
        assert!(matches!(load_gif(&broken), Err(VideoError::Decode(_))));
        assert!(matches!(
            load_gif(&dir.path().join("missing.gif")),
            Err(VideoError::Io(_))
        ));
    }
}
