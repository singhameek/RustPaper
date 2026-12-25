//! Tolerant parser and writer for Wallpaper Engine style 2D scene documents.
//!
//! The format is undocumented and changes between Wallpaper Engine releases.
//! This parser never fails on an unknown key, layer type or effect: it keeps
//! what it understands, records the rest in warnings and in the
//! [`CompatibilityReport`], and lets the renderer draw the base layers.
//!
//! [`SceneDocument::to_json`] writes the same subset back, so the scene editor
//! can save a project and reopen it.

use std::io::Read;
use std::path::Path;

use fe_pkg::Package;
use serde_json::{json, Map, Value};

use crate::particles::{parse_particle_spec, ParticleSpec};
use crate::SceneError;

/// Largest scene.json accepted from a package or folder. Real scenes are a
/// few kilobytes to a few megabytes; this bound keeps hostile files from
/// exhausting memory.
pub(crate) const MAX_SCENE_JSON_BYTES: usize = 16 * 1024 * 1024;
/// Largest number of layers parsed from one scene. Extra layers are ignored
/// with a warning instead of allocating unbounded memory.
pub(crate) const MAX_LAYERS: usize = 8192;
/// Largest number of effects collected from one layer or from the top level.
const MAX_EFFECTS_PER_LIST: usize = 64;
/// Largest number of timeline keyframes kept per layer.
pub const MAX_KEYFRAMES: usize = 256;
/// Projection sizes outside this range are treated as missing so that the
/// renderer never divides by a near-zero size or multiplies by a huge one.
const MIN_SCENE_DIMENSION: f32 = 1.0;
const MAX_SCENE_DIMENSION: f32 = 32768.0;
/// Default text size in scene pixels.
pub const DEFAULT_FONT_SIZE: f32 = 48.0;

/// Effect names the CPU compositor and the wgpu runner implement (canonical
/// spellings).
pub const SUPPORTED_EFFECTS: [&str; 7] = ["pulse", "tint", "bloom", "blur", "twist", "wave", "shake"];

/// Maps a written effect name or path to its canonical supported name.
/// Accepts `"bloom"`, `"effects/bloom.json"`, `"Effects/Glow"` and common
/// Wallpaper Engine style aliases. Unknown names return `None`.
pub fn canonical_effect(name: &str) -> Option<&'static str> {
    let lower = name.trim().to_ascii_lowercase().replace('\\', "/");
    let last = lower.rsplit('/').next().unwrap_or(&lower);
    let stem = last.split('.').next().unwrap_or(last);
    match stem {
        "pulse" | "audiopulse" | "audio_pulse" | "beat" => Some("pulse"),
        "tint" | "color" | "colour" | "colortint" | "colourtint" | "grading" => Some("tint"),
        "bloom" | "glow" => Some("bloom"),
        "blur" | "gaussianblur" | "gaussian_blur" | "soften" => Some("blur"),
        "twist" | "warp" | "swirl" | "vortex" => Some("twist"),
        "wave" | "water" | "waterwave" | "water_wave" | "ripple" => Some("wave"),
        "shake" | "camerashake" | "camera_shake" | "jitter" => Some("shake"),
        _ => None,
    }
}

fn unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Reads a UTF-8 text file with a hard size cap.
pub(crate) fn read_text_limited(path: &Path) -> Result<String, SceneError> {
    let file = std::fs::File::open(path)?;
    if let Ok(meta) = file.metadata() {
        if meta.len() > MAX_SCENE_JSON_BYTES as u64 {
            return Err(SceneError::InvalidScene(format!(
                "{} is larger than {} bytes",
                path.display(),
                MAX_SCENE_JSON_BYTES
            )));
        }
    }
    let mut bytes = Vec::new();
    file.take(MAX_SCENE_JSON_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_SCENE_JSON_BYTES {
        return Err(SceneError::InvalidScene(format!(
            "{} is larger than {} bytes",
            path.display(),
            MAX_SCENE_JSON_BYTES
        )));
    }
    String::from_utf8(bytes)
        .map_err(|_| SceneError::InvalidScene(format!("{} is not valid UTF-8", path.display())))
}

/// Text layer contents.
#[derive(Debug, Clone, PartialEq)]
pub struct TextSpec {
    pub text: String,
    /// Font height in scene pixels (8..=512). Glyphs use the built-in 5x7 font.
    pub font_size: f32,
}

impl Default for TextSpec {
    fn default() -> Self {
        Self {
            text: String::new(),
            font_size: DEFAULT_FONT_SIZE,
        }
    }
}

impl TextSpec {
    fn sanitize(&mut self) {
        if self.font_size.is_finite() {
            self.font_size = self.font_size.clamp(8.0, 512.0);
        } else {
            self.font_size = DEFAULT_FONT_SIZE;
        }
        if self.text.chars().count() > crate::text::MAX_TEXT_CHARS * 4 {
            self.text = self.text.chars().take(crate::text::MAX_TEXT_CHARS * 4).collect();
        }
    }
}

/// One effect attached to a layer, with its optional parameters.
#[derive(Debug, Clone, PartialEq)]
pub struct EffectSpec {
    /// Name as written in the scene (the canonical name lives in
    /// [`canonical_effect`]).
    pub name: String,
    /// Strength multiplier (0..=4), 1.0 by default.
    pub amount: f32,
    /// Optional tint colour for the `tint` effect.
    pub color: Option<[f32; 3]>,
}

impl Default for EffectSpec {
    fn default() -> Self {
        Self {
            name: String::new(),
            amount: 1.0,
            color: None,
        }
    }
}

impl EffectSpec {
    /// Canonical supported name, or `None` when the effect is unsupported.
    pub fn canonical(&self) -> Option<&'static str> {
        canonical_effect(&self.name)
    }

    fn sanitize(&mut self) {
        self.amount = if self.amount.is_finite() {
            self.amount.clamp(0.0, 4.0)
        } else {
            1.0
        };
        if let Some(color) = self.color.as_mut() {
            for c in color.iter_mut() {
                *c = if c.is_finite() { c.clamp(0.0, 4.0) } else { 1.0 };
            }
        }
    }
}

/// One keyframe of a layer property timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct Keyframe {
    /// `scale`, `alpha` or `rotation` (degrees).
    pub property: String,
    /// Time in seconds (>= 0).
    pub time: f32,
    /// Value at `time`.
    pub value: f32,
}

