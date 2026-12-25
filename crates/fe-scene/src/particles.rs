//! Deterministic particle layers.
//!
//! Particle positions are a pure function of `(spec, layer origin, time)`: a
//! particle born at `birth = index / rate` starts at the emitter with a
//! deterministic pseudo-random velocity and falls under gravity. Nothing is
//! stored between frames, so a seek, a resumed wallpaper or a unit test all
//! show the same particles at the same time.
//!
//! Audio reactivity: when the layer's audio band is audible, emission is
//! boosted (more live particles) and particles are drawn larger. The boost is
//! deterministic for a given spectrum, so tests drive it with a fixed
//! spectrum.

use std::f32::consts::TAU;

use fe_audio::SPECTRUM_BINS;
use serde_json::Value;

use crate::audio::layer_level;

/// Default emitter settings used when a particle layer lists no details.
#[derive(Debug, Clone, PartialEq)]
pub struct ParticleSpec {
    /// Particles emitted per second (0.1..=2000).
    pub rate: f32,
    /// Lifetime of one particle in seconds (0.05..=120).
    pub lifetime: f32,
    /// Upper bound on live particles drawn for this layer (1..=4000).
    pub max_particles: usize,
    /// Particle size in scene pixels.
    pub size: f32,
    /// Base velocity in scene pixels per second.
    pub velocity: [f32; 2],
    /// Random velocity jitter in scene pixels per second (0..=2000).
    pub jitter: f32,
    /// Gravity in scene pixels per second squared.
    pub gravity: [f32; 2],
    /// Emission disc radius around the layer origin in scene pixels.
    pub emit_radius: f32,
    /// Particle colour (RGB 0..=1).
    pub color: [f32; 3],
    /// Particle opacity (0..=1).
    pub alpha: f32,
    /// Named audio band that drives emission and size (`bass`, `mid`, `treble`).
    pub audio_band: String,
    /// How strongly the audio level boosts emission and size (0..=4).
    pub audio_boost: f32,
}

impl Default for ParticleSpec {
    fn default() -> Self {
        Self {
            rate: 24.0,
            lifetime: 4.0,
            max_particles: 200,
            size: 8.0,
            velocity: [0.0, 30.0],
            jitter: 20.0,
            gravity: [0.0, 10.0],
            emit_radius: 12.0,
            color: [1.0, 1.0, 1.0],
            alpha: 1.0,
            audio_band: String::new(),
            audio_boost: 1.0,
        }
    }
}

impl ParticleSpec {
    /// Clamps every field into a safe range.
    pub fn sanitize(&mut self) {
        let finite = |v: f32, fallback: f32| if v.is_finite() { v } else { fallback };
        self.rate = finite(self.rate, 24.0).clamp(0.1, 2000.0);
        self.lifetime = finite(self.lifetime, 4.0).clamp(0.05, 120.0);
        self.max_particles = self.max_particles.clamp(1, 4000);
        self.size = finite(self.size, 8.0).clamp(0.5, 256.0);
        self.velocity = [
            finite(self.velocity[0], 0.0).clamp(-4000.0, 4000.0),
            finite(self.velocity[1], 30.0).clamp(-4000.0, 4000.0),
        ];
        self.jitter = finite(self.jitter, 20.0).clamp(0.0, 2000.0);
        self.gravity = [
            finite(self.gravity[0], 0.0).clamp(-4000.0, 4000.0),
            finite(self.gravity[1], 10.0).clamp(-4000.0, 4000.0),
        ];
        self.emit_radius = finite(self.emit_radius, 12.0).clamp(0.0, 4000.0);
        self.color = [
            finite(self.color[0], 1.0).clamp(0.0, 1.0),
            finite(self.color[1], 1.0).clamp(0.0, 1.0),
            finite(self.color[2], 1.0).clamp(0.0, 1.0),
        ];
        self.alpha = finite(self.alpha, 1.0).clamp(0.0, 1.0);
        self.audio_band = self.audio_band.trim().to_ascii_lowercase();
        if self.audio_band.len() > 32 {
            self.audio_band.truncate(32);
        }
        self.audio_boost = finite(self.audio_boost, 1.0).clamp(0.0, 4.0);
    }
}

