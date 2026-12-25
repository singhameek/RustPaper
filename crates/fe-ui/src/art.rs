//! Procedural preview artwork for demo wallpapers and live fallbacks.
//! Every image is generated in code; no third-party art is shipped.

pub const ART_WIDTH: u32 = 512;
pub const ART_HEIGHT: u32 = 320;
pub const DEMO_ART_COUNT: usize = 6;

/// One procedural ridge: baseline, amplitude, frequency, phase, lit colour, dark colour.
type Ridge = (f32, f32, f32, f32, [f32; 3], [f32; 3]);

fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = clamp01((x - edge0) / (edge1 - edge0));
    t * t * (3.0 - 2.0 * t)
}

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let t = clamp01(t);
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

fn add(c: &mut [f32; 3], color: [f32; 3], amount: f32) {
    c[0] += color[0] * amount;
    c[1] += color[1] * amount;
    c[2] += color[2] * amount;
}

fn hash2(x: f32, y: f32) -> f32 {
    let mut h = x * 127.1 + y * 311.7;
    h = (h * 0.1031).fract();
    let v = (h * (h * h * 12.345 + 0.456)).fract();
    if v < 0.0 { -v } else { v }
}

fn to_u8(v: f32) -> u8 {
    (clamp01(v) * 255.0 + 0.5) as u8
}

fn push_pixel(out: &mut Vec<u8>, c: [f32; 3]) {
    out.push(to_u8(c[0]));
    out.push(to_u8(c[1]));
    out.push(to_u8(c[2]));
    out.push(255);
}

fn stars(x: f32, y: f32, density: f32) -> f32 {
    if hash2(x * 431.0, y * 977.0) > 1.0 - density {
        let b = hash2(x * 131.0 + 7.0, y * 191.0 + 3.0);
        0.35 + 0.65 * b
    } else {
        0.0
    }
}