impl Keyframe {
    fn sanitize(&mut self) {
        self.property = normalize_property(&self.property);
        if !self.time.is_finite() {
            self.time = 0.0;
        }
        self.time = self.time.clamp(0.0, 86_400.0);
        if !self.value.is_finite() {
            self.value = 1.0;
        }
    }
}

/// Canonical timeline property name, or the trimmed lowercase input when it is
/// not one of the animated properties.
pub fn normalize_property(name: &str) -> String {
    match name.trim().to_ascii_lowercase().as_str() {
        "scale" | "size" => "scale".into(),
        "alpha" | "opacity" => "alpha".into(),
        "rotation" | "rotate" | "angle" | "angles" => "rotation".into(),
        other => other.to_string(),
    }
}

/// Evaluates a layer timeline property at `time`. Linear interpolation between
/// the nearest keyframes, clamped before the first and after the last.
/// Returns `None` when the layer has no keyframes for `property`.
pub fn timeline_value(layer: &SceneLayer, property: &str, time: f32) -> Option<f32> {
    let mut keys: Vec<&Keyframe> = layer
        .timeline
        .iter()
        .filter(|k| k.property == property && k.value.is_finite() && k.time.is_finite())
        .collect();
    if keys.is_empty() {
        return None;
    }
    keys.sort_by(|a, b| a.time.total_cmp(&b.time));
    if !time.is_finite() {
        return Some(keys[0].value);
    }
    if time <= keys[0].time {
        return Some(keys[0].value);
    }
    let last = keys[keys.len() - 1];
    if time >= last.time {
        return Some(last.value);
    }
    for pair in keys.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if time >= a.time && time <= b.time {
            let span = b.time - a.time;
            if span <= 1e-6 {
                return Some(b.value);
            }
            let t = (time - a.time) / span;
            return Some(a.value + (b.value - a.value) * t);
        }
    }
    Some(last.value)
}

/// One layer of a scene. Coordinates are scene pixels with the origin at the
/// top-left. `origin` is the center of the layer.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneLayer {
    pub name: Option<String>,
    pub kind: LayerKind,
    pub image: Option<String>,
    pub origin: [f32; 2],
    pub scale: [f32; 2],
    pub angles_deg: [f32; 3],
    pub color: [f32; 3],
    pub alpha: f32,
    pub visible: bool,
    pub parallax: [f32; 2],
    pub effects: Vec<String>,
    pub effect_specs: Vec<EffectSpec>,
    pub text: Option<TextSpec>,
    pub particle: Option<ParticleSpec>,
    /// Path of a particle definition file, when the scene references one
    /// instead of an inline `particle` object.
    pub particle_ref: Option<String>,
    /// Path of a custom WGSL fragment shader inside the scene package/folder.
    pub shader: Option<String>,
    /// Named audio band (`bass`, `mid`, `treble`) that drives this layer.
    pub audio_band: Option<String>,
    pub timeline: Vec<Keyframe>,
}

impl SceneLayer {
    /// Canonical supported effects of this layer, in order.
    pub fn supported_effects(&self) -> Vec<&'static str> {
        self.effect_specs
            .iter()
            .filter_map(EffectSpec::canonical)
            .collect()
    }

    /// True when the layer has the given canonical effect.
    pub fn has_effect(&self, canonical: &str) -> bool {
        self.effect_specs
            .iter()
            .any(|e| e.canonical() == Some(canonical))
    }

    /// Amount of the first matching canonical effect (0..=4), if present.
    pub fn effect_amount(&self, canonical: &str) -> Option<f32> {
        self.effect_specs
            .iter()
            .find(|e| e.canonical() == Some(canonical))
            .map(|e| e.amount)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayerKind {
    Image,
    Text,
    Particle,
    Unsupported(String),
}

/// Subset of a scene RustPaper can draw, plus everything it had to skip.
/// Shown by the CLI and useful for per-wallpaper compatibility reports.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CompatibilityReport {
    pub image_layers: usize,
    pub text_layers: usize,
    pub particle_layers: usize,
    /// Layers that name a custom shader (validated at load time).
    pub shader_layers: usize,
    pub rendered_layers: usize,
    pub skipped_layers: usize,
    pub unsupported_textures: Vec<String>,
    pub unsupported_effects: Vec<String>,
    pub unsupported_shaders: Vec<String>,
    pub unsupported_layers: Vec<String>,
    pub warnings: Vec<String>,
}

/// Parsed scene.json.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneDocument {
    pub width: f32,
    pub height: f32,
    pub clear_color: [f32; 4],
    pub layers: Vec<SceneLayer>,
    pub warnings: Vec<String>,
    pub unsupported_effects: Vec<String>,
}