/// One live particle in scene coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Particle {
    /// Position relative to the layer origin, in scene pixels.
    pub offset: [f32; 2],
    /// Remaining life fraction: 1.0 at birth, 0.0 at expiry.
    pub life_left: f32,
    /// Draw radius in scene pixels.
    pub radius: f32,
    /// Opacity after fade in/out.
    pub alpha: f32,
}

/// 64-bit splitmix hash of `(seed, index, salt)`.
fn hash(seed: u64, index: u64, salt: u64) -> u64 {
    let mut z = seed
        .wrapping_add(index.wrapping_mul(0x9e37_79b9_7f4a_7c15))
        .wrapping_add(salt.wrapping_mul(0xbf58_476d_1ce4_e5b9));
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Uniform value in `0.0..1.0`.
fn rand01(seed: u64, index: u64, salt: u64) -> f32 {
    (hash(seed, index, salt) >> 40) as f32 / (1u64 << 24) as f32
}

/// Computes the live particles of one emitter at `time` seconds.
///
/// `seed` distinguishes emitters (use the layer index). `origin` is the
/// emitter centre in scene pixels. `band` is the audio level (0..=1) of the
/// layer's band, already extracted from the spectrum.
pub fn simulate(
    spec: &ParticleSpec,
    origin: [f32; 2],
    time: f32,
    seed: u64,
    band: f32,
) -> Vec<Particle> {
    if time.is_nan() || time < 0.0 {
        return Vec::new();
    }
    if spec.alpha <= 0.0 {
        return Vec::new();
    }
    // +infinity is treated as a very large finite time so the emitter stays bounded.
    let time = if time.is_finite() { time.min(1.0e7) } else { 1.0e7 } as f64;
    let band = if band.is_finite() { band.clamp(0.0, 1.0) } else { 0.0 };
    let boost = 1.0 + spec.audio_boost * band;
    let rate = (spec.rate * boost) as f64;
    let lifetime = spec.lifetime as f64;
    if rate <= 0.0 || lifetime <= 0.0 {
        return Vec::new();
    }
    // Index of the newest born particle and the oldest still alive one.
    let newest = (time * rate).floor() as i64;
    let oldest = ((time - lifetime) * rate).ceil() as i64;
    let first = oldest.max(0);
    let count = (newest - first + 1).max(0);
    let skip = (count - spec.max_particles as i64).max(0);
    let first = first + skip;
    let last = newest;
    if last < first {
        return Vec::new();
    }
    let max_len = spec.max_particles;
    let mut out = Vec::with_capacity(((last - first + 1) as usize).min(max_len));
    let gravity = [spec.gravity[0] as f64, spec.gravity[1] as f64];
    for index in first..=last {
        if out.len() >= max_len {
            break;
        }
        let idx = index as u64;
        let birth = index as f64 / rate;
        let age = (time - birth) as f32;
        if age < 0.0 || age >= spec.lifetime {
            continue;
        }
        let r0 = rand01(seed, idx, 1);
        let r1 = rand01(seed, idx, 2);
        let r2 = rand01(seed, idx, 3);
        let r3 = rand01(seed, idx, 4);
        // Start position: uniform disc around the emitter.
        let angle = r0 * TAU;
        let radius = spec.emit_radius * r1.sqrt();
        let start = [radius * angle.cos(), radius * angle.sin()];
        // Velocity: base velocity plus a jittered direction.
        let v_angle = r2 * TAU;
        let v_mag = spec.jitter * r3;
        let v0 = [
            spec.velocity[0] + v_mag * v_angle.cos(),
            spec.velocity[1] + v_mag * v_angle.sin(),
        ];
        let age_f = age as f64;
        let x = start[0] as f64 + v0[0] as f64 * age_f + 0.5 * gravity[0] * age_f * age_f;
        let y = start[1] as f64 + v0[1] as f64 * age_f + 0.5 * gravity[1] * age_f * age_f;
        let _ = origin;
        // Fade in over the first 10% of life and out over the last 40%.
        let life_fraction = 1.0 - age / spec.lifetime;
        let fade_in = (age / (spec.lifetime * 0.1).max(1e-3)).clamp(0.0, 1.0);
        let fade_out = (life_fraction / 0.4).clamp(0.0, 1.0);
        let alpha = (spec.alpha * fade_in * fade_out).clamp(0.0, 1.0);
        let radius_out = spec.size * 0.5 * boost.sqrt();
        out.push(Particle {
            offset: [x as f32, y as f32],
            life_left: life_fraction.clamp(0.0, 1.0),
            radius: radius_out,
            alpha,
        });
    }
    out
}

/// Parses a particle specification from a JSON object, tolerating snake_case,
/// camelCase and number-or-string values.
pub fn parse_particle_spec(value: &Value, fallback_color: [f32; 3]) -> ParticleSpec {
    let mut spec = ParticleSpec {
        color: fallback_color,
        ..ParticleSpec::default()
    };
    let Some(obj) = value.as_object() else {
        spec.sanitize();
        return spec;
    };
    let get = |keys: &[&str]| -> Option<&Value> {
        keys.iter().find_map(|key| obj.get(*key))
    };
    if let Some(v) = get(&["rate", "emitRate", "emissionRate", "emission_rate", "ratePerSecond"]).and_then(num) {
        spec.rate = v;
    }
    if let Some(v) = get(&["lifetime", "life", "lifeTime", "maxLifetime"]).and_then(num) {
        spec.lifetime = v;
    }
    if let Some(v) = get(&["maxParticles", "max_particles", "count", "particleCount"])
        .and_then(num)
        .filter(|v| v.is_finite() && *v >= 0.0)
    {
        spec.max_particles = (v as usize).clamp(1, 4000);
    }
    if let Some(v) = get(&["size", "particleSize", "radius"]).and_then(num) {
        spec.size = v;
    }
    if let Some(v) = get(&["velocity", "speed", "startVelocity"]).and_then(vec2) {
        spec.velocity = v;
    }
    if let Some(v) = get(&["jitter", "velocityJitter", "spread", "randomVelocity"]).and_then(num) {
        spec.jitter = v;
    }
    if let Some(v) = get(&["gravity", "acceleration"]).and_then(vec2) {
        spec.gravity = v;
    }
    if let Some(v) = get(&["emitRadius", "emit_radius", "radiusSpread", "emitterRadius"]).and_then(num) {
        spec.emit_radius = v;
    }
    if let Some(v) = get(&["color", "colour", "tint"]).and_then(color3) {
        spec.color = v;
    }
    if let Some(v) = get(&["alpha", "opacity"]).and_then(num) {
        spec.alpha = v;
    }
    if let Some(v) = get(&["audioBand", "audio_band", "band", "audioband"]).and_then(Value::as_str) {
        spec.audio_band = v.to_string();
    }
    if let Some(v) = get(&["audioBoost", "audio_boost", "boost"]).and_then(num) {
        spec.audio_boost = v;
    }
    spec.sanitize();
    spec
}

fn num(value: &Value) -> Option<f32> {
    if let Some(n) = value.as_f64() {
        return Some(n as f32);
    }
    value.as_str().and_then(|s| s.trim().parse::<f32>().ok())
}

fn vec2(value: &Value) -> Option<[f32; 2]> {
    match value {
        Value::Number(n) => {
            let v = n.as_f64()? as f32;
            Some([v, v])
        }
        Value::Array(items) => {
            let first = items.first().and_then(num)?;
            let second = items.get(1).and_then(num).unwrap_or(0.0);
            Some([first, second])
        }
        Value::String(s) => {
            let mut parts = s
                .split(|c: char| c.is_whitespace() || c == ',')
                .filter(|p| !p.is_empty())
                .filter_map(|p| p.parse::<f32>().ok());
            let first = parts.next()?;
            let second = parts.next().unwrap_or(0.0);
            Some([first, second])
        }
        _ => None,
    }
}

fn color3(value: &Value) -> Option<[f32; 3]> {
    match value {
        Value::Array(items) if items.len() >= 3 => Some([
            num(&items[0])?,
            num(&items[1])?,
            num(&items[2])?,
        ]),
        Value::String(s) => {
            let nums: Vec<f32> = s
                .split(|c: char| c.is_whitespace() || c == ',')
                .filter(|p| !p.is_empty())
                .filter_map(|p| p.parse::<f32>().ok())
                .collect();
            if nums.len() >= 3 {
                Some([nums[0], nums[1], nums[2]])
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Audio band level helper for a particle layer: the configured band, or 0
/// when no spectrum is available.
pub fn particle_audio_level(spec: &ParticleSpec, spectrum: Option<&[f32; SPECTRUM_BINS]>) -> f32 {
    match spectrum {
        Some(spectrum) => {
            let band = if spec.audio_band.is_empty() {
                None
            } else {
                Some(spec.audio_band.as_str())
            };
            // An emitter with no explicit band ignores audio unless a band is named.
            if spec.audio_band.is_empty() {
                0.0
            } else {
                layer_level(spectrum, band)
            }
        }
        None => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_spec_is_sane() {
        let spec = ParticleSpec::default();
        assert_eq!(spec.rate, 24.0);
        assert_eq!(spec.lifetime, 4.0);
        assert_eq!(spec.max_particles, 200);
        assert!(spec.alpha > 0.0);
        let mut bad = ParticleSpec {
            rate: f32::NAN,
            lifetime: -3.0,
            max_particles: 0,
            size: f32::INFINITY,
            velocity: [f32::NAN, f32::NAN],
            jitter: -1.0,
            gravity: [f32::NAN, f32::NAN],
            emit_radius: f32::NAN,
            color: [f32::NAN, 9.0, -2.0],
            alpha: f32::NAN,
            audio_band: " BASS ".into(),
            audio_boost: 99.0,
        };
        bad.sanitize();
        assert_eq!(bad.rate, 24.0);
        assert_eq!(bad.lifetime, 0.05);
        assert_eq!(bad.max_particles, 1);
        assert_eq!(bad.size, 8.0);
        assert_eq!(bad.jitter, 0.0);
        assert_eq!(bad.audio_band, "bass");
        assert_eq!(bad.audio_boost, 4.0);
        assert_eq!(bad.color[1], 1.0);
        assert_eq!(bad.color[2], 0.0);
        assert_eq!(bad.alpha, 1.0);
    }

    #[test]
    fn simulation_is_deterministic_and_lifetime_bounded() {
        let spec = ParticleSpec {
            rate: 10.0,
            lifetime: 2.0,
            max_particles: 100,
            ..ParticleSpec::default()
        };
        let a = simulate(&spec, [0.0, 0.0], 5.0, 7, 0.0);
        let b = simulate(&spec, [0.0, 0.0], 5.0, 7, 0.0);
        assert_eq!(a, b);
        // rate * lifetime = 20 particles alive at steady state.
        assert_eq!(a.len(), 20);
        assert!(a.iter().all(|p| p.life_left > 0.0 && p.life_left <= 1.0));
        assert!(a.iter().all(|p| (0.0..=1.0).contains(&p.alpha)));
        // A particle born exactly at `time` has zero fade-in alpha; the rest are visible.
        assert!(a.iter().filter(|p| p.alpha > 0.0).count() >= 19);
        // At t = 0 only the first particle has just been born (index 0, age 0).
        let start = simulate(&spec, [0.0, 0.0], 0.0, 7, 0.0);
        assert_eq!(start.len(), 1);
        // Unknown emitter seeds give different particles.
        let other = simulate(&spec, [0.0, 0.0], 5.0, 8, 0.0);
        assert_ne!(a, other);
        // Gravity pulls particles down over time (y grows for a positive gravity).
        let spec_g = ParticleSpec {
            gravity: [0.0, 100.0],
            jitter: 0.0,
            velocity: [0.0, 0.0],
            emit_radius: 0.0,
            ..spec
        };
        let g = simulate(&spec_g, [0.0, 0.0], 1.0, 1, 0.0);
        assert!(g.iter().all(|p| p.offset[1] >= 0.0));
        assert!(g.iter().any(|p| p.offset[1] > 1.0));
    }

    #[test]
    fn max_particles_caps_the_emitter() {
        let spec = ParticleSpec {
            rate: 1000.0,
            lifetime: 10.0,
            max_particles: 50,
            ..ParticleSpec::default()
        };
        let live = simulate(&spec, [0.0, 0.0], 8.0, 1, 0.0);
        assert_eq!(live.len(), 50);
        // Time before the cap is reached emits fewer particles.
        let early = simulate(&spec, [0.0, 0.0], 0.02, 1, 0.0);
        assert!(early.len() <= 50 && !early.is_empty());
        // Hostile times never allocate or loop forever.
        assert!(simulate(&spec, [0.0, 0.0], f32::NAN, 1, 0.0).is_empty());
        assert!(simulate(&spec, [0.0, 0.0], -5.0, 1, 0.0).is_empty());
        assert!(simulate(&spec, [0.0, 0.0], f32::INFINITY, 1, 0.0).len() <= 50);
        let huge = simulate(&spec, [0.0, 0.0], 1.0e30, 1, 0.0);
        assert_eq!(huge.len(), 50);
    }

    #[test]
    fn audio_boosts_emission_and_size() {
        let spec = ParticleSpec {
            rate: 10.0,
            lifetime: 2.0,
            max_particles: 1000,
            audio_band: "bass".into(),
            audio_boost: 1.0,
            ..ParticleSpec::default()
        };
        let silent = simulate(&spec, [0.0, 0.0], 5.0, 1, 0.0);
        let loud = simulate(&spec, [0.0, 0.0], 5.0, 1, 1.0);
        assert!(loud.len() > silent.len(), "{} vs {}", loud.len(), silent.len());
        assert!((loud.len() as f32 / silent.len() as f32 - 2.0).abs() < 0.2);
        assert!(loud[0].radius > silent[0].radius);
        // Band level extraction: only the named band matters.
        let mut spectrum = [0.0f32; SPECTRUM_BINS];
        for bin in &mut spectrum[0..16] {
            *bin = 1.0;
        }
        assert!((particle_audio_level(&spec, Some(&spectrum)) - 1.0).abs() < 1e-6);
        let mut no_band = spec.clone();
        no_band.audio_band.clear();
        assert_eq!(particle_audio_level(&no_band, Some(&spectrum)), 0.0);
        assert_eq!(particle_audio_level(&spec, None), 0.0);
    }

    #[test]
    fn parses_particle_specs_tolerantly() {
        let value: Value = serde_json::from_str(
            r#"{
                "rate": 40, "lifetime": "6", "maxParticles": 300, "size": 4.5,
                "velocity": "10 -20", "jitter": 5, "gravity": [0, 50],
                "emitRadius": 30, "color": "1 0.5 0.25", "alpha": 0.7,
                "audioBand": " TREBLE ", "audioBoost": 2.0, "unknown": true
            }"#,
        )
        .unwrap();
        let spec = parse_particle_spec(&value, [1.0, 1.0, 1.0]);
        assert_eq!(spec.rate, 40.0);
        assert_eq!(spec.lifetime, 6.0);
        assert_eq!(spec.max_particles, 300);
        assert_eq!(spec.size, 4.5);
        assert_eq!(spec.velocity, [10.0, -20.0]);
        assert_eq!(spec.jitter, 5.0);
        assert_eq!(spec.gravity, [0.0, 50.0]);
        assert_eq!(spec.emit_radius, 30.0);
        assert_eq!(spec.color, [1.0, 0.5, 0.25]);
        assert_eq!(spec.alpha, 0.7);
        assert_eq!(spec.audio_band, "treble");
        assert_eq!(spec.audio_boost, 2.0);

        let fallback = parse_particle_spec(&Value::String("particles/snow.json".into()), [0.2, 0.4, 0.6]);
        assert_eq!(fallback.color, [0.2, 0.4, 0.6]);
        assert_eq!(fallback.rate, ParticleSpec::default().rate);
        let camel = parse_particle_spec(
            &serde_json::from_str(r#"{"emitRate": 12, "lifeTime": 3, "particleSize": 2}"#).unwrap(),
            [1.0; 3],
        );
        assert_eq!((camel.rate, camel.lifetime, camel.size), (12.0, 3.0, 2.0));
    }
}
