//! Software reference compositor. Renders textured, text and particle scene
//! layers from a parsed package or folder without any GPU. Used for tests and
//! headless previews, and as the readable definition of the coordinate
//! conventions the wgpu runner follows.
//!
//! Supported layer effects (applied to the layer's rendered patch before it
//! is composited): `pulse`, `tint`, `bloom`, `blur`, `twist`/`warp`,
//! `wave`/`water` and `shake`. Layer timelines animate `scale`, `alpha` and
//! `rotation`. Audio bands (`bass`, `mid`, `treble`) drive `pulse`, emitters
//! and per-layer brightness.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use fe_audio::Spectrum;
use image::RgbaImage;
#[cfg(test)]
use image::Rgba;

use crate::audio::band_level;
use crate::model::{
    normalize_scene_ref, read_text_limited, timeline_value, LayerKind, SceneDocument, SceneLayer,
};
use crate::particles::{parse_particle_spec, simulate, ParticleSpec};
use crate::shader::{validate_wgsl, MAX_SHADER_BYTES};
use crate::text::rasterize_text;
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
/// Largest particle definition file accepted from a scene source.
pub const MAX_PARTICLE_FILE_BYTES: u64 = 1024 * 1024;
/// Output-pixel parallax amplitude at full layer parallax factor.
pub const PARALLAX_AMPLITUDE: f32 = 3.0;
/// Parallax sway rate for X and Y. Chosen so sway is zero at `time = 0`.
const PARALLAX_RATE_X: f32 = 0.7;
const PARALLAX_RATE_Y: f32 = 0.7;
/// Audio pulse amplitude at full effect amount and full band level.
const PULSE_STRENGTH: f32 = 0.10;
/// Shake amplitude in output pixels at amount 1.0.
const SHAKE_AMPLITUDE: f32 = 6.0;
/// Brightest radius (in pixels) any blur or bloom pass uses.
const MAX_BLUR_RADIUS: u32 = 24;

/// Texture bytes loaded from a package or a folder.
pub(crate) struct SceneRuntime {
    pub document: SceneDocument,
    /// Same length as `document.layers`; decoded image or generated text
    /// texture for image and text layers.
    pub textures: Vec<Option<Arc<RgbaImage>>>,
    /// Same length as `document.layers`; validated custom WGSL source.
    pub shaders: Vec<Option<String>>,
    /// Visible image, text and particle layers that will be drawn.
    pub drawable_layers: usize,
    pub unsupported_textures: Vec<String>,
    pub unsupported_shaders: Vec<String>,
    pub runtime_warnings: Vec<String>,
}

/// Optional per-frame inputs for the CPU compositor.
#[derive(Clone, Copy)]
pub(crate) struct FrameInputs<'a> {
    pub spectrum: Option<&'a Spectrum>,
    pub reduced_motion: bool,
    pub brightness: f32,
}

impl Default for FrameInputs<'_> {
    fn default() -> Self {
        Self {
            spectrum: None,
            reduced_motion: false,
            brightness: 1.0,
        }
    }
}

enum Source {
    Package(fe_pkg::Package),
    Folder(PathBuf),
}

