//! Software reference compositor. Renders textured scene layers from a parsed
//! package or folder without any GPU. Used for tests and headless previews, and
//! as the readable definition of the coordinate conventions the wgpu runner
//! follows.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use image::RgbaImage;
#[cfg(test)]
use image::Rgba;

use crate::model::{LayerKind, SceneDocument, SceneLayer};
use crate::SceneError;

pub const MAX_PREVIEW_DIMENSION: u32 = 8192;
/// Output-pixel parallax amplitude at full layer parallax factor.
pub const PARALLAX_AMPLITUDE: f32 = 3.0;
/// Parallax sway rate for X and Y. Chosen so sway is zero at `time = 0`.
const PARALLAX_RATE_X: f32 = 0.7;
const PARALLAX_RATE_Y: f32 = 0.7;

/// Texture bytes loaded from a package or a folder.
pub(crate) struct SceneRuntime {
    pub document: SceneDocument,
    /// Same length as `document.layers`; decoded image for image layers.
    pub textures: Vec<Option<Arc<RgbaImage>>>,
    /// Visible image layers whose texture was loaded and will be drawn.
    pub drawable_layers: usize,
    pub unsupported_textures: Vec<String>,
    pub runtime_warnings: Vec<String>,
}

enum Source {
    Package(fe_pkg::Package),
    Folder(PathBuf),
}

impl Source {
    fn read(&self, relative: &str) -> Option<Vec<u8>> {
        match self {
            Source::Package(pkg) => pkg.read_entry(relative).ok(),
            Source::Folder(dir) => std::fs::read(dir.join(relative)).ok(),
        }
    }

    fn exists(&self, relative: &str) -> bool {
        match self {
            Source::Package(pkg) => pkg.contains(relative),
            Source::Folder(dir) => dir.join(relative).is_file(),
        }
    }
}

fn normalize_texture_ref(raw: &str) -> Option<String> {
    let replaced = raw.trim().replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for part in replaced.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return None;
    }
    // Drive letters and absolute-looking paths are not valid package entries.
    if parts[0].len() >= 2 && parts[0].as_bytes().get(1) == Some(&b':') {
        return None;
    }
    Some(parts.join("/"))
}