fn redraw_art(seed: usize, x: f32, y: f32) -> [f32; 3] {
    let (dx, dy) = (x - 0.5, y - 0.5);
    match seed % DEMO_ART_COUNT {
        0 => {
            // Aurora Drift: ember and mint ribbons over dark ridges.
            let mut c = mix([0.018, 0.03, 0.09], [0.03, 0.11, 0.18], y * 0.9);
            add(&mut c, [0.08, 0.22, 0.26], (-((dx + 0.15) * 3.0).powi(2) - (dy + 0.2) * 2.0).exp() * 0.35);
            let sx = (x * 150.0).floor();
            let sy = (y * 95.0).floor();
            if y < 0.62 {
                add(&mut c, [0.85, 0.95, 1.0], stars(sx, sy, 0.055) * (1.0 - y) * 0.9);
            }
            let ribbons: [(f32, f32, f32, f32, [f32; 3], f32); 4] = [
                (2.2, 0.25, 0.24, 0.055, [1.0, 0.42, 0.24], 0.85),
                (3.1, 1.7, 0.36, 0.045, [0.24, 0.86, 0.78], 0.62),
                (4.2, 2.9, 0.47, 0.035, [1.0, 0.62, 0.38], 0.42),
                (2.7, 4.3, 0.17, 0.04, [0.3, 0.9, 0.8], 0.35),
            ];
            for (freq, phase, yc0, width, col, strength) in ribbons {
                let yc = yc0
                    + 0.085 * (x * freq * std::f32::consts::TAU + phase).sin()
                    + 0.03 * (x * 11.0 + phase * 1.7).sin();
                let d = (y - yc) / width;
                let g = (-d * d).exp();
                let rays = 0.62 + 0.38 * (x * 19.0 + phase * 2.3).sin() * (x * 7.0 + phase).cos();
                add(&mut c, col, g * rays.max(0.0) * strength);
            }
            // mountain ridges
            let ridge1 = 0.68 + 0.055 * (x * 7.3 + 0.8).sin() + 0.03 * (x * 17.0 + 2.0).sin();
            if y > ridge1 {
                let depth = clamp01((y - ridge1) / 0.28);
                let mut m = mix([0.055, 0.085, 0.15], [0.02, 0.03, 0.07], depth);
                // rim light from the aurora
                add(&mut m, [0.3, 0.62, 0.64], (-((y - ridge1) * 55.0)).exp() * 0.45);
                c = m;
            }
            let ridge2 = 0.82 + 0.035 * (x * 9.1 + 3.2).sin();
            if y > ridge2 {
                let depth = clamp01((y - ridge2) / 0.2);
                c = mix([0.025, 0.04, 0.085], [0.008, 0.012, 0.03], depth);
                add(&mut c, [0.86, 0.35, 0.2], (-((y - ridge2) * 45.0)).exp() * 0.22);
            }
            c
        }
        1 => {
            // Ember Dunes: a warm sun sinking into layered dunes.
            let sun = (0.67, 0.47);
            let sky_t = smoothstep(0.0, 0.68, y);
            let mut c = mix([0.10, 0.035, 0.09], [0.72, 0.20, 0.14], sky_t);
            c = mix(c, [1.0, 0.55, 0.26], smoothstep(0.36, 0.68, y) * 0.85);
            let dist_sun = ((x - sun.0).powi(2) + ((y - sun.1) * 1.0).powi(2)).sqrt();
            add(&mut c, [1.0, 0.62, 0.28], (-(dist_sun * 5.2).powi(2) * 0.45).exp() * 0.55);
            let sun_r = 0.105;
            if dist_sun < sun_r {
                let edge = smoothstep(sun_r, sun_r * 0.72, dist_sun);
                c = mix(c, [1.0, 0.91, 0.68], 0.72 + 0.28 * edge);
            }
            // thin cloud streaks
            for (yc, amp) in [(0.30f32, 0.02f32), (0.38, 0.014), (0.22, 0.012)] {
                let cy = yc + amp * (x * 9.0 + yc * 20.0).sin();
                let band = (-((y - cy) / 0.012).powi(2)).exp();
                let mask = smoothstep(0.08, 0.35, x) * smoothstep(0.97, 0.6, x);
                add(&mut c, [1.0, 0.45, 0.32], band * mask * 0.3);
            }
            let dunes: [Ridge; 3] = [
                (0.60, 0.055, 5.6, 0.6, [0.66, 0.24, 0.18], [0.24, 0.09, 0.13]),
                (0.72, 0.06, 4.1, 2.6, [0.86, 0.37, 0.19], [0.36, 0.11, 0.12]),
                (0.84, 0.045, 5.2, 4.4, [0.22, 0.085, 0.10], [0.055, 0.025, 0.05]),
            ];
            for (yc0, amp, freq, phase, lit, dark) in dunes {
                let ridge = yc0 + amp * (x * freq + phase).sin() + 0.022 * (x * freq * 2.6 + phase).sin();
                if y > ridge {
                    let depth = clamp01((y - ridge) / (1.0 - yc0 + 0.02));
                    let slope = (x * freq + phase).cos();
                    let mut d = mix(lit, dark, depth.powf(0.8));
                    d = mix(d, lit, (0.5 + 0.5 * slope) * (1.0 - depth) * 0.35);
                    add(&mut d, [1.0, 0.68, 0.38], (-((y - ridge) * 42.0)).exp() * 0.38);
                    c = d;
                }
            }
            c
        }
        2 => {
            // Tidal Glass: translucent glass waves on deep water.
            let mut c = mix([0.015, 0.055, 0.13], [0.035, 0.17, 0.26], smoothstep(0.0, 0.78, y));
            add(&mut c, [0.12, 0.42, 0.5], (-(((x - 0.72) * 2.2).powi(2) + ((y - 0.2) * 2.6).powi(2))).exp() * 0.4);
            add(&mut c, [1.0, 0.42, 0.25], (-(((x - 0.12) * 3.4).powi(2) + ((y - 0.12) * 4.0).powi(2))).exp() * 0.22);
            let waves: [(f32, f32, f32, f32, [f32; 3]); 5] = [
                (0.44, 0.085, 3.0, 0.4, [0.18, 0.62, 0.74]),
                (0.55, 0.11, 2.1, 2.2, [0.22, 0.84, 0.82]),
                (0.66, 0.09, 3.6, 4.0, [0.35, 0.72, 0.88]),
                (0.78, 0.075, 2.7, 1.2, [0.22, 0.9, 0.85]),
                (0.9, 0.05, 4.4, 5.1, [0.1, 0.36, 0.55]),
            ];
            for (yc0, amp, freq, phase, col) in waves {
                let yc = yc0
                    + amp * (x * freq + phase).sin()
                    + 0.03 * (x * freq * 2.1 + phase * 1.3).sin();
                let d = y - yc;
                let width = 0.10;
                if d.abs() < width {
                    let t = 1.0 - d.abs() / width;
                    let smooth = t * t * (3.0 - 2.0 * t);
                    c = mix(c, col, smooth * 0.46);
                    // glassy highlight along the top of each wave
                    add(&mut c, [0.82, 0.97, 1.0], (-((d + 0.012) / 0.012).powi(2)).exp() * 0.5);
                    add(&mut c, [0.95, 1.0, 1.0], (-((d - 0.02) / 0.018).powi(2)).exp() * 0.12);
                }
                // soft glow around the wave
                add(&mut c, col, (-(d / 0.075).powi(2)).exp() * 0.12);
            }
            // sparkling highlights
            let sx = (x * 120.0).floor();
            let sy = (y * 75.0).floor();
            let spark = stars(sx, sy, 0.02);
            add(&mut c, [0.85, 1.0, 1.0], spark * smoothstep(0.25, 0.8, y) * 0.6);
            c
        }
        3 => {
            // Night Circuit: neon sun, skyline, perspective grid.
            let horizon = 0.58;
            let mut c = mix([0.025, 0.03, 0.10], [0.11, 0.055, 0.22], smoothstep(0.0, horizon, y));
            let sx = (x * 140.0).floor();
            let sy = (y * 88.0).floor();
            if y < horizon {
                add(&mut c, [0.8, 0.86, 1.0], stars(sx, sy, 0.05) * 0.65);
            }
            // Sun
            let sun_x = 0.5f32;
            let sun_y = 0.40f32;
            let sun_r = 0.20f32;
            let sd = ((x - sun_x).powi(2) + (y - sun_y).powi(2)).sqrt();
            add(&mut c, [1.0, 0.3, 0.55], (-(sd * 4.2).powi(2) * 0.5).exp() * 0.45);
            if sd < sun_r {
                let t = smoothstep(sun_y - sun_r, sun_y + sun_r, y);
                let mut sun_col = mix([1.0, 0.86, 0.42], [1.0, 0.28, 0.52], t);
                // retro horizontal cut stripes in the lower half
                if y > sun_y && ((y - sun_y) * 34.0).fract() < 0.35 + 0.25 * (y - sun_y) / sun_r {
                    sun_col = [sun_col[0] * 0.25, sun_col[1] * 0.25, sun_col[2] * 0.25];
                }
                c = mix(c, sun_col, 0.92);
            }
            // skyline silhouettes
            let cell = (x * 36.0).floor();
            let height = 0.06 + 0.17 * hash2(cell, 7.3);
            if y > horizon - height && y < horizon + 0.015 {
                let mut b = [0.035, 0.035, 0.10];
                // windows
                let wx = ((x * 36.0).fract() * 7.0).floor();
                let wy = ((y * 36.0) * 2.4).floor();
                if hash2(cell * 3.1 + wx, wy + 1.7) > 0.78 && (x * 36.0).fract() > 0.18 && (x * 36.0).fract() < 0.82 {
                    b = [1.0, 0.62, 0.28];
                }
                c = b;
            }
            if y > horizon {
                let t = (y - horizon) / (1.0 - horizon);
                c = mix([0.055, 0.025, 0.13], [0.015, 0.02, 0.07], smoothstep(0.0, 1.0, t));
                // perspective grid
                let denom = t + 0.07;
                let u = (x - 0.5) / denom;
                let gv = ((u * 3.0 + 0.5).fract() - 0.5).abs();
                let hv_metric = 1.0 / denom;
                let gh = ((hv_metric * 0.42 + 0.3).fract() - 0.5).abs();
                let line_w = 0.03 + 0.025 * t;
                let v_line = 1.0 - smoothstep(0.0, line_w, gv);
                let h_line = 1.0 - smoothstep(0.0, line_w * 0.55, gh);
                let glow_v = (-gv / (line_w * 3.0)).exp() * 0.25 + v_line * 0.7;
                let glow_h = (-gh / (line_w * 2.0)).exp() * 0.22 + h_line * 0.65;
                let col = mix([1.0, 0.22, 0.68], [0.25, 0.82, 1.0], x);
                add(&mut c, col, clamp01(glow_v + glow_h) * (0.35 + 0.65 * t) * 0.85);
                add(&mut c, [1.0, 0.35, 0.5], (-((y - horizon) * 26.0)).exp() * 0.5);
            }
            c
        }
        4 => {
            // Paper Moon: cream moon over layered plum hills.
            let mut c = mix([0.11, 0.075, 0.22], [0.33, 0.17, 0.33], smoothstep(0.0, 0.72, y));
            let sx = (x * 130.0).floor();
            let sy = (y * 82.0).floor();
            if y < 0.6 {
                add(&mut c, [0.95, 0.9, 1.0], stars(sx, sy, 0.045) * 0.7);
            }
            let (mx, my, mr) = (0.67f32, 0.31f32, 0.165f32);
            let d = ((x - mx).powi(2) + (y - my).powi(2)).sqrt();
            add(&mut c, [1.0, 0.86, 0.68], (-((d - mr).max(0.0) * 6.0).powi(2) * 0.5).exp() * 0.35);
            if d < mr {
                let lit = clamp01(1.0 - ((x - mx + 0.05) * 1.3).powi(2) - ((y - my + 0.04) * 1.3).powi(2));
                let mut m = mix([0.80, 0.70, 0.62], [0.98, 0.93, 0.82], lit);
                // craters
                for (cx, cy, cr) in [(0.63f32, 0.27f32, 0.03f32), (0.72, 0.36, 0.022), (0.70, 0.25, 0.015), (0.60, 0.35, 0.018)] {
                    let cd = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
                    if cd < cr {
                        m = mix(m, [0.72, 0.62, 0.58], 0.5 * (1.0 - cd / cr));
                    }
                }
                // softening at the rim
                let rim = smoothstep(mr, mr * 0.92, d);
                c = mix(c, m, rim);
            }
            let hills: [Ridge; 3] = [
                (0.60, 0.045, 5.0, 0.5, [0.25, 0.15, 0.36], [0.13, 0.08, 0.22]),
                (0.72, 0.04, 3.6, 2.3, [0.17, 0.10, 0.27], [0.075, 0.05, 0.14]),
                (0.85, 0.032, 4.6, 4.4, [0.085, 0.06, 0.14], [0.035, 0.025, 0.07]),
            ];
            for (yc0, amp, freq, phase, top, bottom) in hills {
                let ridge = yc0 + amp * (x * freq + phase).sin() + 0.015 * (x * freq * 2.3 + phase).sin();
                if y > ridge {
                    let depth = clamp01((y - ridge) / (1.0 - yc0 + 0.02));
                    c = mix(top, bottom, depth.powf(0.75));
                    add(&mut c, [1.0, 0.87, 0.72], (-((y - ridge) * 60.0)).exp() * 0.32);
                }
            }
            c
        }
        _ => {
            // Signal Bloom: audio-reactive petals and spectrum bars.
            let mut c = mix([0.035, 0.02, 0.07], [0.07, 0.025, 0.10], y);
            let (cx, cy) = (0.5f32, 0.43f32);
            let dxs = (x - cx) * 1.2;
            let dys = y - cy;
            let r = (dxs * dxs + dys * dys).sqrt();
            let theta = dys.atan2(dxs);
            add(&mut c, [0.42, 0.08, 0.42], (-(r * 3.2).powi(2) * 0.6).exp() * 0.55);
            let petals = (theta * 6.0 + 0.45 * (r * 14.0).sin()).sin().abs();
            let outer = 0.085 + 0.20 * petals;
            let inner = 0.06 + 0.13 * ((theta + 0.4) * 6.0).sin().abs();
            if r < outer {
                let t = clamp01((r - inner) / (outer - inner + 1e-4));
                let col_a = mix([1.0, 0.74, 0.32], [1.0, 0.25, 0.55], smoothstep(0.0, 0.62, t));
                let col = mix(col_a, [0.95, 0.42, 0.26], smoothstep(0.62, 1.0, t));
                let edge = smoothstep(outer, outer - 0.018, r);
                c = mix(c, col, 0.82 * edge);
                add(&mut c, [1.0, 0.5, 0.35], (-((r - outer + 0.02) * 42.0).powi(2)).exp() * 0.35);
            }
            if r < inner {
                let core_t = clamp01(r / inner);
                c = mix([1.0, 0.94, 0.78], [1.0, 0.45, 0.30], core_t.powf(1.4));
            }
            // orbit ring
            let ring = (r - 0.285).abs();
            add(&mut c, [0.3, 0.84, 0.78], (-(ring / 0.006).powi(2)).exp() * 0.55);
            // spectrum bars along the bottom
            let bar_n = 44.0;
            let bx = (x * bar_n).floor();
            let phase = hash2(bx, 3.7) * std::f32::consts::TAU;
            let h = 0.05 + 0.24 * (0.5 + 0.5 * (phase + x * 10.0).sin()) * (0.4 + 0.6 * hash2(bx, 9.1));
            let frac = (x * bar_n).fract();
            if frac > 0.2 && frac < 0.8 && y > 1.0 - h && y < 0.985 {
                let bh = (1.0 - y) / 0.3;
                let col = mix([1.0, 0.35, 0.36], [0.27, 0.84, 0.76], bh);
                c = mix(c, col, 0.78);
                add(&mut c, col, 0.2);
            }
            c
        }
    }
}