impl Source {
    /// Reads a scene-relative file with a byte cap. Folder sources resolve
    /// symlinks and refuse anything that escapes the scene folder; package
    /// sources enforce the entry size cap before allocating.
    fn read_limited(&self, relative: &str, limit: u64) -> Result<Vec<u8>, String> {
        match self {
            Source::Package(pkg) => {
                let entry = pkg
                    .resolve_path(relative)
                    .ok_or_else(|| "not found".to_string())?;
                if entry.size > limit {
                    return Err(format!(
                        "file is too large ({} bytes, limit {limit})",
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
                    return Err("path escapes the scene folder".to_string());
                }
                let meta = std::fs::metadata(&resolved).map_err(|_| "not found".to_string())?;
                if !meta.is_file() {
                    return Err("not found".to_string());
                }
                if meta.len() > limit {
                    return Err(format!(
                        "file is too large ({} bytes, limit {limit})",
                        meta.len()
                    ));
                }
                std::fs::read(&resolved).map_err(|e| e.to_string())
            }
        }
    }

    fn read(&self, relative: &str) -> Result<Vec<u8>, String> {
        self.read_limited(relative, MAX_TEXTURE_FILE_BYTES)
    }
}

fn has_image_extension(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".webp", ".bmp", ".gif", ".tex"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

fn texture_candidates(raw: &str) -> Vec<String> {
    let Some(normalized) = normalize_scene_ref(raw) else {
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
        let (mut document, source) = if content.is_dir() {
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
        let mut unsupported_shaders: Vec<String> = Vec::new();
        let mut runtime_warnings: Vec<String> = Vec::new();
        let mut textures: Vec<Option<Arc<RgbaImage>>> = Vec::with_capacity(document.layers.len());
        let mut shaders: Vec<Option<String>> = Vec::with_capacity(document.layers.len());
        let mut drawable_layers = 0usize;
        let mut total_texture_bytes = 0u64;

        for layer in &mut document.layers {
            // Custom shader source.
            let mut shader_source = None;
            if let Some(shader_ref) = layer.shader.clone() {
                match source.read_limited(&shader_ref, MAX_SHADER_BYTES as u64 + 1) {
                    Ok(bytes) => match String::from_utf8(bytes) {
                        Ok(text) => match validate_wgsl(&text) {
                            Ok(validated) => shader_source = Some(validated.source),
                            Err(why) => {
                                runtime_warnings.push(format!(
                                    "shader '{shader_ref}' is invalid ({why}); using the built-in pipeline"
                                ));
                                unsupported_shaders.push(shader_ref.clone());
                            }
                        },
                        Err(_) => {
                            runtime_warnings.push(format!(
                                "shader '{shader_ref}' is not valid UTF-8; using the built-in pipeline"
                            ));
                            unsupported_shaders.push(shader_ref.clone());
                        }
                    },
                    Err(err) => {
                        runtime_warnings.push(format!(
                            "shader '{shader_ref}' was skipped ({err}); using the built-in pipeline"
                        ));
                        unsupported_shaders.push(shader_ref.clone());
                    }
                }
            }
            shaders.push(shader_source);

            match layer.kind.clone() {
                LayerKind::Text => {
                    let spec = layer.text.clone().unwrap_or_default();
                    let texture = rasterize_text(&spec.text, spec.font_size).map(Arc::new);
                    if texture.is_some() && SceneDocument::is_renderable_text(layer) {
                        drawable_layers += 1;
                    }
                    textures.push(texture);
                }
                LayerKind::Particle => {
                    if let Some(path) = layer.particle_ref.clone() {
                        let label = layer.name.clone().unwrap_or_else(|| path.clone());
                        match source.read_limited(&path, MAX_PARTICLE_FILE_BYTES) {
                            Ok(bytes) => match serde_json::from_slice::<serde_json::Value>(&bytes) {
                                Ok(value) => {
                                    let color = [
                                        layer.color[0].clamp(0.0, 1.0),
                                        layer.color[1].clamp(0.0, 1.0),
                                        layer.color[2].clamp(0.0, 1.0),
                                    ];
                                    layer.particle = Some(parse_particle_spec(&value, color));
                                }
                                Err(err) => runtime_warnings.push(format!(
                                    "{label}: particle file '{path}' is not valid JSON ({err}); using defaults"
                                )),
                            },
                            Err(err) => runtime_warnings.push(format!(
                                "{label}: particle file '{path}' was skipped ({err}); using defaults"
                            )),
                        }
                    }
                    if layer.particle.is_none() {
                        layer.particle = Some(ParticleSpec::default());
                    }
                    if SceneDocument::is_renderable_particle(layer) {
                        drawable_layers += 1;
                    }
                    textures.push(None);
                }
                LayerKind::Image => {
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
                LayerKind::Unsupported(_) => {
                    textures.push(None);
                }
            }
        }

        Ok(SceneRuntime {
            document,
            textures,
            shaders,
            drawable_layers,
            unsupported_textures,
            unsupported_shaders,
            runtime_warnings,
        })
    }

    /// Full compatibility report including texture, particle and shader
    /// loading results.
    pub fn report(&self) -> crate::model::CompatibilityReport {
        let mut report = self.document.report();
        report.unsupported_textures = self.unsupported_textures.clone();
        report.unsupported_shaders = self.unsupported_shaders.clone();
        report.shader_layers = self.shaders.iter().filter(|s| s.is_some()).count();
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
    render_runtime_with(runtime, width, height, time, FrameInputs::default())
}

pub(crate) fn render_runtime_with(
    runtime: &SceneRuntime,
    width: u32,
    height: u32,
    time: f32,
    inputs: FrameInputs<'_>,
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
    let time = if time.is_finite() { time } else { 0.0 };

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

    for (index, (layer, texture)) in doc.layers.iter().zip(runtime.textures.iter()).enumerate() {
        match layer.kind {
            LayerKind::Image | LayerKind::Text => {
                let Some(texture) = texture.as_deref() else {
                    continue;
                };
                let renderable = if layer.kind == LayerKind::Text {
                    SceneDocument::is_renderable_text(layer)
                } else {
                    SceneDocument::is_renderable_image(layer)
                };
                if !renderable {
                    continue;
                }
                composite_layer(
                    &mut canvas, width, height, layer, texture, fit, off_x, off_y, time, inputs,
                );
            }
            LayerKind::Particle => {
                render_particle_layer(
                    &mut canvas, width, height, layer, index as u64, fit, off_x, off_y, time, inputs,
                );
            }
            LayerKind::Unsupported(_) => {}
        }
    }

    let brightness = if inputs.brightness.is_finite() {
        inputs.brightness.clamp(0.1, 1.5)
    } else {
        1.0
    };
    let mut out = Vec::with_capacity(canvas.len() * 4);
    for px in canvas {
        out.push((px[0].clamp(0.0, 1.0) * brightness * 255.0).clamp(0.0, 255.0).round() as u8);
        out.push((px[1].clamp(0.0, 1.0) * brightness * 255.0).clamp(0.0, 255.0).round() as u8);
        out.push((px[2].clamp(0.0, 1.0) * brightness * 255.0).clamp(0.0, 255.0).round() as u8);
        out.push(255);
    }
    let image = RgbaImage::from_raw(width, height, out)
        .ok_or_else(|| SceneError::Render("could not allocate preview image".into()))?;
    Ok(image)
}

/// Audio level for a layer: the layer's band, else the emitter band, else 0
/// when no spectrum is available.
fn layer_audio_level(layer: &SceneLayer, spectrum: Option<&Spectrum>) -> f32 {
    let Some(spectrum) = spectrum else {
        return 0.0;
    };
    let band = layer
        .audio_band
        .as_deref()
        .or_else(|| {
            layer
                .particle
                .as_ref()
                .map(|p| p.audio_band.as_str())
                .filter(|b| !b.is_empty())
        })
        .filter(|b| !b.trim().is_empty());
    match band {
        Some(band) => band_level(spectrum, band),
        None => crate::audio::low_level(spectrum),
    }
}

fn layer_audio_driven(layer: &SceneLayer) -> bool {
    layer.audio_band.is_some()
        || layer.has_effect("pulse")
        || layer
            .particle
            .as_ref()
            .map(|p| !p.audio_band.is_empty())
            .unwrap_or(false)
}

#[allow(clippy::too_many_arguments)]
fn composite_layer(
    canvas: &mut [[f32; 4]],
    out_w: u32,
    out_h: u32,
    layer: &SceneLayer,
    texture: &RgbaImage,
    fit: f32,
    off_x: f32,
    off_y: f32,
    time: f32,
    inputs: FrameInputs<'_>,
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
    // Timeline animation: scale multiplier, alpha multiplier, extra rotation.
    let timeline_scale = timeline_value(layer, "scale", time)
        .map(|v| v.clamp(0.0, 16.0))
        .unwrap_or(1.0);
    let timeline_alpha = timeline_value(layer, "alpha", time)
        .map(|v| v.clamp(0.0, 1.0))
        .unwrap_or(1.0);
    let timeline_rotation = timeline_value(layer, "rotation", time)
        .map(|v| if v.is_finite() { v.clamp(-3600.0, 3600.0) } else { 0.0 })
        .unwrap_or(0.0);
    let opacity = if layer.alpha.is_finite() {
        layer.alpha.clamp(0.0, 1.0)
    } else {
        0.0
    } * timeline_alpha;
    if opacity <= 0.0 {
        return;
    }

    let audio_level = if layer_audio_driven(layer) {
        layer_audio_level(layer, inputs.spectrum)
    } else {
        0.0
    };
    let pulse_amount = layer.effect_amount("pulse").filter(|_| !inputs.reduced_motion);
    let pulse_scale = pulse_amount
        .map(|amount| 1.0 + PULSE_STRENGTH * amount * audio_level)
        .unwrap_or(1.0);
    // A layer that names an audio band but has no pulse effect gets a gentle
    // brightness lift driven by the band instead.
    let audio_brightness = if layer.audio_band.is_some() && pulse_amount.is_none() {
        1.0 + 0.35 * audio_level
    } else {
        1.0
    };
    let shake = layer.effect_amount("shake").unwrap_or(0.0);

    // Natural texture size multiplied by layer scale, in output pixels.
    let base_w = tw * layer.scale[0] * fit * timeline_scale * pulse_scale;
    let base_h = th * layer.scale[1] * fit * timeline_scale * pulse_scale;
    if base_w.abs() < 1e-6 || base_h.abs() < 1e-6 {
        return;
    }

    let sway = if inputs.reduced_motion {
        [0.0, 0.0]
    } else {
        parallax_offset(layer.parallax, time)
    };
    let mut cx = layer.origin[0] * fit + off_x + sway[0];
    let mut cy = layer.origin[1] * fit + off_y + sway[1];
    if shake > 0.0 && !inputs.reduced_motion {
        cx += SHAKE_AMPLITUDE * shake * (time * 37.0).sin();
        cy += SHAKE_AMPLITUDE * shake * (time * 29.0).cos();
    }
    let theta = (layer.angles_deg[2] + timeline_rotation).to_radians();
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

    let patch_w = (x_end - x_start) as usize;
    let patch_h = (y_end - y_start) as usize;
    let mut patch: Vec<[f32; 4]> = vec![[0.0; 4]; patch_w * patch_h];

    // 1. Sample the transformed texture into a straight-alpha RGBA patch.
    for py_out in 0..patch_h {
        let y = y_start + py_out as u32;
        let py = y as f32 + 0.5 - cy;
        for px_out in 0..patch_w {
            let x = x_start + px_out as u32;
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
            patch[py_out * patch_w + px_out] = [
                (s.r * tint[0] * audio_brightness).clamp(0.0, 4.0),
                (s.g * tint[1] * audio_brightness).clamp(0.0, 4.0),
                (s.b * tint[2] * audio_brightness).clamp(0.0, 4.0),
                s.a.clamp(0.0, 1.0),
            ];
        }
    }

    // 2. Apply spatial effects in the order they are listed.
    let mut patch = Patch {
        width: patch_w,
        height: patch_h,
        pixels: patch,
    };
    for spec in &layer.effect_specs {
        match spec.canonical() {
            Some("blur") => blur_patch(&mut patch, spec.amount),
            Some("bloom") => bloom_patch(&mut patch, spec.amount),
            Some("twist") => twist_patch(&mut patch, spec.amount),
            Some("wave") => wave_patch(&mut patch, spec.amount, time),
            Some("tint") => tint_patch(&mut patch, spec),
            // `pulse` (scale) and `shake` (offset) were applied above.
            _ => {}
        }
    }

    // 3. Composite the patch over the canvas.
    for py_out in 0..patch.height {
        let row = ((y_start + py_out as u32) * out_w) as usize + x_start as usize;
        for px_out in 0..patch.width {
            let src = patch.pixels[py_out * patch.width + px_out];
            let src_a = (src[3] * opacity).clamp(0.0, 1.0);
            if src_a <= 0.0 {
                continue;
            }
            let dst = &mut canvas[row + px_out];
            let inv = 1.0 - src_a;
            dst[0] = (src[0] * src_a + dst[0] * inv).clamp(0.0, 1.0);
            dst[1] = (src[1] * src_a + dst[1] * inv).clamp(0.0, 1.0);
            dst[2] = (src[2] * src_a + dst[2] * inv).clamp(0.0, 1.0);
            dst[3] = 1.0;
        }
    }
}

struct Patch {
    width: usize,
    height: usize,
    pixels: Vec<[f32; 4]>,
}

fn blur_radius(amount: f32) -> usize {
    if !amount.is_finite() {
        return 0;
    }
    let radius = (amount.abs() * 6.0).round() as u32;
    radius.min(MAX_BLUR_RADIUS) as usize
}

/// Separable box blur over straight-alpha RGBA pixels (premultiplied during
/// the blur so transparent pixels do not bleed their colour).
fn box_blur(pixels: &mut [[f32; 4]], width: usize, height: usize, radius: usize) {
    if radius == 0 || width == 0 || height == 0 {
        return;
    }
    for px in pixels.iter_mut() {
        let a = px[3].clamp(0.0, 1.0);
        px[0] *= a;
        px[1] *= a;
        px[2] *= a;
    }
    // Horizontal pass with per-row prefix sums (clamped window edges).
    let mut temp = vec![[0.0f32; 4]; pixels.len()];
    let mut prefix = vec![0.0f32; width + 1];
    for y in 0..height {
        let row = y * width;
        for c in 0..4 {
            prefix[0] = 0.0;
            for x in 0..width {
                prefix[x + 1] = prefix[x] + pixels[row + x][c];
            }
            for x in 0..width {
                let lo = x.saturating_sub(radius);
                let hi = (x + radius + 1).min(width);
                temp[row + x][c] = (prefix[hi] - prefix[lo]) / (hi - lo).max(1) as f32;
            }
        }
    }
    // Vertical pass with per-column prefix sums.
    let mut column = vec![0.0f32; height + 1];
    for x in 0..width {
        for c in 0..4 {
            column[0] = 0.0;
            for y in 0..height {
                column[y + 1] = column[y] + temp[y * width + x][c];
            }
            for y in 0..height {
                let lo = y.saturating_sub(radius);
                let hi = (y + radius + 1).min(height);
                pixels[y * width + x][c] =
                    (column[hi] - column[lo]) / (hi - lo).max(1) as f32;
            }
        }
    }
    for px in pixels.iter_mut() {
        let a = px[3].clamp(0.0, 1.0);
        if a > 1e-6 {
            px[0] /= a;
            px[1] /= a;
            px[2] /= a;
        } else {
            px[0] = 0.0;
            px[1] = 0.0;
            px[2] = 0.0;
        }
    }
}

fn blur_patch(patch: &mut Patch, amount: f32) {
    let radius = blur_radius(amount);
    box_blur(&mut patch.pixels, patch.width, patch.height, radius);
}

fn bloom_patch(patch: &mut Patch, amount: f32) {
    if !amount.is_finite() || amount <= 0.0 || patch.pixels.is_empty() {
        return;
    }
    let radius = blur_radius(amount).max(1);
    // Bright-pass: keep luminance above 0.6, scaled by pixel alpha.
    let mut bright: Vec<[f32; 4]> = patch
        .pixels
        .iter()
        .map(|px| {
            let lum = (px[0] * 0.299 + px[1] * 0.587 + px[2] * 0.114).max(0.0);
            let excess = (lum - 0.6).max(0.0);
            let scale = if lum > 1e-6 { excess / lum } else { 0.0 };
            let alpha = if excess > 0.0 { px[3] } else { 0.0 };
            [px[0] * scale, px[1] * scale, px[2] * scale, alpha]
        })
        .collect();
    box_blur(&mut bright, patch.width, patch.height, radius);
    let strength = amount.clamp(0.0, 4.0);
    for (px, glow) in patch.pixels.iter_mut().zip(bright.iter()) {
        px[0] = (px[0] + glow[0] * strength).clamp(0.0, 4.0);
        px[1] = (px[1] + glow[1] * strength).clamp(0.0, 4.0);
        px[2] = (px[2] + glow[2] * strength).clamp(0.0, 4.0);
        // The glow also adds coverage so it is visible over transparent areas.
        px[3] = (px[3] + glow[3] * strength).clamp(0.0, 1.0);
    }
}

fn twist_patch(patch: &mut Patch, amount: f32) {
    if !amount.is_finite() || amount <= 0.0 || patch.width < 2 || patch.height < 2 {
        return;
    }
    let w = patch.width;
    let h = patch.height;
    let cx = (w as f32 - 1.0) * 0.5;
    let cy = (h as f32 - 1.0) * 0.5;
    let max_r = (cx * cx + cy * cy).sqrt().max(1e-6);
    let max_angle = amount.clamp(0.0, 4.0) * 1.5;
    let src = patch.pixels.clone();
    let mut out = patch.pixels.clone();
    for y in 0..h {
        for x in 0..w {
            let dx = x as f32 - cx;
            let dy = y as f32 - cy;
            let r = (dx * dx + dy * dy).sqrt() / max_r;
            if r >= 1.0 {
                continue;
            }
            let angle = max_angle * (1.0 - r);
            let (sin_a, cos_a) = (-angle).sin_cos();
            let sx = cx + dx * cos_a - dy * sin_a;
            let sy = cy + dx * sin_a + dy * cos_a;
            out[y * w + x] = bilinear_at(&src, w, h, sx, sy);
        }
    }
    patch.pixels = out;
}

fn wave_patch(patch: &mut Patch, amount: f32, time: f32) {
    if !amount.is_finite() || amount <= 0.0 || patch.width < 2 || patch.height < 2 {
        return;
    }
    let w = patch.width;
    let h = patch.height;
    let amp = amount.clamp(0.0, 4.0) * (h as f32 * 0.05).max(1.0);
    let freq = std::f32::consts::TAU / (w as f32 * 0.5).max(1.0);
    let phase = if time.is_finite() { time * 3.0 } else { 0.0 };
    let src = patch.pixels.clone();
    let mut out = patch.pixels.clone();
    for y in 0..h {
        for x in 0..w {
            let offset = amp * (x as f32 * freq + phase).sin();
            let sy = y as f32 + offset;
            if sy < 0.0 || sy > (h - 1) as f32 {
                out[y * w + x] = [0.0; 4];
                continue;
            }
            out[y * w + x] = bilinear_at(&src, w, h, x as f32, sy);
        }
    }
    patch.pixels = out;
}

fn bilinear_at(src: &[[f32; 4]], w: usize, h: usize, x: f32, y: f32) -> [f32; 4] {
    if w == 0 || h == 0 {
        return [0.0; 4];
    }
    let x = x.clamp(0.0, (w - 1) as f32);
    let y = y.clamp(0.0, (h - 1) as f32);
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let p00 = src[y0 * w + x0];
    let p10 = src[y0 * w + x1];
    let p01 = src[y1 * w + x0];
    let p11 = src[y1 * w + x1];
    let mut out = [0.0f32; 4];
    for c in 0..4 {
        let top = p00[c] * (1.0 - fx) + p10[c] * fx;
        let bottom = p01[c] * (1.0 - fx) + p11[c] * fx;
        out[c] = top * (1.0 - fy) + bottom * fy;
    }
    out
}

fn tint_patch(patch: &mut Patch, spec: &crate::model::EffectSpec) {
    let color = spec.color.unwrap_or([1.0, 0.8, 0.6]);
    let amount = spec.amount.clamp(0.0, 4.0);
    let factor = [
        (1.0 + (color[0].clamp(0.0, 4.0) - 1.0) * amount).clamp(0.0, 4.0),
        (1.0 + (color[1].clamp(0.0, 4.0) - 1.0) * amount).clamp(0.0, 4.0),
        (1.0 + (color[2].clamp(0.0, 4.0) - 1.0) * amount).clamp(0.0, 4.0),
    ];
    for px in patch.pixels.iter_mut() {
        px[0] = (px[0] * factor[0]).clamp(0.0, 4.0);
        px[1] = (px[1] * factor[1]).clamp(0.0, 4.0);
        px[2] = (px[2] * factor[2]).clamp(0.0, 4.0);
    }
}

#[allow(clippy::too_many_arguments)]
fn render_particle_layer(
    canvas: &mut [[f32; 4]],
    out_w: u32,
    out_h: u32,
    layer: &SceneLayer,
    seed: u64,
    fit: f32,
    off_x: f32,
    off_y: f32,
    time: f32,
    inputs: FrameInputs<'_>,
) {
    if !SceneDocument::is_renderable_particle(layer) || !fit.is_finite() || fit <= 0.0 {
        return;
    }
    let Some(spec) = layer.particle.as_ref() else {
        return;
    };
    let timeline_scale = timeline_value(layer, "scale", time)
        .map(|v| v.clamp(0.0, 16.0))
        .unwrap_or(1.0);
    let timeline_alpha = timeline_value(layer, "alpha", time)
        .map(|v| v.clamp(0.0, 1.0))
        .unwrap_or(1.0);
    let opacity = if layer.alpha.is_finite() {
        layer.alpha.clamp(0.0, 1.0)
    } else {
        0.0
    } * timeline_alpha;
    if opacity <= 0.0 {
        return;
    }
    let sway = if inputs.reduced_motion {
        [0.0, 0.0]
    } else {
        parallax_offset(layer.parallax, time)
    };
    let origin = [
        layer.origin[0] * fit + off_x + sway[0],
        layer.origin[1] * fit + off_y + sway[1],
    ];
    let band = layer_audio_level(layer, inputs.spectrum);
    let sim_time = if inputs.reduced_motion { 0.0 } else { time };
    let particles = simulate(spec, origin, sim_time, seed, band);
    let color = [
        (layer.color[0].clamp(0.0, 4.0) * spec.color[0]).clamp(0.0, 4.0),
        (layer.color[1].clamp(0.0, 4.0) * spec.color[1]).clamp(0.0, 4.0),
        (layer.color[2].clamp(0.0, 4.0) * spec.color[2]).clamp(0.0, 4.0),
    ];
    for particle in particles {
        let cx = origin[0] + particle.offset[0] * fit * timeline_scale;
        let cy = origin[1] + particle.offset[1] * fit * timeline_scale;
        let radius = particle.radius * fit * timeline_scale + 0.5;
        if !cx.is_finite() || !cy.is_finite() || radius <= 0.0 {
            continue;
        }
        let alpha = (particle.alpha * spec.alpha * opacity).clamp(0.0, 1.0);
        if alpha <= 0.0 {
            continue;
        }
        let x0 = ((cx - radius).floor() as i64).max(0) as u32;
        let x1 = ((cx + radius).ceil() as i64).min(out_w as i64).max(0) as u32;
        let y0 = ((cy - radius).floor() as i64).max(0) as u32;
        let y1 = ((cy + radius).ceil() as i64).min(out_h as i64).max(0) as u32;
        if x0 >= x1 || y0 >= y1 {
            continue;
        }
        for y in y0..y1 {
            let dy = (y as f32 + 0.5 - cy) / radius;
            let row = (y * out_w) as usize;
            for x in x0..x1 {
                let dx = (x as f32 + 0.5 - cx) / radius;
                let d2 = dx * dx + dy * dy;
                if d2 >= 1.0 {
                    continue;
                }
                let falloff = 1.0 - d2;
                let src_a = (falloff * falloff * alpha).clamp(0.0, 1.0);
                let dst = &mut canvas[row + x as usize];
                for c in 0..3 {
                    dst[c] = (color[c] * src_a + dst[c] * (1.0 - src_a)).clamp(0.0, 1.0);
                }
                dst[3] = 1.0;
            }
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

/// Loads `content` and renders one frame with an optional audio spectrum.
pub(crate) fn render_preview_with_audio(
    content: &Path,
    width: u32,
    height: u32,
    time: f32,
    spectrum: Option<&Spectrum>,
) -> Result<RgbaImage, SceneError> {
    let runtime = SceneRuntime::load(content)?;
    render_runtime_with(
        &runtime,
        width,
        height,
        time,
        FrameInputs {
            spectrum,
            reduced_motion: false,
            brightness: 1.0,
        },
    )
}

/// Builds a solid-color RGBA texture for tests.
#[cfg(test)]
pub(crate) fn solid(width: u32, height: u32, color: [u8; 4]) -> Arc<RgbaImage> {
    Arc::new(RgbaImage::from_pixel(width, height, Rgba(color)))
}

#[cfg(test)]
mod effect_tests {
    use super::*;

    fn patch_from(pixels: Vec<[f32; 4]>, width: usize, height: usize) -> Patch {
        Patch {
            width,
            height,
            pixels,
        }
    }

    #[test]
    fn box_blur_spreads_colour_and_keeps_alpha() {
        let mut pixels = vec![[0.0; 4]; 5 * 5];
        pixels[2 * 5 + 2] = [1.0, 0.0, 0.0, 1.0];
        box_blur(&mut pixels, 5, 5, 1);
        let center = pixels[2 * 5 + 2];
        let neighbor = pixels[2 * 5 + 1];
        // The blur spreads coverage (alpha) evenly over the 3x3 box while the
        // straight-alpha colour stays pure red.
        assert!((center[3] - 1.0 / 9.0).abs() < 1e-5);
        assert!((neighbor[3] - 1.0 / 9.0).abs() < 1e-5);
        assert!((center[0] - 1.0).abs() < 1e-5);
        assert!((neighbor[0] - 1.0).abs() < 1e-5);
        assert!(neighbor[1] == 0.0 && neighbor[2] == 0.0);
        // A pixel outside the 3x3 box stays fully transparent.
        assert_eq!(pixels[0][3], 0.0);
        assert_eq!(pixels[2 * 5][3], 0.0);
        // Zero radius is a no-op.
        let mut unchanged = vec![[0.5, 0.25, 0.125, 1.0]; 4];
        box_blur(&mut unchanged, 2, 2, 0);
        assert_eq!(unchanged[0], [0.5, 0.25, 0.125, 1.0]);
    }

    #[test]
    fn blur_patch_softens_edges_and_respects_amount() {
        let mut pixels = vec![[1.0, 1.0, 1.0, 1.0]; 7 * 7];
        let mut soft = patch_from(pixels.clone(), 7, 7);
        blur_patch(&mut soft, 1.0);
        // White everywhere stays white.
        assert!((soft.pixels[24][0] - 1.0).abs() < 1e-5);
        pixels[24] = [0.0, 0.0, 0.0, 1.0];
        let mut hard = patch_from(pixels, 7, 7);
        blur_patch(&mut hard, 1.0);
        assert!(hard.pixels[24][0] > 0.0 && hard.pixels[24][0] < 1.0);
        assert!(hard.pixels[23][0] < 1.0);
    }

    #[test]
    fn bloom_adds_glow_around_bright_pixels_only() {
        // A white pixel on black: bloom brightens its neighbours.
        let mut pixels = vec![[0.0, 0.0, 0.0, 1.0]; 9 * 9];
        pixels[4 * 9 + 4] = [1.0, 1.0, 1.0, 1.0];
        let mut bloomed = patch_from(pixels.clone(), 9, 9);
        bloom_patch(&mut bloomed, 1.0);
        assert!(bloomed.pixels[4 * 9 + 5][0] > 0.0);
        assert!(bloomed.pixels[4 * 9 + 4][0] > 1.0);
        // Dim pixels (below the 0.6 threshold) do not glow.
        let dim = vec![[0.3, 0.3, 0.3, 1.0]; 9 * 9];
        let mut dimmed = patch_from(dim.clone(), 9, 9);
        bloom_patch(&mut dimmed, 1.0);
        assert_eq!(dimmed.pixels[0], dim[0]);
        // Zero amount leaves the patch unchanged.
        let mut none = patch_from(pixels.clone(), 9, 9);
        bloom_patch(&mut none, 0.0);
        assert_eq!(none.pixels, pixels);
    }

    #[test]
    fn twist_rotates_around_the_center() {
        // Left half red, right half blue, 17x17: a twist moves colour across the
        // vertical center line away from the center.
        let mut pixels = vec![[0.0; 4]; 17 * 17];
        for y in 0..17 {
            for x in 0..17 {
                pixels[y * 17 + x] = if x < 8 { [1.0, 0.0, 0.0, 1.0] } else { [0.0, 0.0, 1.0, 1.0] };
            }
        }
        let mut twisted = patch_from(pixels.clone(), 17, 17);
        twist_patch(&mut twisted, 1.0);
        // The outer corners (r >= 1) are untouched.
        assert_eq!(twisted.pixels[0], pixels[0]);
        // Somewhere between the center and the edge the colour changed.
        let changed = twisted
            .pixels
            .iter()
            .zip(pixels.iter())
            .filter(|(a, b)| a != b)
            .count();
        assert!(changed > 10, "changed {changed} pixels");
        // The center pixel maps to itself (dx = dy = 0 regardless of angle).
        assert_eq!(twisted.pixels[8 * 17 + 8], pixels[8 * 17 + 8]);
        // Amount 0 is a no-op.
        let mut untouched = patch_from(pixels.clone(), 17, 17);
        twist_patch(&mut untouched, 0.0);
        assert_eq!(untouched.pixels, pixels);
    }

    #[test]
    fn wave_shifts_rows_deterministically_with_time() {
        // Horizontal stripe pattern: shifting rows up/down changes pixels.
        let mut pixels = vec![[0.0; 4]; 16 * 16];
        for y in 0..16 {
            for x in 0..16 {
                pixels[y * 16 + x] = if y % 4 == 0 { [1.0, 0.0, 0.0, 1.0] } else { [0.0, 0.0, 0.0, 1.0] };
            }
        }
        let mut a = patch_from(pixels.clone(), 16, 16);
        wave_patch(&mut a, 1.0, 0.0);
        let mut b = patch_from(pixels.clone(), 16, 16);
        wave_patch(&mut b, 1.0, 0.0);
        assert_eq!(a.pixels, b.pixels, "deterministic for a given time");
        assert_ne!(a.pixels, pixels, "the wave moves the stripes");
        let mut c = patch_from(pixels.clone(), 16, 16);
        wave_patch(&mut c, 1.0, 1.0);
        assert_ne!(a.pixels, c.pixels, "time advances the wave");
        let mut zero = patch_from(pixels.clone(), 16, 16);
        wave_patch(&mut zero, 0.0, 2.0);
        assert_eq!(zero.pixels, pixels);
    }

    #[test]
    fn tint_multiplies_rgb_by_colour_and_amount() {
        let spec = crate::model::EffectSpec {
            name: "tint".into(),
            amount: 1.0,
            color: Some([0.5, 1.0, 0.0]),
        };
        let mut patch = patch_from(vec![[1.0, 1.0, 1.0, 1.0]; 4], 2, 2);
        tint_patch(&mut patch, &spec);
        assert_eq!(patch.pixels[0], [0.5, 1.0, 0.0, 1.0]);
        // Half amount blends halfway toward the tint.
        let half = crate::model::EffectSpec {
            amount: 0.5,
            ..spec
        };
        let mut patch = patch_from(vec![[1.0, 1.0, 1.0, 1.0]], 1, 1);
        tint_patch(&mut patch, &half);
        assert!((patch.pixels[0][0] - 0.75).abs() < 1e-6);
        // No colour uses the warm default.
        let mut patch = patch_from(vec![[1.0, 1.0, 1.0, 1.0]], 1, 1);
        tint_patch(
            &mut patch,
            &crate::model::EffectSpec {
                name: "tint".into(),
                amount: 1.0,
                color: None,
            },
        );
        assert_eq!(patch.pixels[0], [1.0, 0.8, 0.6, 1.0]);
    }
}
