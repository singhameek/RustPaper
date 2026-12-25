//! GPU scene effects: shared maths, uniform packing and WGSL sources.
//!
//! `bloom`, `blur`, `twist`/`warp` and `wave`/`water` are applied live by the
//! wgpu runner through full-frame post-process passes. The pure helpers here
//! mirror the CPU reference in `cpu.rs` (`blur_radius`, the bright-pass
//! threshold and luma weights, the twist rotation formula and the wave sine
//! offset) so the GPU path matches the preview as closely as practical:
//!
//! * GPU effects run in premultiplied linear light on the render target, while
//!   the CPU reference works on straight-alpha sRGB patch pixels.
//! * The CPU box blur is replaced by a separable Gaussian kernel with the same
//!   pixel radius (`amount * 6`, capped at 24 px), sampled with `<= 9` taps per
//!   side (wider radii step the taps out to keep the same reach).
//! * Effects apply to the screen-space bounding box of the layer, the same
//!   patch region the CPU compositor filters.
//!
//! The WGSL sources are plain string constants so tests can parse and validate
//! every shader with `naga` on a machine without a GPU.

#![cfg_attr(not(test), allow(dead_code))]

use crate::model::SceneLayer;

/// Bright-pass luminance threshold used by the CPU bloom (`cpu.rs`).
pub(crate) const BLOOM_THRESHOLD: f32 = 0.6;
/// Maximum twist or wave amount (matches `EffectSpec::sanitize`).
pub(crate) const MAX_EFFECT_AMOUNT: f32 = 4.0;
/// Twist angle in radians per unit of amount (CPU: `amount * 1.5`).
pub(crate) const TWIST_ANGLE_SCALE: f32 = 1.5;
/// Wave phase speed in radians per second (CPU: `time * 3`).
pub(crate) const WAVE_PHASE_RATE: f32 = 3.0;
/// Wave amplitude as a fraction of the patch height (CPU: `h * 0.05`).
pub(crate) const WAVE_AMPLITUDE_FRACTION: f32 = 0.05;
/// Blur radius in pixels per unit of amount (CPU: `amount * 6`).
pub(crate) const BLUR_RADIUS_SCALE: f32 = 6.0;
/// Maximum blur radius in pixels (same cap as the CPU box blur).
pub(crate) const MAX_BLUR_RADIUS: u32 = 24;
/// Maximum number of positive-side taps for the separable Gaussian blur
/// (the centre tap plus `half_taps` taps on each side, so at most 17 samples).
pub(crate) const MAX_BLUR_TAPS: u32 = 8;

/// Pixel-space bounds of one filtered layer: `x0, y0, width, height`.
pub(crate) type PixelRect = [u32; 4];

/// One spatial effect in the order it must be applied.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum GpuEffect {
    Blur { amount: f32 },
    Bloom { amount: f32 },
    Twist { amount: f32 },
    Wave { amount: f32 },
}

impl GpuEffect {
    pub(crate) fn name(self) -> &'static str {
        match self {
            GpuEffect::Blur { .. } => "blur",
            GpuEffect::Bloom { .. } => "bloom",
            GpuEffect::Twist { .. } => "twist",
            GpuEffect::Wave { .. } => "wave",
        }
    }
}

/// The spatial effects of a layer, in listed order, with unusable amounts
/// (non-finite or `<= 0`) skipped. `pulse`, `tint` and `shake` are handled by
/// the vertex path, so they are not included here.
pub(crate) fn spatial_effects(layer: &SceneLayer) -> Vec<GpuEffect> {
    let mut out = Vec::new();
    for spec in &layer.effect_specs {
        if !spec.amount.is_finite() || spec.amount <= 0.0 {
            continue;
        }
        let amount = spec.amount.clamp(0.0, MAX_EFFECT_AMOUNT);
        match spec.canonical() {
            Some("blur") => out.push(GpuEffect::Blur { amount }),
            Some("bloom") => out.push(GpuEffect::Bloom { amount }),
            Some("twist") => out.push(GpuEffect::Twist { amount }),
            Some("wave") => out.push(GpuEffect::Wave { amount }),
            _ => {}
        }
    }
    out
}

/// True when the layer needs the offscreen effect path in the GPU runner.
pub(crate) fn has_spatial_effects(layer: &SceneLayer) -> bool {
    !spatial_effects(layer).is_empty()
}

/// Blur radius in whole pixels for an effect amount, matching the CPU
/// reference: `round(|amount| * 6)` clamped to `0..=24`; non-finite is `0`.
pub(crate) fn blur_radius(amount: f32) -> u32 {
    if !amount.is_finite() {
        return 0;
    }
    let radius = (amount.abs() * BLUR_RADIUS_SCALE).round();
    if !radius.is_finite() || radius <= 0.0 {
        return 0;
    }
    (radius as u32).min(MAX_BLUR_RADIUS)
}