fn has_image_extension(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".webp", ".bmp", ".gif", ".tex"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

fn texture_candidates(raw: &str) -> Vec<String> {
    let Some(normalized) = normalize_texture_ref(raw) else {
        return Vec::new();
    };
    let mut out = vec![normalized.clone()];
    if !has_image_extension(&normalized) {
        for ext in [".png", ".jpg", ".jpeg", ".webp", ".bmp"] {
            out.push(format!("{normalized}{ext}"));
        }
    }
    out
}

fn decode_image(bytes: &[u8]) -> Result<RgbaImage, String> {
    let img = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    Ok(img.to_rgba8())
}

impl SceneRuntime {
    /// Loads a scene document and decodes its textures. `content` may be a
    /// `.pkg` file, a `scene.json` file, or a directory containing either.
    pub(crate) fn load(content: &Path) -> Result<Self, SceneError> {
        let (document, source) = if content.is_dir() {
            let pkg_path = content.join("scene.pkg");
            if pkg_path.is_file() {
                let pkg = fe_pkg::Package::open(&pkg_path)?;
                let doc = SceneDocument::from_pkg(&pkg)?;
                (doc, Source::Package(pkg))
            } else {
                let json_path = content.join("scene.json");
                let text = std::fs::read_to_string(&json_path).map_err(|e| {
                    if e.kind() == std::io::ErrorKind::NotFound {
                        SceneError::MissingEntry(json_path.display().to_string())
                    } else {
                        SceneError::Io(e)
                    }
                })?;
                (SceneDocument::from_json_str(&text)?, Source::Folder(content.to_path_buf()))
            }
        } else {
            let is_pkg = content
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("pkg"))
                .unwrap_or(false);
            if is_pkg {
                let pkg = fe_pkg::Package::open(content)?;
                let doc = SceneDocument::from_pkg(&pkg)?;
                (doc, Source::Package(pkg))
            } else {
                let text = std::fs::read_to_string(content)?;
                let doc = SceneDocument::from_json_str(&text)?;
                let dir = content
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| PathBuf::from("."));
                (doc, Source::Folder(dir))
            }
        };

        let mut cache: std::collections::HashMap<String, Option<Arc<RgbaImage>>> =
            std::collections::HashMap::new();
        let mut unsupported_textures: Vec<String> = Vec::new();
        let mut runtime_warnings: Vec<String> = Vec::new();
        let mut textures: Vec<Option<Arc<RgbaImage>>> = Vec::with_capacity(document.layers.len());
        let mut drawable_layers = 0usize;

        for layer in &document.layers {
            if layer.kind != LayerKind::Image {
                textures.push(None);
                continue;
            }
            let Some(image_ref) = layer.image.as_deref().filter(|s| !s.trim().is_empty()) else {
                textures.push(None);
                continue;
            };
            let label = layer
                .name
                .clone()
                .unwrap_or_else(|| image_ref.to_string());

            if cache.contains_key(image_ref) {
                let cached = cache.get(image_ref).cloned().flatten();
                if cached.is_some() && SceneDocument::is_renderable_image(layer) {
                    drawable_layers += 1;
                }
                textures.push(cached);
                continue;
            }

            let lower = image_ref.to_ascii_lowercase();
            if lower.ends_with(".tex") {
                let msg = format!("{label}: .tex textures are not decoded yet ({image_ref})");
                runtime_warnings.push(msg);
                unsupported_textures.push(image_ref.to_string());
                cache.insert(image_ref.to_string(), None);
                textures.push(None);
                continue;
            }

            let candidates = texture_candidates(image_ref);
            if candidates.is_empty() {
                runtime_warnings.push(format!("{label}: unsafe or empty texture path '{image_ref}'"));
                cache.insert(image_ref.to_string(), None);
                textures.push(None);
                continue;
            }

            let mut loaded: Option<Arc<RgbaImage>> = None;
            let mut last_error: Option<String> = None;
            for candidate in &candidates {
                if !source.exists(candidate) {
                    continue;
                }
                let Some(bytes) = source.read(candidate) else {
                    continue;
                };
                match decode_image(&bytes) {
                    Ok(img) => {
                        loaded = Some(Arc::new(img));
                        break;
                    }
                    Err(err) => {
                        last_error = Some(err);
                    }
                }
            }

            match loaded {
                Some(img) => {
                    let img = Some(img);
                    if SceneDocument::is_renderable_image(layer) {
                        drawable_layers += 1;
                    }
                    cache.insert(image_ref.to_string(), img.clone());
                    textures.push(img);
                }
                None => {
                    let why = last_error.unwrap_or_else(|| "not found".to_string());
                    runtime_warnings.push(format!(
                        "{label}: texture '{image_ref}' was skipped ({why})"
                    ));
                    unsupported_textures.push(image_ref.to_string());
                    cache.insert(image_ref.to_string(), None);
                    textures.push(None);
                }
            }
        }

        Ok(SceneRuntime {
            document,
            textures,
            drawable_layers,
            unsupported_textures,
            runtime_warnings,
        })
    }

    /// Full compatibility report including texture decoding results.
    pub fn report(&self) -> crate::model::CompatibilityReport {
        let mut report = self.document.report();
        report.unsupported_textures = self.unsupported_textures.clone();
        report.warnings.extend(self.runtime_warnings.iter().cloned());
        report.rendered_layers = self.drawable_layers;
        report.skipped_layers = self.document.layers.len().saturating_sub(self.drawable_layers);
        report
    }
}

/// Offsets in output pixels that move a layer for mouse parallax.
/// Deterministic function of `time` and the layer parallax factor; zero at `time = 0`.
pub fn parallax_offset(parallax: [f32; 2], time: f32) -> [f32; 2] {
    let phase = time * PARALLAX_RATE_X;
    [
        parallax[0] * PARALLAX_AMPLITUDE * phase.sin(),
        parallax[1] * PARALLAX_AMPLITUDE * (time * PARALLAX_RATE_Y).sin(),
    ]
}

#[derive(Clone, Copy)]
struct TexSample {
    r: f32,
    g: f32,
    b: f32,
    a: f32,
}

