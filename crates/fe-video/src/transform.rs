//! Pure UV math shared by the wgpu presenter: fit modes, alignment, the span
//! source rectangle and brightness. Everything here is tested on all platforms.

use fe_core::Fit;

/// How the fragment shader treats samples outside the selected source rect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UvMode {
    /// Clamp to the source rect (cover / fill).
    Clamp,
    /// Draw black outside the source rect (contain, letterbox).
    Black,
    /// Repeat the source rect across the viewport (tile).
    Repeat,
}

/// Parameters written to the presenter's uniform buffer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UvTransform {
    /// Viewport UV multiplier, in source-rect local space.
    pub scale: [f32; 2],
    /// Viewport UV offset, in source-rect local space (tile phase in mode
    /// [`UvMode::Repeat`]).
    pub offset: [f32; 2],
    /// Source rectangle inside the texture: `[u0, v0, width, height]`.
    pub rect: [f32; 4],
    pub mode: UvMode,
}

impl UvTransform {
    fn identity() -> Self {
        Self {
            scale: [1.0, 1.0],
            offset: [0.0, 0.0],
            rect: [0.0, 0.0, 1.0, 1.0],
            mode: UvMode::Clamp,
        }
    }
}

fn clamp_unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// Turns the `PlaybackControl::source_rect` `[u0, v0, u1, v1]` form into
/// `[u0, v0, w, h]`, clamped and ordered. An empty or invalid rectangle falls
/// back to the whole frame.
pub fn normalize_source_rect(rect: [f32; 4]) -> [f32; 4] {
    if rect.iter().any(|v| !v.is_finite()) {
        return [0.0, 0.0, 1.0, 1.0];
    }
    let (mut u0, mut u1) = (rect[0].clamp(0.0, 1.0), rect[2].clamp(0.0, 1.0));
    if u0 > u1 {
        std::mem::swap(&mut u0, &mut u1);
    }
    let (mut v0, mut v1) = (rect[1].clamp(0.0, 1.0), rect[3].clamp(0.0, 1.0));
    if v0 > v1 {
        std::mem::swap(&mut v0, &mut v1);
    }
    let w = u1 - u0;
    let h = v1 - v0;
    if w < 1e-4 || h < 1e-4 {
        [0.0, 0.0, 1.0, 1.0]
    } else {
        [u0, v0, w, h]
    }
}

/// Tile start phase in `0..1` so the partly visible tile is shared evenly
/// around the viewport edge: `-1` starts at the edge, `0` centres, `1` ends
/// flush with the far edge.
fn tile_phase(repeats: f32, align: f32) -> f32 {
    let frac = repeats - repeats.floor();
    if frac <= 1e-5 {
        0.0
    } else {
        let value = 1.0 - frac * (1.0 + align) * 0.5;
        value - value.floor()
    }
}

