//! Span-mode source cropping for the web engine.
//!
//! In `MultiMonitorMode::Span` the host gives every monitor a normalized source
//! rectangle `PlaybackControl::source_rect() = [u0, v0, u1, v1]` (0..1). The web
//! engine renders the whole page into a pixel buffer; this module cuts the
//! monitor's slice out of that buffer so the presenter can show it fullscreen,
//! the same way the video and scene presenters crop their frames.

use tiny_skia::{IntSize, Pixmap};

/// Clamps and orders a normalized `[u0, v0, u1, v1]` rectangle. Non-finite
/// input or an empty rectangle falls back to the full frame `[0, 0, 1, 1]`.
pub fn normalize_rect(rect: [f32; 4]) -> [f32; 4] {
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
    if u1 - u0 < 1e-4 || v1 - v0 < 1e-4 {
        [0.0, 0.0, 1.0, 1.0]
    } else {
        [u0, v0, u1, v1]
    }
}

/// True when `rect` (after clamping and ordering) covers the whole frame, so
/// the host can skip cropping and upload the pixmap directly.
pub fn is_full_frame(rect: [f32; 4]) -> bool {
    let r = normalize_rect(rect);
    r[0] <= 1e-6 && r[1] <= 1e-6 && r[2] >= 1.0 - 1e-6 && r[3] >= 1.0 - 1e-6
}

/// Cuts the normalized rectangle `rect` out of a tightly packed RGBA8 buffer
/// (`width` x `height`). Returns the cropped pixels and their dimensions.
///
/// The rectangle is clamped to the image. A non-empty image always yields at
/// least one pixel in each direction. Missing input bytes are treated as
/// transparent black instead of panicking. A zero-sized image returns empty
/// pixels and `(0, 0)`.
pub fn crop_pixels(pixels: &[u8], width: u32, height: u32, rect: [f32; 4]) -> (Vec<u8>, u32, u32) {
    if width == 0 || height == 0 {
        return (Vec::new(), 0, 0);
    }
    let r = normalize_rect(rect);
    let to_x = |u: f32, round_up: bool| -> u32 {
        let value = u * width as f32;
        let v = if round_up { value.ceil() } else { value.floor() };
        v.clamp(0.0, width as f32) as u32
    };
    let to_y = |v: f32, round_up: bool| -> u32 {
        let value = v * height as f32;
        let v = if round_up { value.ceil() } else { value.floor() };
        v.clamp(0.0, height as f32) as u32
    };
    let mut x0 = to_x(r[0], false);
    let mut x1 = to_x(r[2], true);
    let mut y0 = to_y(r[1], false);
    let mut y1 = to_y(r[3], true);
    if x1 <= x0 {
        // Keep at least one pixel for very thin slices.
        if x0 >= width {
            x0 = width - 1;
        }
        x1 = (x0 + 1).min(width);
    }
    if y1 <= y0 {
        if y0 >= height {
            y0 = height - 1;
        }
        y1 = (y0 + 1).min(height);
    }
    let cw = x1 - x0;
    let ch = y1 - y0;
    let stride = width as usize * 4;
    let out_stride = cw as usize * 4;
    let mut out = vec![0u8; out_stride * ch as usize];
    for row in 0..ch as usize {
        let src_row = y0 as usize + row;
        let src_start = src_row * stride + x0 as usize * 4;
        if src_start >= pixels.len() {
            break;
        }
        let dst_start = row * out_stride;
        let copy_len = out_stride.min(pixels.len() - src_start);
        out[dst_start..dst_start + copy_len]
            .copy_from_slice(&pixels[src_start..src_start + copy_len]);
    }
    (out, cw, ch)
}

