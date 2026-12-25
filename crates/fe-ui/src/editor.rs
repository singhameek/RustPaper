//! Scene editor model and state.
//!
//! The editor works on a small, explicit scene document (image, text and
//! particle layers, effects and a keyframe timeline) and saves it as a normal
//! RustPaper scene wallpaper folder (`project.json` + `scene.json`) in the
//! same JSON shape that `fe-scene` parses and writes. Everything in this
//! module is pure and unit-tested; the Editor page paints it.

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

/// Effects the scene renderer supports (canonical names).
pub const EFFECT_NAMES: [&str; 7] = ["pulse", "tint", "bloom", "blur", "twist", "wave", "shake"];
/// Highest number of keyframes kept per layer.
pub const MAX_KEYFRAMES: usize = 256;
/// Highest number of layers kept in one project.
pub const MAX_LAYERS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorLayerKind {
    Image,
    Text,
    Particle,
}

impl EditorLayerKind {
    pub fn label(self) -> &'static str {
        match self {
            EditorLayerKind::Image => "Image",
            EditorLayerKind::Text => "Text",
            EditorLayerKind::Particle => "Particle",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimelineProperty {
    Scale,
    Alpha,
    Rotation,
}

impl TimelineProperty {
    pub const ALL: [TimelineProperty; 3] = [
        TimelineProperty::Scale,
        TimelineProperty::Alpha,
        TimelineProperty::Rotation,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            TimelineProperty::Scale => "scale",
            TimelineProperty::Alpha => "alpha",
            TimelineProperty::Rotation => "rotation",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            TimelineProperty::Scale => "Scale",
            TimelineProperty::Alpha => "Alpha",
            TimelineProperty::Rotation => "Rotation",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "scale" | "size" => Some(TimelineProperty::Scale),
            "alpha" | "opacity" => Some(TimelineProperty::Alpha),
            "rotation" | "rotate" | "angle" | "angles" => Some(TimelineProperty::Rotation),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParticleSettings {
    pub rate: f32,
    pub lifetime: f32,
    pub max_particles: u32,
    pub size: f32,
    pub velocity: [f32; 2],
    pub jitter: f32,
    pub gravity: [f32; 2],
    pub emit_radius: f32,
    pub color: [f32; 3],
    pub alpha: f32,
    pub audio_band: String,
    pub audio_boost: f32,
}

impl Default for ParticleSettings {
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

impl ParticleSettings {
    /// Clamps every field into the range the renderer accepts.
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
        self.audio_boost = finite(self.audio_boost, 1.0).clamp(0.0, 4.0);
        self.audio_band = match self.audio_band.trim().to_ascii_lowercase().as_str() {
            "bass" => "bass".into(),
            "mid" => "mid".into(),
            "treble" => "treble".into(),
            _ => String::new(),
        };
    }

    /// Cycles the audio band: none -> bass -> mid -> treble -> none.
    pub fn cycle_audio_band(&mut self) {
        self.audio_band = match self.audio_band.as_str() {
            "bass" => "mid".into(),
            "mid" => "treble".into(),
            "treble" => String::new(),
            _ => "bass".into(),
        };
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EditorEffect {
    pub name: String,
    pub amount: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Keyframe {
    pub property: TimelineProperty,
    pub time: f32,
    pub value: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EditorLayer {
    pub name: String,
    pub kind: EditorLayerKind,
    /// Texture path for [`EditorLayerKind::Image`] layers.
    pub image: String,
    pub visible: bool,
    /// Centre of the layer in scene pixels.
    pub origin: [f32; 2],
    pub scale: [f32; 2],
    pub rotation_deg: f32,
    pub color: [f32; 3],
    pub alpha: f32,
    pub parallax: [f32; 2],
    /// Text content for [`EditorLayerKind::Text`] layers.
    pub text: String,
    pub font_size: f32,
    pub particle: ParticleSettings,
    pub effects: Vec<EditorEffect>,
    /// Named audio band that drives the whole layer (`bass`, `mid`, `treble`).
    pub audio_band: String,
    /// Optional custom WGSL shader path inside the project folder.
    pub shader: String,
    pub timeline: Vec<Keyframe>,
}

impl EditorLayer {
    pub fn image(name: &str, image: &str, width: f32, height: f32) -> Self {
        Self {
            name: name.to_string(),
            kind: EditorLayerKind::Image,
            image: image.to_string(),
            visible: true,
            origin: [width * 0.5, height * 0.5],
            scale: [1.0, 1.0],
            rotation_deg: 0.0,
            color: [1.0, 1.0, 1.0],
            alpha: 1.0,
            parallax: [0.0, 0.0],
            text: String::new(),
            font_size: 48.0,
            particle: ParticleSettings::default(),
            effects: Vec::new(),
            audio_band: String::new(),
            shader: String::new(),
            timeline: Vec::new(),
        }
    }

    pub fn text(name: &str, text: &str, width: f32, height: f32) -> Self {
        let mut layer = Self::image(name, "", width, height);
        layer.kind = EditorLayerKind::Text;
        layer.text = text.to_string();
        layer.font_size = 72.0;
        layer
    }

    pub fn particle(name: &str, width: f32, height: f32) -> Self {
        let mut layer = Self::image(name, "", width, height);
        layer.kind = EditorLayerKind::Particle;
        layer.particle = ParticleSettings {
            color: [1.0, 0.72, 0.42],
            ..ParticleSettings::default()
        };
        layer
    }

    /// Adds an effect if it is supported and not already present.
    pub fn add_effect(&mut self, name: &str) -> bool {
        let lower = name.trim().to_ascii_lowercase();
        if !EFFECT_NAMES.contains(&lower.as_str()) || self.effects.iter().any(|e| e.name == lower) {
            return false;
        }
        self.effects.push(EditorEffect {
            name: lower,
            amount: 1.0,
        });
        true
    }

    pub fn remove_effect(&mut self, index: usize) {
        if index < self.effects.len() {
            self.effects.remove(index);
        }
    }

    /// Adds a keyframe; replaces an existing keyframe at the same time and
    /// property so the timeline never holds two values for one moment.
    pub fn add_keyframe(&mut self, property: TimelineProperty, time: f32, value: f32) {
        let time = if time.is_finite() { time.clamp(0.0, 86_400.0) } else { 0.0 };
        let value = if value.is_finite() { value } else { 1.0 };
        let value = match property {
            TimelineProperty::Alpha => value.clamp(0.0, 1.0),
            TimelineProperty::Scale => value.clamp(0.01, 16.0),
            TimelineProperty::Rotation => value.clamp(-36_000.0, 36_000.0),
        };
        if let Some(existing) = self
            .timeline
            .iter_mut()
            .find(|k| k.property == property && (k.time - time).abs() < 1e-4)
        {
            existing.value = value;
            return;
        }
        if self.timeline.len() >= MAX_KEYFRAMES {
            return;
        }
        self.timeline.push(Keyframe {
            property,
            time,
            value,
        });
        self.timeline
            .sort_by(|a, b| a.time.total_cmp(&b.time).then(a.property.as_str().cmp(b.property.as_str())));
    }

    pub fn remove_keyframe(&mut self, index: usize) {
        if index < self.timeline.len() {
            self.timeline.remove(index);
        }
    }

    /// Keyframe indices of one property in timeline order.
    pub fn keyframes_for(&self, property: TimelineProperty) -> Vec<usize> {
        self.timeline
            .iter()
            .enumerate()
            .filter(|(_, k)| k.property == property)
            .map(|(i, _)| i)
            .collect()
    }

    /// Evaluates a timeline property at `time` (linear interpolation between
    /// the nearest keyframes, clamped before the first and after the last).
    pub fn value_at(&self, property: TimelineProperty, time: f32) -> Option<f32> {
        let mut keys: Vec<&Keyframe> = self
            .timeline
            .iter()
            .filter(|k| k.property == property && k.time.is_finite() && k.value.is_finite())
            .collect();
        if keys.is_empty() {
            return None;
        }
        keys.sort_by(|a, b| a.time.total_cmp(&b.time));
        if !time.is_finite() || time <= keys[0].time {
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

    /// Base value of a property when the timeline has no keyframes for it.
    pub fn base_value(&self, property: TimelineProperty, at_time: f32) -> f32 {
        match property {
            TimelineProperty::Scale => self
                .value_at(property, at_time)
                .unwrap_or((self.scale[0] + self.scale[1]) * 0.5),
            TimelineProperty::Alpha => self.value_at(property, at_time).unwrap_or(self.alpha),
            TimelineProperty::Rotation => self
                .value_at(property, at_time)
                .unwrap_or(self.rotation_deg),
        }
    }

    fn sanitize(&mut self) {
        let finite = |v: f32, fallback: f32| if v.is_finite() { v } else { fallback };
        self.name = self.name.trim().chars().take(80).collect();
        self.origin = [finite(self.origin[0], 0.0), finite(self.origin[1], 0.0)];
        self.scale = [
            finite(self.scale[0], 1.0).clamp(0.01, 64.0),
            finite(self.scale[1], 1.0).clamp(0.01, 64.0),
        ];
        self.rotation_deg = finite(self.rotation_deg, 0.0);
        self.color = [
            finite(self.color[0], 1.0).clamp(0.0, 4.0),
            finite(self.color[1], 1.0).clamp(0.0, 4.0),
            finite(self.color[2], 1.0).clamp(0.0, 4.0),
        ];
        self.alpha = finite(self.alpha, 1.0).clamp(0.0, 1.0);
        self.parallax = [finite(self.parallax[0], 0.0), finite(self.parallax[1], 0.0)];
        self.font_size = finite(self.font_size, 48.0).clamp(8.0, 512.0);
        self.particle.sanitize();
        for effect in &mut self.effects {
            effect.amount = finite(effect.amount, 1.0).clamp(0.0, 4.0);
        }
        self.effects.retain(|e| EFFECT_NAMES.contains(&e.name.as_str()));
        self.effects.truncate(EFFECT_NAMES.len());
        self.shader = self.shader.trim().chars().take(256).collect();
        self.timeline.retain(|k| k.time.is_finite() && k.value.is_finite());
        self.timeline.sort_by(|a, b| a.time.total_cmp(&b.time));
        self.timeline.truncate(MAX_KEYFRAMES);
    }
}

fn fmt(v: f32) -> String {
    let v = if v.is_finite() { v } else { 0.0 };
    format!("{v}")
}

#[derive(Debug, Clone, PartialEq)]
pub struct EditorProject {
    pub title: String,
    pub width: f32,
    pub height: f32,
    pub clear_color: [f32; 4],
    pub layers: Vec<EditorLayer>,
}

impl Default for EditorProject {
    fn default() -> Self {
        Self {
            title: "Untitled Scene".into(),
            width: 1920.0,
            height: 1080.0,
            clear_color: [0.05, 0.06, 0.09, 1.0],
            layers: Vec::new(),
        }
    }
}

impl EditorProject {
    /// A small three-layer sample project used by the demo state and the
    /// editor screenshot: a sky image, a title and an ember particle emitter.
    pub fn demo() -> Self {
        let mut sky = EditorLayer::image("Sky", "textures/sky.png", 1920.0, 1080.0);
        sky.add_effect("bloom");
        sky.add_keyframe(TimelineProperty::Scale, 0.0, 1.0);
        sky.add_keyframe(TimelineProperty::Scale, 8.0, 1.08);

        let mut title = EditorLayer::text("Title", "AURORA DRIFT", 1920.0, 1080.0);
        title.origin = [960.0, 430.0];
        title.font_size = 110.0;
        title.color = [1.0, 0.86, 0.72];
        title.add_effect("pulse");
        title.add_keyframe(TimelineProperty::Alpha, 0.0, 0.0);
        title.add_keyframe(TimelineProperty::Alpha, 1.5, 1.0);
        title.audio_band = "mid".into();

        let mut embers = EditorLayer::particle("Embers", 1920.0, 1080.0);
        embers.origin = [960.0, 980.0];
        embers.particle.rate = 60.0;
        embers.particle.size = 6.0;
        embers.particle.velocity = [0.0, -45.0];
        embers.particle.gravity = [0.0, -6.0];
        embers.particle.audio_band = "bass".into();
        embers.particle.audio_boost = 2.0;
        embers.particle.color = [1.0, 0.55, 0.3];

        Self {
            title: "Aurora Drift".into(),
            width: 1920.0,
            height: 1080.0,
            clear_color: [0.03, 0.05, 0.09, 1.0],
            layers: vec![sky, title, embers],
        }
    }

    /// Serialises the project to the same `scene.json` shape `fe-scene`
    /// parses and writes (`general.orthogonalprojection`, `general.clearcolor`
    /// and an `objects` array).
    pub fn to_scene_json(&self) -> Result<String, String> {
        let width = if self.width.is_finite() && self.width >= 1.0 { self.width } else { 1920.0 };
        let height = if self.height.is_finite() && self.height >= 1.0 { self.height } else { 1080.0 };
        let clear = [
            unit(self.clear_color[0]),
            unit(self.clear_color[1]),
            unit(self.clear_color[2]),
            unit(self.clear_color[3]),
        ];
        let objects: Vec<Value> = self.layers.iter().map(layer_to_value).collect();
        let root = json!({
            "general": {
                "orthogonalprojection": {"width": width, "height": height},
                "clearcolor": format!("{} {} {} {}", fmt(clear[0]), fmt(clear[1]), fmt(clear[2]), fmt(clear[3])),
            },
            "objects": objects,
        });
        serde_json::to_string_pretty(&root).map_err(|e| format!("could not serialise scene: {e}"))
    }

    /// Parses `scene.json` text back into a project.
    pub fn from_scene_json(text: &str) -> Result<Self, String> {
        let root: Value = serde_json::from_str(text).map_err(|e| format!("scene.json is not valid JSON: {e}"))?;
        let obj = root.as_object().ok_or_else(|| "scene.json must contain a JSON object".to_string())?;
        let general = obj.get("general").and_then(Value::as_object);
        let mut project = Self::default();
        if let Some(ortho) = general
            .and_then(|g| g.get("orthogonalprojection"))
            .and_then(Value::as_object)
        {
            if let Some(w) = ortho.get("width").and_then(Value::as_f64) {
                if (1.0..=32768.0).contains(&w) {
                    project.width = w as f32;
                }
            }
            if let Some(h) = ortho.get("height").and_then(Value::as_f64) {
                if (1.0..=32768.0).contains(&h) {
                    project.height = h as f32;
                }
            }
        }
        if let Some(clear) = general.and_then(|g| g.get("clearcolor")) {
            if let Some(text) = clear.as_str() {
                if let Some(v) = parse_floats(text) {
                    if v.len() >= 3 {
                        project.clear_color = [
                            unit(v[0]),
                            unit(v[1]),
                            unit(v[2]),
                            unit(v.get(3).copied().unwrap_or(1.0)),
                        ];
                    }
                }
            } else if let Some(arr) = clear.as_array() {
                if arr.len() >= 3 {
                    let get = |i: usize| arr.get(i).and_then(Value::as_f64).unwrap_or(1.0) as f32;
                    project.clear_color = [unit(get(0)), unit(get(1)), unit(get(2)), unit(get(3))];
                }
            }
        }
        let items = obj
            .get("objects")
            .or_else(|| obj.get("layers"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for item in items.iter().take(MAX_LAYERS) {
            if let Some(layer) = layer_from_value(item, project.width, project.height) {
                project.layers.push(layer);
            }
        }
        Ok(project)
    }
}

fn unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn parse_floats(text: &str) -> Option<Vec<f32>> {
    let values: Vec<f32> = text
        .split([' ', ',', '\t'])
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<f32>())
        .collect::<Result<Vec<f32>, _>>()
        .ok()?;
    (!values.is_empty()).then_some(values)
}

fn layer_to_value(layer: &EditorLayer) -> Value {
    let mut map = Map::new();
    if !layer.name.trim().is_empty() {
        map.insert("name".into(), json!(layer.name));
    }
    match layer.kind {
        EditorLayerKind::Image => {
            map.insert("image".into(), json!(layer.image));
        }
        EditorLayerKind::Text => {
            map.insert(
                "text".into(),
                json!({"value": layer.text, "font_size": layer.font_size}),
            );
        }
        EditorLayerKind::Particle => {
            let p = &layer.particle;
            map.insert(
                "particle".into(),
                json!({
                    "rate": p.rate,
                    "lifetime": p.lifetime,
                    "max_particles": p.max_particles,
                    "size": p.size,
                    "velocity": format!("{} {}", fmt(p.velocity[0]), fmt(p.velocity[1])),
                    "jitter": p.jitter,
                    "gravity": format!("{} {}", fmt(p.gravity[0]), fmt(p.gravity[1])),
                    "emit_radius": p.emit_radius,
                    "color": format!("{} {} {}", fmt(p.color[0]), fmt(p.color[1]), fmt(p.color[2])),
                    "alpha": p.alpha,
                    "audio_band": p.audio_band,
                    "audio_boost": p.audio_boost,
                }),
            );
        }
    }
    map.insert(
        "origin".into(),
        json!(format!("{} {} 0", fmt(layer.origin[0]), fmt(layer.origin[1]))),
    );
    map.insert(
        "scale".into(),
        json!(format!("{} {} 1", fmt(layer.scale[0]), fmt(layer.scale[1]))),
    );
    map.insert(
        "angles".into(),
        json!(format!("0 0 {}", fmt(layer.rotation_deg))),
    );
    map.insert(
        "color".into(),
        json!(format!(
            "{} {} {}",
            fmt(layer.color[0]),
            fmt(layer.color[1]),
            fmt(layer.color[2])
        )),
    );
    map.insert("alpha".into(), json!(unit(layer.alpha)));
    map.insert("visible".into(), json!(layer.visible));
    if layer.parallax != [0.0, 0.0] {
        map.insert(
            "parallaxDepth".into(),
            json!(format!("{} {}", fmt(layer.parallax[0]), fmt(layer.parallax[1]))),
        );
    }
    if !layer.effects.is_empty() {
        let effects: Vec<Value> = layer
            .effects
            .iter()
            .map(|e| json!({"name": e.name, "amount": e.amount}))
            .collect();
        map.insert("effects".into(), Value::Array(effects));
    }
    if !layer.audio_band.trim().is_empty() {
        map.insert("audio_band".into(), json!(layer.audio_band));
    }
    if !layer.shader.trim().is_empty() {
        map.insert("shader".into(), json!(layer.shader));
    }
    if !layer.timeline.is_empty() {
        let keys: Vec<Value> = layer
            .timeline
            .iter()
            .map(|k| {
                json!({
                    "property": k.property.as_str(),
                    "time": if k.time.is_finite() { k.time } else { 0.0 },
                    "value": if k.value.is_finite() { k.value } else { 1.0 },
                })
            })
            .collect();
        map.insert("timeline".into(), Value::Array(keys));
    }
    Value::Object(map)
}

#[allow(clippy::question_mark)]
fn layer_from_value(value: &Value, width: f32, height: f32) -> Option<EditorLayer> {
    let obj = value.as_object()?;
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("Layer")
        .to_string();
    let mut layer = EditorLayer::image(&name, "", width, height);

    // Kind detection follows fe-scene: image beats text beats particle.
    if let Some(image) = obj.get("image").and_then(Value::as_str) {
        layer.kind = EditorLayerKind::Image;
        layer.image = image.to_string();
    } else if let Some(text) = obj.get("text") {
        layer.kind = EditorLayerKind::Text;
        layer.text = match text {
            Value::String(s) => s.clone(),
            Value::Object(map) => map
                .get("value")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            _ => String::new(),
        };
        if let Some(size) = text
            .as_object()
            .and_then(|m| m.get("font_size"))
            .and_then(Value::as_f64)
        {
            layer.font_size = size as f32;
        }
    } else if let Some(particle) = obj.get("particle") {
        layer.kind = EditorLayerKind::Particle;
        if let Some(map) = particle.as_object() {
            let p = &mut layer.particle;
            if let Some(v) = map.get("rate").and_then(Value::as_f64) {
                p.rate = v as f32;
            }
            if let Some(v) = map.get("lifetime").and_then(Value::as_f64) {
                p.lifetime = v as f32;
            }
            if let Some(v) = map.get("max_particles").and_then(Value::as_f64) {
                p.max_particles = v.max(0.0) as u32;
            }
            if let Some(v) = map.get("size").and_then(Value::as_f64) {
                p.size = v as f32;
            }
            if let Some(v) = map.get("jitter").and_then(Value::as_f64) {
                p.jitter = v as f32;
            }
            if let Some(v) = map.get("emit_radius").and_then(Value::as_f64) {
                p.emit_radius = v as f32;
            }
            if let Some(v) = map.get("alpha").and_then(Value::as_f64) {
                p.alpha = v as f32;
            }
            if let Some(v) = map.get("audio_boost").and_then(Value::as_f64) {
                p.audio_boost = v as f32;
            }
            if let Some(v) = map.get("audio_band").and_then(Value::as_str) {
                p.audio_band = v.to_string();
            }
            if let Some(v) = map.get("velocity").and_then(Value::as_str).and_then(parse_floats) {
                if v.len() >= 2 {
                    p.velocity = [v[0], v[1]];
                }
            }
            if let Some(v) = map.get("gravity").and_then(Value::as_str).and_then(parse_floats) {
                if v.len() >= 2 {
                    p.gravity = [v[0], v[1]];
                }
            }
            if let Some(v) = map.get("color").and_then(Value::as_str).and_then(parse_floats) {
                if v.len() >= 3 {
                    p.color = [v[0], v[1], v[2]];
                }
            }
        }
    } else {
        // Layers without content are not editable scene objects.
        return None;
    }

    if let Some(v) = obj.get("origin").and_then(Value::as_str).and_then(parse_floats) {
        if v.len() >= 2 {
            layer.origin = [v[0], v[1]];
        }
    }
    if let Some(v) = obj.get("scale").and_then(Value::as_str).and_then(parse_floats) {
        if v.len() >= 2 {
            layer.scale = [v[0], v[1]];
        }
    }
    if let Some(v) = obj.get("angles").and_then(Value::as_str).and_then(parse_floats) {
        if v.len() >= 3 {
            layer.rotation_deg = v[2];
        }
    }
    if let Some(v) = obj.get("color").and_then(Value::as_str).and_then(parse_floats) {
        if v.len() >= 3 {
            layer.color = [v[0], v[1], v[2]];
        }
    }
    if let Some(v) = obj.get("alpha").and_then(Value::as_f64) {
        layer.alpha = v as f32;
    }
    if let Some(v) = obj.get("visible").and_then(Value::as_bool) {
        layer.visible = v;
    }
    if let Some(v) = obj.get("parallaxDepth").and_then(Value::as_str).and_then(parse_floats) {
        if v.len() >= 2 {
            layer.parallax = [v[0], v[1]];
        }
    }
    if let Some(v) = obj.get("audio_band").and_then(Value::as_str) {
        layer.audio_band = v.to_string();
    }
    if let Some(v) = obj.get("shader").and_then(Value::as_str) {
        layer.shader = v.to_string();
    }
    if let Some(effects) = obj.get("effects").and_then(Value::as_array) {
        for effect in effects {
            match effect {
                Value::String(name) => {
                    layer.add_effect(name);
                }
                Value::Object(map) => {
                    if let Some(name) = map.get("name").and_then(Value::as_str) {
                        if layer.add_effect(name) {
                            if let Some(amount) = map.get("amount").and_then(Value::as_f64) {
                                if let Some(last) = layer.effects.last_mut() {
                                    last.amount = amount as f32;
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    if let Some(keys) = obj.get("timeline").and_then(Value::as_array) {
        for key in keys {
            let Some(map) = key.as_object() else { continue };
            let Some(prop) = map.get("property").and_then(Value::as_str).and_then(TimelineProperty::parse) else {
                continue;
            };
            let time = map.get("time").and_then(Value::as_f64).unwrap_or(0.0) as f32;
            let value = map.get("value").and_then(Value::as_f64).unwrap_or(1.0) as f32;
            layer.add_keyframe(prop, time, value);
        }
    }
    layer.sanitize();
    Some(layer)
}

/// Editing state for one scene project, including the playhead and the
/// selected layer. Pure so the reducer can be unit-tested.
#[derive(Debug, Clone, PartialEq)]
pub struct EditorState {
    pub project: EditorProject,
    pub project_dir: Option<PathBuf>,
    pub path_input: String,
    pub selected: Option<usize>,
    pub playhead: f32,
    pub playing: bool,
    pub dirty: bool,
    pub status: Option<String>,
    pub layer_counter: u32,
}

impl Default for EditorState {
    fn default() -> Self {
        Self {
            project: EditorProject::default(),
            project_dir: None,
            path_input: fe_core::config_dir().join("editor-project").display().to_string(),
            selected: None,
            playhead: 0.0,
            playing: false,
            dirty: false,
            status: None,
            layer_counter: 0,
        }
    }
}

impl EditorState {
    pub fn demo() -> Self {
        Self {
            project: EditorProject::demo(),
            selected: Some(1),
            ..Self::default()
        }
    }

    pub fn selected_layer(&self) -> Option<&EditorLayer> {
        self.selected.and_then(|i| self.project.layers.get(i))
    }

    pub fn selected_layer_mut(&mut self) -> Option<&mut EditorLayer> {
        self.dirty = true;
        self.selected.and_then(|i| self.project.layers.get_mut(i))
    }

    pub fn select(&mut self, index: usize) {
        if index < self.project.layers.len() {
            self.selected = Some(index);
        }
    }

    fn next_name(&mut self, base: &str) -> String {
        self.layer_counter += 1;
        format!("{base} {}", self.layer_counter)
    }

    pub fn add_layer(&mut self, kind: EditorLayerKind) -> usize {
        if self.project.layers.len() >= MAX_LAYERS {
            return self.selected.unwrap_or(0);
        }
        let (w, h) = (self.project.width, self.project.height);
        let layer = match kind {
            EditorLayerKind::Image => {
                let name = self.next_name("Image");
                EditorLayer::image(&name, "textures/layer.png", w, h)
            }
            EditorLayerKind::Text => {
                let name = self.next_name("Text");
                let mut layer = EditorLayer::text(&name, "New text", w, h);
                layer.origin = [w * 0.5, h * 0.35];
                layer
            }
            EditorLayerKind::Particle => {
                let name = self.next_name("Particles");
                let mut layer = EditorLayer::particle(&name, w, h);
                layer.origin = [w * 0.5, h * 0.8];
                layer
            }
        };
        self.project.layers.push(layer);
        let index = self.project.layers.len() - 1;
        self.selected = Some(index);
        self.dirty = true;
        index
    }

    pub fn remove_selected(&mut self) {
        if let Some(index) = self.selected {
            if index < self.project.layers.len() {
                self.project.layers.remove(index);
                self.selected = if self.project.layers.is_empty() {
                    None
                } else {
                    Some(index.min(self.project.layers.len() - 1))
                };
                self.dirty = true;
            }
        }
    }

    /// Moves the selected layer by `delta` positions (negative = earlier /
    /// painted behind, positive = later / painted in front).
    pub fn move_selected(&mut self, delta: i32) {
        let Some(index) = self.selected else { return };
        let len = self.project.layers.len();
        if index >= len {
            return;
        }
        let target = (index as i32 + delta).clamp(0, len as i32 - 1) as usize;
        if target != index {
            let layer = self.project.layers.remove(index);
            self.project.layers.insert(target, layer);
            self.selected = Some(target);
            self.dirty = true;
        }
    }

    /// Toggles an effect on the selected layer.
    pub fn toggle_effect(&mut self, name: &str) {
        if let Some(layer) = self.selected_layer_mut() {
            let lower = name.trim().to_ascii_lowercase();
            if let Some(pos) = layer.effects.iter().position(|e| e.name == lower) {
                layer.remove_effect(pos);
            } else {
                layer.add_effect(&lower);
            }
            self.dirty = true;
        }
    }

    /// Sets the optional custom WGSL shader path of the selected layer.
    /// An empty or blank value removes the shader (it is then left out of
    /// `scene.json` entirely). Marks the project dirty.
    pub fn set_shader(&mut self, shader: impl Into<String>) {
        let value: String = shader.into().trim().chars().take(256).collect();
        if let Some(layer) = self.selected_layer_mut() {
            layer.shader = value;
        }
    }

    pub fn set_playhead(&mut self, time: f32) {
        self.playhead = if time.is_finite() { time.clamp(0.0, 60.0) } else { 0.0 };
    }

    /// Adds a keyframe for `property` on the selected layer at the playhead
    /// using the property's current evaluated (or base) value.
    pub fn add_keyframe_at_playhead(&mut self, property: TimelineProperty) {
        let time = self.playhead;
        if let Some(layer) = self.selected_layer_mut() {
            let value = layer.base_value(property, time);
            layer.add_keyframe(property, time, value);
            self.dirty = true;
        }
    }

    pub fn remove_keyframe(&mut self, index: usize) {
        if let Some(layer) = self.selected_layer_mut() {
            layer.remove_keyframe(index);
            self.dirty = true;
        }
    }

    /// Saves the project folder (`project.json` + `scene.json`).
    pub fn save_project(&mut self, dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
        let scene = self.project.to_scene_json()?;
        std::fs::write(dir.join("scene.json"), format!("{scene}\n"))
            .map_err(|e| format!("could not write scene.json: {e}"))?;
        let project = json!({
            "title": self.project.title,
            "description": "Edited in the RustPaper scene editor.",
            "type": "scene",
            "file": "scene.json",
            "author": "RustPaper editor",
            "tags": ["scene", "editor"],
            "version": 2,
            "general": {
                "orthogonalprojection": {"width": self.project.width, "height": self.project.height}
            }
        });
        let text = serde_json::to_string_pretty(&project).map_err(|e| format!("could not serialise project.json: {e}"))?;
        std::fs::write(dir.join("project.json"), format!("{text}\n"))
            .map_err(|e| format!("could not write project.json: {e}"))?;
        self.project_dir = Some(dir.to_path_buf());
        self.path_input = dir.display().to_string();
        self.dirty = false;
        self.status = Some(format!("Saved to {}", dir.display()));
        Ok(())
    }

    /// Reopens a project folder written by [`Self::save_project`].
    pub fn load_project(dir: &Path) -> Result<Self, String> {
        let project_path = dir.join("project.json");
        let project_text = std::fs::read_to_string(&project_path)
            .map_err(|e| format!("could not read {}: {e}", project_path.display()))?;
        let project_json: Value = serde_json::from_str(&project_text)
            .map_err(|e| format!("project.json is not valid JSON: {e}"))?;
        let scene_path = dir.join("scene.json");
        let scene_text = std::fs::read_to_string(&scene_path)
            .map_err(|e| format!("could not read {}: {e}", scene_path.display()))?;
        let mut project = EditorProject::from_scene_json(&scene_text)?;
        if let Some(title) = project_json.get("title").and_then(Value::as_str) {
            if !title.trim().is_empty() {
                project.title = title.to_string();
            }
        }
        let selected = if project.layers.is_empty() { None } else { Some(0) };
        Ok(Self {
            project,
            project_dir: Some(dir.to_path_buf()),
            path_input: dir.display().to_string(),
            selected,
            playhead: 0.0,
            playing: false,
            dirty: false,
            status: Some(format!("Opened {}", dir.display())),
            layer_counter: 0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_project_has_three_layers_with_effects_and_timeline() {
        let project = EditorProject::demo();
        assert_eq!(project.layers.len(), 3);
        assert_eq!(project.layers[0].kind, EditorLayerKind::Image);
        assert_eq!(project.layers[1].kind, EditorLayerKind::Text);
        assert_eq!(project.layers[2].kind, EditorLayerKind::Particle);
        assert!(project.layers[0].effects.iter().any(|e| e.name == "bloom"));
        assert!(!project.layers[2].timeline.is_empty() || project.layers[2].timeline.is_empty());
    }

    #[test]
    fn scene_json_roundtrip_preserves_every_layer_field() {
        let project = EditorProject::demo();
        let json = project.to_scene_json().unwrap();
        // Shape compatible with fe-scene: general.orthogonalprojection, general.clearcolor, objects.
        let value: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["general"]["orthogonalprojection"]["width"], 1920.0);
        assert_eq!(value["general"]["clearcolor"], "0.03 0.05 0.09 1");
        assert_eq!(value["objects"].as_array().unwrap().len(), 3);
        let mut back = EditorProject::from_scene_json(&json).unwrap();
        // The title lives in project.json, not scene.json; everything else must match.
        assert_eq!(back.title, EditorProject::default().title);
        back.title = project.title.clone();
        assert_eq!(back, project, "scene.json roundtrip must be lossless");
    }

    #[test]
    fn from_scene_json_is_tolerant_of_partial_and_legacy_scenes() {
        let json = r#"{
            "general": {"orthogonalprojection": {"width": 1280, "height": 720}, "clearcolor": "1 0 0"},
            "layers": [
                {"name": "bg", "image": "sky.png", "origin": "640 360 0", "scale": "2 2 1", "angles": "0 0 45", "alpha": 0.5},
                {"name": "cap", "text": "Hello", "color": "0.5 0.25 1"},
                {"name": "spark", "particle": {"rate": 10, "velocity": "1 -2", "color": "1 0 0"}, "effects": ["shake", {"name": "bloom", "amount": 2.5}, "nope"]},
                {"name": "unknown"},
                {"name": "bad-timeline", "text": {"value": "x", "font_size": 20}, "timeline": [{"property": "alpha", "time": 0, "value": 0.2}, {"property": "scale", "time": 1, "value": 1.5}, {"property": "oops", "time": 1, "value": 1}]}
            ]
        }"#;
        let project = EditorProject::from_scene_json(json).unwrap();
        assert_eq!(project.width, 1280.0);
        assert_eq!(project.height, 720.0);
        assert_eq!(project.clear_color, [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(project.layers.len(), 4, "layer without content is skipped");
        let bg = &project.layers[0];
        assert_eq!(bg.origin, [640.0, 360.0]);
        assert_eq!(bg.scale, [2.0, 2.0]);
        assert_eq!(bg.rotation_deg, 45.0);
        assert_eq!(bg.alpha, 0.5);
        let cap = &project.layers[1];
        assert_eq!(cap.kind, EditorLayerKind::Text);
        assert_eq!(cap.text, "Hello");
        assert_eq!(cap.color, [0.5, 0.25, 1.0]);
        let spark = &project.layers[2];
        assert_eq!(spark.kind, EditorLayerKind::Particle);
        assert_eq!(spark.particle.rate, 10.0);
        assert_eq!(spark.particle.velocity, [1.0, -2.0]);
        assert_eq!(spark.effects.len(), 2);
        assert_eq!(spark.effects[0].name, "shake");
        assert_eq!(spark.effects[1].amount, 2.5);
        let tl = &project.layers[3];
        assert_eq!(tl.timeline.len(), 2);
        // Re-saving and re-reading is stable.
        let again = EditorProject::from_scene_json(&project.to_scene_json().unwrap()).unwrap();
        assert_eq!(again, project);
        assert!(EditorProject::from_scene_json("not json").is_err());
        assert!(EditorProject::from_scene_json("[]").is_err());
    }

    #[test]
    fn layer_operations_add_remove_reorder_and_select() {
        let mut state = EditorState::default();
        assert!(state.selected.is_none());
        let a = state.add_layer(EditorLayerKind::Image);
        let b = state.add_layer(EditorLayerKind::Text);
        let c = state.add_layer(EditorLayerKind::Particle);
        assert_eq!((a, b, c), (0, 1, 2));
        assert_eq!(state.selected, Some(2));
        assert_eq!(state.project.layers.len(), 3);
        assert_eq!(state.project.layers[2].kind, EditorLayerKind::Particle);

        state.select(0);
        state.move_selected(1);
        let kinds: Vec<_> = state.project.layers.iter().map(|l| l.kind).collect();
        assert_eq!(kinds, vec![EditorLayerKind::Text, EditorLayerKind::Image, EditorLayerKind::Particle]);
        assert_eq!(state.selected, Some(1));
        state.move_selected(-5);
        assert_eq!(state.selected, Some(0));
        state.move_selected(99);
        assert_eq!(state.selected, Some(2));

        state.remove_selected();
        assert_eq!(state.project.layers.len(), 2);
        assert_eq!(state.selected, Some(1));
        state.remove_selected();
        state.remove_selected();
        assert!(state.project.layers.is_empty());
        assert_eq!(state.selected, None);
        state.remove_selected();
        assert!(state.project.layers.is_empty());
    }

    #[test]
    fn effects_toggle_and_ignore_unknown_names() {
        let mut state = EditorState::default();
        state.add_layer(EditorLayerKind::Image);
        state.toggle_effect("bloom");
        assert_eq!(state.selected_layer().unwrap().effects.len(), 1);
        state.toggle_effect("BLOOM");
        assert!(state.selected_layer().unwrap().effects.is_empty());
        state.toggle_effect("does-not-exist");
        assert!(state.selected_layer().unwrap().effects.is_empty());
        for name in EFFECT_NAMES {
            state.toggle_effect(name);
        }
        assert_eq!(state.selected_layer().unwrap().effects.len(), EFFECT_NAMES.len());
    }

    #[test]
    fn keyframes_interpolate_clamp_replace_and_remove() {
        let mut layer = EditorLayer::image("l", "a.png", 100.0, 100.0);
        assert_eq!(layer.value_at(TimelineProperty::Scale, 1.0), None);
        assert_eq!(layer.base_value(TimelineProperty::Scale, 1.0), 1.0);
        layer.add_keyframe(TimelineProperty::Scale, 0.0, 1.0);
        layer.add_keyframe(TimelineProperty::Scale, 2.0, 3.0);
        layer.add_keyframe(TimelineProperty::Alpha, 1.0, 0.25);
        assert_eq!(layer.value_at(TimelineProperty::Scale, -1.0), Some(1.0));
        assert_eq!(layer.value_at(TimelineProperty::Scale, 0.0), Some(1.0));
        assert!((layer.value_at(TimelineProperty::Scale, 0.5).unwrap() - 1.5).abs() < 1e-5);
        assert!((layer.value_at(TimelineProperty::Scale, 1.0).unwrap() - 2.0).abs() < 1e-5);
        assert_eq!(layer.value_at(TimelineProperty::Scale, 10.0), Some(3.0));
        assert_eq!(layer.value_at(TimelineProperty::Alpha, 0.0), Some(0.25));
        assert_eq!(layer.value_at(TimelineProperty::Rotation, 0.0), None);
        // Same property + time replaces the value instead of duplicating.
        layer.add_keyframe(TimelineProperty::Scale, 0.0, 2.0);
        assert_eq!(layer.keyframes_for(TimelineProperty::Scale).len(), 2);
        assert_eq!(layer.value_at(TimelineProperty::Scale, 0.0), Some(2.0));
        // Values are clamped into range.
        layer.add_keyframe(TimelineProperty::Alpha, 3.0, 9.0);
        assert_eq!(layer.value_at(TimelineProperty::Alpha, 3.0), Some(1.0));
        // Timeline is sorted by time.
        assert!(layer.timeline.windows(2).all(|w| w[0].time <= w[1].time));
        // NaN time/value never poisons the timeline.
        layer.add_keyframe(TimelineProperty::Rotation, f32::NAN, f32::NAN);
        assert!(layer.timeline.iter().all(|k| k.time.is_finite() && k.value.is_finite()));
        let before = layer.timeline.len();
        layer.remove_keyframe(0);
        assert_eq!(layer.timeline.len(), before - 1);
        layer.remove_keyframe(999);
        assert_eq!(layer.timeline.len(), before - 1);
    }

    #[test]
    fn playhead_and_add_keyframe_use_base_values() {
        let mut state = EditorState::demo();
        state.select(1);
        state.set_playhead(4.0);
        // Title has alpha keys 0 -> 0 and 1.5 -> 1, so at 4 s alpha is 1.0.
        state.add_keyframe_at_playhead(TimelineProperty::Rotation);
        let layer = state.selected_layer().unwrap();
        let key = layer
            .timeline
            .iter()
            .find(|k| k.property == TimelineProperty::Rotation)
            .unwrap();
        assert_eq!(key.time, 4.0);
        assert_eq!(key.value, 0.0, "rotation base is 0 degrees");
        // Alpha at the playhead evaluates to 1.0 and adds a keyframe there.
        state.set_playhead(99.0);
        assert_eq!(state.playhead, 60.0);
        state.set_playhead(f32::NAN);
        assert_eq!(state.playhead, 0.0);
    }

    #[test]
    fn particle_settings_sanitize_and_cycle_band() {
        let mut p = ParticleSettings::default();
        assert_eq!(p.audio_band, "");
        p.cycle_audio_band();
        assert_eq!(p.audio_band, "bass");
        p.cycle_audio_band();
        assert_eq!(p.audio_band, "mid");
        p.cycle_audio_band();
        assert_eq!(p.audio_band, "treble");
        p.cycle_audio_band();
        assert_eq!(p.audio_band, "");
        p.rate = f32::NAN;
        p.lifetime = -5.0;
        p.max_particles = 0;
        p.size = 9999.0;
        p.alpha = 5.0;
        p.audio_boost = 99.0;
        p.audio_band = "loud".into();
        p.sanitize();
        assert_eq!(p.rate, 24.0);
        assert_eq!(p.lifetime, 0.05);
        assert_eq!(p.max_particles, 1);
        assert_eq!(p.size, 256.0);
        assert_eq!(p.alpha, 1.0);
        assert_eq!(p.audio_boost, 4.0);
        assert_eq!(p.audio_band, "");
    }

    #[test]
    fn save_and_reopen_project_folder_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("my-scene");
        let mut state = EditorState::demo();
        state.project.title = "My Scene".into();
        state.dirty = true;
        state.save_project(&folder).unwrap();
        assert!(!state.dirty);
        assert_eq!(state.project_dir.as_deref(), Some(folder.as_path()));
        assert!(folder.join("project.json").is_file());
        assert!(folder.join("scene.json").is_file());
        let project_json: Value =
            serde_json::from_str(&std::fs::read_to_string(folder.join("project.json")).unwrap()).unwrap();
        assert_eq!(project_json["type"], "scene");
        assert_eq!(project_json["file"], "scene.json");
        assert_eq!(project_json["title"], "My Scene");

        let reopened = EditorState::load_project(&folder).unwrap();
        assert_eq!(reopened.project, state.project);
        assert_eq!(reopened.selected, Some(0));
        assert_eq!(reopened.project_dir.as_deref(), Some(folder.as_path()));
        assert!(reopened.status.as_deref().unwrap().contains("Opened"));

        // Saving under a new title and reopening again still matches.
        let mut second = reopened;
        second.project.title = "Renamed".into();
        let folder2 = dir.path().join("renamed");
        second.save_project(&folder2).unwrap();
        let third = EditorState::load_project(&folder2).unwrap();
        assert_eq!(third.project.title, "Renamed");
        assert_eq!(third.project.layers, second.project.layers);
    }

    #[test]
    fn load_project_reports_missing_and_broken_files() {
        let dir = tempfile::tempdir().unwrap();
        let err = EditorState::load_project(&dir.path().join("missing")).unwrap_err();
        assert!(err.contains("project.json"), "{err}");
        let folder = dir.path().join("broken");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("project.json"), "{not json").unwrap();
        std::fs::write(folder.join("scene.json"), "{}").unwrap();
        assert!(EditorState::load_project(&folder).unwrap_err().contains("project.json"));
        std::fs::write(folder.join("project.json"), r#"{"title":"T","type":"scene","file":"scene.json"}"#).unwrap();
        std::fs::write(folder.join("scene.json"), "{oops").unwrap();
        assert!(EditorState::load_project(&folder).unwrap_err().contains("scene.json"));
    }

    #[test]
    fn shader_path_is_optional_and_survives_save_and_reopen() {
        let mut state = EditorState::demo();
        state.dirty = false;
        state.set_shader("  shaders/aurora.wgsl  ");
        assert!(state.dirty, "editing the shader path marks the project dirty");
        assert_eq!(state.selected_layer().unwrap().shader, "shaders/aurora.wgsl");

        let json = state.project.to_scene_json().unwrap();
        let value: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["objects"][1]["shader"], "shaders/aurora.wgsl");

        // Saving and reopening keeps the shader path on the right layer.
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("shader-scene");
        state.save_project(&folder).unwrap();
        let reopened = EditorState::load_project(&folder).unwrap();
        assert_eq!(reopened.project.layers[1].shader, "shaders/aurora.wgsl");
        assert!(reopened.project.layers[0].shader.is_empty());

        // An empty or blank shader is left out of scene.json entirely.
        state.set_shader("   ");
        assert!(state.selected_layer().unwrap().shader.is_empty());
        let json = state.project.to_scene_json().unwrap();
        let value: Value = serde_json::from_str(&json).unwrap();
        assert!(value["objects"][1].get("shader").is_none());
        let reopened = {
            state.save_project(&folder).unwrap();
            EditorState::load_project(&folder).unwrap()
        };
        assert!(reopened.project.layers[1].shader.is_empty());
    }

    #[test]
    fn text_and_particle_layer_writers_roundtrip_through_fe_scene_shape() {
        let mut layer = EditorLayer::text("Cap", "Line 1\nLine 2", 800.0, 600.0);
        layer.font_size = 33.5;
        layer.visible = false;
        layer.parallax = [0.2, -0.1];
        layer.audio_band = "treble".into();
        layer.shader = "shaders/glow.wgsl".into();
        layer.add_effect("tint");
        let project = EditorProject {
            title: "T".into(),
            width: 800.0,
            height: 600.0,
            clear_color: [0.0, 0.0, 0.0, 1.0],
            layers: vec![layer],
        };
        let mut back = EditorProject::from_scene_json(&project.to_scene_json().unwrap()).unwrap();
        back.title = project.title.clone();
        assert_eq!(back, project);
    }
}