/// Computes the presenter UV transform for a `image_size` x `target_size`
/// surface.
///
/// `source_rect` is `[u0, v0, u1, v1]` (the slice of the frame to show, used
/// by span mode); `align_x` / `align_y` bias the fit inside the leftover space
/// (`-1` = left/top, `0` = centred, `1` = right/bottom).
pub fn uv_transform(
    image_size: (u32, u32),
    target_size: (u32, u32),
    fit: Fit,
    align_x: f32,
    align_y: f32,
    source_rect: [f32; 4],
) -> UvTransform {
    let rect = normalize_source_rect(source_rect);
    let (iw, ih) = image_size;
    let (tw, th) = target_size;
    if iw == 0 || ih == 0 || tw == 0 || th == 0 {
        return UvTransform {
            rect,
            ..UvTransform::identity()
        };
    }
    let ax = clamp_unit(align_x);
    let ay = clamp_unit(align_y);
    let src_w = iw as f32 * rect[2];
    let src_h = ih as f32 * rect[3];
    if src_w <= 0.0 || src_h <= 0.0 {
        return UvTransform::identity();
    }
    let src_aspect = src_w / src_h;
    let target_aspect = tw as f32 / th as f32;

    match fit {
        Fit::Cover => {
            if target_aspect > src_aspect {
                // Target wider: crop top and bottom.
                let visible = (src_aspect / target_aspect).clamp(0.0, 1.0);
                UvTransform {
                    scale: [1.0, visible],
                    offset: [0.0, (1.0 + ay) * (1.0 - visible) * 0.5],
                    rect,
                    mode: UvMode::Clamp,
                }
            } else {
                // Target taller: crop left and right.
                let visible = (target_aspect / src_aspect).clamp(0.0, 1.0);
                UvTransform {
                    scale: [visible, 1.0],
                    offset: [(1.0 + ax) * (1.0 - visible) * 0.5, 0.0],
                    rect,
                    mode: UvMode::Clamp,
                }
            }
        }
        Fit::Fill => UvTransform {
            scale: [1.0, 1.0],
            offset: [0.0, 0.0],
            rect,
            mode: UvMode::Clamp,
        },
        Fit::Contain => {
            // Fraction of the viewport the whole frame covers.
            let (wf, hf) = if target_aspect > src_aspect {
                (src_aspect / target_aspect, 1.0)
            } else {
                (1.0, target_aspect / src_aspect)
            };
            let wf = wf.clamp(1e-4, 1.0);
            let hf = hf.clamp(1e-4, 1.0);
            let left = (1.0 - wf) * (1.0 + ax) * 0.5;
            let top = (1.0 - hf) * (1.0 + ay) * 0.5;
            UvTransform {
                scale: [1.0 / wf, 1.0 / hf],
                offset: [-left / wf, -top / hf],
                rect,
                mode: UvMode::Black,
            }
        }
        Fit::Tile => {
            // One tile is the source rect at its native pixel size.
            let repeats_x = (tw as f32 / src_w).max(1e-3);
            let repeats_y = (th as f32 / src_h).max(1e-3);
            UvTransform {
                scale: [repeats_x, repeats_y],
                offset: [tile_phase(repeats_x, ax), tile_phase(repeats_y, ay)],
                rect,
                mode: UvMode::Repeat,
            }
        }
    }
}

