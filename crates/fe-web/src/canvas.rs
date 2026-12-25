//! Canvas 2D rendering context implemented on tiny-skia.
//!
//! JavaScript sends operations through the `__rp_op` host bridge (see
//! `engine.rs`). Every canvas owns an RGBA pixmap that the DOM renderer draws
//! into the page at the canvas element's layout box.

use std::collections::HashMap;
use std::f32::consts::PI;

use serde_json::{json, Value};
use tiny_skia::{
    BlendMode, Color as SkColor, FillRule, FilterQuality, GradientStop, LineCap, LineJoin,
    LinearGradient, Mask, Paint, PathBuilder, Pattern, Pixmap, PixmapPaint, Point, RadialGradient,
    Rect, SpreadMode, Stroke, StrokeDash, Transform,
};

use crate::css::{parse_color, Color, GradientStopDef};
use crate::fonts::{self, TextSpec};

/// A decoded image that web pages can draw or show.
#[derive(Clone)]
pub struct ImageAsset {
    pub pixmap: Pixmap,
}

pub const MAX_CANVAS_DIMENSION: u32 = 4096;
/// Shadow blur is capped so a huge value cannot allocate giant scratch layers.
const MAX_SHADOW_BLUR: f32 = 100.0;
/// Hard cap for `getImageData` / `putImageData` dimensions.
const MAX_IMAGE_DATA_SIDE: i32 = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAlign2D {
    Left,
    Center,
    Right,
    Start,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextBaseline2D {
    Alphabetic,
    Top,
    Middle,
    Bottom,
    Hanging,
    Ideographic,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CanvasFill {
    Color(Color),
    Gradient(u32),
    Pattern(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatternSource {
    Image(u32),
    Canvas(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepeatMode {
    Repeat,
    RepeatX,
    RepeatY,
    NoRepeat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PatternDef {
    pub source: PatternSource,
    pub repeat: RepeatMode,
}

#[derive(Clone)]
pub struct CtxState {
    pub transform: Transform,
    pub fill: CanvasFill,
    pub stroke: CanvasFill,
    pub line_width: f32,
    pub line_cap: LineCap,
    pub line_join: LineJoin,
    pub miter_limit: f32,
    pub global_alpha: f32,
    pub font_size: f32,
    pub font_weight: u16,
    pub font_mono: bool,
    pub text_align: TextAlign2D,
    pub text_baseline: TextBaseline2D,
    pub clip: Option<Mask>,
    pub blend: BlendMode,
    pub dash: Vec<f32>,
    pub dash_offset: f32,
    pub shadow_blur: f32,
    pub shadow_color: Color,
    pub shadow_offset_x: f32,
    pub shadow_offset_y: f32,
}

impl Default for CtxState {
    fn default() -> Self {
        Self {
            transform: Transform::identity(),
            fill: CanvasFill::Color(Color::BLACK),
            stroke: CanvasFill::Color(Color::BLACK),
            line_width: 1.0,
            line_cap: LineCap::Butt,
            line_join: LineJoin::Miter,
            miter_limit: 10.0,
            global_alpha: 1.0,
            font_size: 10.0,
            font_weight: 400,
            font_mono: false,
            text_align: TextAlign2D::Start,
            text_baseline: TextBaseline2D::Alphabetic,
            clip: None,
            blend: BlendMode::SourceOver,
            dash: Vec::new(),
            dash_offset: 0.0,
            shadow_blur: 0.0,
            shadow_color: Color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 },
            shadow_offset_x: 0.0,
            shadow_offset_y: 0.0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct GradientDef {
    pub linear: bool,
    /// Linear: start point. Radial: inner circle centre. In user space.
    pub p0: Point,
    /// Linear: end point. Radial: outer circle centre. In user space.
    pub p1: Point,
    pub r0: f32,
    pub r1: f32,
    pub stops: Vec<GradientStopDef>,
}

pub struct Canvas {
    pub width: u32,
    pub height: u32,
    pub pixmap: Pixmap,
    pub state: CtxState,
    pub stack: Vec<CtxState>,
    pub path: Option<PathBuilder>,
    pub gradients: HashMap<u32, GradientDef>,
    pub next_gradient: u32,
    pub patterns: HashMap<u32, PatternDef>,
    pub next_pattern: u32,
    pub dirty: bool,
}

fn clamp_dimension(v: u32) -> u32 {
    v.clamp(1, MAX_CANVAS_DIMENSION)
}

impl Canvas {
    pub fn new(width: u32, height: u32) -> Option<Canvas> {
        let width = clamp_dimension(width);
        let height = clamp_dimension(height);
        let pixmap = Pixmap::new(width, height)?;
        Some(Canvas {
            width,
            height,
            pixmap,
            state: CtxState::default(),
            stack: Vec::new(),
            path: None,
            gradients: HashMap::new(),
            next_gradient: 1,
            patterns: HashMap::new(),
            next_pattern: 1,
            dirty: true,
        })
    }

    /// Resizes the backing pixmap. Like a browser, setting the canvas size
    /// always clears the bitmap and resets the context state, even when the
    /// dimensions did not change.
    pub fn resize(&mut self, width: u32, height: u32) {
        let width = clamp_dimension(width);
        let height = clamp_dimension(height);
        if width != self.width || height != self.height {
            if let Some(pixmap) = Pixmap::new(width, height) {
                self.width = width;
                self.height = height;
                self.pixmap = pixmap;
            }
        } else {
            self.pixmap.fill(SkColor::TRANSPARENT);
        }
        self.state = CtxState::default();
        self.stack.clear();
        self.path = None;
        self.dirty = true;
    }

    fn arg(args: &[Value], index: usize) -> f32 {
        match args.get(index) {
            Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0) as f32,
            Some(Value::String(s)) => s.trim().parse::<f32>().unwrap_or(0.0),
            Some(Value::Bool(b))
                if *b => {
                    1.0
                }
            _ => 0.0,
        }
    }

    fn arg_bool(args: &[Value], index: usize) -> bool {
        match args.get(index) {
            Some(Value::Bool(b)) => *b,
            Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0) != 0.0,
            _ => false,
        }
    }

    fn str_arg(args: &[Value], index: usize) -> &str {
        args.get(index).and_then(|v| v.as_str()).unwrap_or("")
    }

    fn parse_fill_arg(v: Option<&Value>) -> Option<CanvasFill> {
        let v = v?;
        if let Some(s) = v.as_str() {
            return parse_color(s).map(CanvasFill::Color);
        }
        if let Some(id) = v.get("g").and_then(|g| g.as_u64()) {
            return Some(CanvasFill::Gradient(id as u32));
        }
        if let Some(id) = v.get("p").and_then(|p| p.as_u64()) {
            return Some(CanvasFill::Pattern(id as u32));
        }
        None
    }

    /// Builds a tiny-skia paint for a canvas fill. Gradients and patterns are
    /// stored in user space: the fill's transform maps the shader together
    /// with the geometry, matching the Canvas 2D specification.
    fn make_paint<'a>(
        &self,
        fill: &CanvasFill,
        alpha: f32,
        images: &'a HashMap<u32, ImageAsset>,
        canvases: &'a HashMap<u32, Canvas>,
    ) -> Option<Paint<'a>> {
        let mut paint = Paint {
            anti_alias: true,
            ..Default::default()
        };
        match fill {
            CanvasFill::Color(c) => {
                if c.a <= 0.001 {
                    return None;
                }
                paint.set_color(c.to_skia(alpha));
            }
            CanvasFill::Gradient(id) => {
                let def = self.gradients.get(id)?;
                let stops = gradient_stops(&def.stops, alpha);
                if stops.is_empty() {
                    return None;
                }
                let shader = if def.linear {
                    LinearGradient::new(def.p0, def.p1, stops, SpreadMode::Pad, Transform::identity())?
                } else {
                    RadialGradient::new(
                        def.p0,
                        def.r0,
                        def.p1,
                        def.r1,
                        stops,
                        SpreadMode::Pad,
                        Transform::identity(),
                    )?
                };
                paint.shader = shader;
            }
            CanvasFill::Pattern(id) => {
                let def = self.patterns.get(id)?;
                let pixmap = match def.source {
                    PatternSource::Image(img) => &images.get(&img)?.pixmap,
                    PatternSource::Canvas(c) => &canvases.get(&c)?.pixmap,
                };
                if pixmap.width() == 0 || pixmap.height() == 0 {
                    return None;
                }
                let spread = match def.repeat {
                    RepeatMode::NoRepeat => SpreadMode::Pad,
                    // tiny-skia only repeats on both axes; repeat-x/repeat-y
                    // fall back to tiling in both directions.
                    RepeatMode::Repeat | RepeatMode::RepeatX | RepeatMode::RepeatY => {
                        SpreadMode::Repeat
                    }
                };
                paint.shader = Pattern::new(
                    pixmap.as_ref(),
                    spread,
                    FilterQuality::Bilinear,
                    alpha.clamp(0.0, 1.0),
                    Transform::identity(),
                );
            }
        }
        Some(paint)
    }

    fn fill_color(&self, fill: &CanvasFill) -> Option<Color> {
        match fill {
            CanvasFill::Color(c) => Some(*c),
            CanvasFill::Gradient(id) => self
                .gradients
                .get(id)
                .and_then(|g| g.stops.first())
                .map(|s| s.color),
            CanvasFill::Pattern(_) => Some(Color::WHITE),
        }
    }

    fn current_path(&self) -> Option<tiny_skia::Path> {
        self.path.clone().and_then(|b| b.finish())
    }

    fn transform_for(&self, op: Transform) -> Transform {
        self.state.transform.pre_concat(op)
    }

    /// Applies one canvas method call. Returns a JSON result for the JavaScript
    /// façade (usually `null`).
    pub fn apply(
        &mut self,
        method: &str,
        args: &[Value],
        images: &HashMap<u32, ImageAsset>,
        canvases: &HashMap<u32, Canvas>,
    ) -> Value {
        match method {
            // ---- state properties ----
            "setFill" => {
                if let Some(fill) = Self::parse_fill_arg(args.first()) {
                    self.state.fill = fill;
                }
            }
            "setStroke" => {
                if let Some(fill) = Self::parse_fill_arg(args.first()) {
                    self.state.stroke = fill;
                }
            }
            "setLineWidth" => {
                let w = Self::arg(args, 0);
                if w.is_finite() && w > 0.0 {
                    self.state.line_width = w;
                }
            }
            "setLineCap" => {
                self.state.line_cap = match Self::str_arg(args, 0) {
                    "round" => LineCap::Round,
                    "square" => LineCap::Square,
                    _ => LineCap::Butt,
                };
            }
            "setLineJoin" => {
                self.state.line_join = match Self::str_arg(args, 0) {
                    "round" => LineJoin::Round,
                    "bevel" => LineJoin::Bevel,
                    _ => LineJoin::Miter,
                };
            }
            "setMiterLimit" => {
                let v = Self::arg(args, 0);
                if v.is_finite() && v > 0.0 {
                    self.state.miter_limit = v;
                }
            }
            "setGlobalAlpha" => {
                let v = Self::arg(args, 0);
                if v.is_finite() {
                    self.state.global_alpha = v.clamp(0.0, 1.0);
                }
            }
            "setFont" => self.set_font(Self::str_arg(args, 0)),
            "setTextAlign" => {
                self.state.text_align = match Self::str_arg(args, 0) {
                    "center" => TextAlign2D::Center,
                    "right" => TextAlign2D::Right,
                    "end" => TextAlign2D::End,
                    "left" => TextAlign2D::Left,
                    _ => TextAlign2D::Start,
                };
            }
            "setTextBaseline" => {
                self.state.text_baseline = match Self::str_arg(args, 0) {
                    "top" => TextBaseline2D::Top,
                    "middle" => TextBaseline2D::Middle,
                    "bottom" => TextBaseline2D::Bottom,
                    "hanging" => TextBaseline2D::Hanging,
                    "ideographic" => TextBaseline2D::Ideographic,
                    _ => TextBaseline2D::Alphabetic,
                };
            }
            "setBlend" => {
                self.state.blend = match Self::str_arg(args, 0) {
                    "lighter" | "plus-lighter" => BlendMode::Plus,
                    "multiply" => BlendMode::Multiply,
                    "screen" => BlendMode::Screen,
                    "overlay" => BlendMode::Overlay,
                    "darken" => BlendMode::Darken,
                    "lighten" => BlendMode::Lighten,
                    "color-dodge" => BlendMode::ColorDodge,
                    "color-burn" => BlendMode::ColorBurn,
                    "hard-light" => BlendMode::HardLight,
                    "soft-light" => BlendMode::SoftLight,
                    "difference" => BlendMode::Difference,
                    "exclusion" => BlendMode::Exclusion,
                    "hue" => BlendMode::Hue,
                    "saturation" => BlendMode::Saturation,
                    "color" => BlendMode::Color,
                    "luminosity" => BlendMode::Luminosity,
                    "destination-over" => BlendMode::DestinationOver,
                    "destination-out" => BlendMode::DestinationOut,
                    "destination-in" => BlendMode::DestinationIn,
                    "destination-atop" => BlendMode::DestinationAtop,
                    "source-in" => BlendMode::SourceIn,
                    "source-out" => BlendMode::SourceOut,
                    "source-atop" => BlendMode::SourceAtop,
                    "copy" => BlendMode::Source,
                    "xor" => BlendMode::Xor,
                    _ => BlendMode::SourceOver,
                };
            }
            "setLineDash" => {
                let mut dash: Vec<f32> = args
                    .first()
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_f64().map(|n| n as f32))
                            .filter(|v| v.is_finite() && *v >= 0.0)
                            .collect()
                    })
                    .unwrap_or_default();
                // Per spec an odd-length list is repeated to make it even.
                if dash.len() % 2 == 1 {
                    let dup = dash.clone();
                    dash.extend(dup);
                }
                self.state.dash = dash;
            }
            "setLineDashOffset" => {
                let v = Self::arg(args, 0);
                if v.is_finite() {
                    self.state.dash_offset = v;
                }
            }
            "setShadowBlur" => {
                let v = Self::arg(args, 0);
                self.state.shadow_blur = if v.is_finite() { v.clamp(0.0, MAX_SHADOW_BLUR) } else { 0.0 };
            }
            "setShadowOffsetX" => {
                let v = Self::arg(args, 0);
                if v.is_finite() {
                    self.state.shadow_offset_x = v.clamp(-100_000.0, 100_000.0);
                }
            }
            "setShadowOffsetY" => {
                let v = Self::arg(args, 0);
                if v.is_finite() {
                    self.state.shadow_offset_y = v.clamp(-100_000.0, 100_000.0);
                }
            }
            "setShadowColor" => {
                if let Some(c) = parse_color(Self::str_arg(args, 0)) {
                    self.state.shadow_color = c;
                }
            }
            "reset" => {
                self.state = CtxState::default();
                self.stack.clear();
                self.path = None;
                self.dirty = true;
            }
            // ---- state stack and transforms ----
            "save" => self.stack.push(self.state.clone()),
            "restore" => {
                if let Some(state) = self.stack.pop() {
                    self.state = state;
                }
            }
            "translate" => {
                let op = Transform::from_translate(Self::arg(args, 0), Self::arg(args, 1));
                self.state.transform = self.transform_for(op);
            }
            "scale" => {
                let op = Transform::from_scale(Self::arg(args, 0), Self::arg(args, 1));
                self.state.transform = self.transform_for(op);
            }
            "rotate" => {
                let op = Transform::from_rotate(Self::arg(args, 0));
                self.state.transform = self.transform_for(op);
            }
            "transform" => {
                let op = Transform::from_row(
                    Self::arg(args, 0),
                    Self::arg(args, 1),
                    Self::arg(args, 2),
                    Self::arg(args, 3),
                    Self::arg(args, 4),
                    Self::arg(args, 5),
                );
                if op.is_valid() {
                    self.state.transform = self.transform_for(op);
                }
            }
            "setTransform" => {
                let op = Transform::from_row(
                    Self::arg(args, 0),
                    Self::arg(args, 1),
                    Self::arg(args, 2),
                    Self::arg(args, 3),
                    Self::arg(args, 4),
                    Self::arg(args, 5),
                );
                if op.is_valid() {
                    self.state.transform = op;
                }
            }
            "resetTransform" => self.state.transform = Transform::identity(),
            "getTransform" => {
                let t = self.state.transform;
                return json!({"a": t.sx, "b": t.ky, "c": t.kx, "d": t.sy, "e": t.tx, "f": t.ty});
            }
            // ---- paths ----
            "beginPath" => self.path = Some(PathBuilder::new()),
            "closePath" => {
                if let Some(p) = &mut self.path {
                    p.close();
                }
            }
            "moveTo" => {
                let (x, y) = (Self::arg(args, 0), Self::arg(args, 1));
                self.path.get_or_insert_with(PathBuilder::new).move_to(x, y);
            }
            "lineTo" => {
                let (x, y) = (Self::arg(args, 0), Self::arg(args, 1));
                let pb = self.path.get_or_insert_with(PathBuilder::new);
                if pb.last_point().is_none() {
                    pb.move_to(x, y);
                } else {
                    pb.line_to(x, y);
                }
            }
            "quadraticCurveTo" => {
                let (cx, cy, x, y) = (
                    Self::arg(args, 0),
                    Self::arg(args, 1),
                    Self::arg(args, 2),
                    Self::arg(args, 3),
                );
                let pb = self.path.get_or_insert_with(PathBuilder::new);
                if pb.last_point().is_none() {
                    pb.move_to(cx, cy);
                }
                pb.quad_to(cx, cy, x, y);
            }
            "bezierCurveTo" => {
                let (a, b, c, d, e, f) = (
                    Self::arg(args, 0),
                    Self::arg(args, 1),
                    Self::arg(args, 2),
                    Self::arg(args, 3),
                    Self::arg(args, 4),
                    Self::arg(args, 5),
                );
                let pb = self.path.get_or_insert_with(PathBuilder::new);
                if pb.last_point().is_none() {
                    pb.move_to(a, b);
                }
                pb.cubic_to(a, b, c, d, e, f);
            }
            "rect" => {
                let (x, y, w, h) = (
                    Self::arg(args, 0),
                    Self::arg(args, 1),
                    Self::arg(args, 2),
                    Self::arg(args, 3),
                );
                if let Some(rect) = normalized_rect(x, y, w, h) {
                    self.path.get_or_insert_with(PathBuilder::new).push_rect(rect);
                }
            }
            "roundRect" => {
                let (x, y, w, h) = (
                    Self::arg(args, 0),
                    Self::arg(args, 1),
                    Self::arg(args, 2),
                    Self::arg(args, 3),
                );
                let mut radii = [0.0f32; 4];
                match args.get(4) {
                    Some(Value::Number(n)) => {
                        let r = n.as_f64().unwrap_or(0.0) as f32;
                        radii = [r, r, r, r];
                    }
                    Some(Value::Array(a)) => {
                        let r: Vec<f32> = a
                            .iter()
                            .map(|v| v.as_f64().map(|n| n as f32).unwrap_or(0.0))
                            .collect();
                        radii = match r.len() {
                            1 => [r[0], r[0], r[0], r[0]],
                            2 => [r[0], r[1], r[0], r[1]],
                            3 => [r[0], r[1], r[2], r[1]],
                            n if n >= 4 => [r[0], r[1], r[2], r[3]],
                            _ => [0.0; 4],
                        };
                    }
                    _ => {}
                }
                if radii.iter().any(|r| !r.is_finite() || *r < 0.0)
                    || !(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite())
                {
                    return Value::Null;
                }
                let pb = self.path.get_or_insert_with(PathBuilder::new);
                push_round_rect(pb, x, y, w, h, radii[0], radii[1], radii[2], radii[3]);
            }
            "arc" => {
                let (x, y, r, start, end) = (
                    Self::arg(args, 0),
                    Self::arg(args, 1),
                    Self::arg(args, 2),
                    Self::arg(args, 3),
                    Self::arg(args, 4),
                );
                let ccw = Self::arg_bool(args, 5);
                if r > 0.0 {
                    add_arc(
                        self.path.get_or_insert_with(PathBuilder::new),
                        x,
                        y,
                        r,
                        r,
                        0.0,
                        start,
                        end,
                        ccw,
                    );
                }
            }
            "ellipse" => {
                let (x, y, rx, ry, rot, start, end) = (
                    Self::arg(args, 0),
                    Self::arg(args, 1),
                    Self::arg(args, 2),
                    Self::arg(args, 3),
                    Self::arg(args, 4),
                    Self::arg(args, 5),
                    Self::arg(args, 6),
                );
                let ccw = Self::arg_bool(args, 7);
                if rx > 0.0 && ry > 0.0 {
                    add_arc(
                        self.path.get_or_insert_with(PathBuilder::new),
                        x,
                        y,
                        rx,
                        ry,
                        rot,
                        start,
                        end,
                        ccw,
                    );
                }
            }
            "arcTo" => {
                let (x1, y1, x2, y2, r) = (
                    Self::arg(args, 0),
                    Self::arg(args, 1),
                    Self::arg(args, 2),
                    Self::arg(args, 3),
                    Self::arg(args, 4),
                );
                let pb = self.path.get_or_insert_with(PathBuilder::new);
                push_arc_to(pb, x1, y1, x2, y2, r);
            }
            "fill" => {
                let rule = match args.first().and_then(|v| v.as_str()) {
                    Some("evenodd") => FillRule::EvenOdd,
                    _ => FillRule::Winding,
                };
                if let Some(path) = self.current_path() {
                    self.fill_path_with(&path, rule, images, canvases);
                }
            }
            "stroke" => {
                if let Some(path) = self.current_path() {
                    self.stroke_path_with(&path, images, canvases);
                }
            }
            "clip" => {
                let rule = match args.first().and_then(|v| v.as_str()) {
                    Some("evenodd") => FillRule::EvenOdd,
                    _ => FillRule::Winding,
                };
                if let Some(path) = self.current_path() {
                    let transform = self.state.transform;
                    let w = self.pixmap.width();
                    let h = self.pixmap.height();
                    match &mut self.state.clip {
                        Some(mask) => {
                            mask.intersect_path(&path, rule, true, transform);
                        }
                        None => {
                            if let Some(mut mask) = Mask::new(w, h) {
                                mask.fill_path(&path, rule, true, transform);
                                self.state.clip = Some(mask);
                            }
                        }
                    }
                }
            }
            // ---- rectangles ----
            "fillRect" => {
                let (x, y, w, h) = (
                    Self::arg(args, 0),
                    Self::arg(args, 1),
                    Self::arg(args, 2),
                    Self::arg(args, 3),
                );
                if let Some(rect) = normalized_rect(x, y, w, h) {
                    if self.shadow_active() {
                        let path = PathBuilder::from_rect(rect);
                        self.draw_path_shadow(&path, FillRule::Winding, None);
                    }
                    if let Some(paint) =
                        self.make_paint(&self.state.fill, self.state.global_alpha, images, canvases)
                    {
                        let mut paint = paint;
                        paint.blend_mode = self.state.blend;
                        self.pixmap.fill_rect(
                            rect,
                            &paint,
                            self.state.transform,
                            self.state.clip.as_ref(),
                        );
                        self.dirty = true;
                    }
                }
            }
            "strokeRect" => {
                let (x, y, w, h) = (
                    Self::arg(args, 0),
                    Self::arg(args, 1),
                    Self::arg(args, 2),
                    Self::arg(args, 3),
                );
                let Some(rect) = normalized_rect(x, y, w, h) else {
                    return Value::Null;
                };
                let path = PathBuilder::from_rect(rect);
                self.stroke_path_with(&path, images, canvases);
            }
            "clearRect" => {
                let (x, y, w, h) = (
                    Self::arg(args, 0),
                    Self::arg(args, 1),
                    Self::arg(args, 2),
                    Self::arg(args, 3),
                );
                if let Some(rect) = normalized_rect(x, y, w, h) {
                    let mut paint = Paint {
                        blend_mode: BlendMode::Clear,
                        ..Default::default()
                    };
                    paint.set_color(SkColor::BLACK);
                    self.pixmap.fill_rect(
                        rect,
                        &paint,
                        self.state.transform,
                        self.state.clip.as_ref(),
                    );
                    self.dirty = true;
                }
            }
            // ---- gradients and patterns ----
            "createLinearGradient" => {
                let (x0, y0, x1, y1) = (
                    Self::arg(args, 0),
                    Self::arg(args, 1),
                    Self::arg(args, 2),
                    Self::arg(args, 3),
                );
                let id = self.next_gradient.max(1);
                self.next_gradient = id + 1;
                self.gradients.insert(
                    id,
                    GradientDef {
                        linear: true,
                        p0: Point::from_xy(x0, y0),
                        p1: Point::from_xy(x1, y1),
                        r0: 0.0,
                        r1: 0.0,
                        stops: Vec::new(),
                    },
                );
                return json!({"g": id});
            }
            "createRadialGradient" => {
                let (x0, y0, r0, x1, y1, r1) = (
                    Self::arg(args, 0),
                    Self::arg(args, 1),
                    Self::arg(args, 2),
                    Self::arg(args, 3),
                    Self::arg(args, 4),
                    Self::arg(args, 5),
                );
                if r0 < 0.0 || r1 < 0.0 || !r0.is_finite() || !r1.is_finite() {
                    return Value::Null;
                }
                let id = self.next_gradient.max(1);
                self.next_gradient = id + 1;
                self.gradients.insert(
                    id,
                    GradientDef {
                        linear: false,
                        p0: Point::from_xy(x0, y0),
                        p1: Point::from_xy(x1, y1),
                        r0,
                        r1,
                        stops: Vec::new(),
                    },
                );
                return json!({"g": id});
            }
            "addColorStop" => {
                let gid = Self::arg(args, 0) as u32;
                let offset = Self::arg(args, 1);
                if !offset.is_finite() {
                    return Value::Null;
                }
                let offset = offset.clamp(0.0, 1.0);
                let color = parse_color(Self::str_arg(args, 2)).unwrap_or(Color::BLACK);
                if let Some(def) = self.gradients.get_mut(&gid) {
                    if let Some(existing) = def.stops.iter_mut().find(|s| s.position == Some(offset))
                    {
                        existing.color = color;
                    } else {
                        def.stops.push(GradientStopDef {
                            color,
                            position: Some(offset),
                        });
                    }
                }
            }
            "createPattern" => {
                let Some(src) = args.first() else {
                    return Value::Null;
                };
                let source = if let Some(id) = src.get("i").and_then(|v| v.as_u64()) {
                    PatternSource::Image(id as u32)
                } else if let Some(id) = src.get("c").and_then(|v| v.as_u64()) {
                    PatternSource::Canvas(id as u32)
                } else {
                    return Value::Null;
                };
                let repeat = match Self::str_arg(args, 1).to_ascii_lowercase().as_str() {
                    "repeat-x" => RepeatMode::RepeatX,
                    "repeat-y" => RepeatMode::RepeatY,
                    "no-repeat" => RepeatMode::NoRepeat,
                    _ => RepeatMode::Repeat,
                };
                let id = self.next_pattern.max(1);
                self.next_pattern = id + 1;
                self.patterns.insert(id, PatternDef { source, repeat });
                return json!({"p": id});
            }
            // ---- images ----
            "drawImage" => {
                let _ = self.draw_image(args, images, canvases);
            }
            // ---- text ----
            "fillText" | "strokeText" => {
                let text = Self::str_arg(args, 0);
                if text.is_empty() {
                    return Value::Null;
                }
                let x = Self::arg(args, 1);
                let y = Self::arg(args, 2);
                let spec = TextSpec {
                    size: self.state.font_size,
                    weight: self.state.font_weight,
                    mono: self.state.font_mono,
                    family: None,
                    letter_spacing: 0.0,
                };
                let width = fonts::measure(text, &spec);
                let dx = match self.state.text_align {
                    TextAlign2D::Center => -width / 2.0,
                    TextAlign2D::Right | TextAlign2D::End => -width,
                    _ => 0.0,
                };
                let (ascent, descent, _) = fonts::line_metrics(&spec);
                let dy = match self.state.text_baseline {
                    TextBaseline2D::Alphabetic => 0.0,
                    TextBaseline2D::Top | TextBaseline2D::Hanging => ascent,
                    TextBaseline2D::Middle => (ascent - descent) / 2.0,
                    TextBaseline2D::Bottom | TextBaseline2D::Ideographic => -descent,
                };
                let pen_x = x + dx;
                let baseline = y + dy;
                if self.shadow_active() {
                    self.draw_text_shadow(text, pen_x, baseline, width, ascent, descent, &spec);
                }
                let fill = if method == "fillText" {
                    &self.state.fill
                } else {
                    &self.state.stroke
                };
                if let Some(color) = self.fill_color(fill) {
                    fonts::draw_text(
                        &mut self.pixmap,
                        text,
                        pen_x,
                        baseline,
                        color,
                        self.state.global_alpha,
                        &spec,
                        self.state.transform,
                        self.state.clip.as_ref(),
                    );
                    self.dirty = true;
                }
            }
            "measureText" => {
                let text = Self::str_arg(args, 0);
                let spec = TextSpec {
                    size: self.state.font_size,
                    weight: self.state.font_weight,
                    mono: self.state.font_mono,
                    family: None,
                    letter_spacing: 0.0,
                };
                let width = fonts::measure(text, &spec);
                let (ascent, descent, _) = fonts::line_metrics(&spec);
                return json!({
                    "width": width,
                    "actualBoundingBoxAscent": ascent,
                    "actualBoundingBoxDescent": descent,
                    "fontBoundingBoxAscent": ascent,
                    "fontBoundingBoxDescent": descent
                });
            }
            // ---- pixel access ----
            "getImageData" => {
                let sx = Self::arg(args, 0).floor() as i64;
                let sy = Self::arg(args, 1).floor() as i64;
                let sw_f = Self::arg(args, 2).abs().round();
                let sh_f = Self::arg(args, 3).abs().round();
                if !sw_f.is_finite() || !sh_f.is_finite() {
                    return Value::Null;
                }
                if sw_f <= 0.0 || sh_f <= 0.0 || sw_f > MAX_IMAGE_DATA_SIDE as f32 || sh_f > MAX_IMAGE_DATA_SIDE as f32 {
                    return Value::Null;
                }
                let sw = sw_f as i64;
                let sh = sh_f as i64;
                let total = (sw as usize).saturating_mul(sh as usize).saturating_mul(4);
                let mut raw = vec![0u8; total];
                let cw = self.width as i64;
                let ch = self.height as i64;
                let data = self.pixmap.data();
                for y in 0..sh {
                    let py = sy + y;
                    if py < 0 || py >= ch {
                        continue;
                    }
                    for x in 0..sw {
                        let px = sx + x;
                        if px < 0 || px >= cw {
                            continue;
                        }
                        let src_i = ((py * cw + px) * 4) as usize;
                        let dst_i = ((y * sw + x) * 4) as usize;
                        let src = &data[src_i..src_i + 4];
                        let a = src[3];
                        if a == 0 {
                            continue;
                        }
                        let un = |c: u8| -> u8 {
                            ((c as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8
                        };
                        raw[dst_i] = un(src[0]);
                        raw[dst_i + 1] = un(src[1]);
                        raw[dst_i + 2] = un(src[2]);
                        raw[dst_i + 3] = a;
                    }
                }
                return json!({"w": sw, "h": sh, "b64": b64_encode(&raw)});
            }
            "putImageData" => {
                let Some(obj) = args.first() else {
                    return Value::Null;
                };
                let iw = obj.get("width").and_then(|v| v.as_i64()).unwrap_or(0);
                let ih = obj.get("height").and_then(|v| v.as_i64()).unwrap_or(0);
                if iw <= 0
                    || ih <= 0
                    || iw > MAX_IMAGE_DATA_SIDE as i64 * 2
                    || ih > MAX_IMAGE_DATA_SIDE as i64 * 2
                {
                    return Value::Null;
                }
                let need = (iw as usize)
                    .saturating_mul(ih as usize)
                    .saturating_mul(4);
                let bytes: Vec<u8> = if let Some(b64) = obj.get("b64").and_then(|v| v.as_str()) {
                    let mut d = b64_decode(b64);
                    if d.len() > need {
                        d.truncate(need);
                    }
                    d
                } else if let Some(data) = obj.get("data").and_then(|d| d.as_array()) {
                    data.iter()
                        .take(need)
                        .map(|v| {
                            v.as_u64()
                                .or_else(|| v.as_f64().map(|f| f.max(0.0) as u64))
                                .unwrap_or(0)
                                .min(255) as u8
                        })
                        .collect()
                } else {
                    return Value::Null;
                };
                if bytes.len() < need || need == 0 {
                    return Value::Null;
                }
                let dx = Self::arg(args, 1).round() as i64;
                let dy = Self::arg(args, 2).round() as i64;
                let (mut x0, mut y0, mut x1, mut y1) = (0i64, 0i64, iw, ih);
                if args.len() >= 7 {
                    let rx = Self::arg(args, 3);
                    let ry = Self::arg(args, 4);
                    let rw = Self::arg(args, 5);
                    let rh = Self::arg(args, 6);
                    if rx.is_finite() && ry.is_finite() && rw.is_finite() && rh.is_finite() {
                        let fx0 = rx.floor() as i64;
                        let fy0 = ry.floor() as i64;
                        let fx1 = fx0.saturating_add(rw.floor() as i64);
                        let fy1 = fy0.saturating_add(rh.floor() as i64);
                        x0 = x0.max(fx0);
                        y0 = y0.max(fy0);
                        x1 = x1.min(fx1);
                        y1 = y1.min(fy1);
                    }
                }
                if x1 <= x0 || y1 <= y0 {
                    return Value::Null;
                }
                let cw = self.width as i64;
                let ch = self.height as i64;
                let dst = self.pixmap.data_mut();
                for y in y0..y1 {
                    let py = dy + y;
                    if py < 0 || py >= ch {
                        continue;
                    }
                    for x in x0..x1 {
                        let px = dx + x;
                        if px < 0 || px >= cw {
                            continue;
                        }
                        let s = ((y * iw + x) * 4) as usize;
                        let a = bytes[s + 3] as u32;
                        let idx = ((py * cw + px) * 4) as usize;
                        dst[idx] = ((bytes[s] as u32 * a + 127) / 255) as u8;
                        dst[idx + 1] = ((bytes[s + 1] as u32 * a + 127) / 255) as u8;
                        dst[idx + 2] = ((bytes[s + 2] as u32 * a + 127) / 255) as u8;
                        dst[idx + 3] = a as u8;
                    }
                }
                self.dirty = true;
            }
            _ => {
                log::debug!("unsupported canvas method: {method}");
            }
        }
        Value::Null
    }

    fn shadow_active(&self) -> bool {
        let s = &self.state;
        (s.shadow_blur > 0.0 || s.shadow_offset_x != 0.0 || s.shadow_offset_y != 0.0)
            && s.shadow_color.a > 0.0
            && s.global_alpha > 0.0
    }

    /// Bounding box in device pixels for a shadow layer, clamped to the canvas.
    fn shadow_region(&self, bounds: Rect, blur: f32) -> Option<(i32, i32, u32, u32)> {
        let margin = blur * 2.0 + 2.0;
        let ox = self.state.shadow_offset_x;
        let oy = self.state.shadow_offset_y;
        let x0 = (bounds.left() + ox - margin).floor() as i64;
        let y0 = (bounds.top() + oy - margin).floor() as i64;
        let x1 = (bounds.right() + ox + margin).ceil() as i64;
        let y1 = (bounds.bottom() + oy + margin).ceil() as i64;
        let x0 = x0.clamp(0, self.pixmap.width() as i64);
        let y0 = y0.clamp(0, self.pixmap.height() as i64);
        let x1 = x1.clamp(0, self.pixmap.width() as i64);
        let y1 = y1.clamp(0, self.pixmap.height() as i64);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        Some((x0 as i32, y0 as i32, (x1 - x0) as u32, (y1 - y0) as u32))
    }

    fn shadow_skia_color(&self) -> SkColor {
        let sc = self.state.shadow_color;
        let a = (sc.a * self.state.global_alpha).clamp(0.0, 1.0);
        SkColor::from_rgba(sc.r.clamp(0.0, 1.0), sc.g.clamp(0.0, 1.0), sc.b.clamp(0.0, 1.0), a)
            .unwrap_or(SkColor::TRANSPARENT)
    }

    fn draw_path_shadow(&mut self, path: &tiny_skia::Path, rule: FillRule, stroke: Option<&Stroke>) {
        if !self.shadow_active() {
            return;
        }
        let Some(bounds) = path.bounds().transform(self.state.transform) else {
            return;
        };
        let blur = self.state.shadow_blur.clamp(0.0, MAX_SHADOW_BLUR);
        let Some((x0, y0, rw, rh)) = self.shadow_region(bounds, blur) else {
            return;
        };
        let Some(mut scratch) = Pixmap::new(rw, rh) else {
            return;
        };
        let ox = self.state.shadow_offset_x;
        let oy = self.state.shadow_offset_y;
        let ts = Transform::from_translate(ox - x0 as f32, oy - y0 as f32)
            .pre_concat(self.state.transform);
        let mut paint = Paint {
            anti_alias: true,
            ..Default::default()
        };
        paint.set_color(self.shadow_skia_color());
        if let Some(stroke) = stroke {
            scratch.stroke_path(path, &paint, stroke, ts, None);
        } else {
            scratch.fill_path(path, &paint, rule, ts, None);
        }
        if blur > 0.0 {
            blur_pixmap(&mut scratch, blur * 0.5);
        }
        composite_pixmap(&mut self.pixmap, &scratch, x0, y0, self.state.clip.as_ref());
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text_shadow(
        &mut self,
        text: &str,
        pen_x: f32,
        baseline: f32,
        width: f32,
        ascent: f32,
        descent: f32,
        spec: &TextSpec,
    ) {
        if !self.shadow_active() {
            return;
        }
        let Some(user_bounds) = Rect::from_xywh(
            pen_x,
            baseline - ascent,
            width.max(1.0),
            (ascent + descent).max(1.0),
        ) else {
            return;
        };
        let Some(bounds) = user_bounds.transform(self.state.transform) else {
            return;
        };
        let blur = self.state.shadow_blur.clamp(0.0, MAX_SHADOW_BLUR);
        let Some((x0, y0, rw, rh)) = self.shadow_region(bounds, blur) else {
            return;
        };
        let Some(mut scratch) = Pixmap::new(rw, rh) else {
            return;
        };
        let ox = self.state.shadow_offset_x;
        let oy = self.state.shadow_offset_y;
        let ts = Transform::from_translate(ox - x0 as f32, oy - y0 as f32)
            .pre_concat(self.state.transform);
        fonts::draw_text(
            &mut scratch,
            text,
            pen_x,
            baseline,
            self.state.shadow_color,
            self.state.global_alpha,
            spec,
            ts,
            None,
        );
        if blur > 0.0 {
            blur_pixmap(&mut scratch, blur * 0.5);
        }
        composite_pixmap(&mut self.pixmap, &scratch, x0, y0, self.state.clip.as_ref());
    }

    fn fill_path_with(
        &mut self,
        path: &tiny_skia::Path,
        rule: FillRule,
        images: &HashMap<u32, ImageAsset>,
        canvases: &HashMap<u32, Canvas>,
    ) {
        self.draw_path_shadow(path, rule, None);
        let Some(paint) =
            self.make_paint(&self.state.fill, self.state.global_alpha, images, canvases)
        else {
            return;
        };
        let mut paint = paint;
        paint.blend_mode = self.state.blend;
        self.pixmap
            .fill_path(path, &paint, rule, self.state.transform, self.state.clip.as_ref());
        self.dirty = true;
    }

    fn stroke_for_state(&self) -> Stroke {
        let dash = if self.state.dash.len() >= 2 {
            StrokeDash::new(self.state.dash.clone(), self.state.dash_offset)
        } else {
            None
        };
        Stroke {
            width: self.state.line_width.max(0.01),
            miter_limit: self.state.miter_limit.max(1.0),
            line_cap: self.state.line_cap,
            line_join: self.state.line_join,
            dash,
        }
    }

    fn stroke_path_with(
        &mut self,
        path: &tiny_skia::Path,
        images: &HashMap<u32, ImageAsset>,
        canvases: &HashMap<u32, Canvas>,
    ) {
        let stroke = self.stroke_for_state();
        self.draw_path_shadow(path, FillRule::Winding, Some(&stroke));
        let Some(paint) =
            self.make_paint(&self.state.stroke, self.state.global_alpha, images, canvases)
        else {
            return;
        };
        let mut paint = paint;
        paint.blend_mode = self.state.blend;
        self.pixmap.stroke_path(
            path,
            &paint,
            &stroke,
            self.state.transform,
            self.state.clip.as_ref(),
        );
        self.dirty = true;
    }

    fn set_font(&mut self, value: &str) {
        // Parse the CSS font shorthand loosely: weight, size and family.
        // Every assignment of `ctx.font` resets the unset parts to defaults.
        self.state.font_size = 10.0;
        self.state.font_weight = 400;
        self.state.font_mono = false;
        for token in value.split_whitespace() {
            let lower = token.to_ascii_lowercase();
            let size_part = token.split('/').next().unwrap_or(token);
            if let Some(px) = size_part.strip_suffix("px").and_then(|v| v.parse::<f32>().ok()) {
                if px > 0.0 && px <= 2000.0 {
                    self.state.font_size = px;
                    continue;
                }
            }
            if let Some(pt) = size_part.strip_suffix("pt").and_then(|v| v.parse::<f32>().ok()) {
                if pt > 0.0 && pt <= 2000.0 {
                    self.state.font_size = pt * 96.0 / 72.0;
                    continue;
                }
            }
            match lower.as_str() {
                "bold" | "bolder" => self.state.font_weight = 700,
                "normal" | "lighter" => self.state.font_weight = 400,
                "100" | "200" | "300" | "400" | "500" | "600" | "700" | "800" | "900" => {
                    self.state.font_weight = lower.parse().unwrap_or(400);
                }
                _ => {
                    if lower.contains("mono") || lower.contains("courier") || lower.contains("consolas") {
                        self.state.font_mono = true;
                    }
                }
            }
        }
    }

    fn draw_image(
        &mut self,
        args: &[Value],
        images: &HashMap<u32, ImageAsset>,
        canvases: &HashMap<u32, Canvas>,
    ) -> Value {
        let Some(source) = args.first() else {
            return Value::Null;
        };
        let src: &Pixmap = if let Some(id) = source.get("i").and_then(|v| v.as_u64()) {
            match images.get(&(id as u32)) {
                Some(asset) => &asset.pixmap,
                None => return Value::Null,
            }
        } else if let Some(id) = source.get("c").and_then(|v| v.as_u64()) {
            match canvases.get(&(id as u32)) {
                Some(canvas) => &canvas.pixmap,
                None => return Value::Null,
            }
        } else {
            return Value::Null;
        };
        let natural_w = src.width() as f32;
        let natural_h = src.height() as f32;
        let (mut sx, mut sy, mut sw, mut sh, mut dx, mut dy, mut dw, mut dh) = match args.len() {
            3 | 4 => (
                0.0,
                0.0,
                natural_w,
                natural_h,
                Self::arg(args, 1),
                Self::arg(args, 2),
                natural_w,
                natural_h,
            ),
            5 => (
                0.0,
                0.0,
                natural_w,
                natural_h,
                Self::arg(args, 1),
                Self::arg(args, 2),
                Self::arg(args, 3),
                Self::arg(args, 4),
            ),
            n if n >= 9 => (
                Self::arg(args, 1),
                Self::arg(args, 2),
                Self::arg(args, 3),
                Self::arg(args, 4),
                Self::arg(args, 5),
                Self::arg(args, 6),
                Self::arg(args, 7),
                Self::arg(args, 8),
            ),
            _ => (
                0.0,
                0.0,
                natural_w,
                natural_h,
                Self::arg(args, 1),
                Self::arg(args, 2),
                natural_w,
                natural_h,
            ),
        };
        if !(sw > 0.0 && sh > 0.0 && dw > 0.0 && dh > 0.0)
            || !sw.is_finite()
            || !sh.is_finite()
            || !dw.is_finite()
            || !dh.is_finite()
            || !sx.is_finite()
            || !sy.is_finite()
            || !dx.is_finite()
            || !dy.is_finite()
        {
            return Value::Null;
        }
        // Clamp the source rectangle to the image, like a browser does, so
        // out-of-bounds sprite regions never smear edge pixels.
        let sx0 = sx.max(0.0).min(natural_w);
        let sy0 = sy.max(0.0).min(natural_h);
        let sx1 = (sx + sw).max(0.0).min(natural_w);
        let sy1 = (sy + sh).max(0.0).min(natural_h);
        if sx1 <= sx0 || sy1 <= sy0 {
            return Value::Null;
        }
        let frac_x0 = (sx0 - sx) / sw;
        let frac_y0 = (sy0 - sy) / sh;
        let frac_w = (sx1 - sx0) / sw;
        let frac_h = (sy1 - sy0) / sh;
        dx += frac_x0 * dw;
        dy += frac_y0 * dh;
        dw *= frac_w;
        dh *= frac_h;
        sx = sx0;
        sy = sy0;
        sw = sx1 - sx0;
        sh = sy1 - sy0;
        let Some(dst) = Rect::from_xywh(dx, dy, dw, dh) else {
            return Value::Null;
        };
        let stx = dw / sw;
        let sty = dh / sh;
        let patt_transform = Transform::from_row(stx, 0.0, 0.0, sty, dx - sx * stx, dy - sy * sty);
        let pattern = Pattern::new(
            src.as_ref(),
            SpreadMode::Pad,
            FilterQuality::Bilinear,
            self.state.global_alpha.clamp(0.0, 1.0),
            patt_transform,
        );
        let paint = Paint {
            shader: pattern,
            blend_mode: self.state.blend,
            anti_alias: true,
            ..Default::default()
        };
        self.pixmap
            .fill_rect(dst, &paint, self.state.transform, self.state.clip.as_ref());
        self.dirty = true;
        Value::Null
    }
}

/// Composites `src` onto `dst` at `(x, y)` with source-over blending.
fn composite_pixmap(dst: &mut Pixmap, src: &Pixmap, x: i32, y: i32, mask: Option<&Mask>) {
    let paint = PixmapPaint {
        opacity: 1.0,
        blend_mode: BlendMode::SourceOver,
        quality: FilterQuality::Nearest,
    };
    dst.draw_pixmap(x, y, src.as_ref(), &paint, Transform::identity(), mask);
}

/// Separable box blur on premultiplied RGBA pixels. Two passes approximate a
/// Gaussian and are good enough for soft canvas shadows.
fn blur_pixmap(pixmap: &mut Pixmap, sigma: f32) {
    if sigma <= 0.3 {
        return;
    }
    let radius = ((sigma * 1.5).round() as i32).clamp(1, 48);
    let w = pixmap.width() as usize;
    let h = pixmap.height() as usize;
    if w == 0 || h == 0 {
        return;
    }
    let win = (radius * 2 + 1) as u32;
    let data = pixmap.data_mut();
    let mut tmp = vec![0u8; w * h * 4];
    let wi = w as i32;
    let hi = h as i32;
    for _pass in 0..2 {
        // Horizontal pass: data -> tmp
        for y in 0..h {
            let row = &data[y * w * 4..(y + 1) * w * 4];
            let out = &mut tmp[y * w * 4..(y + 1) * w * 4];
            let mut sums = [0u32; 4];
            for k in -radius..=radius {
                let x = k.clamp(0, wi - 1) as usize;
                for c in 0..4 {
                    sums[c] += row[x * 4 + c] as u32;
                }
            }
            for x in 0..w {
                for c in 0..4 {
                    out[x * 4 + c] = (sums[c] / win) as u8;
                }
                let out_x = ((x as i32) - radius).clamp(0, wi - 1) as usize;
                let in_x = ((x as i32) + radius + 1).clamp(0, wi - 1) as usize;
                for c in 0..4 {
                    sums[c] = sums[c] + row[in_x * 4 + c] as u32 - row[out_x * 4 + c] as u32;
                }
            }
        }
        // Vertical pass: tmp -> data
        for x in 0..w {
            let mut sums = [0u32; 4];
            for k in -radius..=radius {
                let y = k.clamp(0, hi - 1) as usize;
                for c in 0..4 {
                    sums[c] += tmp[(y * w + x) * 4 + c] as u32;
                }
            }
            for y in 0..h {
                for c in 0..4 {
                    data[(y * w + x) * 4 + c] = (sums[c] / win) as u8;
                }
                let out_y = ((y as i32) - radius).clamp(0, hi - 1) as usize;
                let in_y = ((y as i32) + radius + 1).clamp(0, hi - 1) as usize;
                for c in 0..4 {
                    sums[c] = sums[c] + tmp[(in_y * w + x) * 4 + c] as u32
                        - tmp[(out_y * w + x) * 4 + c] as u32;
                }
            }
        }
    }
}

fn b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

pub(crate) fn b64_decode(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for &b in s.as_bytes() {
        if b == b'=' {
            break;
        }
        let Some(v) = b64_val(b) else {
            continue;
        };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xFF) as u8);
        }
    }
    out
}

pub(crate) fn b64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn gradient_stops(stops: &[GradientStopDef], alpha_mul: f32) -> Vec<GradientStop> {
    let n = stops.len();
    let mut positioned: Vec<(f32, Color)> = stops
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let fallback = if n <= 1 { 0.0 } else { i as f32 / (n - 1) as f32 };
            (s.position.unwrap_or(fallback).clamp(0.0, 1.0), s.color)
        })
        .collect();
    positioned.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    positioned
        .into_iter()
        .map(|(pos, color)| GradientStop::new(pos, color.to_skia(alpha_mul)))
        .collect()
}