fn texel_bilinear(img: &RgbaImage, u: f32, v: f32) -> TexSample {
    let w = img.width() as i32;
    let h = img.height() as i32;
    if w == 0 || h == 0 {
        return TexSample { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
    }
    // u, v in [0, 1] where 0 is the left/top edge. Convert to texel coordinates
    // with texel centers at +0.5.
    let x = (u * w as f32 - 0.5).clamp(0.0, (w - 1) as f32);
    let y = (v * h as f32 - 0.5).clamp(0.0, (h - 1) as f32);
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;

    let p00 = img.get_pixel(x0 as u32, y0 as u32).0;
    let p10 = img.get_pixel(x1 as u32, y0 as u32).0;
    let p01 = img.get_pixel(x0 as u32, y1 as u32).0;
    let p11 = img.get_pixel(x1 as u32, y1 as u32).0;

    let mut out = [0.0f32; 4];
    for c in 0..4 {
        let top = p00[c] as f32 * (1.0 - fx) + p10[c] as f32 * fx;
        let bottom = p01[c] as f32 * (1.0 - fx) + p11[c] as f32 * fx;
        out[c] = (top * (1.0 - fy) + bottom * fy) / 255.0;
    }
    TexSample { r: out[0], g: out[1], b: out[2], a: out[3] }
}

/// Maps a scene-space point (in scene pixels) to output pixels.
pub(crate) fn scene_projection(doc: &SceneDocument, out_w: u32, out_h: u32) -> (f32, f32, f32) {
    let fit = (out_w as f32 / doc.width.max(1.0)).max(out_h as f32 / doc.height.max(1.0));
    let off_x = (out_w as f32 - doc.width * fit) * 0.5;
    let off_y = (out_h as f32 - doc.height * fit) * 0.5;
    (fit, off_x, off_y)
}

/// Renders `runtime` into an RGBA image using the CPU compositor.
pub(crate) fn render_runtime(
    runtime: &SceneRuntime,
    width: u32,
    height: u32,
    time: f32,
) -> Result<RgbaImage, SceneError> {
    if width == 0 || height == 0 {
        return Err(SceneError::InvalidScene(
            "preview width and height must be greater than zero".into(),
        ));
    }
    if width > MAX_PREVIEW_DIMENSION || height > MAX_PREVIEW_DIMENSION {
        return Err(SceneError::InvalidScene(format!(
            "preview size {width}x{height} is larger than {MAX_PREVIEW_DIMENSION} pixels"
        )));
    }
    let doc = &runtime.document;
    let (fit, off_x, off_y) = scene_projection(doc, width, height);

    // Clear over black: an opaque canvas. Alpha in clear_color fades toward black.
    let clear = doc.clear_color;
    let clear_a = clear[3].clamp(0.0, 1.0);
    let cr = ((clear[0] * clear_a).clamp(0.0, 1.0) * 255.0).round() as u8;
    let cg = ((clear[1] * clear_a).clamp(0.0, 1.0) * 255.0).round() as u8;
    let cb = ((clear[2] * clear_a).clamp(0.0, 1.0) * 255.0).round() as u8;
    let mut canvas: Vec<[f32; 4]> = vec![
        [cr as f32 / 255.0, cg as f32 / 255.0, cb as f32 / 255.0, 1.0];
        width as usize * height as usize
    ];

    for (layer, texture) in doc.layers.iter().zip(runtime.textures.iter()) {
        let Some(texture) = texture.as_deref() else {
            continue;
        };
        if !SceneDocument::is_renderable_image(layer) {
            continue;
        }
        composite_layer(&mut canvas, width, height, doc, layer, texture, fit, off_x, off_y, time);
    }

    let mut out = Vec::with_capacity(canvas.len() * 4);
    for px in canvas {
        out.push((px[0].clamp(0.0, 1.0) * 255.0).round() as u8);
        out.push((px[1].clamp(0.0, 1.0) * 255.0).round() as u8);
        out.push((px[2].clamp(0.0, 1.0) * 255.0).round() as u8);
        out.push(255);
    }
    let image = RgbaImage::from_raw(width, height, out)
        .ok_or_else(|| SceneError::Render("could not allocate preview image".into()))?;
    Ok(image)
}

#[allow(clippy::too_many_arguments)]
fn composite_layer(
    canvas: &mut [[f32; 4]],
    out_w: u32,
    out_h: u32,
    _doc: &SceneDocument,
    layer: &SceneLayer,
    texture: &RgbaImage,
    fit: f32,
    off_x: f32,
    off_y: f32,
    time: f32,
) {
    let (tw, th) = (texture.width() as f32, texture.height() as f32);
    if tw <= 0.0 || th <= 0.0 {
        return;
    }
    // Natural texture size multiplied by layer scale, in output pixels.
    let base_w = tw * layer.scale[0] * fit;
    let base_h = th * layer.scale[1] * fit;
    if base_w.abs() < 1e-6 || base_h.abs() < 1e-6 {
        return;
    }

    let sway = parallax_offset(layer.parallax, time);
    let cx = layer.origin[0] * fit + off_x + sway[0];
    let cy = layer.origin[1] * fit + off_y + sway[1];

    let theta = layer.angles_deg[2].to_radians();
    let (sin_t, cos_t) = theta.sin_cos();

    // Forward-transform the four corners to get the output-space bounding box.
    let hw = base_w * 0.5;
    let hh = base_h * 0.5;
    let corners = [(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)];
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for (lx, ly) in corners {
        let wx = cx + lx * cos_t - ly * sin_t;
        let wy = cy + lx * sin_t + ly * cos_t;
        min_x = min_x.min(wx);
        max_x = max_x.max(wx);
        min_y = min_y.min(wy);
        max_y = max_y.max(wy);
    }
    if !(min_x.is_finite() && max_x.is_finite() && min_y.is_finite() && max_y.is_finite()) {
        return;
    }

    let x_start = (min_x.floor() as i64).max(0) as u32;
    let x_end = (max_x.ceil() as i64).min(out_w as i64).max(0) as u32;
    let y_start = (min_y.floor() as i64).max(0) as u32;
    let y_end = (max_y.ceil() as i64).min(out_h as i64).max(0) as u32;
    if x_start >= x_end || y_start >= y_end {
        return;
    }

    let tint = [
        layer.color[0].clamp(0.0, 4.0),
        layer.color[1].clamp(0.0, 4.0),
        layer.color[2].clamp(0.0, 4.0),
    ];
    let opacity = layer.alpha.clamp(0.0, 1.0);

    for y in y_start..y_end {
        let py = y as f32 + 0.5 - cy;
        let row = (y * out_w) as usize;
        for x in x_start..x_end {
            let px = x as f32 + 0.5 - cx;
            // Inverse of the clockwise screen-space rotation.
            let lx = px * cos_t + py * sin_t;
            let ly = -px * sin_t + py * cos_t;
            let mut u = lx / base_w + 0.5;
            let mut v = ly / base_h + 0.5;
            if base_w < 0.0 {
                u = 1.0 - u;
            }
            if base_h < 0.0 {
                v = 1.0 - v;
            }
            if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
                continue;
            }
            let s = texel_bilinear(texture, u, v);
            let src_a = (s.a * opacity).clamp(0.0, 1.0);
            if src_a <= 0.0 {
                continue;
            }
            let dst = &mut canvas[row + x as usize];
            let inv = 1.0 - src_a;
            dst[0] = (s.r * tint[0] * opacity + dst[0] * inv).clamp(0.0, 1.0);
            dst[1] = (s.g * tint[1] * opacity + dst[1] * inv).clamp(0.0, 1.0);
            dst[2] = (s.b * tint[2] * opacity + dst[2] * inv).clamp(0.0, 1.0);
            dst[3] = 1.0;
        }
    }
}

/// Loads `content` and renders it on the CPU. This genuinely renders textured
/// layers from a parsed `.pkg` or from a scene folder.
pub(crate) fn render_preview(
    content: &Path,
    width: u32,
    height: u32,
    time: f32,
) -> Result<RgbaImage, SceneError> {
    let runtime = SceneRuntime::load(content)?;
    render_runtime(&runtime, width, height, time)
}

/// Builds a solid-color RGBA texture for tests.
#[cfg(test)]
pub(crate) fn solid(width: u32, height: u32, color: [u8; 4]) -> Arc<RgbaImage> {
    Arc::new(RgbaImage::from_pixel(width, height, Rgba(color)))
}