/// Separable Gaussian kernel for a blur radius.
///
/// Returns `(weights, half_taps, step)`:
/// * `weights[i]` is the weight for offset `±i * step` pixels (index 0 is the
///   centre tap); unused slots are `0`, and all weights sum to `1` counting
///   both sides of each non-zero tap (`weights[0] + 2 * sum(weights[1..])`).
/// * `half_taps` is the number of taps on each side (`min(radius, 8)`), `0`
///   when the radius is `0`.
/// * `step` is the distance between taps in pixels (`radius / half_taps`), so
///   a wide radius still reaches the full blur distance.
pub(crate) fn gaussian_kernel(radius: u32) -> ([f32; 9], u32, f32) {
    let mut weights = [0.0f32; 9];
    if radius == 0 {
        weights[0] = 1.0;
        return (weights, 0, 0.0);
    }
    let radius = radius.min(MAX_BLUR_RADIUS);
    let half = radius.min(MAX_BLUR_TAPS);
    let step = radius as f32 / half as f32;
    // Gaussian sigma: half the pixel radius (minimum 0.5 px).
    let sigma = (radius as f32 * 0.5).max(0.5);
    let denom = 2.0 * sigma * sigma;
    let mut sum = 0.0f32;
    for (i, slot) in weights.iter_mut().enumerate().take(half as usize + 1) {
        let offset = i as f32 * step;
        let w = (-(offset * offset) / denom).exp();
        *slot = w;
        sum += if i == 0 { w } else { 2.0 * w };
    }
    if sum.is_finite() && sum > 0.0 {
        for w in weights.iter_mut() {
            *w /= sum;
        }
    } else {
        weights = [0.0; 9];
        weights[0] = 1.0;
        return (weights, 0, 0.0);
    }
    (weights, half, step)
}

/// Bright-pass of the bloom effect on a premultiplied RGBA sample.
///
/// Mirrors the CPU reference: luminance uses Rec.601 weights
/// (`0.299, 0.587, 0.114`), the excess over [`BLOOM_THRESHOLD`] scales the
/// straight colour, and the result stays premultiplied so it can be blurred
/// and added on the GPU. Pixels at or below the threshold return zero.
pub(crate) fn bright_pass_premultiplied(rgba: [f32; 4]) -> [f32; 4] {
    let alpha = if rgba[3].is_finite() {
        rgba[3].clamp(0.0, 1.0)
    } else {
        0.0
    };
    if alpha <= 1e-6 {
        return [0.0; 4];
    }
    let straight = [
        if rgba[0].is_finite() { rgba[0] / alpha } else { 0.0 },
        if rgba[1].is_finite() { rgba[1] / alpha } else { 0.0 },
        if rgba[2].is_finite() { rgba[2] / alpha } else { 0.0 },
    ];
    let lum = (straight[0] * 0.299 + straight[1] * 0.587 + straight[2] * 0.114).max(0.0);
    let excess = (lum - BLOOM_THRESHOLD).max(0.0);
    if excess <= 0.0 {
        return [0.0; 4];
    }
    let scale = if lum > 1e-6 { excess / lum } else { 0.0 };
    [
        straight[0] * scale * alpha,
        straight[1] * scale * alpha,
        straight[2] * scale * alpha,
        alpha,
    ]
}

/// Twist parameters in patch pixel coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TwistParams {
    pub cx: f32,
    pub cy: f32,
    pub max_r: f32,
    pub max_angle: f32,
}

/// Twist parameters for a patch of `width` x `height` pixels. Mirrors the CPU
/// reference: centre at `((w - 1) / 2, (h - 1) / 2)`, radius to the farthest
/// corner, and `amount.clamp(0, 4) * 1.5` radians at the centre falling to
/// zero at the edge. Degenerate patches get `max_r = 1` (no visible twist).
pub(crate) fn twist_params(width: f32, height: f32, amount: f32) -> TwistParams {
    let w = if width.is_finite() && width > 0.0 { width } else { 0.0 };
    let h = if height.is_finite() && height > 0.0 { height } else { 0.0 };
    let cx = (w - 1.0) * 0.5;
    let cy = (h - 1.0) * 0.5;
    let max_r = (cx * cx + cy * cy).sqrt().max(1e-6);
    let max_angle = if amount.is_finite() {
        amount.clamp(0.0, MAX_EFFECT_AMOUNT) * TWIST_ANGLE_SCALE
    } else {
        0.0
    };
    TwistParams {
        cx,
        cy,
        max_r,
        max_angle,
    }
}

/// Inverse source pixel for the twist effect at output pixel `(x, y)`.
///
/// Returns `None` when the pixel is outside the twisted disc (`r >= 1` or a
/// degenerate patch) or the amount is zero; the caller then keeps the pixel
/// unchanged, exactly like the CPU reference. The rotation uses the same
/// `(-angle).sin_cos()` inverse mapping as `twist_patch`.
pub(crate) fn twist_uv(x: f32, y: f32, params: &TwistParams) -> Option<[f32; 2]> {
    if !params.max_angle.is_finite() || params.max_angle <= 0.0 {
        return None;
    }
    if !params.max_r.is_finite() || params.max_r <= 1e-6 {
        return None;
    }
    let dx = x - params.cx;
    let dy = y - params.cy;
    let r = (dx * dx + dy * dy).sqrt() / params.max_r;
    if !r.is_finite() || r >= 1.0 {
        return None;
    }
    let angle = params.max_angle * (1.0 - r);
    let (sin_a, cos_a) = (-angle).sin_cos();
    let sx = params.cx + dx * cos_a - dy * sin_a;
    let sy = params.cy + dx * sin_a + dy * cos_a;
    Some([sx, sy])
}

/// Wave parameters in patch pixel coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WaveParams {
    /// Vertical amplitude in pixels.
    pub amp: f32,
    /// Horizontal angular frequency in radians per pixel.
    pub freq: f32,
    /// Time phase in radians.
    pub phase: f32,
    /// Patch height in pixels.
    pub height: f32,
}