/// Applies a brightness multiplier to RGBA8 pixels (CPU path, used for image
/// frames and tests). Non-finite or negative multipliers act as `0.0`.
pub fn apply_brightness(rgba: &mut [u8], brightness: f32) {
    let b = if brightness.is_finite() {
        brightness.clamp(0.0, 4.0)
    } else {
        0.0
    };
    if (b - 1.0).abs() < 1e-6 {
        return;
    }
    for px in rgba.chunks_exact_mut(4) {
        for c in &mut px[..3] {
            *c = ((*c as f32) * b).round().clamp(0.0, 255.0) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn cover_matches_the_original_centred_math() {
        let uv = uv_transform((1000, 1000), (1600, 900), Fit::Cover, 0.0, 0.0, [0.0, 0.0, 1.0, 1.0]);
        assert!(approx(uv.scale[0], 1.0) && approx(uv.scale[1], 0.5625));
        assert!(approx(uv.offset[0], 0.0) && approx(uv.offset[1], 0.21875));
        assert_eq!(uv.mode, UvMode::Clamp);

        let uv = uv_transform((1600, 900), (800, 600), Fit::Cover, 0.0, 0.0, [0.0, 0.0, 1.0, 1.0]);
        assert!(approx(uv.scale[0], 0.75) && approx(uv.scale[1], 1.0));
        assert!(approx(uv.offset[0], 0.125) && approx(uv.offset[1], 0.0));
    }

    #[test]
    fn cover_alignment_moves_the_crop_window() {
        // 16:9 frame into a square target: visible width is 5625/10000 = 0.5625.
        let left = uv_transform((1600, 900), (900, 900), Fit::Cover, -1.0, 0.0, [0.0, 0.0, 1.0, 1.0]);
        let centre = uv_transform((1600, 900), (900, 900), Fit::Cover, 0.0, 0.0, [0.0, 0.0, 1.0, 1.0]);
        let right = uv_transform((1600, 900), (900, 900), Fit::Cover, 1.0, 0.0, [0.0, 0.0, 1.0, 1.0]);
        assert!(approx(left.offset[0], 0.0));
        assert!(approx(centre.offset[0], 0.21875));
        assert!(approx(right.offset[0], 0.4375));
        // Out-of-range alignment is clamped.
        let clamped = uv_transform((1600, 900), (900, 900), Fit::Cover, 99.0, f32::NAN, [0.0, 0.0, 1.0, 1.0]);
        assert!(approx(clamped.offset[0], 0.4375) && approx(clamped.offset[1], 0.0));
        // Vertical alignment for a taller image in a wide target.
        let top = uv_transform((900, 1600), (900, 900), Fit::Cover, 0.0, -1.0, [0.0, 0.0, 1.0, 1.0]);
        assert!(approx(top.offset[1], 0.0));
    }

    #[test]
    fn fill_stretches_the_whole_source_rect() {
        let uv = uv_transform((1600, 900), (800, 800), Fit::Fill, 1.0, 1.0, [0.25, 0.5, 0.75, 1.0]);
        assert_eq!(uv.scale, [1.0, 1.0]);
        assert_eq!(uv.offset, [0.0, 0.0]);
        assert_eq!(uv.rect, [0.25, 0.5, 0.5, 0.5]);
        assert_eq!(uv.mode, UvMode::Clamp);
    }

    #[test]
    fn contain_letterboxes_with_black_bars_and_honours_alignment() {
        // Square frame into a 16:9 target: full height, 56.25% width.
        let uv = uv_transform((1000, 1000), (1600, 900), Fit::Contain, 0.0, 0.0, [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(uv.mode, UvMode::Black);
        assert!(approx(uv.scale[0], 1.0 / 0.5625) && approx(uv.scale[1], 1.0));
        assert!(approx(uv.offset[0], -0.21875 / 0.5625) && approx(uv.offset[1], 0.0));
        // Mapping checks: viewport centre maps to image centre; the bar edge maps to 0.
        let map = |u: f32| u * uv.scale[0] + uv.offset[0];
        assert!(approx(map(0.5), 0.5));
        assert!(approx(map(0.21875), 0.0));
        assert!(approx(map(0.78125), 1.0));
        assert!(map(0.0) < 0.0, "left bar is outside the frame -> black");

        let left = uv_transform((1000, 1000), (1600, 900), Fit::Contain, -1.0, 0.0, [0.0, 0.0, 1.0, 1.0]);
        assert!(approx(left.offset[0], 0.0), "left-aligned: no bar on the left");
        let right = uv_transform((1000, 1000), (1600, 900), Fit::Contain, 1.0, 0.0, [0.0, 0.0, 1.0, 1.0]);
        assert!(approx(right.offset[0], -0.4375 / 0.5625));

        // Wide frame into a square target: bars on top and bottom.
        let tall = uv_transform((1600, 900), (900, 900), Fit::Contain, 0.0, 1.0, [0.0, 0.0, 1.0, 1.0]);
        assert!(approx(tall.scale[0], 1.0) && approx(tall.scale[1], 1.0 / 0.5625));
        assert!(approx(tall.offset[1], -0.4375 / 0.5625), "bottom aligned");
    }

    #[test]
    fn tile_repeats_at_native_size_with_alignment_phase() {
        let exact = uv_transform((100, 100), (400, 300), Fit::Tile, 0.0, 0.0, [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(exact.mode, UvMode::Repeat);
        assert!(approx(exact.scale[0], 4.0) && approx(exact.scale[1], 3.0));
        assert!(approx(exact.offset[0], 0.0) && approx(exact.offset[1], 0.0));

        // 400 / 150 = 2.6667 -> fractional part 0.6667.
        let frac = uv_transform((150, 100), (400, 300), Fit::Tile, 0.0, 0.0, [0.0, 0.0, 1.0, 1.0]);
        assert!(approx(frac.scale[0], 400.0 / 150.0));
        assert!(approx(frac.offset[0], 1.0 - (1.0 / 3.0)), "centred phase");
        let edge = uv_transform((150, 100), (400, 300), Fit::Tile, -1.0, -1.0, [0.0, 0.0, 1.0, 1.0]);
        assert!(approx(edge.offset[0], 0.0) && approx(edge.offset[1], 0.0));
        let far = uv_transform((150, 100), (400, 300), Fit::Tile, 1.0, 1.0, [0.0, 0.0, 1.0, 1.0]);
        assert!(approx(far.offset[0], 1.0 / 3.0) && approx(far.offset[1], 0.0));
    }

    #[test]
    fn source_rect_crops_then_fits() {
        // Left half of a 2000x1000 frame is a 1000x1000 square.
        let uv = uv_transform((2000, 1000), (1000, 1000), Fit::Cover, 0.0, 0.0, [0.0, 0.0, 0.5, 1.0]);
        assert!(approx(uv.scale[0], 1.0) && approx(uv.scale[1], 1.0));
        assert!(approx(uv.offset[0], 0.0) && approx(uv.offset[1], 0.0));
        assert_eq!(uv.rect, [0.0, 0.0, 0.5, 1.0]);
        // Sampling maps the viewport centre to the centre of the left half.
        let sample = |u: f32| uv.rect[0] + (u * uv.scale[0] + uv.offset[0]) * uv.rect[2];
        assert!(approx(sample(0.0), 0.0) && approx(sample(0.5), 0.25) && approx(sample(1.0), 0.5));

        // Right half (span slice).
        let uv = uv_transform((2000, 1000), (1000, 1000), Fit::Fill, 0.0, 0.0, [0.5, 0.0, 1.0, 1.0]);
        assert_eq!(uv.rect, [0.5, 0.0, 0.5, 1.0]);
        let sample = |u: f32| uv.rect[0] + u * uv.rect[2];
        assert!(approx(sample(0.0), 0.5) && approx(sample(1.0), 1.0));
    }

    #[test]
    fn invalid_sizes_and_rects_fall_back_to_identity() {
        assert_eq!(normalize_source_rect([f32::NAN, 0.0, 1.0, 1.0]), [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(normalize_source_rect([0.9, 0.0, 0.9, 1.0]), [0.0, 0.0, 1.0, 1.0]);
        let swapped = normalize_source_rect([0.8, 0.9, 0.2, 0.1]);
        assert!(approx(swapped[0], 0.2) && approx(swapped[1], 0.1));
        assert!(approx(swapped[2], 0.6) && approx(swapped[3], 0.8));
        let uv = uv_transform((0, 0), (100, 100), Fit::Cover, 0.0, 0.0, [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(uv.scale, [1.0, 1.0]);
        let uv = uv_transform((100, 100), (0, 100), Fit::Contain, 0.0, 0.0, [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(uv.mode, UvMode::Clamp);
        assert_eq!(uv.offset, [0.0, 0.0]);
    }

    #[test]
    fn brightness_scales_rgb_and_keeps_alpha() {
        let mut pixels = vec![100u8, 200, 255, 128, 0, 50, 10, 255];
        apply_brightness(&mut pixels, 0.5);
        assert_eq!(&pixels[..4], &[50, 100, 128, 128]);
        assert_eq!(&pixels[4..8], &[0, 25, 5, 255]);
        let before = pixels.clone();
        apply_brightness(&mut pixels, 1.0);
        assert_eq!(pixels, before);
        apply_brightness(&mut pixels, f32::NAN);
        assert_eq!(&pixels[..4], &[0, 0, 0, 128]);
        let mut bright = vec![100u8, 100, 100, 255];
        apply_brightness(&mut bright, 2.0);
        assert_eq!(&bright[..4], &[200, 200, 200, 255]);
        let mut hot = vec![200u8, 0, 0, 255];
        apply_brightness(&mut hot, 9.0);
        assert_eq!(hot[0], 255, "clamped to 4x then to 255");
    }
}