impl SceneDocument {
    /// Returns true when `layer` is an image layer that should be drawn.
    pub fn is_renderable_image(layer: &SceneLayer) -> bool {
        layer.kind == LayerKind::Image
            && layer.visible
            && layer.alpha > 0.0
            && layer
                .image
                .as_deref()
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false)
    }

    /// True when the layer has non-empty text.
    pub fn is_renderable_text(layer: &SceneLayer) -> bool {
        layer.kind == LayerKind::Text
            && layer.visible
            && layer.alpha > 0.0
            && layer
                .text
                .as_ref()
                .map(|t| !t.text.trim().is_empty())
                .unwrap_or(false)
    }

    /// True when the layer is a visible particle emitter.
    pub fn is_renderable_particle(layer: &SceneLayer) -> bool {
        layer.kind == LayerKind::Particle && layer.visible && layer.alpha > 0.0
    }

    /// True for image, text and particle layers that the renderers draw.
    pub fn is_renderable_layer(layer: &SceneLayer) -> bool {
        Self::is_renderable_image(layer)
            || Self::is_renderable_text(layer)
            || Self::is_renderable_particle(layer)
    }

    /// Parses `scene.json` text. Unknown keys are ignored.
    pub fn from_json_str(json: &str) -> Result<Self, SceneError> {
        if json.len() > MAX_SCENE_JSON_BYTES {
            return Err(SceneError::InvalidScene(format!(
                "scene.json is larger than {MAX_SCENE_JSON_BYTES} bytes"
            )));
        }
        let root: Value = serde_json::from_str(json)?;
        let Some(obj) = root.as_object() else {
            return Err(SceneError::InvalidScene(
                "scene.json must contain a JSON object".into(),
            ));
        };

        let general = obj
            .get("general")
            .and_then(Value::as_object)
            .or_else(|| obj.get("ceneral").and_then(Value::as_object));

        // Projection size: general.orthogonalprojection, then the historic
        // "ceneral" typo, then a top-level orthogonalprojection.
        let projection = general
            .and_then(|g| g.get("orthogonalprojection"))
            .and_then(Value::as_object)
            .or_else(|| obj.get("orthogonalprojection").and_then(Value::as_object));
        let mut width = projection
            .and_then(|p| p.get("width"))
            .and_then(value_as_f32)
            .unwrap_or(0.0);
        let mut height = projection
            .and_then(|p| p.get("height"))
            .and_then(value_as_f32)
            .unwrap_or(0.0);
        let valid_dim = |v: f32| v.is_finite() && (MIN_SCENE_DIMENSION..=MAX_SCENE_DIMENSION).contains(&v);
        if !valid_dim(width) || !valid_dim(height) {
            width = 1920.0;
            height = 1080.0;
        }

        let clear_color: [f32; 4] = parse_color4(
            general.and_then(|g| g.get("clearcolor").or_else(|| g.get("clearColor"))),
        )
        .unwrap_or([0.0, 0.0, 0.0, 1.0]);

        let mut warnings: Vec<String> = Vec::new();
        let mut unsupported_effects: Vec<String> = Vec::new();

        // Top-level effects are not attached to a layer. Supported ones are
        // recorded so the editor can show them; unsupported ones are reported.
        if let Some(effects) = obj.get("effects").and_then(Value::as_array) {
            for effect in effects.iter().take(MAX_EFFECTS_PER_LIST) {
                let spec = parse_effect_spec(effect);
                match spec.canonical() {
                    Some(canonical) => warnings.push(format!(
                        "top-level effect '{canonical}' is not attached to a layer; add it to a layer's effects"
                    )),
                    None => {
                        warnings.push(format!("effect '{}' is not supported yet", spec.name));
                        unsupported_effects.push(spec.name);
                    }
                }
            }
            if effects.len() > MAX_EFFECTS_PER_LIST {
                warnings.push(format!(
                    "{} top-level effects listed; only the first {MAX_EFFECTS_PER_LIST} were inspected",
                    effects.len()
                ));
            }
        }

        let objects = obj.get("objects").and_then(Value::as_array);
        let layers_value = obj.get("layers").and_then(Value::as_array);
        let raw_layers: &[Value] = match (objects, layers_value) {
            (Some(o), Some(l)) if o.is_empty() => l,
            (Some(o), _) => o,
            (None, Some(l)) => l,
            (None, None) => &[],
        };

        if raw_layers.len() > MAX_LAYERS {
            warnings.push(format!(
                "scene lists {} layers; only the first {MAX_LAYERS} are loaded",
                raw_layers.len()
            ));
        }
        let mut layers = Vec::with_capacity(raw_layers.len().min(MAX_LAYERS));
        for (index, raw) in raw_layers.iter().take(MAX_LAYERS).enumerate() {
            let Some(layer_obj) = raw.as_object() else {
                let desc = format!("layer #{index}: not an object");
                warnings.push(format!("{desc}; skipped"));
                layers.push(unsupported_layer(index, desc, width, height));
                continue;
            };

            let name = layer_obj
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_string);
            let display = name
                .clone()
                .unwrap_or_else(|| format!("layer #{index}"));

            // Effects attached to a layer.
            let mut layer_effects = Vec::new();
            let mut effect_specs = Vec::new();
            if let Some(effects) = layer_obj.get("effects").and_then(Value::as_array) {
                for effect in effects.iter().take(MAX_EFFECTS_PER_LIST) {
                    let mut spec = parse_effect_spec(effect);
                    spec.sanitize();
                    if spec.canonical().is_none() {
                        warnings.push(format!(
                            "{display}: effect '{}' is not supported yet",
                            spec.name
                        ));
                        unsupported_effects.push(spec.name.clone());
                    }
                    layer_effects.push(spec.name.clone());
                    effect_specs.push(spec);
                }
                if effects.len() > MAX_EFFECTS_PER_LIST {
                    warnings.push(format!(
                        "{display}: {} effects listed; only the first {MAX_EFFECTS_PER_LIST} were inspected",
                        effects.len()
                    ));
                }
            }

            let image = layer_obj
                .get("image")
                .and_then(Value::as_str)
                .map(str::to_string)
                .filter(|s| !s.trim().is_empty());

            let raw_color = parse_color4(layer_obj.get("color")).unwrap_or([1.0, 1.0, 1.0, 1.0]);
            let color = [
                finite_or(raw_color[0], 1.0).clamp(0.0, 4.0),
                finite_or(raw_color[1], 1.0).clamp(0.0, 4.0),
                finite_or(raw_color[2], 1.0).clamp(0.0, 4.0),
            ];

            // Text contents.
            let mut text: Option<TextSpec> = layer_obj.get("text").map(parse_text_spec);
            if let Some(t) = text.as_mut() {
                t.sanitize();
            }

            // Particle contents: an inline object, a file reference, or an array
            // whose first element is used.
            let particle_key = layer_obj
                .get("particle")
                .or_else(|| layer_obj.get("particles"));
            let mut particle_ref: Option<String> = None;
            let mut particle: Option<ParticleSpec> = None;
            if let Some(raw_particle) = particle_key {
                let first = match raw_particle {
                    Value::Array(items) => items.first(),
                    other => Some(other),
                };
                match first {
                    Some(Value::String(path)) => {
                        let trimmed = path.trim();
                        if trimmed.is_empty() {
                            particle = Some(default_particle(color));
                        } else if let Some(normalized) = normalize_scene_ref(trimmed) {
                            particle_ref = Some(normalized);
                            particle = Some(default_particle(color));
                        } else {
                            warnings.push(format!(
                                "{display}: unsafe particle path '{trimmed}' was ignored"
                            ));
                            particle = Some(default_particle(color));
                        }
                    }
                    Some(Value::Object(_)) => {
                        particle = Some(parse_particle_spec(first.unwrap(), color));
                    }
                    _ => particle = Some(default_particle(color)),
                }
            }

            // Custom shader reference.
            let mut shader: Option<String> = None;
            if let Some(raw_shader) = layer_obj.get("shader") {
                let raw_path = match raw_shader {
                    Value::String(s) => Some(s.trim().to_string()),
                    Value::Object(o) => o
                        .get("file")
                        .or_else(|| o.get("path"))
                        .and_then(Value::as_str)
                        .map(|s| s.trim().to_string()),
                    _ => None,
                };
                match raw_path {
                    Some(path) if !path.is_empty() => match normalize_scene_ref(&path) {
                        Some(normalized) => shader = Some(normalized),
                        None => warnings.push(format!(
                            "{display}: unsafe shader path '{path}' was ignored"
                        )),
                    },
                    Some(_) => warnings.push(format!("{display}: empty shader path was ignored")),
                    None => warnings.push(format!("{display}: shader entry has no file path")),
                }
            }

            let audio_band = layer_obj
                .get("audio_band")
                .or_else(|| layer_obj.get("audioBand"))
                .or_else(|| layer_obj.get("audioband"))
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .map(|s| s.chars().take(32).collect());

            let mut timeline: Vec<Keyframe> = Vec::new();
            if let Some(keys) = layer_obj
                .get("timeline")
                .or_else(|| layer_obj.get("keyframes"))
                .and_then(Value::as_array)
            {
                for key in keys.iter().take(MAX_KEYFRAMES) {
                    if let Some(frame) = parse_keyframe(key) {
                        timeline.push(frame);
                    }
                }
                if keys.len() > MAX_KEYFRAMES {
                    warnings.push(format!(
                        "{display}: {} keyframes listed; only the first {MAX_KEYFRAMES} are loaded",
                        keys.len()
                    ));
                }
            }

            let kind = if image.is_some() {
                LayerKind::Image
            } else if text.is_some() {
                LayerKind::Text
            } else if particle.is_some() || particle_key.is_some() {
                LayerKind::Particle
            } else if let Some(reason) = layer_obj.get("unsupported").and_then(Value::as_str) {
                LayerKind::Unsupported(reason.to_string())
            } else if layer_obj.get("image").is_some() {
                LayerKind::Unsupported("empty image path".into())
            } else {
                let keys: Vec<&str> = layer_obj.keys().take(4).map(String::as_str).collect();
                LayerKind::Unsupported(format!("unrecognised layer ({})", keys.join(", ")))
            };
            if kind == LayerKind::Particle && particle.is_none() {
                particle = Some(default_particle(color));
            }

            if let LayerKind::Unsupported(reason) = &kind {
                warnings.push(format!("{display}: unsupported layer: {reason}"));
            }

            let origin = parse_vec2_opt(layer_obj.get("origin"))
                .unwrap_or([width * 0.5, height * 0.5]);
            let scale = parse_vec2_opt(layer_obj.get("scale")).unwrap_or([1.0, 1.0]);
            let scale = [
                if scale[0].is_finite() { scale[0] } else { 1.0 },
                if scale[1].is_finite() { scale[1] } else { 1.0 },
            ];
            let angles = parse_vec3_opt(layer_obj.get("angles"))
                .map(|v| [finite_or(v[0], 0.0), finite_or(v[1], 0.0), finite_or(v[2], 0.0)])
                .unwrap_or([0.0; 3]);
            let alpha_mul = unit(finite_or(raw_color[3], 1.0));
            let alpha = layer_obj
                .get("alpha")
                .and_then(value_as_f32)
                .map(|a| finite_or(a, 1.0).clamp(0.0, 1.0))
                .unwrap_or(1.0)
                * alpha_mul;
            let visible = layer_obj
                .get("visible")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let parallax = parse_vec2_opt(
                layer_obj
                    .get("parallaxDepth")
                    .or_else(|| layer_obj.get("parallaxdepth"))
                    .or_else(|| layer_obj.get("parallax")),
            )
            .map(|v| [finite_or(v[0], 0.0), finite_or(v[1], 0.0)])
            .unwrap_or([0.0, 0.0]);

            layers.push(SceneLayer {
                name,
                kind,
                image,
                origin: [finite_or(origin[0], width * 0.5), finite_or(origin[1], height * 0.5)],
                scale,
                angles_deg: angles,
                color,
                alpha,
                visible,
                parallax,
                effects: layer_effects,
                effect_specs,
                text,
                particle,
                particle_ref,
                shader,
                audio_band,
                timeline,
            });
        }

        Ok(SceneDocument {
            width,
            height,
            clear_color: [
                unit(clear_color[0]),
                unit(clear_color[1]),
                unit(clear_color[2]),
                unit(clear_color[3]),
            ],
            layers,
            warnings,
            unsupported_effects,
        })
    }

    /// Reads `scene.json` from a parsed package. Missing entry is an error.
    pub fn from_pkg(pkg: &Package) -> Result<Self, SceneError> {
        let entry = match pkg.resolve_path("scene.json") {
            Some(entry) => entry,
            None => return Err(SceneError::MissingEntry("scene.json".into())),
        };
        if entry.size > MAX_SCENE_JSON_BYTES as u64 {
            return Err(SceneError::InvalidScene(format!(
                "scene.json in the package is larger than {MAX_SCENE_JSON_BYTES} bytes"
            )));
        }
        let bytes = pkg.read_entry("scene.json").map_err(|_| {
            SceneError::MissingEntry("scene.json could not be read from package".into())
        })?;
        if bytes.len() > MAX_SCENE_JSON_BYTES {
            return Err(SceneError::InvalidScene(format!(
                "scene.json in the package is larger than {MAX_SCENE_JSON_BYTES} bytes"
            )));
        }
        let text = String::from_utf8(bytes)
            .map_err(|_| SceneError::InvalidScene("scene.json is not valid UTF-8".into()))?;
        Self::from_json_str(&text)
    }

    /// Loads a scene document from a `.pkg`, a directory, or a `scene.json`.
    pub fn load(content: &Path) -> Result<Self, SceneError> {
        if content.is_dir() {
            let pkg_path = content.join("scene.pkg");
            if pkg_path.is_file() {
                let pkg = Package::open(&pkg_path)?;
                return Self::from_pkg(&pkg);
            }
            let json_path = content.join("scene.json");
            let text = read_text_limited(&json_path).map_err(|e| match e {
                SceneError::Io(io) if io.kind() == std::io::ErrorKind::NotFound => {
                    SceneError::MissingEntry(json_path.display().to_string())
                }
                other => other,
            })?;
            return Self::from_json_str(&text);
        }
        let is_pkg = content
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("pkg"))
            .unwrap_or(false);
        if is_pkg {
            let pkg = Package::open(content)?;
            return Self::from_pkg(&pkg);
        }
        let text = read_text_limited(content)?;
        Self::from_json_str(&text)
    }

    /// Serialises the scene to compact JSON in the same layout the parser
    /// reads, so `to_json` → `from_json_str` round-trips every layer.
    pub fn to_json(&self) -> Result<String, SceneError> {
        serde_json::to_string(&self.to_value())
            .map_err(|e| SceneError::InvalidScene(format!("could not serialise scene: {e}")))
    }

    /// Pretty-printed variant of [`SceneDocument::to_json`].
    pub fn to_json_pretty(&self) -> Result<String, SceneError> {
        serde_json::to_string_pretty(&self.to_value())
            .map_err(|e| SceneError::InvalidScene(format!("could not serialise scene: {e}")))
    }

    /// Builds the JSON value written by [`SceneDocument::to_json`].
    pub fn to_value(&self) -> Value {
        let width = if self.width.is_finite() && self.width >= 1.0 {
            self.width
        } else {
            1920.0
        };
        let height = if self.height.is_finite() && self.height >= 1.0 {
            self.height
        } else {
            1080.0
        };
        let clear = [
            unit(self.clear_color[0]),
            unit(self.clear_color[1]),
            unit(self.clear_color[2]),
            unit(self.clear_color[3]),
        ];
        let clear_text = format!(
            "{} {} {} {}",
            fmt_num(clear[0]),
            fmt_num(clear[1]),
            fmt_num(clear[2]),
            fmt_num(clear[3])
        );
        let objects: Vec<Value> = self.layers.iter().map(layer_to_value).collect();
        json!({
            "general": {
                "orthogonalprojection": {"width": width, "height": height},
                "clearcolor": clear_text,
            },
            "objects": objects,
        })
    }

    /// Compatibility summary for the parsed layer tree. `rendered_layers` is
    /// the number of visible image, text and particle layers that will be
    /// drawn; actual texture decoding happens later and can skip more layers
    /// (reported in runtime warnings).
    pub fn report(&self) -> CompatibilityReport {
        let mut report = CompatibilityReport {
            warnings: self.warnings.clone(),
            unsupported_effects: self.unsupported_effects.clone(),
            shader_layers: self.layers.iter().filter(|l| l.shader.is_some()).count(),
            ..CompatibilityReport::default()
        };
        for layer in &self.layers {
            let label = layer
                .name
                .clone()
                .or_else(|| layer.image.clone())
                .unwrap_or_else(|| "unnamed layer".into());
            match &layer.kind {
                LayerKind::Image => {
                    report.image_layers += 1;
                    if Self::is_renderable_image(layer) {
                        report.rendered_layers += 1;
                    } else {
                        report.unsupported_layers.push(format!("{label}: hidden or empty image"));
                    }
                }
                LayerKind::Text => {
                    report.text_layers += 1;
                    if Self::is_renderable_text(layer) {
                        report.rendered_layers += 1;
                    } else {
                        report.unsupported_layers.push(format!("{label}: hidden or empty text"));
                    }
                }
                LayerKind::Particle => {
                    report.particle_layers += 1;
                    if Self::is_renderable_particle(layer) {
                        report.rendered_layers += 1;
                    } else {
                        report.unsupported_layers.push(format!("{label}: hidden particle layer"));
                    }
                }
                LayerKind::Unsupported(why) => {
                    report.unsupported_layers.push(format!("{label}: {why}"))
                }
            }
        }
        report.skipped_layers = self.layers.len().saturating_sub(report.rendered_layers);
        report
    }
}