/// Wave parameters for a patch of `width` x `height` pixels at `time` seconds.
/// Mirrors the CPU reference: amplitude `amount * max(h * 0.05, 1)`, frequency
/// `TAU / max(w * 0.5, 1)`, phase `time * 3` (non-finite time is `0`).
pub(crate) fn wave_params(width: f32, height: f32, amount: f32, time: f32) -> WaveParams {
    let w = if width.is_finite() && width > 0.0 { width } else { 0.0 };
    let h = if height.is_finite() && height > 0.0 { height } else { 0.0 };
    let clamped = if amount.is_finite() {
        amount.clamp(0.0, MAX_EFFECT_AMOUNT)
    } else {
        0.0
    };
    let amp = clamped * (h * WAVE_AMPLITUDE_FRACTION).max(1.0);
    let freq = std::f32::consts::TAU / (w * 0.5).max(1.0);
    let phase = if time.is_finite() {
        time * WAVE_PHASE_RATE
    } else {
        0.0
    };
    WaveParams {
        amp,
        freq,
        phase,
        height: h,
    }
}

/// Inverse source pixel for the wave effect at output pixel `(x, y)`.
///
/// Returns `None` when the shifted row falls outside the patch (`sy < 0` or
/// `sy > h - 1`) or the amount is zero; the CPU reference makes such pixels
/// transparent. Otherwise returns `[x, sy]` with `sy` fractional.
pub(crate) fn wave_uv(x: f32, y: f32, params: &WaveParams) -> Option<[f32; 2]> {
    if !params.amp.is_finite() || params.amp <= 0.0 || params.height < 2.0 {
        return None;
    }
    if !params.freq.is_finite() || !params.phase.is_finite() {
        return None;
    }
    let offset = params.amp * (x * params.freq + params.phase).sin();
    if !offset.is_finite() {
        return None;
    }
    let sy = y + offset;
    if sy < 0.0 || sy > params.height - 1.0 {
        return None;
    }
    Some([x, sy])
}

/// Screen-space pixel bounds of a layer from its NDC positions.
///
/// `ndc_min`/`ndc_max` are the min/max NDC `x`/`y` of the layer's vertices
/// (NDC `y` points up). The result is `[x0, y0, width, height]` in whole
/// pixels, clamped to the output; `None` when the layer has no visible area.
pub(crate) fn pixel_bounds_from_ndc(
    ndc_min: [f32; 2],
    ndc_max: [f32; 2],
    out_w: u32,
    out_h: u32,
) -> Option<PixelRect> {
    if out_w == 0 || out_h == 0 {
        return None;
    }
    if !ndc_min[0].is_finite()
        || !ndc_min[1].is_finite()
        || !ndc_max[0].is_finite()
        || !ndc_max[1].is_finite()
    {
        return None;
    }
    let w = out_w as f32;
    let h = out_h as f32;
    let x0 = ((ndc_min[0] * 0.5 + 0.5) * w).floor().clamp(0.0, w);
    let x1 = ((ndc_max[0] * 0.5 + 0.5) * w).ceil().clamp(0.0, w);
    // NDC y is up, screen y is down.
    let y0 = ((0.5 - ndc_max[1] * 0.5) * h).floor().clamp(0.0, h);
    let y1 = ((0.5 - ndc_min[1] * 0.5) * h).ceil().clamp(0.0, h);
    let bw = x1 - x0;
    let bh = y1 - y0;
    if bw <= 0.0 || bh <= 0.0 {
        return None;
    }
    Some([x0 as u32, y0 as u32, bw as u32, bh as u32])
}

/// Per-pass uniform block shared by every effect shader.
///
/// WGSL layout (`EffectUniform`):
/// `rect_px: vec4<f32>` (x0, y0, width, height in pixels),
/// `tex_size: vec4<f32>` (target width, height, 0, 0),
/// `params: vec4<f32>` (per-effect values, see the shader constants),
/// `weights: array<vec4<f32>, 3>` (rounded-up blur kernel weights).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct EffectUniform {
    pub rect_px: [f32; 4],
    pub tex_size: [f32; 4],
    pub params: [f32; 4],
    pub weights: [[f32; 4]; 3],
}

impl EffectUniform {
    fn base(rect: PixelRect, tex_size: [u32; 2]) -> Self {
        Self {
            rect_px: [rect[0] as f32, rect[1] as f32, rect[2] as f32, rect[3] as f32],
            tex_size: [tex_size[0] as f32, tex_size[1] as f32, 0.0, 0.0],
            params: [0.0; 4],
            weights: [[0.0; 4]; 3],
        }
    }

    fn with_kernel(mut self, weights: [f32; 9]) -> Self {
        self.weights = [
            [weights[0], weights[1], weights[2], weights[3]],
            [weights[4], weights[5], weights[6], weights[7]],
            [weights[8], 0.0, 0.0, 0.0],
        ];
        self
    }
}

/// Uniform for the final composite pass (only the bounding box and target size
/// are used; pixels outside the box return zero).
pub(crate) fn composite_uniform(rect: PixelRect, tex_size: [u32; 2]) -> EffectUniform {
    EffectUniform::base(rect, tex_size)
}

/// Uniform for the bright-pass shader: `params.x = threshold`.
pub(crate) fn bright_uniform(rect: PixelRect, tex_size: [u32; 2]) -> EffectUniform {
    let mut u = EffectUniform::base(rect, tex_size);
    u.params = [BLOOM_THRESHOLD, 0.0, 0.0, 0.0];
    u
}

