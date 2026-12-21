//! Software reference compositor. Renders textured scene layers from a parsed
//! package or folder without any GPU. Used for tests and headless previews, and
//! as the readable definition of the coordinate conventions the wgpu runner
//! follows.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use image::RgbaImage;
#[cfg(test)]
use image::Rgba;

use crate::model::{read_text_limited, LayerKind, SceneDocument, SceneLayer};
use crate::SceneError;

pub const MAX_PREVIEW_DIMENSION: u32 = 8192;
/// Maximum total pixels of one CPU preview canvas (bounds the 16-byte-per-pixel
/// floating point canvas).
pub const MAX_PREVIEW_PIXELS: u64 = 16_000_000;
/// Largest decoded texture side accepted from a scene source.
pub const MAX_TEXTURE_DIMENSION: u32 = 8192;
/// Largest compressed texture file read into memory.
pub const MAX_TEXTURE_FILE_BYTES: u64 = 128 * 1024 * 1024;
/// Largest RGBA memory taken by a single decoded texture.
pub const MAX_SINGLE_TEXTURE_BYTES: u64 = 256 * 1024 * 1024;
/// Largest RGBA memory taken by all decoded textures of one scene.
pub const MAX_TOTAL_TEXTURE_BYTES: u64 = 512 * 1024 * 1024;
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
    /// Reads a scene-relative file. Folder sources resolve symlinks and refuse
    /// anything that escapes the scene folder; package sources enforce an entry
    /// size cap before allocating.
    fn read(&self, relative: &str) -> Result<Vec<u8>, String> {
        match self {
            Source::Package(pkg) => {
                let entry = pkg
                    .resolve_path(relative)
                    .ok_or_else(|| "not found".to_string())?;
                if entry.size > MAX_TEXTURE_FILE_BYTES {
                    return Err(format!(
                        "texture file is too large ({} bytes, limit {MAX_TEXTURE_FILE_BYTES})",
                        entry.size
                    ));
                }
                pkg.read_entry(relative).map_err(|e| e.to_string())
            }
            Source::Folder(dir) => {
                let candidate = dir.join(relative);
                let resolved = std::fs::canonicalize(&candidate)
                    .map_err(|_| "not found".to_string())?;
                if !resolved.starts_with(dir) {
                    return Err("texture path escapes the scene folder".to_string());
                }
                let meta = std::fs::metadata(&resolved).map_err(|_| "not found".to_string())?;
                if !meta.is_file() {
                    return Err("not found".to_string());
                }
                if meta.len() > MAX_TEXTURE_FILE_BYTES {
                    return Err(format!(
                        "texture file is too large ({} bytes, limit {MAX_TEXTURE_FILE_BYTES})",
                        meta.len()
                    ));
                }
                std::fs::read(&resolved).map_err(|e| e.to_string())
            }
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

/// Reads only the image header and enforces size and memory caps before any
/// pixel buffer is allocated.
fn probe_image(bytes: &[u8]) -> Result<(u32, u32), String> {
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let (w, h) = reader.into_dimensions().map_err(|e| e.to_string())?;
    if w == 0 || h == 0 {
        return Err("image has zero size".to_string());
    }
    if w > MAX_TEXTURE_DIMENSION || h > MAX_TEXTURE_DIMENSION {
        return Err(format!(
            "image {w}x{h} is larger than {MAX_TEXTURE_DIMENSION} pixels per side"
        ));
    }
    if texture_bytes(w, h) > MAX_SINGLE_TEXTURE_BYTES {
        return Err(format!(
            "image {w}x{h} needs more than {} MiB of memory",
            MAX_SINGLE_TEXTURE_BYTES / (1024 * 1024)
        ));
    }
    Ok((w, h))
}

fn texture_bytes(w: u32, h: u32) -> u64 {
    (w as u64)
        .saturating_mul(h as u64)
        .saturating_mul(4)
}

fn decode_image(bytes: &[u8]) -> Result<RgbaImage, String> {
    probe_image(bytes)?;
    let img = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    Ok(img.to_rgba8())
}

impl SceneRuntime {
    /// Loads a scene document and decodes its textures. `content` may be a
    /// `.pkg` file, a `scene.json` file, or a directory containing either.
    pub(crate) fn load(content: &Path) -> Result<Self, SceneError> {
        let (document, source) = if content.is_dir() {
            let root = content.canonicalize().map_err(SceneError::Io)?;
            let pkg_path = root.join("scene.pkg");
            if pkg_path.is_file() {
                let pkg = fe_pkg::Package::open(&pkg_path)?;
                let doc = SceneDocument::from_pkg(&pkg)?;
                (doc, Source::Package(pkg))
            } else {
                let json_path = root.join("scene.json");
                let text = read_text_limited(&json_path).map_err(|e| match e {
                    SceneError::Io(io) if io.kind() == std::io::ErrorKind::NotFound => {
                        SceneError::MissingEntry(json_path.display().to_string())
                    }
                    other => other,
                })?;
                (SceneDocument::from_json_str(&text)?, Source::Folder(root))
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
                let text = read_text_limited(content)?;
                let doc = SceneDocument::from_json_str(&text)?;
                let parent = content
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or_else(|| Path::new("."));
                let root = parent.canonicalize().map_err(SceneError::Io)?;
                (doc, Source::Folder(root))
            }
        };

        let mut cache: std::collections::HashMap<String, Option<Arc<RgbaImage>>> =
            std::collections::HashMap::new();
        let mut unsupported_textures: Vec<String> = Vec::new();
        let mut runtime_warnings: Vec<String> = Vec::new();
        let mut textures: Vec<Option<Arc<RgbaImage>>> = Vec::with_capacity(document.layers.len());
        let mut drawable_layers = 0usize;
        let mut total_texture_bytes = 0u64;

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
            let mut missing_error: Option<String> = None;
            let mut decode_error: Option<String> = None;
            for candidate in &candidates {
                let bytes = match source.read(candidate) {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        if err == "not found" {
                            missing_error.get_or_insert(err);
                        } else {
                            decode_error.get_or_insert(err);
                        }
                        continue;
                    }
                };
                match probe_image(&bytes) {
                    Ok((w, h)) => {
                        let need = texture_bytes(w, h);
                        if total_texture_bytes.saturating_add(need) > MAX_TOTAL_TEXTURE_BYTES {
                            decode_error.get_or_insert_with(|| {
                                format!(
                                    "scene texture memory limit ({} MiB) reached",
                                    MAX_TOTAL_TEXTURE_BYTES / (1024 * 1024)
                                )
                            });
                            continue;
                        }
                        match decode_image(&bytes) {
                            Ok(img) => {
                                total_texture_bytes = total_texture_bytes.saturating_add(need);
                                loaded = Some(Arc::new(img));
                                break;
                            }
                            Err(err) => {
                                decode_error.get_or_insert(err);
                            }
                        }
                    }
                    Err(err) => {
                        decode_error.get_or_insert(err);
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
                    let why = decode_error
                        .or(missing_error)
                        .unwrap_or_else(|| "not found".to_string());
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
    if !time.is_finite() {
        return [0.0, 0.0];
    }
    let px = if parallax[0].is_finite() { parallax[0] } else { 0.0 };
    let py = if parallax[1].is_finite() { parallax[1] } else { 0.0 };
    let phase = time * PARALLAX_RATE_X;
    [
        px * PARALLAX_AMPLITUDE * phase.sin(),
        py * PARALLAX_AMPLITUDE * (time * PARALLAX_RATE_Y).sin(),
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
    // Guard against hand-built documents with zero, negative or non-finite
    // projection sizes so callers never divide by zero or overflow to infinity.
    let dw = if doc.width.is_finite() && doc.width >= 1.0 {
        doc.width
    } else {
        1920.0
    };
    let dh = if doc.height.is_finite() && doc.height >= 1.0 {
        doc.height
    } else {
        1080.0
    };
    let ow = out_w.max(1) as f32;
    let oh = out_h.max(1) as f32;
    let fit = (ow / dw).max(oh / dh);
    let off_x = (ow - dw * fit) * 0.5;
    let off_y = (oh - dh * fit) * 0.5;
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
    let pixels = (width as u64).saturating_mul(height as u64);
    if pixels > MAX_PREVIEW_PIXELS {
        return Err(SceneError::InvalidScene(format!(
            "preview size {width}x{height} has more than {MAX_PREVIEW_PIXELS} pixels"
        )));
    }
    let doc = &runtime.document;
    let (fit, off_x, off_y) = scene_projection(doc, width, height);

    // Clear over black: an opaque canvas. Alpha in clear_color fades toward black.
    let clear = doc.clear_color;
    let unit = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
    let clear_a = unit(clear[3]);
    let cr = ((unit(clear[0]) * clear_a) * 255.0).round() as u8;
    let cg = ((unit(clear[1]) * clear_a) * 255.0).round() as u8;
    let cb = ((unit(clear[2]) * clear_a) * 255.0).round() as u8;
    let background = [cr as f32 / 255.0, cg as f32 / 255.0, cb as f32 / 255.0, 1.0];
    let mut canvas: Vec<[f32; 4]> = Vec::new();
    canvas
        .try_reserve_exact(pixels as usize)
        .map_err(|_| SceneError::Render("could not allocate preview canvas".into()))?;
    canvas.resize(pixels as usize, background);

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
    if !fit.is_finite() || fit <= 0.0 {
        return;
    }
    if !layer.origin[0].is_finite()
        || !layer.origin[1].is_finite()
        || !layer.scale[0].is_finite()
        || !layer.scale[1].is_finite()
        || !layer.angles_deg[2].is_finite()
    {
        return;
    }
    let opacity = if layer.alpha.is_finite() {
        layer.alpha.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if opacity <= 0.0 {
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
        if layer.color[0].is_finite() { layer.color[0].clamp(0.0, 4.0) } else { 0.0 },
        if layer.color[1].is_finite() { layer.color[1].clamp(0.0, 4.0) } else { 0.0 },
        if layer.color[2].is_finite() { layer.color[2].clamp(0.0, 4.0) } else { 0.0 },
    ];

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