fn fmt_num(v: f32) -> String {
    let v = if v.is_finite() { v } else { 0.0 };
    format!("{v}")
}

fn default_particle(color: [f32; 3]) -> ParticleSpec {
    let mut spec = ParticleSpec {
        color: [
            finite_or(color[0], 1.0).clamp(0.0, 1.0),
            finite_or(color[1], 1.0).clamp(0.0, 1.0),
            finite_or(color[2], 1.0).clamp(0.0, 1.0),
        ],
        ..ParticleSpec::default()
    };
    spec.sanitize();
    spec
}

fn parse_text_spec(value: &Value) -> TextSpec {
    let mut spec = TextSpec::default();
    match value {
        Value::String(s) => spec.text = s.clone(),
        Value::Object(o) => {
            if let Some(s) = o
                .get("value")
                .or_else(|| o.get("text"))
                .or_else(|| o.get("content"))
                .and_then(Value::as_str)
            {
                spec.text = s.to_string();
            }
            if let Some(size) = o
                .get("font_size")
                .or_else(|| o.get("fontSize"))
                .or_else(|| o.get("size"))
                .and_then(value_as_f32)
            {
                spec.font_size = size;
            }
        }
        _ => {}
    }
    spec.sanitize();
    spec
}

fn parse_effect_spec(effect: &Value) -> EffectSpec {
    match effect {
        Value::String(s) => EffectSpec {
            name: s.clone(),
            ..EffectSpec::default()
        },
        Value::Object(o) => {
            let name = ["name", "type", "effect", "file"]
                .iter()
                .find_map(|key| o.get(*key).and_then(Value::as_str))
                .unwrap_or("unnamed effect")
                .to_string();
            let amount = o
                .get("amount")
                .or_else(|| o.get("strength"))
                .or_else(|| o.get("intensity"))
                .and_then(value_as_f32)
                .unwrap_or(1.0);
            let color = parse_color3(o.get("color").or_else(|| o.get("tint")));
            EffectSpec { name, amount, color }
        }
        _ => EffectSpec {
            name: "unnamed effect".into(),
            ..EffectSpec::default()
        },
    }
}