/// Uniform for one direction of the separable blur shader:
/// `params = (dir_x * step, dir_y * step, radius, half_taps)`.
pub(crate) fn blur_uniform(
    rect: PixelRect,
    tex_size: [u32; 2],
    radius: u32,
    dir: [f32; 2],
) -> EffectUniform {
    let (weights, half, step) = gaussian_kernel(radius);
    let mut u = EffectUniform::base(rect, tex_size).with_kernel(weights);
    u.params = [dir[0] * step, dir[1] * step, radius as f32, half as f32];
    u
}

/// Uniform for the bloom add pass: `params.x = strength` (clamped 0..=4).
pub(crate) fn bloom_add_uniform(
    rect: PixelRect,
    tex_size: [u32; 2],
    amount: f32,
) -> EffectUniform {
    let mut u = EffectUniform::base(rect, tex_size);
    let strength = if amount.is_finite() {
        amount.clamp(0.0, MAX_EFFECT_AMOUNT)
    } else {
        0.0
    };
    u.params = [strength, 0.0, 0.0, 0.0];
    u
}

/// Uniform for the twist shader on a `rect`-sized patch:
/// `params = (cx, cy, max_r, max_angle)`.
pub(crate) fn twist_uniform(rect: PixelRect, tex_size: [u32; 2], amount: f32) -> EffectUniform {
    let p = twist_params(rect[2] as f32, rect[3] as f32, amount);
    let mut u = EffectUniform::base(rect, tex_size);
    u.params = [p.cx, p.cy, p.max_r, p.max_angle];
    u
}

/// Uniform for the wave shader on a `rect`-sized patch at `time` seconds:
/// `params = (amp, freq, phase, 0)`.
pub(crate) fn wave_uniform(
    rect: PixelRect,
    tex_size: [u32; 2],
    amount: f32,
    time: f32,
) -> EffectUniform {
    let p = wave_params(rect[2] as f32, rect[3] as f32, amount, time);
    let mut u = EffectUniform::base(rect, tex_size);
    u.params = [p.amp, p.freq, p.phase, 0.0];
    u
}

// --- WGSL sources -----------------------------------------------------------

/// Vertex shader shared by every full-screen effect pass.
pub(crate) const EFFECT_VS: &str = r#"
struct FxVsOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@location(0) position: vec3<f32>, @location(1) uv: vec2<f32>) -> FxVsOut {
    var out: FxVsOut;
    out.clip_position = vec4<f32>(position, 1.0);
    out.uv = uv;
    return out;
}
"#;

/// Bloom bright-pass: premultiplied input, straight-colour luminance, excess
/// over the threshold scaled and kept premultiplied.
pub(crate) const BRIGHT_FS: &str = r#"
struct FxVsOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

