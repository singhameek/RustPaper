//! Tolerant parser for Wallpaper Engine style 2D scene documents.
//!
//! The format is undocumented and changes between Wallpaper Engine releases.
//! This parser never fails on an unknown key, layer type or effect: it keeps
//! what it understands, records the rest in warnings and in the
//! [`CompatibilityReport`], and lets the renderer draw the base layers.

use std::io::Read;
use std::path::Path;

use fe_pkg::Package;
use serde_json::Value;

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
/// Projection sizes outside this range are treated as missing so that the
/// renderer never divides by a near-zero size or multiplies by a huge one.
const MIN_SCENE_DIMENSION: f32 = 1.0;
const MAX_SCENE_DIMENSION: f32 = 32768.0;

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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayerKind {
    Image,
    Text,
    Particle,
    Unsupported(String),
}

/// Subset of a scene RustPaper can currently draw, plus everything it had to
/// skip. Shown by the CLI and useful for per-wallpaper compatibility reports.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CompatibilityReport {
    pub image_layers: usize,
    pub rendered_layers: usize,
    pub skipped_layers: usize,
    pub unsupported_textures: Vec<String>,
    pub unsupported_effects: Vec<String>,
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

        // Top-level effects are not attached to a layer; keep the scene and
        // report them.
        if let Some(effects) = obj.get("effects").and_then(Value::as_array) {
            for effect in effects.iter().take(MAX_EFFECTS_PER_LIST) {
                let name = effect_name(effect);
                unsupported_effects.push(name.clone());
                warnings.push(format!("effect '{name}' is not supported yet"));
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
                layers.push(unsupported_layer(index, desc));
                continue;
            };

            let name = layer_obj
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_string);
            let display = name
                .clone()
                .unwrap_or_else(|| format!("layer #{index}"));

            // Effects attached to a layer: keep the base layer, report effects.
            let mut layer_effects = Vec::new();
            if let Some(effects) = layer_obj.get("effects").and_then(Value::as_array) {
                for effect in effects.iter().take(MAX_EFFECTS_PER_LIST) {
                    let effect_name = effect_name(effect);
                    warnings.push(format!(
                        "{display}: effect '{effect_name}' is not supported yet"
                    ));
                    unsupported_effects.push(effect_name.clone());
                    layer_effects.push(effect_name);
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

            let kind = if image.is_some() {
                LayerKind::Image
            } else if layer_obj.get("text").is_some() {
                LayerKind::Text
            } else if layer_obj.get("particle").is_some() || layer_obj.get("particles").is_some() {
                LayerKind::Particle
            } else if layer_obj.get("image").is_some() {
                LayerKind::Unsupported("empty image path".into())
            } else {
                let keys: Vec<&str> = layer_obj.keys().take(4).map(String::as_str).collect();
                LayerKind::Unsupported(format!("unrecognised layer ({})", keys.join(", ")))
            };

            match &kind {
                LayerKind::Text => warnings.push(format!("{display}: text layers are not supported yet")),
                LayerKind::Particle => {
                    warnings.push(format!("{display}: particle layers are not supported yet"))
                }
                LayerKind::Unsupported(reason) => {
                    warnings.push(format!("{display}: unsupported layer: {reason}"))
                }
                LayerKind::Image => {}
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
            let raw_color = parse_color4(layer_obj.get("color")).unwrap_or([1.0, 1.0, 1.0, 1.0]);
            let color = [
                finite_or(raw_color[0], 1.0),
                finite_or(raw_color[1], 1.0),
                finite_or(raw_color[2], 1.0),
            ];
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
                color: [color[0].clamp(0.0, 4.0), color[1].clamp(0.0, 4.0), color[2].clamp(0.0, 4.0)],
                alpha,
                visible,
                parallax,
                effects: layer_effects,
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

    /// Compatibility summary for the parsed layer tree. `rendered_layers` is
    /// the number of visible image layers with an image path; actual texture
    /// decoding happens later and can skip more layers (reported in runtime
    /// warnings).
    pub fn report(&self) -> CompatibilityReport {
        let mut report = CompatibilityReport {
            warnings: self.warnings.clone(),
            unsupported_effects: self.unsupported_effects.clone(),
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
                LayerKind::Text => report.unsupported_layers.push(format!("{label}: text")),
                LayerKind::Particle => report.unsupported_layers.push(format!("{label}: particle")),
                LayerKind::Unsupported(why) => {
                    report.unsupported_layers.push(format!("{label}: {why}"))
                }
            }
        }
        report.skipped_layers = self.layers.len().saturating_sub(report.rendered_layers);
        report
    }
}

fn unsupported_layer(index: usize, reason: String) -> SceneLayer {
    SceneLayer {
        name: Some(format!("layer #{index}")),
        kind: LayerKind::Unsupported(reason),
        image: None,
        origin: [0.0, 0.0],
        scale: [1.0, 1.0],
        angles_deg: [0.0; 3],
        color: [1.0; 3],
        alpha: 1.0,
        visible: true,
        parallax: [0.0, 0.0],
        effects: Vec::new(),
    }
}

fn finite_or(v: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        fallback
    }
}

fn effect_name(effect: &Value) -> String {
    if let Some(s) = effect.as_str() {
        return s.to_string();
    }
    if let Some(o) = effect.as_object() {
        for key in ["name", "type", "effect", "file"] {
            if let Some(s) = o.get(key).and_then(Value::as_str) {
                return s.to_string();
            }
        }
    }
    "unnamed effect".to_string()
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