fn parse_keyframe(value: &Value) -> Option<Keyframe> {
    let obj = value.as_object()?;
    let property = obj
        .get("property")
        .or_else(|| obj.get("name"))
        .or_else(|| obj.get("target"))
        .and_then(Value::as_str)?;
    let time = obj
        .get("time")
        .or_else(|| obj.get("t"))
        .and_then(value_as_f32)
        .unwrap_or(0.0);
    let value = obj.get("value").and_then(value_as_f32)?;
    let mut frame = Keyframe {
        property: property.to_string(),
        time,
        value,
    };
    frame.sanitize();
    Some(frame)
}

fn parse_color3(value: Option<&Value>) -> Option<[f32; 3]> {
    let value = value?;
    match value {
        Value::Array(items) if items.len() >= 3 => Some([
            finite_or(items[0].as_f64()? as f32, 1.0).clamp(0.0, 4.0),
            finite_or(items[1].as_f64()? as f32, 1.0).clamp(0.0, 4.0),
            finite_or(items[2].as_f64()? as f32, 1.0).clamp(0.0, 4.0),
        ]),
        Value::String(s) => {
            let nums: Vec<f32> = s
                .split(|c: char| c.is_whitespace() || c == ',')
                .filter(|p| !p.is_empty())
                .filter_map(|p| p.parse::<f32>().ok())
                .collect();
            if nums.len() >= 3 {
                Some([
                    finite_or(nums[0], 1.0).clamp(0.0, 4.0),
                    finite_or(nums[1], 1.0).clamp(0.0, 4.0),
                    finite_or(nums[2], 1.0).clamp(0.0, 4.0),
                ])
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Normalises a scene-relative reference (texture, particle file, shader,
/// entry page). Returns `None` for empty, absolute, drive-prefixed or
/// parent-traversing paths.
pub fn normalize_scene_ref(raw: &str) -> Option<String> {
    let replaced = raw.trim().replace('\\', "/");
    if replaced.starts_with('/') {
        return None;
    }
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
    if parts[0].len() >= 2 && parts[0].as_bytes().get(1) == Some(&b':') {
        return None;
    }
    if parts.iter().any(|p| p.contains(':')) {
        return None;
    }
    Some(parts.join("/"))
}

fn layer_to_value(layer: &SceneLayer) -> Value {
    let mut map = Map::new();
    if let Some(name) = &layer.name {
        map.insert("name".into(), json!(name));
    }
    match &layer.kind {
        LayerKind::Image => {
            if let Some(image) = &layer.image {
                map.insert("image".into(), json!(image));
            }
        }
        LayerKind::Text => {
            let spec = layer.text.clone().unwrap_or_default();
            map.insert(
                "text".into(),
                json!({"value": spec.text, "font_size": spec.font_size}),
            );
        }
        LayerKind::Particle => {
            if let Some(path) = &layer.particle_ref {
                map.insert("particle".into(), json!(path));
            } else {
                let spec = layer
                    .particle
                    .clone()
                    .unwrap_or_else(|| default_particle(layer.color));
                map.insert(
                    "particle".into(),
                    json!({
                        "rate": spec.rate,
                        "lifetime": spec.lifetime,
                        "max_particles": spec.max_particles,
                        "size": spec.size,
                        "velocity": format!("{} {}", fmt_num(spec.velocity[0]), fmt_num(spec.velocity[1])),
                        "jitter": spec.jitter,
                        "gravity": format!("{} {}", fmt_num(spec.gravity[0]), fmt_num(spec.gravity[1])),
                        "emit_radius": spec.emit_radius,
                        "color": format!("{} {} {}", fmt_num(spec.color[0]), fmt_num(spec.color[1]), fmt_num(spec.color[2])),
                        "alpha": spec.alpha,
                        "audio_band": spec.audio_band,
                        "audio_boost": spec.audio_boost,
                    }),
                );
            }
        }
        LayerKind::Unsupported(reason) => {
            map.insert("unsupported".into(), json!(reason));
        }
    }
    map.insert(
        "origin".into(),
        json!(format!("{} {} 0", fmt_num(layer.origin[0]), fmt_num(layer.origin[1]))),
    );
    map.insert(
        "scale".into(),
        json!(format!("{} {} 1", fmt_num(layer.scale[0]), fmt_num(layer.scale[1]))),
    );
    map.insert(
        "angles".into(),
        json!(format!(
            "{} {} {}",
            fmt_num(layer.angles_deg[0]),
            fmt_num(layer.angles_deg[1]),
            fmt_num(layer.angles_deg[2])
        )),
    );
    map.insert(
        "color".into(),
        json!(format!(
            "{} {} {}",
            fmt_num(layer.color[0]),
            fmt_num(layer.color[1]),
            fmt_num(layer.color[2])
        )),
    );
    map.insert("alpha".into(), json!(unit(layer.alpha)));
    map.insert("visible".into(), json!(layer.visible));
    if layer.parallax != [0.0, 0.0] {
        map.insert(
            "parallaxDepth".into(),
            json!(format!(
                "{} {}",
                fmt_num(layer.parallax[0]),
                fmt_num(layer.parallax[1])
            )),
        );
    }
    if !layer.effect_specs.is_empty() {
        let effects: Vec<Value> = layer
            .effect_specs
            .iter()
            .map(|spec| {
                let mut obj = Map::new();
                obj.insert("name".into(), json!(spec.name));
                obj.insert("amount".into(), json!(spec.amount));
                if let Some(color) = spec.color {
                    obj.insert(
                        "color".into(),
                        json!(format!(
                            "{} {} {}",
                            fmt_num(color[0]),
                            fmt_num(color[1]),
                            fmt_num(color[2])
                        )),
                    );
                }
                Value::Object(obj)
            })
            .collect();
        map.insert("effects".into(), Value::Array(effects));
    }
    if let Some(shader) = &layer.shader {
        map.insert("shader".into(), json!(shader));
    }
    if let Some(band) = &layer.audio_band {
        map.insert("audio_band".into(), json!(band));
    }
    if !layer.timeline.is_empty() {
        let keys: Vec<Value> = layer
            .timeline
            .iter()
            .map(|k| {
                json!({
                    "property": k.property,
                    "time": if k.time.is_finite() { k.time } else { 0.0 },
                    "value": if k.value.is_finite() { k.value } else { 1.0 },
                })
            })
            .collect();
        map.insert("timeline".into(), Value::Array(keys));
    }
    Value::Object(map)
}

fn unsupported_layer(index: usize, reason: String, width: f32, height: f32) -> SceneLayer {
    SceneLayer {
        name: Some(format!("layer #{index}")),
        kind: LayerKind::Unsupported(reason),
        image: None,
        origin: [width * 0.5, height * 0.5],
        scale: [1.0, 1.0],
        angles_deg: [0.0; 3],
        color: [1.0; 3],
        alpha: 1.0,
        visible: true,
        parallax: [0.0, 0.0],
        effects: Vec::new(),
        effect_specs: Vec::new(),
        text: None,
        particle: None,
        particle_ref: None,
        shader: None,
        audio_band: None,
        timeline: Vec::new(),
    }
}

fn finite_or(v: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        fallback
    }
}

fn value_as_f32(value: &Value) -> Option<f32> {
    if let Some(n) = value.as_f64() {
        return Some(n as f32);
    }
    value.as_str().and_then(|s| s.trim().parse::<f32>().ok())
}

/// Parse a vector of up to `N` floats from "x y z", [x, y, z] or a single number.
///
/// A single number fills both components for 2-vectors (`scale`, `origin`,
/// `parallax`) and sets the Z component for 3-vectors (`angles`), which is the
/// rotation in the screen plane.
fn parse_floats<const N: usize>(value: Option<&Value>) -> Option<[f32; N]> {
    let value = value?;
    let mut out = [0.0f32; N];
    let mut count = 0usize;
    match value {
        Value::Number(n) => {
            out[0] = n.as_f64()? as f32;
            count = 1;
        }
        Value::Array(items) => {
            if items.is_empty() {
                return None;
            }
            for item in items.iter().take(N) {
                out[count] = item.as_f64()? as f32;
                count += 1;
            }
        }
        Value::String(s) => {
            for token in s.split(|c: char| c.is_whitespace() || c == ',') {
                if token.is_empty() {
                    continue;
                }
                if count >= N {
                    break;
                }
                out[count] = token.parse::<f32>().ok()?;
                count += 1;
            }
            if count == 0 {
                return None;
            }
        }
        _ => return None,
    }
    // A single value fills both axes for 2-vectors and is the screen-plane
    // rotation (Z) for 3-vectors.
    if count == 1 && N > 1 {
        if N == 3 {
            out[2] = out[0];
            out[0] = 0.0;
        } else {
            out[1] = out[0];
        }
    }
    Some(out)
}

fn parse_vec2_opt(value: Option<&Value>) -> Option<[f32; 2]> {
    parse_floats::<2>(value)
}

fn parse_vec3_opt(value: Option<&Value>) -> Option<[f32; 3]> {
    parse_floats::<3>(value)
}

fn parse_color4(value: Option<&Value>) -> Option<[f32; 4]> {
    let value = value?;
    match value {
        Value::Array(items) if items.len() >= 3 => {
            let mut out = [1.0f32; 4];
            for (i, item) in items.iter().take(4).enumerate() {
                out[i] = item.as_f64()? as f32;
            }
            Some(out)
        }
        Value::String(s) => {
            let mut out = [1.0f32; 4];
            let mut count = 0;
            for token in s.split(|c: char| c.is_whitespace() || c == ',') {
                if token.is_empty() {
                    continue;
                }
                if count >= 4 {
                    break;
                }
                out[count] = token.parse::<f32>().ok()?;
                count += 1;
            }
            if count >= 3 {
                Some(out)
            } else {
                None
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_effect_names_and_aliases() {
        assert_eq!(canonical_effect("bloom"), Some("bloom"));
        assert_eq!(canonical_effect("Effects/Glow.json"), Some("bloom"));
        assert_eq!(canonical_effect("effects\\Blur"), Some("blur"));
        assert_eq!(canonical_effect("AudioPulse"), Some("pulse"));
        assert_eq!(canonical_effect("Water Wave"), None);
        assert_eq!(canonical_effect("water_wave"), Some("wave"));
        assert!(canonical_effect("puppet").is_none());
        assert_eq!(canonical_effect("shimmer"), None);
    }

    #[test]
    fn normalize_scene_ref_rejects_escapes() {
        assert_eq!(normalize_scene_ref("textures/a.png"), Some("textures/a.png".into()));
        assert_eq!(normalize_scene_ref("./shaders/\\fx.wgsl"), Some("shaders/fx.wgsl".into()));
        assert_eq!(normalize_scene_ref("../secret.png"), None);
        assert_eq!(normalize_scene_ref("/abs.png"), None);
        assert_eq!(normalize_scene_ref("C:/x.png"), None);
        assert_eq!(normalize_scene_ref("a:b/c"), None);
        assert_eq!(normalize_scene_ref("   "), None);
    }

    #[test]
    fn timeline_interpolates_and_clamps() {
        let doc = SceneDocument::from_json_str(
            r#"{"objects":[{"image":"a.png","timeline":[
                {"property":"scale","time":2,"value":2.0},
                {"property":"scale","time":0,"value":1.0},
                {"property":"alpha","time":0,"value":0.0},
                {"property":"alpha","time":1,"value":1.0},
                {"property":"rotation","time":0,"value":0},
                {"property":"rotation","time":4,"value":360}
            ]}]}"#,
        )
        .unwrap();
        let layer = &doc.layers[0];
        assert_eq!(layer.timeline.len(), 6);
        assert_eq!(timeline_value(layer, "scale", -1.0), Some(1.0));
        assert_eq!(timeline_value(layer, "scale", 0.0), Some(1.0));
        assert!((timeline_value(layer, "scale", 1.0).unwrap() - 1.5).abs() < 1e-6);
        assert_eq!(timeline_value(layer, "scale", 2.0), Some(2.0));
        assert_eq!(timeline_value(layer, "scale", 99.0), Some(2.0));
        assert!((timeline_value(layer, "alpha", 0.25).unwrap() - 0.25).abs() < 1e-6);
        assert_eq!(timeline_value(layer, "rotation", 2.0), Some(180.0));
        assert_eq!(timeline_value(layer, "missing", 0.0), None);
        assert_eq!(timeline_value(layer, "scale", f32::NAN), Some(1.0));
    }

    #[test]
    fn writer_roundtrips_every_supported_layer_kind() {
        let json = r#"{
            "general": {"orthogonalprojection": {"width": 800, "height": 600}, "clearcolor": "0.1 0.2 0.3 1"},
            "objects": [
                {
                    "name": "sky", "image": "textures/sky.png", "origin": "400 300 0",
                    "scale": "2 1.5 1", "angles": "0 0 30", "color": "1 0.5 0.25",
                    "alpha": 0.8, "parallaxDepth": "0.25 -0.5",
                    "effects": [{"name": "bloom", "amount": 1.5}, {"name": "tint", "color": "1 0.8 0.6"}, "shake", "shimmer"],
                    "shader": "shaders/plasma.wgsl", "audio_band": "bass",
                    "timeline": [{"property": "alpha", "time": 0, "value": 0.2}, {"property": "alpha", "time": 2, "value": 1.0}]
                },
                {"name": "caption", "text": {"value": "Hello\nWorld", "font_size": 64}, "origin": "400 500 0", "color": "1 1 1"},
                {"name": "snow", "particle": {"rate": 30, "lifetime": 5, "size": 4, "velocity": "5 -10", "jitter": 3, "gravity": "0 20", "emit_radius": 100, "color": "0.9 0.95 1", "alpha": 0.7, "audio_band": "treble", "audio_boost": 2}, "origin": "400 100 0"},
                {"name": "file-emitter", "particle": "particles/snow.json", "origin": "10 20 0"},
                {"name": "hidden", "image": "b.png", "visible": false},
                {"name": "mystery", "foo": 1}
            ]
        }"#;
        let doc = SceneDocument::from_json_str(json).unwrap();
        assert_eq!(doc.unsupported_effects, vec!["shimmer"]);
        let sky = &doc.layers[0];
        assert_eq!(sky.supported_effects(), vec!["bloom", "tint", "shake"]);
        assert!(sky.has_effect("bloom"));
        assert_eq!(sky.effect_amount("bloom"), Some(1.5));
        assert_eq!(sky.effect_amount("tint"), Some(1.0));
        assert_eq!(sky.effect_amount("wave"), None);
        assert_eq!(sky.effect_specs[1].color, Some([1.0, 0.8, 0.6]));
        assert_eq!(sky.shader.as_deref(), Some("shaders/plasma.wgsl"));
        assert_eq!(sky.audio_band.as_deref(), Some("bass"));

        let text = doc.layers[1].text.as_ref().unwrap();
        assert_eq!(text.text, "Hello\nWorld");
        assert_eq!(text.font_size, 64.0);
        assert_eq!(doc.layers[1].kind, LayerKind::Text);

        let emitter = doc.layers[2].particle.as_ref().unwrap();
        assert_eq!(emitter.rate, 30.0);
        assert_eq!(emitter.lifetime, 5.0);
        assert_eq!(emitter.size, 4.0);
        assert_eq!(emitter.velocity, [5.0, -10.0]);
        assert_eq!(emitter.emit_radius, 100.0);
        assert_eq!(emitter.audio_band, "treble");
        assert_eq!(doc.layers[3].particle_ref.as_deref(), Some("particles/snow.json"));
        assert!(doc.layers[3].particle.is_some());
        assert!(matches!(doc.layers[5].kind, LayerKind::Unsupported(ref why) if why.starts_with("unrecognised layer (")));

        // Roundtrip through the writer.
        let written = doc.to_json_pretty().unwrap();
        let back = SceneDocument::from_json_str(&written).unwrap();
        assert_eq!(back.width, doc.width);
        assert_eq!(back.height, doc.height);
        assert_eq!(back.clear_color, doc.clear_color);
        assert_eq!(back.layers, doc.layers, "written: {written}");
        assert_eq!(back.layers[0].origin, [400.0, 300.0]);
        assert_eq!(back.layers[0].parallax, [0.25, -0.5]);
        assert_eq!(back.layers[0].angles_deg, [0.0, 0.0, 30.0]);
        // Compact writer produces the same document too.
        let compact = doc.to_json().unwrap();
        assert!(!compact.contains('\n'));
        assert_eq!(SceneDocument::from_json_str(&compact).unwrap().layers, doc.layers);
    }

    #[test]
    fn report_counts_text_particles_and_supported_effects() {
        let json = r#"{
            "objects": [
                {"name": "img", "image": "a.png", "effects": ["bloom", "unknownfx"]},
                {"name": "txt", "text": "hello"},
                {"name": "empty-text", "text": "   "},
                {"name": "hidden-text", "text": "x", "visible": false},
                {"name": "snow", "particle": "particles/snow.json"},
                {"name": "hidden-snow", "particle": {"rate": 5}, "visible": false},
                {"name": "mystery", "foo": 1}
            ]
        }"#;
        let doc = SceneDocument::from_json_str(json).unwrap();
        assert_eq!(doc.unsupported_effects, vec!["unknownfx"]);
        assert!(doc.warnings.iter().any(|w| w.contains("unknownfx")));
        assert!(doc.warnings.iter().any(|w| w.contains("mystery")));
        let report = doc.report();
        assert_eq!(report.image_layers, 1);
        assert_eq!(report.text_layers, 3);
        assert_eq!(report.particle_layers, 2);
        assert_eq!(report.rendered_layers, 3, "img + txt + snow");
        assert_eq!(report.skipped_layers, 4);
        assert_eq!(report.unsupported_layers.len(), 4);
        assert!(report.unsupported_layers.iter().any(|l| l.contains("empty-text")));
        assert!(report.unsupported_layers.iter().any(|l| l.contains("hidden-snow")));
        assert_eq!(report.shader_layers, 0);
    }

    #[test]
    fn hostile_shader_and_particle_paths_are_ignored_with_warnings() {
        let json = r#"{
            "objects": [
                {"name": "a", "image": "a.png", "shader": "../evil.wgsl"},
                {"name": "b", "image": "b.png", "shader": {"kind": "custom"}},
                {"name": "c", "image": "c.png", "shader": "/abs.wgsl"},
                {"name": "e", "image": "e.png", "shader": {"file": "   "}},
                {"name": "d", "particle": "../snow.json"}
            ]
        }"#;
        let doc = SceneDocument::from_json_str(json).unwrap();
        assert_eq!(doc.layers[0].shader, None);
        assert_eq!(doc.layers[1].shader, None);
        assert_eq!(doc.layers[2].shader, None);
        assert_eq!(doc.layers[3].shader, None);
        assert_eq!(doc.layers[4].particle_ref, None);
        assert!(doc.layers[4].particle.is_some(), "a particle layer still gets a default emitter");
        assert!(doc.warnings.iter().any(|w| w.contains("unsafe shader path")));
        assert!(doc.warnings.iter().any(|w| w.contains("unsafe particle path")));
        assert!(doc.warnings.iter().any(|w| w.contains("no file path")));
        assert!(doc.warnings.iter().any(|w| w.contains("empty shader path")));
    }
}