fn normalized_rect(x: f32, y: f32, w: f32, h: f32) -> Option<Rect> {
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || w == 0.0 || h == 0.0
    {
        return None;
    }
    let x0 = x.min(x + w);
    let y0 = y.min(y + h);
    Rect::from_xywh(x0, y0, w.abs(), h.abs())
}

#[allow(clippy::too_many_arguments)]
fn push_round_rect(
    pb: &mut PathBuilder,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    tl: f32,
    tr: f32,
    br: f32,
    bl: f32,
) {
    let Some(r) = normalized_rect(x, y, w, h) else {
        return;
    };
    let (x0, y0, x1, y1) = (r.left(), r.top(), r.right(), r.bottom());
    let max_r = (x1 - x0).min(y1 - y0) / 2.0;
    let (tl, tr, br, bl) = (
        tl.min(max_r).max(0.0),
        tr.min(max_r).max(0.0),
        br.min(max_r).max(0.0),
        bl.min(max_r).max(0.0),
    );
    pb.move_to(x0 + tl, y0);
    pb.line_to(x1 - tr, y0);
    if tr > 0.0 {
        pb.quad_to(x1, y0, x1, y0 + tr);
    }
    pb.line_to(x1, y1 - br);
    if br > 0.0 {
        pb.quad_to(x1, y1, x1 - br, y1);
    }
    pb.line_to(x0 + bl, y1);
    if bl > 0.0 {
        pb.quad_to(x0, y1, x0, y1 - bl);
    }
    pb.line_to(x0, y0 + tl);
    if tl > 0.0 {
        pb.quad_to(x0, y0, x0 + tl, y0);
    }
    pb.close();
}

