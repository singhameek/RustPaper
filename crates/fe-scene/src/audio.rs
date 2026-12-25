//! Named audio bands over the 128-bin RustPaper spectrum.
//!
//! `fe-audio` produces 128 log-spaced bins from 30 Hz to 18 kHz. Scenes name a
//! band (`bass`, `mid`, `treble`) per layer or emitter instead of touching bin
//! indices directly.

use fe_audio::SPECTRUM_BINS;

/// The three named bands, from low to high frequency.
pub const BAND_NAMES: [&str; 3] = ["bass", "mid", "treble"];

/// Inclusive bin ranges for each named band.
pub const BASS_BINS: (usize, usize) = (0, 16);
pub const MID_BINS: (usize, usize) = (16, 56);
pub const TREBLE_BINS: (usize, usize) = (56, SPECTRUM_BINS);

/// Bin range for a band name (case-insensitive, also accepts `low`/`high`).
pub fn band_range(band: &str) -> Option<(usize, usize)> {
    match band.trim().to_ascii_lowercase().as_str() {
        "bass" | "low" | "sub" => Some(BASS_BINS),
        "mid" | "middle" | "mids" => Some(MID_BINS),
        "treble" | "high" | "highs" | "air" => Some(TREBLE_BINS),
        _ => None,
    }
}

fn sanitize(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Average level (0..=1) of the bins in `band`, or 0.0 for an unknown band.
pub fn band_level(spectrum: &[f32; SPECTRUM_BINS], band: &str) -> f32 {
    let Some((start, end)) = band_range(band) else {
        return 0.0;
    };
    let end = end.min(SPECTRUM_BINS).max(start);
    if end == start {
        return 0.0;
    }
    let sum: f32 = spectrum[start..end].iter().map(|v| sanitize(*v)).sum();
    sanitize(sum / (end - start) as f32)
}

/// Average level (0..=1) of the low bins (bass), the classic "pulse" driver.
pub fn low_level(spectrum: &[f32; SPECTRUM_BINS]) -> f32 {
    band_level(spectrum, "bass")
}

/// Overall loudness (0..=1): average of all 128 bins.
pub fn overall_level(spectrum: &[f32; SPECTRUM_BINS]) -> f32 {
    let sum: f32 = spectrum.iter().map(|v| sanitize(*v)).sum();
    sanitize(sum / SPECTRUM_BINS as f32)
}

/// Per-layer audio level: the named band when set, otherwise the low band.
pub fn layer_level(spectrum: &[f32; SPECTRUM_BINS], audio_band: Option<&str>) -> f32 {
    match audio_band {
        Some(band) if !band.trim().is_empty() => band_level(spectrum, band),
        _ => low_level(spectrum),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spectrum_with(ranges: &[(usize, usize, f32)]) -> [f32; SPECTRUM_BINS] {
        let mut s = [0.0f32; SPECTRUM_BINS];
        for &(start, end, value) in ranges {
            for bin in &mut s[start..end] {
                *bin = value;
            }
        }
        s
    }

    #[test]
    fn bands_cover_all_bins_without_gaps_or_overlap() {
        assert_eq!(BASS_BINS.0, 0);
        assert_eq!(BASS_BINS.1, MID_BINS.0);
        assert_eq!(MID_BINS.1, TREBLE_BINS.0);
        assert_eq!(TREBLE_BINS.1, SPECTRUM_BINS);
        assert_eq!(band_range("Bass"), Some(BASS_BINS));
        assert_eq!(band_range(" mid "), Some(MID_BINS));
        assert_eq!(band_range("treble"), Some(TREBLE_BINS));
        assert_eq!(band_range("high"), Some(TREBLE_BINS));
        assert_eq!(band_range("ultrasonic"), None);
        assert_eq!(band_range(""), None);
    }

    #[test]
    fn band_levels_read_their_own_bins() {
        let bass_only = spectrum_with(&[(0, 16, 0.8)]);
        assert!((band_level(&bass_only, "bass") - 0.8).abs() < 1e-6);
        assert_eq!(band_level(&bass_only, "mid"), 0.0);
        assert_eq!(band_level(&bass_only, "treble"), 0.0);

        let treble_only = spectrum_with(&[(56, 128, 0.5)]);
        assert!((band_level(&treble_only, "treble") - 0.5).abs() < 1e-6);
        assert!((layer_level(&treble_only, Some("treble")) - 0.5).abs() < 1e-6);
        assert_eq!(layer_level(&treble_only, None), 0.0);
        assert_eq!(band_level(&treble_only, "unknown"), 0.0);
    }

    #[test]
    fn hostile_values_are_sanitized() {
        let mut s = [0.0f32; SPECTRUM_BINS];
        s[0] = f32::NAN;
        s[1] = f32::INFINITY;
        s[2] = -5.0;
        s[3] = 9.0;
        // average of bins 0..16 = 9.0 clamped to 1.0 / 16 bins... each value is
        // sanitized before averaging: only bin 3 contributes 1.0.
        let level = band_level(&s, "bass");
        assert!((level - 1.0 / 16.0).abs() < 1e-6, "{level}");
        let silent = [0.0f32; SPECTRUM_BINS];
        assert_eq!(overall_level(&silent), 0.0);
        let full = [1.0f32; SPECTRUM_BINS];
        assert!((overall_level(&full) - 1.0).abs() < 1e-6);
        assert!((low_level(&full) - 1.0).abs() < 1e-6);
    }
}