/// Generates one of the six demo artworks as unmultiplied RGBA8 pixels.
pub fn generate(seed: usize, width: u32, height: u32) -> Vec<u8> {
    let (w, h) = (width.max(2), height.max(2));
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    let inv_w = 1.0 / (w - 1) as f32;
    let inv_h = 1.0 / (h - 1) as f32;
    for py in 0..h {
        let y = py as f32 * inv_h;
        for px in 0..w {
            let x = px as f32 * inv_w;
            // Subtle vignette to make previews feel finished.
            let mut c = redraw_art(seed, x, y);
            let dx = (x - 0.5) * 1.25;
            let dy = (y - 0.5) * 1.15;
            let vignette = 1.0 - 0.32 * clamp01(dx * dx + dy * dy);
            c[0] *= vignette;
            c[1] *= vignette;
            c[2] *= vignette;
            push_pixel(&mut out, c);
        }
    }
    out
}

/// Stable seed for a live wallpaper id without a preview image.
pub fn seed_for_id(id: &str) -> usize {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in id.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    (hash % DEMO_ART_COUNT as u64) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_valid_rgba_for_every_demo_seed() {
        for seed in 0..DEMO_ART_COUNT {
            let pixels = generate(seed, 32, 20);
            assert_eq!(pixels.len(), 32 * 20 * 4);
            assert!(pixels.chunks_exact(4).all(|p| p[3] == 255));
            // Each artwork should have actual color, not a flat fill.
            let first = &pixels[0..3];
            assert!(pixels.chunks_exact(4).any(|p| &p[0..3] != first), "seed {seed} is flat");
        }
    }

    #[test]
    fn seeds_are_deterministic_and_distinct() {
        assert_eq!(seed_for_id("aurora-drift"), seed_for_id("aurora-drift"));
        let a = generate(0, 16, 10);
        let b = generate(1, 16, 10);
        assert_ne!(a, b);
    }
}