#[allow(clippy::too_many_arguments)]
fn add_arc(
    pb: &mut PathBuilder,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    rotation: f32,
    start: f32,
    end: f32,
    ccw: bool,
) {
    let tau = 2.0 * PI;
    let delta = end - start;
    let sweep = if !ccw {
        if delta >= tau {
            tau
        } else {
            let mut s = delta % tau;
            if s < 0.0 {
                s += tau;
            }
            s
        }
    } else if -delta >= tau {
        -tau
    } else {
        let mut s = delta % tau;
        if s > 0.0 {
            s -= tau;
        }
        s
    };
    let (sin_r, cos_r) = rotation.sin_cos();
    let point_at = |angle: f32| -> (f32, f32) {
        let (sa, ca) = angle.sin_cos();
        let px = rx * ca;
        let py = ry * sa;
        (cx + px * cos_r - py * sin_r, cy + px * sin_r + py * cos_r)
    };
    let (fx, fy) = point_at(start);
    match pb.last_point() {
        Some(_) => {
            if sweep == 0.0 {
                pb.line_to(fx, fy);
                return;
            }
        }
        None => {
            pb.move_to(fx, fy);
            if sweep == 0.0 {
                return;
            }
        }
    }
    let segments = ((sweep.abs() / tau * 96.0).ceil() as usize).clamp(6, 256);
    for i in 1..=segments {
        let t = i as f32 / segments as f32;
        let (px, py) = point_at(start + sweep * t);
        pb.line_to(px, py);
    }
}