/// Crops a rendered premultiplied RGBA preview pixmap with `crop_pixels`. When
/// the rectangle is the full frame the pixmap is returned unchanged (cloned;
/// the host checks [`is_full_frame`] first to stay allocation-free).
pub fn crop_pixmap(pixmap: &Pixmap, rect: [f32; 4]) -> Pixmap {
    if is_full_frame(rect) {
        return pixmap.clone();
    }
    let (data, w, h) = crop_pixels(pixmap.data(), pixmap.width(), pixmap.height(), rect);
    if w == 0 || h == 0 {
        return pixmap.clone();
    }
    match IntSize::from_wh(w, h).and_then(|size| Pixmap::from_vec(data, size)) {
        Some(cropped) => cropped,
        None => pixmap.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{WebEngine, WebOptions};
    use std::path::Path;

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    /// 4x2 image: columns 0..2 red, columns 2..4 blue; rows differ in alpha.
    fn sample() -> Vec<u8> {
        let mut px = Vec::new();
        for y in 0..2u8 {
            for x in 0..4u8 {
                if x < 2 {
                    px.extend_from_slice(&[255, 0, 0, 255 - y * 50]);
                } else {
                    px.extend_from_slice(&[0, 0, 255, 200 - y * 50]);
                }
            }
        }
        px
    }

    fn pixel(pixmap: &Pixmap, x: u32, y: u32) -> [u8; 4] {
        let data = pixmap.data();
        let i = ((y * pixmap.width() + x) * 4) as usize;
        [data[i], data[i + 1], data[i + 2], data[i + 3]]
    }

    #[test]
    fn normalize_rect_clamps_orders_and_recovers() {
        assert_eq!(normalize_rect([0.0, 0.0, 1.0, 1.0]), [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(normalize_rect([-1.0, 2.0, 0.5, 0.25]), [0.0, 0.25, 0.5, 1.0]);
        let swapped = normalize_rect([0.8, 0.9, 0.2, 0.1]);
        assert!(approx(swapped[0], 0.2) && approx(swapped[1], 0.1));
        assert!(approx(swapped[2], 0.8) && approx(swapped[3], 0.9));
        assert_eq!(normalize_rect([f32::NAN, 0.0, 1.0, 1.0]), [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(normalize_rect([0.2, 0.2, 0.2, 0.9]), [0.0, 0.0, 1.0, 1.0]);
        assert!(is_full_frame([0.0, 0.0, 1.0, 1.0]));
        assert!(is_full_frame([-1.0, -1.0, 2.0, 2.0]));
        assert!(is_full_frame([f32::NAN, 0.0, 1.0, 1.0]));
        assert!(!is_full_frame([0.0, 0.0, 0.5, 1.0]));
        assert!(!is_full_frame([0.5, 0.0, 1.0, 1.0]));
    }

    #[test]
    fn full_frame_is_an_identical_copy() {
        let pixels = sample();
        let (out, w, h) = crop_pixels(&pixels, 4, 2, [0.0, 0.0, 1.0, 1.0]);
        assert_eq!((w, h), (4, 2));
        assert_eq!(out, pixels);
    }

    #[test]
    fn left_and_right_halves_are_cut_exactly() {
        let pixels = sample();
        let (left, w, h) = crop_pixels(&pixels, 4, 2, [0.0, 0.0, 0.5, 1.0]);
        assert_eq!((w, h), (2, 2));
        assert_eq!(&left[..4], &[255, 0, 0, 255]);
        assert_eq!(&left[4..8], &[255, 0, 0, 255], "row 0, second red pixel");
        assert_eq!(&left[8..12], &[255, 0, 0, 205], "row 1 keeps its own alpha");
        assert_eq!(&left[12..16], &[255, 0, 0, 205]);

        let (right, w, h) = crop_pixels(&pixels, 4, 2, [0.5, 0.0, 1.0, 1.0]);
        assert_eq!((w, h), (2, 2));
        assert_eq!(&right[..4], &[0, 0, 255, 200]);
        assert_eq!(&right[8..12], &[0, 0, 255, 150]);
    }

    #[test]
    fn bottom_right_corner_and_thin_slices() {
        let pixels = sample();
        let (corner, w, h) = crop_pixels(&pixels, 4, 2, [0.5, 0.5, 1.0, 1.0]);
        assert_eq!((w, h), (2, 1));
        assert_eq!(corner, vec![0, 0, 255, 150, 0, 0, 255, 150]);

        // A thin but valid slice produces one pixel column; a sub-threshold
        // rect is treated as empty and falls back to the full frame.
        let (thin, w, h) = crop_pixels(&pixels, 4, 2, [0.5, 0.0, 0.5 + 0.01, 1.0]);
        assert_eq!((w, h), (1, 2), "thin slice snaps to a single pixel column");
        assert_eq!(&thin[..4], &[0, 0, 255, 200]);
        let (tiny, w, h) = crop_pixels(&pixels, 4, 2, [0.5, 0.5, 0.5 + 1e-6, 0.5 + 1e-6]);
        assert_eq!((w, h), (4, 2), "sub-threshold rect falls back to the full frame");
        assert_eq!(tiny.len(), 32);
        let (edge, w, h) = crop_pixels(&pixels, 4, 2, [0.99, 0.99, 1.0, 1.0]);
        assert_eq!((w, h), (1, 1));
        assert_eq!(edge, vec![0, 0, 255, 150]);
    }

    #[test]
    fn zero_sizes_and_short_buffers_do_not_panic() {
        let (out, w, h) = crop_pixels(&[], 0, 10, [0.0, 0.0, 0.5, 1.0]);
        assert!(out.is_empty() && w == 0 && h == 0);
        let (out, w, h) = crop_pixels(&[], 10, 0, [0.0, 0.0, 0.5, 1.0]);
        assert!(out.is_empty() && w == 0 && h == 0);
        // A short buffer yields transparent pixels for the missing rows.
        let (out, w, h) = crop_pixels(&[10, 20, 30, 255], 2, 2, [0.0, 0.0, 1.0, 1.0]);
        assert_eq!((w, h), (2, 2));
        assert_eq!(out.len(), 16);
        assert_eq!(&out[..4], &[10, 20, 30, 255]);
        assert!(out[4..].iter().all(|&b| b == 0), "missing bytes stay transparent");
    }

    // ---- live render path ----

    fn half_page() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let html = r#"<!doctype html><html><head><style>
            html, body { margin: 0; padding: 0; width: 100%; height: 100%; }
            .left { position: absolute; left: 0; top: 0; width: 50%; height: 100%; background: #ff0000; }
            .right { position: absolute; left: 50%; top: 0; width: 50%; height: 100%; background: #0000ff; }
        </style></head><body><div class="left"></div><div class="right"></div></body></html>"#;
        std::fs::write(dir.path().join("index.html"), html).unwrap();
        dir
    }

    /// Runs the same steps the Windows host runs for one span-cropped frame:
    /// render the engine, check `control.source_rect()`, crop with `crop_pixmap`.
    fn host_frame(engine: &mut WebEngine, control: &fe_core::PlaybackControl) -> Pixmap {
        let pixmap = engine.render();
        let rect = control.source_rect();
        if is_full_frame(rect) {
            pixmap
        } else {
            crop_pixmap(&pixmap, rect)
        }
    }

    #[test]
    fn two_colour_page_crops_red_left_and_blue_right() {
        let dir = half_page();
        let mut engine = WebEngine::new(
            dir.path(),
            Path::new("index.html"),
            &WebOptions::default(),
            (800, 200),
        )
        .unwrap();
        let pixmap = engine.render();
        assert_eq!((pixmap.width(), pixmap.height()), (800, 200));
        let left_px = pixel(&pixmap, 100, 100);
        let right_px = pixel(&pixmap, 700, 100);
        assert!(left_px[0] > 200 && left_px[2] < 60, "left half is red: {left_px:?}");
        assert!(right_px[2] > 200 && right_px[0] < 60, "right half is blue: {right_px:?}");

        let (left, w, h) = crop_pixels(pixmap.data(), 800, 200, [0.0, 0.0, 0.5, 1.0]);
        assert_eq!((w, h), (400, 200));
        assert!(left[0] > 200 && left[2] < 60, "left slice is red: {:?}", &left[..4]);
        let last_left = &left[(w as usize - 1) * 4..];
        assert!(last_left[0] > 200 && last_left[2] < 60, "left slice edge is red");

        let (right, w, h) = crop_pixels(pixmap.data(), 800, 200, [0.5, 0.0, 1.0, 1.0]);
        assert_eq!((w, h), (400, 200));
        assert!(right[0] < 60 && right[2] > 200, "right slice is blue: {:?}", &right[..4]);
        let last_right = &right[(w as usize - 1) * 4..];
        assert!(last_right[0] < 60 && last_right[2] > 200, "right slice edge is blue");
    }

    #[test]
    fn control_source_rect_drives_the_shared_host_helper() {
        let dir = half_page();
        let mut engine = WebEngine::new(
            dir.path(),
            Path::new("index.html"),
            &WebOptions::default(),
            (800, 200),
        )
        .unwrap();
        let control = fe_core::PlaybackControl::new(60);

        // Default: full frame, unchanged.
        let full = host_frame(&mut engine, &control);
        assert_eq!((full.width(), full.height()), (800, 200));

        // Right monitor of a span: only the blue half.
        control.set_source_rect(0.5, 0.0, 1.0, 1.0);
        let right = host_frame(&mut engine, &control);
        assert_eq!((right.width(), right.height()), (400, 200));
        let px = pixel(&right, 10, 100);
        assert!(px[0] < 60 && px[2] > 200, "right span slice is blue: {px:?}");

        // Left monitor: only the red half.
        control.set_source_rect(0.0, 0.0, 0.5, 1.0);
        let left = host_frame(&mut engine, &control);
        assert_eq!((left.width(), left.height()), (400, 200));
        let px = pixel(&left, 390, 100);
        assert!(px[0] > 200 && px[2] < 60, "left span slice is red: {px:?}");

        // Top/bottom crop keeps the full width.
        control.set_source_rect(0.0, 0.0, 1.0, 0.5);
        let top = host_frame(&mut engine, &control);
        assert_eq!((top.width(), top.height()), (800, 100));
    }

    #[test]
    fn crop_pixmap_full_frame_equals_the_original() {
        let dir = half_page();
        let mut engine = WebEngine::new(
            dir.path(),
            Path::new("index.html"),
            &WebOptions::default(),
            (40, 20),
        )
        .unwrap();
        let pixmap = engine.render();
        let same = crop_pixmap(&pixmap, [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(same.data(), pixmap.data());
        let half = crop_pixmap(&pixmap, [0.5, 0.0, 1.0, 1.0]);
        assert_eq!((half.width(), half.height()), (20, 20));
        let px = pixel(&half, 5, 10);
        assert!(px[2] > 200 && px[0] < 60, "cropped pixmap is blue: {px:?}");
    }
}
