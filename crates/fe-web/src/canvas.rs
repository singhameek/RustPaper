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
    LinearGradient, Mask, Paint, PathBuilder, Pattern, Pixmap, Point, RadialGradient, Rect,
    SpreadMode, Stroke, StrokeDash, Transform,
};

use crate::css::{parse_color, Color, GradientStopDef};
use crate::fonts::{self, TextSpec};

/// A decoded image that web pages can draw or show.
#[derive(Clone)]
pub struct ImageAsset {
    pub pixmap: Pixmap,
}

pub const MAX_CANVAS_DIMENSION: u32 = 4096;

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
        }
    }
}

#[derive(Clone, Debug)]
pub struct GradientDef {
    pub linear: bool,
    pub p0: Point,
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
            dirty: true,
        })
    }

    /// Resizes the backing pixmap. Like a browser, this clears the canvas and
    /// resets the context state.
    pub fn resize(&mut self, width: u32, height: u32) {
        let width = clamp_dimension(width);
        let height = clamp_dimension(height);
        if width == self.width && height == self.height {
            return;
        }
        if let Some(pixmap) = Pixmap::new(width, height) {
            self.width = width;
            self.height = height;
            self.pixmap = pixmap;
            self.state = CtxState::default();
            self.stack.clear();
            self.path = None;
        }
        self.dirty = true;
    }

    fn arg(args: &[Value], index: usize) -> f32 {
        match args.get(index) {
            Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0) as f32,
            Some(Value::String(s)) => s.trim().parse::<f32>().unwrap_or(0.0),
            Some(Value::Bool(b)) => {
                if *b {
                    1.0
                } else {
                    0.0
                }
            }
            _ => 0.0,
        }
    }

    fn str_arg<'a>(args: &'a [Value], index: usize) -> &'a str {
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
        None
    }

    fn make_paint(&self, fill: &CanvasFill, alpha: f32) -> Option<Paint<'static>> {
        let mut paint = Paint::default();
        paint.anti_alias = true;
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
                    RadialGradient::new(def.p0, def.r0, def.p1, def.r1, stops, SpreadMode::Pad, Transform::identity())?
                };
                paint.shader = shader;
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
                    "right" | "end" => TextAlign2D::Right,
                    "left" => TextAlign2D::Left,
                    other => {
                        let _ = other;
                        TextAlign2D::Start
                    }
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
                self.state.dash = args
                    .first()
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_f64().map(|n| n as f32))
                            .filter(|v| v.is_finite() && *v >= 0.0)
                            .collect()
                    })
                    .unwrap_or_default();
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
                self.path.get_or_insert_with(PathBuilder::new).line_to(x, y);
            }
            "quadraticCurveTo" => {
                let (cx, cy, x, y) = (Self::arg(args, 0), Self::arg(args, 1), Self::arg(args, 2), Self::arg(args, 3));
                self.path.get_or_insert_with(PathBuilder::new).quad_to(cx, cy, x, y);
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
                self.path.get_or_insert_with(PathBuilder::new).cubic_to(a, b, c, d, e, f);
            }
            "rect" => {
                let (x, y, w, h) = (Self::arg(args, 0), Self::arg(args, 1), Self::arg(args, 2), Self::arg(args, 3));
                if let Some(rect) = normalized_rect(x, y, w, h) {
                    self.path.get_or_insert_with(PathBuilder::new).push_rect(rect);
                }
            }
            "roundRect" => {
                let (x, y, w, h, r) = (
                    Self::arg(args, 0),
                    Self::arg(args, 1),
                    Self::arg(args, 2),
                    Self::arg(args, 3),
                    Self::arg(args, 4),
                );
                let pb = self.path.get_or_insert_with(PathBuilder::new);
                push_round_rect(pb, x, y, w, h, r, r, r, r);
            }
            "arc" => {
                let (x, y, r, start, end) = (
                    Self::arg(args, 0),
                    Self::arg(args, 1),
                    Self::arg(args, 2),
                    Self::arg(args, 3),
                    Self::arg(args, 4),
                );
                let ccw = args.get(5).and_then(|v| v.as_bool()).unwrap_or(false);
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
                let ccw = args.get(7).and_then(|v| v.as_bool()).unwrap_or(false);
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
                // Approximate with a line to the first control point.
                let (x1, y1, x2, y2) = (Self::arg(args, 0), Self::arg(args, 1), Self::arg(args, 2), Self::arg(args, 3));
                let pb = self.path.get_or_insert_with(PathBuilder::new);
                pb.line_to(x1, y1);
                pb.line_to(x2, y2);
            }
            "fill" => {
                let rule = match args.first().and_then(|v| v.as_str()) {
                    Some("evenodd") => FillRule::EvenOdd,
                    _ => FillRule::Winding,
                };
                if let (Some(path), Some(paint)) = (self.current_path(), self.make_paint(&self.state.fill, self.state.global_alpha)) {
                    let mut paint = paint;
                    paint.blend_mode = self.state.blend;
                    self.pixmap.fill_path(&path, &paint, rule, self.state.transform, self.state.clip.as_ref());
                    self.dirty = true;
                }
            }
            "stroke" => {
                if let Some(path) = self.current_path() {
                    self.stroke_path(&path);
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
                let (x, y, w, h) = (Self::arg(args, 0), Self::arg(args, 1), Self::arg(args, 2), Self::arg(args, 3));
                if let (Some(rect), Some(paint)) = (normalized_rect(x, y, w, h), self.make_paint(&self.state.fill, self.state.global_alpha)) {
                    let mut paint = paint;
                    paint.blend_mode = self.state.blend;
                    self.pixmap.fill_rect(rect, &paint, self.state.transform, self.state.clip.as_ref());
                    self.dirty = true;
                }
            }
            "strokeRect" => {
                let (x, y, w, h) = (Self::arg(args, 0), Self::arg(args, 1), Self::arg(args, 2), Self::arg(args, 3));
                let Some(rect) = normalized_rect(x, y, w, h) else { return Value::Null };
                let mut pb = PathBuilder::new();
                pb.push_rect(rect);
                if let Some(path) = pb.finish() {
                    self.stroke_path(&path);
                }
            }
            "clearRect" => {
                let (x, y, w, h) = (Self::arg(args, 0), Self::arg(args, 1), Self::arg(args, 2), Self::arg(args, 3));
                if let Some(rect) = normalized_rect(x, y, w, h) {
                    let mut paint = Paint::default();
                    paint.blend_mode = BlendMode::Clear;
                    paint.set_color(SkColor::BLACK);
                    self.pixmap.fill_rect(rect, &paint, self.state.transform, self.state.clip.as_ref());
                    self.dirty = true;
                }
            }
            // ---- gradients ----
            "createLinearGradient" => {
                let (x0, y0, x1, y1) = (Self::arg(args, 0), Self::arg(args, 1), Self::arg(args, 2), Self::arg(args, 3));
                let mut p0 = Point::from_xy(x0, y0);
                let mut p1 = Point::from_xy(x1, y1);
                self.state.transform.map_point(&mut p0);
                self.state.transform.map_point(&mut p1);
                let id = self.next_gradient;
                self.next_gradient += 1;
                self.gradients.insert(id, GradientDef { linear: true, p0, p1, r0: 0.0, r1: 0.0, stops: Vec::new() });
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
                if r0 < 0.0 || r1 < 0.0 {
                    return Value::Null;
                }
                let mut p0 = Point::from_xy(x0, y0);
                let mut p1 = Point::from_xy(x1, y1);
                let scale = self.state.transform.get_scale();
                let s = scale.0.abs().max(scale.1.abs()).max(0.0001);
                self.state.transform.map_point(&mut p0);
                self.state.transform.map_point(&mut p1);
                let id = self.next_gradient;
                self.next_gradient += 1;
                self.gradients.insert(id, GradientDef { linear: false, p0, p1, r0: r0 * s, r1: r1 * s, stops: Vec::new() });
                return json!({"g": id});
            }
            "addColorStop" => {
                let gid = Self::arg(args, 0) as u32;
                let offset = Self::arg(args, 1).clamp(0.0, 1.0);
                let color = parse_color(Self::str_arg(args, 2)).unwrap_or(Color::BLACK);
                if let Some(def) = self.gradients.get_mut(&gid) {
                    if let Some(existing) = def.stops.iter_mut().find(|s| s.position == Some(offset)) {
                        existing.color = color;
                    } else {
                        def.stops.push(GradientStopDef { color, position: Some(offset) });
                    }
                }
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
                let fill = if method == "fillText" { &self.state.fill } else { &self.state.stroke };
                if let Some(color) = self.fill_color(fill) {
                    fonts::draw_text(
                        &mut self.pixmap,
                        text,
                        x + dx,
                        y + dy,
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
                    letter_spacing: 0.0,
                };
                let width = fonts::measure(text, &spec);
                let (ascent, descent, _) = fonts::line_metrics(&spec);
                return json!({"width": width, "actualBoundingBoxAscent": ascent, "actualBoundingBoxDescent": descent});
            }
            // ---- pixel access ----
            "getImageData" => {
                let sx = Self::arg(args, 0).floor() as i32;
                let sy = Self::arg(args, 1).floor() as i32;
                let sw = Self::arg(args, 2).abs().round() as i32;
                let sh = Self::arg(args, 3).abs().round() as i32;
                if sw <= 0 || sh <= 0 || sw > 4096 || sh > 4096 {
                    return Value::Null;
                }
                let mut data = Vec::with_capacity((sw * sh * 4) as usize);
                let cw = self.width as i32;
                let ch = self.height as i32;
                for y in 0..sh {
                    let py = sy + y;
                    for x in 0..sw {
                        let px = sx + x;
                        if px < 0 || py < 0 || px >= cw || py >= ch {
                            data.extend_from_slice(&[0, 0, 0, 0]);
                            continue;
                        }
                        let idx = ((py * cw + px) * 4) as usize;
                        let src = &self.pixmap.data()[idx..idx + 4];
                        let a = src[3];
                        if a == 0 {
                            data.extend_from_slice(&[0, 0, 0, 0]);
                        } else {
                            let un = |c: u8| -> u8 { ((c as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8 };
                            data.extend_from_slice(&[un(src[0]), un(src[1]), un(src[2]), a]);
                        }
                    }
                }
                return json!({"w": sw, "h": sh, "data": data});
            }
            "putImageData" => {
                let Some(obj) = args.first() else { return Value::Null };
                let Some(data) = obj.get("data").and_then(|d| d.as_array()) else { return Value::Null };
                let dx = Self::arg(args, 1).round() as i32;
                let dy = Self::arg(args, 2).round() as i32;
                let iw = obj.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as i32;
                let ih = obj.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as i32;
                if iw <= 0 || ih <= 0 || data.len() < (iw * ih * 4) as usize {
                    return Value::Null;
                }
                let cw = self.width as i32;
                let ch = self.height as i32;
                let bytes: Vec<u8> = data
                    .iter()
                    .take((iw * ih * 4) as usize)
                    .map(|v| v.as_u64().unwrap_or(0).min(255) as u8)
                    .collect();
                for y in 0..ih {
                    let py = dy + y;
                    if py < 0 || py >= ch {
                        continue;
                    }
                    for x in 0..iw {
                        let px = dx + x;
                        if px < 0 || px >= cw {
                            continue;
                        }
                        let s = ((y * iw + x) * 4) as usize;
                        let a = bytes[s + 3] as u32;
                        let idx = ((py * cw + px) * 4) as usize;
                        let dst = self.pixmap.data_mut();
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

    fn stroke_path(&mut self, path: &tiny_skia::Path) {
        let Some(paint) = self.make_paint(&self.state.stroke, self.state.global_alpha) else { return };
        let mut paint = paint;
        paint.blend_mode = self.state.blend;
        let dash = if self.state.dash.len() >= 2 {
            StrokeDash::new(self.state.dash.clone(), 0.0)
        } else {
            None
        };
        let stroke = Stroke {
            width: self.state.line_width.max(0.01),
            miter_limit: self.state.miter_limit.max(1.0),
            line_cap: self.state.line_cap,
            line_join: self.state.line_join,
            dash,
        };
        self.pixmap.stroke_path(path, &paint, &stroke, self.state.transform, self.state.clip.as_ref());
        self.dirty = true;
    }

    fn set_font(&mut self, value: &str) {
        // Parse the CSS font shorthand loosely: weight, size and family.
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
        let Some(source) = args.first() else { return Value::Null };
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
        let (sx, sy, sw, sh, dx, dy, dw, dh) = match args.len() {
            3 | 4 => (0.0, 0.0, natural_w, natural_h, Self::arg(args, 1), Self::arg(args, 2), natural_w, natural_h),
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
            _ => (0.0, 0.0, natural_w, natural_h, Self::arg(args, 1), Self::arg(args, 2), natural_w, natural_h),
        };
        if !(sw > 0.0 && sh > 0.0 && dw > 0.0 && dh > 0.0) || !sw.is_finite() || !sh.is_finite() || !dw.is_finite() || !dh.is_finite() {
            return Value::Null;
        }
        let Some(dst) = Rect::from_xywh(dx, dy, dw, dh) else { return Value::Null };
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
        let mut paint = Paint::default();
        paint.shader = pattern;
        paint.blend_mode = self.state.blend;
        paint.anti_alias = true;
        self.pixmap.fill_rect(dst, &paint, self.state.transform, self.state.clip.as_ref());
        self.dirty = true;
        Value::Null
    }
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
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || w == 0.0 || h == 0.0 {
        return None;
    }
    let x0 = x.min(x + w);
    let y0 = y.min(y + h);
    Rect::from_xywh(x0, y0, w.abs(), h.abs())
}

#[allow(clippy::too_many_arguments)]
fn push_round_rect(pb: &mut PathBuilder, x: f32, y: f32, w: f32, h: f32, tl: f32, tr: f32, br: f32, bl: f32) {
    let Some(r) = normalized_rect(x, y, w, h) else { return };
    let (x0, y0, x1, y1) = (r.left(), r.top(), r.right(), r.bottom());
    let max_r = (x1 - x0).min(y1 - y0) / 2.0;
    let (tl, tr, br, bl) = (tl.min(max_r).max(0.0), tr.min(max_r).max(0.0), br.min(max_r).max(0.0), bl.min(max_r).max(0.0));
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
fn add_arc(pb: &mut PathBuilder, cx: f32, cy: f32, rx: f32, ry: f32, rotation: f32, start: f32, end: f32, ccw: bool) {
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
    if sweep == 0.0 {
        return;
    }
    let segments = ((sweep.abs() / tau * 96.0).ceil() as usize).clamp(6, 256);
    let (sin_r, cos_r) = rotation.sin_cos();
    let point_at = |angle: f32| -> (f32, f32) {
        let (sa, ca) = angle.sin_cos();
        let px = rx * ca;
        let py = ry * sa;
        (cx + px * cos_r - py * sin_r, cy + px * sin_r + py * cos_r)
    };
    let (fx, fy) = point_at(start);
    match pb.last_point() {
        Some(_) => pb.line_to(fx, fy),
        None => pb.move_to(fx, fy),
    }
    for i in 1..=segments {
        let t = i as f32 / segments as f32;
        let (px, py) = point_at(start + sweep * t);
        pb.line_to(px, py);
    }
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
        run(&mut c, "arc", &[json!(20), json!(20), json!(10), json!(0), json!(6.2831853), json!(false)]);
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
    }

    #[test]
    fn clip_and_image_data_roundtrip() {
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
        assert_eq!(data["data"].as_array().unwrap().len(), 400);
        assert_eq!(data["data"][0], 0);
        assert_eq!(data["data"][1], 255);

        // putImageData copies pixels without transform.
        let mut c2 = Canvas::new(4, 4).unwrap();
        let img = json!({"width": 2, "height": 2, "data": [255,0,0,255, 255,0,0,255, 255,0,0,255, 255,0,0,255]});
        c2.apply("putImageData", &[img, json!(1), json!(1)], &HashMap::new(), &HashMap::new());
        assert_eq!(pixel(&c2, 1, 1), [255, 0, 0, 255]);
        assert_eq!(pixel(&c2, 0, 0)[3], 0);
        assert_eq!(pixel(&c2, 3, 3)[3], 0);
    }

    #[test]
    fn resize_resets_state() {
        let mut c = Canvas::new(20, 20).unwrap();
        run(&mut c, "setFill", &[json!("red")]);
        run(&mut c, "fillRect", &[json!(0), json!(0), json!(20), json!(20)]);
        c.resize(30, 10);
        assert_eq!((c.width, c.height), (30, 10));
        assert_eq!(pixel(&c, 5, 5), [0, 0, 0, 0]);
        assert!(matches!(c.state.fill, CanvasFill::Color(col) if col == Color::BLACK));
        c.resize(0, 100000);
        assert_eq!((c.width, c.height), (1, MAX_CANVAS_DIMENSION));
    }
}