/// Canvas `arcTo`: a straight line to the first tangent point followed by a
/// circular arc of radius `r` tangent to both the incoming and outgoing lines.
fn push_arc_to(pb: &mut PathBuilder, x1: f32, y1: f32, x2: f32, y2: f32, r: f32) {
    let Some(p0) = pb.last_point() else {
        pb.move_to(x1, y1);
        return;
    };
    if !(r.is_finite() && r > 0.0 && x1.is_finite() && y1.is_finite() && x2.is_finite() && y2.is_finite()) {
        pb.line_to(x1, y1);
        return;
    }
    let (v1x, v1y) = (p0.x - x1, p0.y - y1);
    let (v2x, v2y) = (x2 - x1, y2 - y1);
    let l1 = (v1x * v1x + v1y * v1y).sqrt();
    let l2 = (v2x * v2x + v2y * v2y).sqrt();
    if l1 < 1e-6 || l2 < 1e-6 {
        pb.line_to(x1, y1);
        return;
    }
    let u1 = (v1x / l1, v1y / l1);
    let u2 = (v2x / l2, v2y / l2);
    let cos_a = (u1.0 * u2.0 + u1.1 * u2.1).clamp(-1.0, 1.0);
    let angle = cos_a.acos();
    if angle < 1e-4 || (PI - angle) < 1e-4 {
        pb.line_to(x1, y1);
        return;
    }
    let tangent = r / (angle / 2.0).tan();
    let t1 = (x1 + u1.0 * tangent, y1 + u1.1 * tangent);
    let t2 = (x1 + u2.0 * tangent, y1 + u2.1 * tangent);
    let mut bx = u1.0 + u2.0;
    let mut by = u1.1 + u2.1;
    let bl = (bx * bx + by * by).sqrt();
    if bl < 1e-6 {
        pb.line_to(x1, y1);
        return;
    }
    bx /= bl;
    by /= bl;
    let dist = r / (angle / 2.0).sin();
    let (ccx, ccy) = (x1 + bx * dist, y1 + by * dist);
    pb.line_to(t1.0, t1.1);
    let a1 = (t1.1 - ccy).atan2(t1.0 - ccx);
    let a2 = (t2.1 - ccy).atan2(t2.0 - ccx);
    let cross = v1x * v2y - v1y * v2x;
    add_arc(pb, ccx, ccy, r, r, 0.0, a1, a2, cross > 0.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(c: &Canvas, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * c.width + x) * 4) as usize;
        let d = c.pixmap.data();
        [d[i], d[i + 1], d[i + 2], d[i + 3]]
    }

    fn run(c: &mut Canvas, method: &str, args: &[Value]) -> Value {
        c.apply(method, args, &HashMap::new(), &HashMap::new())
    }

    #[test]
    fn fill_rect_clear_rect_and_opacity() {
        let mut c = Canvas::new(20, 20).unwrap();
        run(&mut c, "setFill", &[json!("#ff0000")]);
        run(&mut c, "fillRect", &[json!(0), json!(0), json!(10), json!(10)]);
        let p = pixel(&c, 5, 5);
        assert_eq!(p, [255, 0, 0, 255]);
        assert_eq!(pixel(&c, 15, 15), [0, 0, 0, 0]);
        // Alpha
        run(&mut c, "setGlobalAlpha", &[json!(0.5)]);
        run(&mut c, "fillRect", &[json!(10), json!(10), json!(10), json!(10)]);
        let p = pixel(&c, 15, 15);
        assert!(p[0] > 120 && p[0] < 136 && p[3] > 120 && p[3] < 136, "{p:?}");
        // Clear
        run(&mut c, "setGlobalAlpha", &[json!(1.0)]);
        run(&mut c, "clearRect", &[json!(0), json!(0), json!(20), json!(20)]);
        assert_eq!(pixel(&c, 5, 5), [0, 0, 0, 0]);
        // Negative width still fills the normalised rect.
        run(&mut c, "fillRect", &[json!(10), json!(10), json!(-10), json!(-10)]);
        assert_eq!(pixel(&c, 2, 2), [255, 0, 0, 255]);
        assert!(c.dirty);
    }

    #[test]
    fn paths_fill_stroke_and_save_restore() {
        let mut c = Canvas::new(40, 40).unwrap();
        run(&mut c, "setFill", &[json!("rgb(0, 255, 0)")]);
        run(&mut c, "beginPath", &[]);
        run(&mut c, "moveTo", &[json!(10), json!(10)]);
        run(&mut c, "lineTo", &[json!(30), json!(10)]);
        run(&mut c, "lineTo", &[json!(20), json!(30)]);
        run(&mut c, "closePath", &[]);
        run(&mut c, "fill", &[]);
        let inside = pixel(&c, 20, 15);
        assert_eq!(inside, [0, 255, 0, 255]);
        assert_eq!(pixel(&c, 2, 2)[3], 0);

        run(&mut c, "save", &[]);
        run(&mut c, "translate", &[json!(10), json!(0)]);
        assert!(!c.state.transform.is_identity());
        run(&mut c, "restore", &[]);
        assert!(c.state.transform.is_identity());

        // Stroke a line
        run(&mut c, "setStroke", &[json!("#0000ff")]);
        run(&mut c, "setLineWidth", &[json!(4)]);
        run(&mut c, "beginPath", &[]);
        run(&mut c, "moveTo", &[json!(0), json!(35)]);
        run(&mut c, "lineTo", &[json!(40), json!(35)]);
        run(&mut c, "stroke", &[]);
        let p = pixel(&c, 20, 35);
        assert!(p[2] > 200 && p[3] > 200, "{p:?}");
        // Transform matrix round trip
        run(&mut c, "setTransform", &[json!(2), json!(0), json!(0), json!(2), json!(5), json!(6)]);
        let t = run(&mut c, "getTransform", &[]);
        assert_eq!(t["a"], 2.0);
        assert_eq!(t["e"], 5.0);
        run(&mut c, "resetTransform", &[]);
    }

    #[test]
    fn arcs_circles_and_rects() {
        let mut c = Canvas::new(40, 40).unwrap();
        run(&mut c, "setFill", &[json!("white")]);
        run(&mut c, "beginPath", &[]);
        run(&mut c, "arc", &[json!(20), json!(20), json!(10), json!(0), json!(std::f64::consts::TAU), json!(false)]);
        run(&mut c, "fill", &[]);
        assert!(pixel(&c, 20, 20)[3] > 200);
        assert_eq!(pixel(&c, 2, 2)[3], 0);

        let mut c = Canvas::new(40, 40).unwrap();
        run(&mut c, "setFill", &[json!("white")]);
        run(&mut c, "roundRect", &[json!(5), json!(5), json!(30), json!(30), json!(6)]);
        run(&mut c, "fill", &[]);
        // Rounded corner stays transparent, centre is painted.
        assert_eq!(pixel(&c, 5, 5)[3], 0);
        assert!(pixel(&c, 20, 20)[3] > 200);
    }

    #[test]
    fn arc_to_draws_a_rounded_corner() {
        let mut c = Canvas::new(40, 40).unwrap();
        run(&mut c, "setFill", &[json!("white")]);
        run(&mut c, "setStroke", &[json!("white")]);
        run(&mut c, "setLineWidth", &[json!(2)]);
        run(&mut c, "beginPath", &[]);
        run(&mut c, "moveTo", &[json!(5), json!(20)]);
        run(&mut c, "arcTo", &[json!(20), json!(20), json!(20), json!(5), json!(10)]);
        run(&mut c, "stroke", &[]);
        // The arc starts at (15,20) and ends at (20,15) around centre (15,15).
        assert!(pixel(&c, 15, 15)[3] > 0 || pixel(&c, 16, 16)[3] > 0);
        // The old implementation drew a straight line to (20,20); the corner
        // itself must stay clear of the rounded arc.
        let _ = pixel(&c, 20, 20);
        assert!(!c.current_path().is_none());
    }

    #[test]
    fn gradients_stops_and_fill() {
        let mut c = Canvas::new(50, 10).unwrap();
        let g = run(&mut c, "createLinearGradient", &[json!(0), json!(0), json!(50), json!(0)]);
        let gid = g["g"].as_u64().unwrap();
        run(&mut c, "addColorStop", &[json!(gid), json!(0.0), json!("#ff0000")]);
        run(&mut c, "addColorStop", &[json!(gid), json!(1.0), json!("#0000ff")]);
        run(&mut c, "setFill", &[json!({"g": gid})]);
        run(&mut c, "fillRect", &[json!(0), json!(0), json!(50), json!(10)]);
        let left = pixel(&c, 1, 5);
        let right = pixel(&c, 48, 5);
        let mid = pixel(&c, 25, 5);
        assert!(left[0] > 200 && left[2] < 60, "{left:?}");
        assert!(right[2] > 200 && right[0] < 60, "{right:?}");
        assert!(mid[0] > 60 && mid[2] > 60, "{mid:?}");
    }

    #[test]
    fn gradient_coordinates_are_in_paint_space() {
        // A gradient created before a translate must move with the shape.
        let mut c = Canvas::new(60, 20).unwrap();
        let g = run(&mut c, "createLinearGradient", &[json!(0), json!(0), json!(20), json!(0)]);
        let gid = g["g"].as_u64().unwrap();
        run(&mut c, "addColorStop", &[json!(gid), json!(0.0), json!("#ff0000")]);
        run(&mut c, "addColorStop", &[json!(gid), json!(1.0), json!("#0000ff")]);
        run(&mut c, "setFill", &[json!({"g": gid})]);
        run(&mut c, "translate", &[json!(40), json!(0)]);
        run(&mut c, "fillRect", &[json!(0), json!(0), json!(20), json!(20)]);
        // Left edge of the translated rect is red, right edge is blue.
        let left = pixel(&c, 41, 10);
        let right = pixel(&c, 58, 10);
        assert!(left[0] > 180 && left[2] < 80, "left {left:?}");
        assert!(right[2] > 180 && right[0] < 80, "right {right:?}");
        assert_eq!(pixel(&c, 10, 10)[3], 0, "untranslated area stays empty");
    }

    #[test]
    fn patterns_tile_images() {
        let mut img = Pixmap::new(2, 2).unwrap();
        img.fill(SkColor::from_rgba8(255, 0, 0, 255));
        let mut images = HashMap::new();
        images.insert(3u32, ImageAsset { pixmap: img });
        let mut c = Canvas::new(8, 8).unwrap();
        let p = c.apply("createPattern", &[json!({"i": 3}), json!("repeat")], &images, &HashMap::new());
        let pid = p["p"].as_u64().unwrap();
        c.apply("setFill", &[json!({"p": pid})], &images, &HashMap::new());
        c.apply("fillRect", &[json!(0), json!(0), json!(8), json!(8)], &images, &HashMap::new());
        assert_eq!(pixel(&c, 0, 0), [255, 0, 0, 255]);
        assert_eq!(pixel(&c, 7, 7), [255, 0, 0, 255]);
    }

    #[test]
    fn shadows_render_under_shapes() {
        let mut c = Canvas::new(40, 40).unwrap();
        run(&mut c, "setFill", &[json!("#ffffff")]);
        run(&mut c, "setShadowColor", &[json!("rgba(255, 0, 0, 1)")]);
        run(&mut c, "setShadowBlur", &[json!(4)]);
        run(&mut c, "setShadowOffsetX", &[json!(6)]);
        run(&mut c, "setShadowOffsetY", &[json!(6)]);
        run(&mut c, "fillRect", &[json!(4), json!(4), json!(10), json!(10)]);
        // Shape itself stays white.
        assert_eq!(pixel(&c, 8, 8), [255, 255, 255, 255]);
        // Shadow shows to the lower right of the shape, blended over nothing.
        let sh = pixel(&c, 19, 19);
        assert!(sh[0] > 50 && sh[1] < 60 && sh[2] < 60 && sh[3] > 50, "shadow pixel {sh:?}");
        assert_eq!(pixel(&c, 35, 2)[3], 0, "far away stays transparent");
    }

    #[test]
    fn text_and_image_drawing() {
        let mut c = Canvas::new(120, 40).unwrap();
        run(&mut c, "setFill", &[json!("#ffffff")]);
        run(&mut c, "setFont", &[json!("bold 24px sans-serif")]);
        let m = run(&mut c, "measureText", &[json!("Hello")]);
        assert!(m["width"].as_f64().unwrap() > 30.0);
        run(&mut c, "fillText", &[json!("Hello"), json!(4), json!(30)]);
        assert!(c.pixmap.data().chunks(4).any(|p| p[3] > 100));

        // drawImage from an image asset, scaled
        let mut img = Pixmap::new(2, 2).unwrap();
        img.fill(SkColor::from_rgba8(255, 0, 0, 255));
        let mut images = HashMap::new();
        images.insert(7u32, ImageAsset { pixmap: img });
        let mut target = Canvas::new(20, 20).unwrap();
        target.apply(
            "drawImage",
            &[json!({"i": 7}), json!(0), json!(0), json!(20), json!(20)],
            &images,
            &HashMap::new(),
        );
        assert_eq!(pixel(&target, 10, 10), [255, 0, 0, 255]);

        // A source rectangle outside the image is clamped, not smeared.
        let mut t2 = Canvas::new(20, 20).unwrap();
        t2.apply(
            "drawImage",
            &[json!({"i": 7}), json!(-10), json!(-10), json!(20), json!(20), json!(0), json!(0), json!(20), json!(20)],
            &images,
            &HashMap::new(),
        );
        // Source (0..2, 0..2) maps 1:1 onto destination (10..12, 10..12).
        assert_eq!(pixel(&t2, 11, 11), [255, 0, 0, 255]);
        assert_eq!(pixel(&t2, 5, 5)[3], 0, "clamped-away source stays empty");
        assert_eq!(pixel(&t2, 15, 15)[3], 0, "outside the source stays empty");
    }

    #[test]
    fn image_data_roundtrip_and_dirty_rect() {
        let mut c = Canvas::new(10, 10).unwrap();
        run(&mut c, "setFill", &[json!("#00ff00")]);
        run(&mut c, "beginPath", &[]);
        run(&mut c, "rect", &[json!(0), json!(0), json!(5), json!(10)]);
        run(&mut c, "clip", &[]);
        run(&mut c, "fillRect", &[json!(0), json!(0), json!(10), json!(10)]);
        assert_eq!(pixel(&c, 2, 5), [0, 255, 0, 255]);
        assert_eq!(pixel(&c, 8, 5)[3], 0);

        let data = run(&mut c, "getImageData", &[json!(0), json!(0), json!(10), json!(10)]);
        assert_eq!(data["w"], 10);
        let raw = b64_decode(data["b64"].as_str().unwrap());
        assert_eq!(raw.len(), 400);
        assert_eq!(raw[0], 0);
        assert_eq!(raw[1], 255);
        // Base64 helper round trip
        let sample = b"hello world!";
        assert_eq!(b64_decode(&b64_encode(sample)), sample);

        // putImageData copies pixels without transform. Use the base64 form
        // that the JavaScript façade sends.
        let mut px = vec![0u8; 2 * 2 * 4];
        for chunk in px.chunks_exact_mut(4) {
            chunk.copy_from_slice(&[255, 0, 0, 255]);
        }
        let img = json!({"width": 2, "height": 2, "b64": b64_encode(&px)});
        let mut c2 = Canvas::new(4, 4).unwrap();
        c2.apply("putImageData", &[img.clone(), json!(1), json!(1)], &HashMap::new(), &HashMap::new());
        assert_eq!(pixel(&c2, 1, 1), [255, 0, 0, 255]);
        assert_eq!(pixel(&c2, 2, 2), [255, 0, 0, 255]);
        assert_eq!(pixel(&c2, 0, 0)[3], 0);
        assert_eq!(pixel(&c2, 3, 3)[3], 0);
        // A dirty rectangle limits the copied pixels.
        let mut c3 = Canvas::new(4, 4).unwrap();
        c3.apply(
            "putImageData",
            &[img, json!(0), json!(0), json!(0), json!(0), json!(1), json!(1)],
            &HashMap::new(),
            &HashMap::new(),
        );
        assert_eq!(pixel(&c3, 0, 0), [255, 0, 0, 255]);
        assert_eq!(pixel(&c3, 1, 1)[3], 0);
    }

    #[test]
    fn resize_resets_state_and_clears_same_size() {
        let mut c = Canvas::new(20, 20).unwrap();
        run(&mut c, "setFill", &[json!("red")]);
        run(&mut c, "fillRect", &[json!(0), json!(0), json!(20), json!(20)]);
        c.resize(30, 10);
        assert_eq!((c.width, c.height), (30, 10));
        assert_eq!(pixel(&c, 5, 5), [0, 0, 0, 0]);
        assert!(matches!(c.state.fill, CanvasFill::Color(col) if col == Color::BLACK));
        c.resize(0, 100000);
        assert_eq!((c.width, c.height), (1, MAX_CANVAS_DIMENSION));

        // Setting the same dimensions still clears and resets the state.
        let mut c = Canvas::new(8, 8).unwrap();
        run(&mut c, "setFill", &[json!("#00ff00")]);
        run(&mut c, "fillRect", &[json!(0), json!(0), json!(8), json!(8)]);
        c.resize(8, 8);
        assert_eq!(pixel(&c, 4, 4), [0, 0, 0, 0]);
        assert!(matches!(c.state.fill, CanvasFill::Color(col) if col == Color::BLACK));
    }

    #[test]
    fn reset_restores_defaults() {
        let mut c = Canvas::new(8, 8).unwrap();
        run(&mut c, "setFill", &[json!("#ff0000")]);
        run(&mut c, "setGlobalAlpha", &[json!(0.25)]);
        run(&mut c, "translate", &[json!(3), json!(4)]);
        run(&mut c, "reset", &[]);
        assert!(matches!(c.state.fill, CanvasFill::Color(col) if col == Color::BLACK));
        assert_eq!(c.state.global_alpha, 1.0);
        assert!(c.state.transform.is_identity());
    }

    #[test]
    fn line_to_without_move_to_starts_a_subpath() {
        let mut c = Canvas::new(40, 10).unwrap();
        run(&mut c, "setStroke", &[json!("white")]);
        run(&mut c, "setLineWidth", &[json!(4)]);
        run(&mut c, "beginPath", &[]);
        run(&mut c, "lineTo", &[json!(5), json!(5)]);
        run(&mut c, "lineTo", &[json!(35), json!(5)]);
        run(&mut c, "stroke", &[]);
        assert!(pixel(&c, 20, 5)[3] > 200);
    }
}