struct EffectUniform {
    rect_px: vec4<f32>,
    tex_size: vec4<f32>,
    params: vec4<f32>,
    weights: array<vec4<f32>, 3>,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var src_sampler: sampler;
@group(0) @binding(2) var<uniform> fx: EffectUniform;

@fragment
fn fs_main(in: FxVsOut) -> @location(0) vec4<f32> {
    let c = textureSample(src_tex, src_sampler, in.uv);
    let a = clamp(c.a, 0.0, 1.0);
    if (a <= 0.0001) {
        return vec4<f32>(0.0);
    }
    let straight = c.rgb / a;
    let lum = max(0.299 * straight.r + 0.587 * straight.g + 0.114 * straight.b, 0.0);
    let excess = max(lum - fx.params.x, 0.0);
    if (excess <= 0.0) {
        return vec4<f32>(0.0);
    }
    let scale = select(0.0, excess / lum, lum > 0.000001);
    return vec4<f32>(straight * scale * a, a);
}
"#;

/// Separable Gaussian blur: one direction per pass, clamped to the layer's
/// bounding box like the CPU box blur.
pub(crate) const BLUR_FS: &str = r#"
struct FxVsOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

struct EffectUniform {
    rect_px: vec4<f32>,
    tex_size: vec4<f32>,
    params: vec4<f32>,
    weights: array<vec4<f32>, 3>,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var src_sampler: sampler;
@group(0) @binding(2) var<uniform> fx: EffectUniform;

@fragment
fn fs_main(in: FxVsOut) -> @location(0) vec4<f32> {
    let size = fx.tex_size.xy;
    let lo = fx.rect_px.xy + vec2<f32>(0.5, 0.5);
    let hi = max(lo, fx.rect_px.xy + fx.rect_px.zw - vec2<f32>(0.5, 0.5));
    let base = in.uv * size;
    let dir = fx.params.xy;
    let half = i32(fx.params.w);
    var acc = textureSample(src_tex, src_sampler, clamp(base, lo, hi) / size) * fx.weights[0].x;
    var i: i32 = 1;
    loop {
        if (i > half) {
            break;
        }
        let fi = f32(i);
        let wv = fx.weights[i / 4];
        let w = wv[i % 4];
        let p = textureSample(src_tex, src_sampler, clamp(base + dir * fi, lo, hi) / size);
        let n = textureSample(src_tex, src_sampler, clamp(base - dir * fi, lo, hi) / size);
        acc = acc + (p + n) * w;
        i = i + 1;
    }
    return acc;
}
"#;

/// Bloom add: `src + glow * strength`, alpha widened by the glow coverage.
pub(crate) const BLOOM_ADD_FS: &str = r#"
struct FxVsOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

struct EffectUniform {
    rect_px: vec4<f32>,
    tex_size: vec4<f32>,
    params: vec4<f32>,
    weights: array<vec4<f32>, 3>,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var src_sampler: sampler;
@group(0) @binding(2) var<uniform> fx: EffectUniform;
@group(0) @binding(3) var glow_tex: texture_2d<f32>;
@group(0) @binding(4) var glow_sampler: sampler;

@fragment
fn fs_main(in: FxVsOut) -> @location(0) vec4<f32> {
    let c = textureSample(src_tex, src_sampler, in.uv);
    let g = textureSample(glow_tex, glow_sampler, in.uv);
    let s = fx.params.x;
    let rgb = c.rgb + g.rgb * s;
    let a = clamp(c.a + g.a * s, 0.0, 1.0);
    return vec4<f32>(rgb, a);
}
"#;

/// Twist/swirl: inverse rotation around the patch centre, strongest at the
/// centre and zero at the patch radius; pixels at `r >= 1` are unchanged.
pub(crate) const TWIST_FS: &str = r#"
struct FxVsOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

struct EffectUniform {
    rect_px: vec4<f32>,
    tex_size: vec4<f32>,
    params: vec4<f32>,
    weights: array<vec4<f32>, 3>,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var src_sampler: sampler;
@group(0) @binding(2) var<uniform> fx: EffectUniform;

@fragment
fn fs_main(in: FxVsOut) -> @location(0) vec4<f32> {
    let size = fx.tex_size.xy;
    let pix = floor(in.uv * size);
    let local = pix - fx.rect_px.xy;
    let dx = local.x - fx.params.x;
    let dy = local.y - fx.params.y;
    let max_r = max(fx.params.z, 0.000001);
    let r = sqrt(dx * dx + dy * dy) / max_r;
    if (r >= 1.0) {
        return textureSample(src_tex, src_sampler, in.uv);
    }
    let angle = fx.params.w * (1.0 - r);
    let s = sin(-angle);
    let c = cos(-angle);
    let sx = fx.params.x + dx * c - dy * s;
    let sy = fx.params.y + dx * s + dy * c;
    let lo = fx.rect_px.xy + vec2<f32>(0.5, 0.5);
    let hi = max(lo, fx.rect_px.xy + fx.rect_px.zw - vec2<f32>(0.5, 0.5));
    let src_px = vec2<f32>(sx, sy) + fx.rect_px.xy + vec2<f32>(0.5, 0.5);
    let uv_src = clamp(src_px, lo, hi) / size;
    return textureSample(src_tex, src_sampler, uv_src);
}
"#;

/// Wave/water: rows shift vertically by a travelling sine wave; shifted rows
/// beyond the patch bounds become transparent.
pub(crate) const WAVE_FS: &str = r#"
struct FxVsOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

struct EffectUniform {
    rect_px: vec4<f32>,
    tex_size: vec4<f32>,
    params: vec4<f32>,
    weights: array<vec4<f32>, 3>,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var src_sampler: sampler;
@group(0) @binding(2) var<uniform> fx: EffectUniform;

@fragment
fn fs_main(in: FxVsOut) -> @location(0) vec4<f32> {
    let size = fx.tex_size.xy;
    let pix = floor(in.uv * size);
    let local = pix - fx.rect_px.xy;
    let h = fx.rect_px.w;
    let offset = fx.params.x * sin(local.x * fx.params.y + fx.params.z);
    let sy = local.y + offset;
    if (sy < 0.0 || sy > h - 1.0) {
        return vec4<f32>(0.0);
    }
    let lo = fx.rect_px.xy + vec2<f32>(0.5, 0.5);
    let hi = max(lo, fx.rect_px.xy + fx.rect_px.zw - vec2<f32>(0.5, 0.5));
    let src_px = vec2<f32>(fx.rect_px.x + local.x + 0.5, fx.rect_px.y + sy + 0.5);
    let uv_src = clamp(src_px, lo, hi) / size;
    return textureSample(src_tex, src_sampler, uv_src);
}
"#;

/// Composite pass: samples the finished premultiplied layer and returns zero
/// outside the layer's bounding box (the pipeline uses premultiplied-alpha
/// blending over the scene surface).
pub(crate) const COMPOSITE_FS: &str = r#"
struct FxVsOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

struct EffectUniform {
    rect_px: vec4<f32>,
    tex_size: vec4<f32>,
    params: vec4<f32>,
    weights: array<vec4<f32>, 3>,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var src_sampler: sampler;
@group(0) @binding(2) var<uniform> fx: EffectUniform;

@fragment
fn fs_main(in: FxVsOut) -> @location(0) vec4<f32> {
    let pix = in.uv * fx.tex_size.xy;
    if (pix.x < fx.rect_px.x || pix.y < fx.rect_px.y
        || pix.x >= fx.rect_px.x + fx.rect_px.z || pix.y >= fx.rect_px.y + fx.rect_px.w) {
        return vec4<f32>(0.0);
    }
    return textureSample(src_tex, src_sampler, in.uv);
}
"#;

/// Every effect fragment shader with a label, for the shader-compile test.
pub(crate) fn fragment_shader_sources() -> Vec<(&'static str, &'static str)> {
    vec![
        ("bright", BRIGHT_FS),
        ("blur", BLUR_FS),
        ("bloom_add", BLOOM_ADD_FS),
        ("twist", TWIST_FS),
        ("wave", WAVE_FS),
        ("composite", COMPOSITE_FS),
    ]
}

/// All effect WGSL modules (the shared vertex shader plus each fragment
/// shader) paired with labels, for the headless compile proof.
pub(crate) fn shader_sources() -> Vec<(&'static str, &'static str)> {
    let mut out = vec![("effect_vs", EFFECT_VS)];
    out.extend(fragment_shader_sources());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SceneLayer;

    fn layer_with(effects: &[(&str, f32)]) -> SceneLayer {
        let doc = crate::model::SceneDocument::from_json_str(
            r#"{"general":{"orthogonalprojection":{"width":100,"height":100}},"objects":[{"name":"a","image":"a.png","origin":"50 50 0"}]}"#,
        )
        .unwrap();
        let mut layer = doc.layers[0].clone();
        layer.effect_specs = effects
            .iter()
            .map(|(name, amount)| crate::model::EffectSpec {
                name: (*name).to_string(),
                amount: *amount,
                color: None,
            })
            .collect();
        layer
    }

    #[test]
    fn blur_radius_matches_cpu_reference() {
        assert_eq!(blur_radius(0.0), 0);
        assert_eq!(blur_radius(1.0), 6);
        assert_eq!(blur_radius(0.5), 3);
        assert_eq!(blur_radius(0.01), 0);
        assert_eq!(blur_radius(-1.0), 6, "negative amounts use the magnitude");
        assert_eq!(blur_radius(4.0), 24);
        assert_eq!(blur_radius(99.0), MAX_BLUR_RADIUS);
        assert_eq!(blur_radius(f32::NAN), 0);
        assert_eq!(blur_radius(f32::INFINITY), 0);
    }

    #[test]
    fn gaussian_kernel_is_normalised_symmetric_and_bounded() {
        let (w, half, step) = gaussian_kernel(0);
        assert_eq!((w[0], half, step), (1.0, 0, 0.0));
        assert!(w[1..].iter().all(|v| *v == 0.0));

        for radius in 1..=MAX_BLUR_RADIUS {
            let (w, half, step) = gaussian_kernel(radius);
            assert!((1..=MAX_BLUR_TAPS).contains(&half), "radius {radius}");
            assert!(step >= 1.0 && step <= radius as f32, "step {step} for {radius}");
            let total = w[0] + 2.0 * w[1..=half as usize].iter().sum::<f32>();
            assert!((total - 1.0).abs() < 1e-5, "radius {radius} sums to {total}");
            assert!(w[0] > 0.0);
            // Weights decrease away from the centre and unused taps stay zero.
            for i in 1..=half as usize {
                assert!(w[i] <= w[i - 1] + 1e-6, "radius {radius} tap {i}");
                assert!(w[i] > 0.0);
            }
            assert!(w[half as usize + 1..].iter().all(|v| *v == 0.0));
        }
        // A wide radius keeps the full reach by widening the tap step.
        let (_, half, step) = gaussian_kernel(24);
        assert_eq!(half, MAX_BLUR_TAPS);
        assert!((half as f32 * step - 24.0).abs() < 1e-4);
        assert_eq!(gaussian_kernel(1000), gaussian_kernel(MAX_BLUR_RADIUS));
    }

    #[test]
    fn bright_pass_uses_luma_threshold_and_stays_premultiplied() {
        // Below threshold: nothing glows.
        assert_eq!(bright_pass_premultiplied([0.3, 0.3, 0.3, 1.0]), [0.0; 4]);
        // Fully transparent pixels never glow.
        assert_eq!(bright_pass_premultiplied([2.0, 2.0, 2.0, 0.0]), [0.0; 4]);
        // White opaque: lum 1.0, excess 0.4, scale 0.4.
        let glow = bright_pass_premultiplied([1.0, 1.0, 1.0, 1.0]);
        assert!((glow[0] - 0.4).abs() < 1e-6);
        assert_eq!(glow[3], 1.0);
        // Orange (lum 0.299*2 + 0.587*0.5 + 0.114*0.1 = 0.9046): excess/lum
        // scales every channel equally (hue preserved).
        let orange = bright_pass_premultiplied([1.0, 0.5, 0.1, 1.0]);
        let lum = 0.299 + 0.587 * 0.5 + 0.114 * 0.1;
        let scale = (lum - BLOOM_THRESHOLD) / lum;
        assert!((orange[0] - scale).abs() < 1e-6);
        assert!((orange[1] - 0.5 * scale).abs() < 1e-6);
        assert!((orange[2] - 0.1 * scale).abs() < 1e-6);
        // Half-transparent white: straight luminance is 1.0, premultiplied
        // glow is scaled by alpha, coverage keeps the alpha.
        let half = bright_pass_premultiplied([0.5, 0.5, 0.5, 0.5]);
        assert!((half[0] - 0.2).abs() < 1e-6);
        assert!((half[3] - 0.5).abs() < 1e-6);
        // Non-finite input never produces NaN.
        let weird = bright_pass_premultiplied([f32::NAN, 1.0, 1.0, 1.0]);
        assert!(weird.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn twist_math_matches_cpu_reference() {
        // 17x17 patch: centre at (8, 8), max_r = sqrt(8^2 + 8^2).
        let params = twist_params(17.0, 17.0, 1.0);
        assert_eq!((params.cx, params.cy), (8.0, 8.0));
        assert!((params.max_r - (128.0f32).sqrt()).abs() < 1e-5);
        assert!((params.max_angle - 1.5).abs() < 1e-6);

        // Centre maps to itself regardless of the angle.
        let c = twist_uv(8.0, 8.0, &params).unwrap();
        assert!((c[0] - 8.0).abs() < 1e-5 && (c[1] - 8.0).abs() < 1e-5);
        // Corners are at r >= 1 so they stay unchanged.
        assert_eq!(twist_uv(0.0, 0.0, &params), None);
        assert_eq!(twist_uv(16.0, 16.0, &params), None);
        // A point on the horizontal axis to the right of centre rotates
        // according to the inverse of the CW rotation: sx = cx + dx*cos(-a),
        // sy = cy + dx*sin(-a).
        let (x, y) = (12.0, 8.0);
        let dx = x - 8.0;
        let r = dx / params.max_r;
        let angle = params.max_angle * (1.0 - r);
        let (sin_a, cos_a) = (-angle).sin_cos();
        let out = twist_uv(x, y, &params).unwrap();
        assert!((out[0] - (8.0 + dx * cos_a)).abs() < 1e-5);
        assert!((out[1] - (8.0 + dx * sin_a)).abs() < 1e-5);
        // The outer ring is untouched and at the exact radius boundary r == 1
        // no rotation happens.
        assert_eq!(twist_uv(8.0 + params.max_r, 8.0, &params), None);
        // Zero amount is a no-op; amounts clamp to 4.
        let zero = twist_params(17.0, 17.0, 0.0);
        assert_eq!(twist_uv(12.0, 8.0, &zero), None);
        let maxed = twist_params(17.0, 17.0, 99.0);
        assert!((maxed.max_angle - 6.0).abs() < 1e-5);
        let nan = twist_params(17.0, 17.0, f32::NAN);
        assert_eq!(nan.max_angle, 0.0);
        assert_eq!(twist_uv(12.0, 8.0, &nan), None);
    }

    #[test]
    fn wave_math_matches_cpu_reference() {
        let p = wave_params(16.0, 16.0, 1.0, 0.0);
        // h * 0.05 = 0.8, so the CPU's minimum amplitude of 1 px applies.
        assert!((p.amp - 1.0).abs() < 1e-6);
        assert!((p.freq - std::f32::consts::TAU / 8.0).abs() < 1e-6);
        assert_eq!(p.phase, 0.0);
        assert_eq!(p.height, 16.0);

        // At x = 0 the offset is zero, so the row is unchanged.
        let same = wave_uv(0.0, 5.0, &p).unwrap();
        assert!((same[0] - 0.0).abs() < 1e-6 && (same[1] - 5.0).abs() < 1e-6);
        // x = 2: freq * 2 = TAU / 4 -> sin = 1 -> sy = y + amp.
        let shifted = wave_uv(2.0, 5.0, &p).unwrap();
        assert!((shifted[1] - (5.0 + p.amp)).abs() < 1e-4);
        // The same column shifted down by amp stays in bounds; near the bottom
        // edge it leaves the patch and becomes transparent.
        assert_eq!(wave_uv(2.0, 15.9, &p), None);
        // x = 6 -> sin = -1 -> sy = y - amp; a top row leaves the patch.
        assert_eq!(wave_uv(6.0, 0.1, &p), None);
        // Time advances the phase by 3 rad/s.
        let t1 = wave_params(16.0, 16.0, 1.0, 1.0);
        assert!((t1.phase - 3.0).abs() < 1e-6);
        assert_ne!(wave_uv(4.0, 5.0, &p), wave_uv(4.0, 5.0, &t1));
        // Deterministic for the same inputs.
        assert_eq!(wave_uv(4.0, 5.0, &p), wave_uv(4.0, 5.0, &p));
        // Amount clamps to 4 and zero amount is a no-op.
        let maxed = wave_params(16.0, 16.0, 99.0, 0.0);
        assert!((maxed.amp - 4.0).abs() < 1e-5);
        // A tall patch scales the amplitude with its height.
        assert!((wave_params(16.0, 400.0, 1.0, 0.0).amp - 20.0).abs() < 1e-5);
        let zero = wave_params(16.0, 16.0, 0.0, 2.0);
        assert_eq!(wave_uv(4.0, 5.0, &zero), None);
        // Non-finite time falls back to phase 0; degenerate patches are safe.
        assert_eq!(wave_params(16.0, 16.0, 1.0, f32::NAN).phase, 0.0);
        assert_eq!(wave_uv(4.0, 5.0, &wave_params(0.0, 1.0, 1.0, 0.0)), None);
        // Small patches use the minimum amplitude (1 px) and min frequency.
        let tiny = wave_params(1.0, 1.0, 0.5, 0.0);
        assert!((tiny.amp - 0.5).abs() < 1e-6);
        assert!((tiny.freq - std::f32::consts::TAU).abs() < 1e-6);
    }

    #[test]
    fn spatial_effect_chain_keeps_order_and_skips_vertex_and_zero_effects() {
        let layer = layer_with(&[
            ("tint", 1.0),
            ("bloom", 1.5),
            ("pulse", 1.0),
            ("blur", 0.5),
            ("wave", 0.0),
            ("twist", 2.0),
            ("shake", 1.0),
            ("water_wave", 0.25),
            ("bloom", f32::NAN),
            ("bloom", -1.0),
        ]);
        let effects = spatial_effects(&layer);
        assert_eq!(
            effects,
            vec![
                GpuEffect::Bloom { amount: 1.5 },
                GpuEffect::Blur { amount: 0.5 },
                GpuEffect::Twist { amount: 2.0 },
                GpuEffect::Wave { amount: 0.25 },
            ]
        );
        assert_eq!(effects[0].name(), "bloom");
        assert!(has_spatial_effects(&layer));
        // Amounts clamp to 4.
        let clamped = spatial_effects(&layer_with(&[("blur", 99.0)]));
        assert_eq!(clamped, vec![GpuEffect::Blur { amount: 4.0 }]);
        // Only vertex effects: no offscreen path needed.
        let vertex_only = layer_with(&[("pulse", 1.0), ("tint", 0.5), ("shake", 1.0)]);
        assert!(spatial_effects(&vertex_only).is_empty());
        assert!(!has_spatial_effects(&vertex_only));
    }

    #[test]
    fn pixel_bounds_cover_the_transformed_layer_and_clamp_to_output() {
        // Full-screen quad: -1..1 NDC -> the whole 100x50 output.
        let full = pixel_bounds_from_ndc([-1.0, -1.0], [1.0, 1.0], 100, 50).unwrap();
        assert_eq!(full, [0, 0, 100, 50]);
        // A centred half-size quad in NDC (-0.5..0.5) -> middle 50 px wide;
        // its edges fall at half pixels, so floor/ceil covers 26 rows
        // (12.5..37.5), the same rule the CPU patch bounds use.
        let mid = pixel_bounds_from_ndc([-0.5, -0.5], [0.5, 0.5], 100, 50).unwrap();
        assert_eq!(mid, [25, 12, 50, 26]);
        // NDC y points up: a quad near the top of the screen has a small y.
        let top = pixel_bounds_from_ndc([-0.5, 0.5], [0.5, 0.9], 100, 50).unwrap();
        assert_eq!(top[0], 25);
        assert!(top[1] <= 6, "top band starts near y=0, got {}", top[1]);
        // Off-screen and degenerate quads produce no bounds.
        assert_eq!(pixel_bounds_from_ndc([2.0, 2.0], [3.0, 3.0], 100, 50), None);
        assert_eq!(pixel_bounds_from_ndc([0.0, 0.0], [0.0, 0.0], 100, 50), None);
        assert_eq!(pixel_bounds_from_ndc([f32::NAN, 0.0], [1.0, 1.0], 100, 50), None);
        assert_eq!(pixel_bounds_from_ndc([-1.0, -1.0], [1.0, 1.0], 0, 50), None);
        // Partially off-screen layers are clipped to the output.
        let clipped = pixel_bounds_from_ndc([-2.0, -2.0], [0.0, 0.0], 100, 50).unwrap();
        assert_eq!(clipped, [0, 25, 50, 25]);
    }

    #[test]
    fn uniforms_pack_rect_texture_size_params_and_kernel() {
        let rect = [10, 20, 30, 40];
        let size = [100, 50];
        let composite = composite_uniform(rect, size);
        assert_eq!(composite.rect_px, [10.0, 20.0, 30.0, 40.0]);
        assert_eq!(composite.params, [0.0; 4]);
        let bright = bright_uniform(rect, size);
        assert_eq!(bright.rect_px, [10.0, 20.0, 30.0, 40.0]);
        assert_eq!(bright.tex_size, [100.0, 50.0, 0.0, 0.0]);
        assert_eq!(bright.params[0], BLOOM_THRESHOLD);

        let h = blur_uniform(rect, size, 6, [1.0, 0.0]);
        let v = blur_uniform(rect, size, 6, [0.0, 1.0]);
        let (weights, half, step) = gaussian_kernel(6);
        assert_eq!(h.params[3], half as f32);
        assert!((h.params[0] - step).abs() < 1e-6);
        assert_eq!(h.params[1], 0.0);
        assert_eq!(v.params[0], 0.0);
        assert!((v.params[1] - step).abs() < 1e-6);
        assert_eq!(h.params[2], 6.0);
        // Weights are packed into the 3 vec4 slots in order.
        assert_eq!(h.weights[0], [weights[0], weights[1], weights[2], weights[3]]);
        assert_eq!(h.weights[1], [weights[4], weights[5], weights[6], weights[7]]);
        assert_eq!(h.weights[2], [weights[8], 0.0, 0.0, 0.0]);
        // Stored weights are single-sided: w0 + 2 * sum(side taps) == 1.
        let flat: Vec<f32> = h.weights.iter().flatten().copied().collect();
        let total = flat[0] + 2.0 * flat[1..=half as usize].iter().sum::<f32>();
        assert!((total - 1.0).abs() < 1e-5, "total {total}");
        assert!(flat[half as usize + 1..].iter().all(|v| *v == 0.0));
        // The packed struct has the WGSL layout size (96 bytes).
        assert_eq!(std::mem::size_of::<EffectUniform>(), 96);
        assert_eq!(std::mem::align_of::<EffectUniform>(), 4);

        let add = bloom_add_uniform(rect, size, 9.0);
        assert_eq!(add.params[0], 4.0);
        assert_eq!(bloom_add_uniform(rect, size, f32::NAN).params[0], 0.0);

        let twist = twist_uniform(rect, size, 1.0);
        let tp = twist_params(30.0, 40.0, 1.0);
        assert_eq!(twist.params, [tp.cx, tp.cy, tp.max_r, tp.max_angle]);
        let wave = wave_uniform(rect, size, 1.0, 2.0);
        let wp = wave_params(30.0, 40.0, 1.0, 2.0);
        assert_eq!(wave.params, [wp.amp, wp.freq, wp.phase, 0.0]);
    }

    #[test]
    fn shader_sources_cover_every_effect_pass() {
        let sources = shader_sources();
        assert_eq!(sources.len(), 7);
        for (label, src) in &sources {
            assert!(src.contains("fn vs_main") || src.contains("fn fs_main"), "{label}");
            assert!(src.contains("@fragment") || label == &"effect_vs", "{label}");
        }
        let names: Vec<&str> = sources.iter().map(|(name, _)| *name).collect();
        for expected in ["effect_vs", "bright", "blur", "bloom_add", "twist", "wave", "composite"] {
            assert!(names.contains(&expected), "missing {expected}");
        }
    }
}
