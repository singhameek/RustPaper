//! HTML/CSS layout and painting for the built-in web engine.
//!
//! Layout covers what wallpaper pages typically use: normal block flow,
//! inline text with word wrapping, absolutely/fixed positioned boxes, basic
//! flexbox, replaced elements (`<img>`, `<canvas>`) and CSS transforms.
//! Painting happens with tiny-skia into an RGBA pixmap that the Windows host
//! uploads to the GPU presenter.

use std::collections::{HashMap, HashSet};

use tiny_skia::{
    BlendMode, FillRule, FilterQuality, GradientStop, IntSize, LinearGradient,
    LineJoin, Mask, Paint, PathBuilder, Pattern, Pixmap, Point, RadialGradient, Rect, Shader,
    SpreadMode, Stroke, Transform,
};
#[cfg(test)]
use tiny_skia::Color as SkColor;

use crate::canvas::{Canvas, ImageAsset};
use crate::css::{
    AlignItems, BackgroundImage, BackgroundSize, Color, ComputedStyle, Display, FlexDirection,
    Gradient, GradientKind, GridLine, GridPlacement, GridTrack, Justify, Length, LengthCtx,
    ObjectFit, Overflow, Position, TextAlign, TextTransform, TransformOp, Visibility, WhiteSpace,
};
use crate::fonts::{self, TextSpec};
use crate::html::{Dom, NodeId, NodeKind};

/// Shared read-only inputs for one render pass.
pub struct RenderCtx<'a> {
    pub dom: &'a Dom,
    pub styles: &'a [Option<ComputedStyle>],
    pub default_style: &'a ComputedStyle,
    pub viewport: (u32, u32),
    pub images: &'a HashMap<u32, ImageAsset>,
    /// Normalised URL/filename -> image id.
    pub resolved_images: &'a HashMap<String, u32>,
    /// Canvas node id -> canvas id.
    pub node_canvas: &'a HashMap<NodeId, u32>,
    pub canvases: &'a HashMap<u32, Canvas>,
}

impl RenderCtx<'_> {
    fn style(&self, node: NodeId) -> &ComputedStyle {
        self.styles
            .get(node)
            .and_then(|s| s.as_ref())
            .unwrap_or(self.default_style)
    }

    fn image_for_url(&self, url: &str) -> Option<&ImageAsset> {
        let key = normalize_url(url);
        let id = *self.resolved_images.get(&key)?;
        self.images.get(&id)
    }
}

/// Normalises a local URL/filename as written in HTML or CSS.
pub fn normalize_url(url: &str) -> String {
    let mut s = url.trim().trim_matches('"').trim_matches('\'').trim().to_string();
    if let Some(rest) = s.strip_prefix("file:///").or_else(|| s.strip_prefix("file://")) {
        s = rest.to_string();
    }
    let s = s.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for part in s.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

#[derive(Clone, Copy, Debug)]
struct TextRun {
    /// Range in the text box string buffer.
    start: usize,
    len: usize,
    x: f32,
    baseline: f32,
    style_node: NodeId,
}

#[derive(Clone, Debug)]
struct TextBox {
    text: String,
    runs: Vec<TextRun>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum ReplacedKind {
    Image,
    Canvas,
    Video,
}

/// Key in `RenderCtx::resolved_images` that holds the current decoded frame of
/// a `<video>` element (inserted by the engine's media ops). The control
/// characters keep it from colliding with real normalized image URLs.
pub(crate) fn media_frame_key(node: NodeId) -> String {
    format!("\u{1}media-frame:{node}")
}

#[derive(Clone, Debug)]
struct BoxLayout {
    node: NodeId,
    style_node: NodeId,
    is_text: bool,
    border: Rect,
    content: Rect,
    border_w: [f32; 4],
    text: Option<TextBox>,
    replaced: Option<ReplacedKind>,
    children: Vec<usize>,
    pending_abs: Vec<NodeId>,
    abs_transform: Transform,
    abs_clip: Option<Rect>,
    abs_opacity: f32,
    pos_ancestor: Option<usize>,
    transform_origin: (f32, f32),
}

struct BoxConstraints {
    cb: Rect,
    cb_h: Option<f32>,
    pos: Option<(f32, f32)>,
    width: Option<f32>,
    height: Option<f32>,
    margin: Option<[f32; 4]>,
}

impl BoxConstraints {
    fn flow(cb: Rect, cb_h: Option<f32>) -> Self {
        Self { cb, cb_h, pos: None, width: None, height: None, margin: None }
    }
}

fn lctx(font_size: f32, vw: f32, vh: f32, percent: Option<f32>) -> LengthCtx {
    LengthCtx { percent, font_size, root_font_size: 16.0, vw, vh }
}

fn resolve(length: Length, base: Option<f32>, font_size: f32, vw: f32, vh: f32) -> Option<f32> {
    lctx(font_size, vw, vh, base).resolve(length)
}

fn clamp_rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_xywh(x, y, w.max(0.0), h.max(0.0)).unwrap_or(Rect::from_xywh(0.0, 0.0, 1.0, 1.0).unwrap())
}

fn transform_text(text: &str, style: &ComputedStyle) -> String {
    match style.text_transform {
        TextTransform::None => text.to_string(),
        TextTransform::Uppercase => text.to_uppercase(),
        TextTransform::Lowercase => text.to_lowercase(),
        TextTransform::Capitalize => text
            .split(' ')
            .map(|w| {
                let mut chars = w.chars();
                match chars.next() {
                    Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

fn text_spec(style: &ComputedStyle) -> TextSpec {
    TextSpec {
        size: style.font_size,
        weight: style.font_weight,
        mono: style.mono,
        family: style.font_family.clone(),
        letter_spacing: style.letter_spacing,
    }
}

fn line_height_px(style: &ComputedStyle) -> f32 {
    let (_, _, natural) = fonts::line_metrics(&text_spec(style));
    match style.line_height {
        Some(m) => (m * style.font_size).max(1.0),
        None => natural,
    }
}

fn effective_radii(style: &ComputedStyle, w: f32, h: f32) -> [f32; 4] {
    let max_r = (w.min(h) / 2.0).max(0.0);
    [
        style.border_radius[0].min(max_r),
        style.border_radius[1].min(max_r),
        style.border_radius[2].min(max_r),
        style.border_radius[3].min(max_r),
    ]
}

fn rounded_rect_path(rect: Rect, radii: [f32; 4]) -> Option<tiny_skia::Path> {
    let [tl, tr, br, bl] = radii;
    if tl <= 0.01 && tr <= 0.01 && br <= 0.01 && bl <= 0.01 {
        return Some(PathBuilder::from_rect(rect));
    }
    let (x0, y0, x1, y1) = (rect.left(), rect.top(), rect.right(), rect.bottom());
    let max_r = ((x1 - x0).min(y1 - y0) / 2.0).max(0.0);
    let (tl, tr, br, bl) = (tl.min(max_r), tr.min(max_r), br.min(max_r), bl.min(max_r));
    let mut pb = PathBuilder::new();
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
    pb.finish()
}

fn local_transform_for(
    style: &ComputedStyle,
    box_w: f32,
    box_h: f32,
    origin: (f32, f32),
    vp: (f32, f32),
) -> Transform {
    let t = &style.transform;
    if t.ops.is_empty() {
        return Transform::identity();
    }
    // Percentage translates resolve against the box; vw/vh units resolve
    // against the viewport (not against the box, as they used to).
    let mut m = Transform::identity();
    for op in &t.ops {
        let op_m = match op {
            TransformOp::Translate(lx, ly) => {
                let x = resolve(*lx, Some(box_w), style.font_size, vp.0, vp.1).unwrap_or(0.0);
                let y = resolve(*ly, Some(box_h), style.font_size, vp.0, vp.1).unwrap_or(0.0);
                Transform::from_translate(x, y)
            }
            TransformOp::Rotate(deg) => Transform::from_rotate(deg.to_radians()),
            TransformOp::Scale(sx, sy) => Transform::from_scale(*sx, *sy),
        };
        m = m.pre_concat(op_m);
    }
    // Rotate/scale around the transform origin: T(o) * M * T(-o).
    
    Transform::from_translate(origin.0, origin.1)
        .pre_concat(m.pre_concat(Transform::from_translate(-origin.0, -origin.1)))
}

/// Number of lines `text` needs when wrapped at word boundaries to `max_w`,
/// using the same rules as `flush_inline`.
fn wrapped_line_count(text: &str, spec: &TextSpec, max_w: f32) -> usize {
    let max_w = max_w.max(1.0);
    let space = fonts::measure(" ", spec);
    let mut lines = 1usize;
    let mut line_w = 0.0f32;
    let mut any = false;
    for word in text.split_whitespace() {
        let w = fonts::measure(word, spec);
        let sep = if any { space } else { 0.0 };
        if any && line_w + sep + w > max_w + 0.5 {
            lines += 1;
            line_w = w;
        } else {
            line_w += sep + w;
        }
        any = true;
    }
    lines
}

fn transform_origin(style: &ComputedStyle, rect: Rect, vp: (f32, f32)) -> (f32, f32) {
    let (ox, oy) = &style.transform.origin;
    let x = ox
        .and_then(|l| resolve(l, Some(rect.width()), style.font_size, vp.0, vp.1))
        .unwrap_or(rect.width() / 2.0);
    let y = oy
        .and_then(|l| resolve(l, Some(rect.height()), style.font_size, vp.0, vp.1))
        .unwrap_or(rect.height() / 2.0);
    (rect.left() + x, rect.top() + y)
}

struct LayoutEngine<'a, 'b> {
    ctx: &'a RenderCtx<'b>,
    boxes: Vec<BoxLayout>,
    vw: f32,
    vh: f32,
    propagated_body_bg: bool,
    /// Current recursion depth of `layout_box`, capped to keep JS-built deep
    /// trees from overflowing the stack.
    depth: usize,
}

enum InlinePiece {
    Word { text: String, style_node: NodeId, width: f32, ascent: f32, descent: f32 },
    /// Collapsible white space between two pieces. It is dropped at line
    /// breaks and at the start/end of a line, and only becomes a real space
    /// when it sits between two pieces on the same line.
    Space { width: f32, style_node: NodeId },
    InlineBox { node: NodeId, width: f32, height: f32 },
    ForcedBreak,
}

#[derive(Clone, Copy, Debug)]
enum ResolvedTrack {
    Fixed(f32),
    Fr { fr: f32, min: f32 },
    Auto,
}

fn resolve_track_min(t: &GridTrack, base: f32) -> f32 {
    match t {
        GridTrack::Px(v) => v.max(0.0),
        GridTrack::Percent(p) => (base * p / 100.0).max(0.0),
        GridTrack::MinMax(min, _) => resolve_track_min(min, base),
        GridTrack::Fr(_) | GridTrack::Auto => 0.0,
    }
}

fn resolve_grid_track(t: &GridTrack, base: f32) -> ResolvedTrack {
    match t {
        GridTrack::Px(v) => ResolvedTrack::Fixed(v.max(0.0)),
        GridTrack::Percent(p) => ResolvedTrack::Fixed((base * p / 100.0).max(0.0)),
        GridTrack::Fr(f) => ResolvedTrack::Fr { fr: f.max(0.0), min: 0.0 },
        GridTrack::Auto => ResolvedTrack::Auto,
        GridTrack::MinMax(min, max) => {
            let floor = resolve_track_min(min, base);
            match max.as_ref() {
                GridTrack::Fr(f) => ResolvedTrack::Fr { fr: f.max(0.0), min: floor },
                GridTrack::Auto => ResolvedTrack::Auto,
                other => {
                    let resolved = resolve_grid_track(other, base);
                    let value = match resolved {
                        ResolvedTrack::Fixed(v) => v,
                        ResolvedTrack::Fr { min, .. } => min,
                        ResolvedTrack::Auto => floor,
                    };
                    ResolvedTrack::Fixed(value.max(floor))
                }
            }
        }
    }
}

fn resolve_grid_tracks(tracks: &[GridTrack], base: f32) -> Vec<ResolvedTrack> {
    tracks.iter().map(|t| resolve_grid_track(t, base)).collect()
}

/// Returns `(start offset, extra gap)` distributing `leftover` space between
/// `n` tracks for a `justify-content` / `align-content` value.
fn distribute_tracks(justify: Justify, leftover: f32, n: usize) -> (f32, f32) {
    let n = n.max(1) as f32;
    match justify {
        Justify::Start => (0.0, 0.0),
        Justify::Center => (leftover / 2.0, 0.0),
        Justify::End => (leftover, 0.0),
        Justify::SpaceBetween => {
            if n > 1.0 {
                (0.0, leftover / (n - 1.0))
            } else {
                (0.0, 0.0)
            }
        }
        Justify::SpaceAround => {
            let g = leftover / n;
            (g / 2.0, g)
        }
        Justify::SpaceEvenly => {
            let g = leftover / (n + 1.0);
            (g, g)
        }
    }
}

fn track_positions(sizes: &[f32], gap: f32, start: f32, extra_gap: f32) -> Vec<f32> {
    let mut out = Vec::with_capacity(sizes.len());
    let mut pos = start;
    for (i, size) in sizes.iter().enumerate() {
        if i > 0 {
            pos += gap + extra_gap;
        }
        out.push(pos);
        pos += *size;
    }
    out
}

#[derive(Clone, Debug)]
struct GridItemInfo {
    node: NodeId,
    style: ComputedStyle,
    is_text: bool,
    col_start: i32,
    col_span: u32,
    row_start: i32,
    row_span: u32,
}

impl<'a, 'b> LayoutEngine<'a, 'b> {
    fn new(ctx: &'a RenderCtx<'b>) -> Self {
        Self {
            ctx,
            boxes: Vec::new(),
            vw: ctx.viewport.0.max(1) as f32,
            vh: ctx.viewport.1.max(1) as f32,
            propagated_body_bg: false,
            depth: 0,
        }
    }

    fn style(&self, node: NodeId) -> &ComputedStyle {
        self.ctx.style(node)
    }

    fn is_replaced(&self, node: NodeId) -> Option<ReplacedKind> {
        match self.ctx.dom.tag(node) {
            Some("img") => Some(ReplacedKind::Image),
            Some("canvas") => Some(ReplacedKind::Canvas),
            Some("video") => Some(ReplacedKind::Video),
            _ => None,
        }
    }

    /// Intrinsic size of a `<video>` box: the current decoded frame, else the
    /// poster/src image, else its `width`/`height` attributes, else 300x150.
    fn video_intrinsic(&self, node: NodeId) -> (f32, f32) {
        let frame_key = media_frame_key(node);
        if let Some(id) = self.ctx.resolved_images.get(&frame_key) {
            if let Some(img) = self.ctx.images.get(id) {
                return (img.pixmap.width() as f32, img.pixmap.height() as f32);
            }
        }
        for attr in ["poster", "src"] {
            if let Some(url) = self.ctx.dom.attr(node, attr) {
                if let Some(img) = self.ctx.image_for_url(url) {
                    return (img.pixmap.width() as f32, img.pixmap.height() as f32);
                }
            }
        }
        let w = self.ctx.dom.attr(node, "width").and_then(|v| v.trim().parse::<f32>().ok()).filter(|v| *v > 0.0);
        let h = self.ctx.dom.attr(node, "height").and_then(|v| v.trim().parse::<f32>().ok()).filter(|v| *v > 0.0);
        match (w, h) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, w * 9.0 / 16.0),
            (None, Some(h)) => (h * 16.0 / 9.0, h),
            (None, None) => (300.0, 150.0),
        }
    }

    fn image_intrinsic(&self, node: NodeId) -> (f32, f32) {
        if let Some(src) = self.ctx.dom.attr(node, "src") {
            if let Some(img) = self.ctx.image_for_url(src) {
                return (img.pixmap.width() as f32, img.pixmap.height() as f32);
            }
        }
        // HTML default for images without intrinsic size.
        (300.0, 150.0)
    }

    fn canvas_intrinsic(&self, node: NodeId) -> (f32, f32) {
        if let Some(id) = self.ctx.node_canvas.get(&node) {
            if let Some(canvas) = self.ctx.canvases.get(id) {
                return (canvas.width as f32, canvas.height as f32);
            }
        }
        let w = self.ctx.dom.attr(node, "width").and_then(|v| v.trim().parse::<f32>().ok()).filter(|v| *v > 0.0).unwrap_or(300.0);
        let h = self.ctx.dom.attr(node, "height").and_then(|v| v.trim().parse::<f32>().ok()).filter(|v| *v > 0.0).unwrap_or(150.0);
        (w, h)
    }

    /// Computes the border-box size for a replaced element, applying padding,
    /// border, box-sizing and min/max constraints.
    fn replaced_size(&self, node: NodeId, style: &ComputedStyle, avail_w: f32, avail_h: Option<f32>) -> (f32, f32) {
        let (iw, ih) = match self.is_replaced(node) {
            Some(ReplacedKind::Canvas) => self.canvas_intrinsic(node),
            Some(ReplacedKind::Video) => self.video_intrinsic(node),
            _ => self.image_intrinsic(node),
        };
        let fs = style.font_size;
        let w_spec = style.width.and_then(|l| resolve(l, Some(avail_w), fs, self.vw, self.vh)).filter(|v| *v >= 0.0);
        let h_spec = style
            .height
            .and_then(|l| resolve(l, avail_h, fs, self.vw, self.vh))
            .filter(|v| *v >= 0.0);
        let (mut w, mut h) = match (w_spec, h_spec) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, if iw > 0.0 { w * ih / iw } else { ih }),
            (None, Some(h)) => (if ih > 0.0 { h * iw / ih } else { iw }, h),
            (None, None) => (iw, ih),
        };
        let border_box = style.box_sizing == crate::css::BoxSizing::BorderBox;
        let extra_w = {
            let pl = resolve(style.padding[3], Some(avail_w), fs, self.vw, self.vh).unwrap_or(0.0);
            let pr = resolve(style.padding[1], Some(avail_w), fs, self.vw, self.vh).unwrap_or(0.0);
            let bl = if style.border_visible[3] { style.border_width[3] } else { 0.0 };
            let br = if style.border_visible[1] { style.border_width[1] } else { 0.0 };
            pl + pr + bl + br
        };
        let extra_h = {
            let pt = resolve(style.padding[0], avail_h, fs, self.vw, self.vh).unwrap_or(0.0);
            let pb = resolve(style.padding[2], avail_h, fs, self.vw, self.vh).unwrap_or(0.0);
            let bt = if style.border_visible[0] { style.border_width[0] } else { 0.0 };
            let bb = if style.border_visible[2] { style.border_width[2] } else { 0.0 };
            pt + pb + bt + bb
        };
        if !border_box {
            w += extra_w;
            h += extra_h;
        }
        w = w.max(0.0);
        h = h.max(0.0);
        // min/max constraints (content-box limits gain padding + border).
        let limit = |l: Length, base: Option<f32>, extra: f32| -> Option<f32> {
            resolve(l, base, fs, self.vw, self.vh).map(|v| if border_box { v } else { v + extra })
        };
        if let Some(mw) = style.max_width.and_then(|l| limit(l, Some(avail_w), extra_w)) {
            w = w.min(mw.max(0.0));
        }
        if let Some(mw) = style.min_width.and_then(|l| limit(l, Some(avail_w), extra_w)) {
            w = w.max(mw.max(0.0));
        }
        if let Some(mh) = style.max_height.and_then(|l| limit(l, avail_h, extra_h)) {
            h = h.min(mh.max(0.0));
        }
        if let Some(mh) = style.min_height.and_then(|l| limit(l, avail_h, extra_h)) {
            h = h.max(mh.max(0.0));
        }
        (w, h)
    }

    fn layout(&mut self) -> Vec<BoxLayout> {
        // Find the <html> element. If the DOM has no element at all, render
        // an empty page.
        let html = self.ctx.dom.html;
        let mut root_style = self.style(html).clone();
        root_style.display = Display::Block;
        root_style.margin = [Length::Px(0.0); 4];
        // Body/html background propagation.
        let html_bg = root_style.background_color.is_visible();
        let body = self.ctx.dom.body;
        let body_style = self.style(body);
        self.propagated_body_bg = !html_bg && body_style.background_color.is_visible() && body_style.background_image.is_none();

        let viewport = clamp_rect(0.0, 0.0, self.vw, self.vh);
        let bc = BoxConstraints {
            cb: viewport,
            cb_h: Some(self.vh),
            pos: Some((0.0, 0.0)),
            width: Some(self.vw),
            height: None,
            margin: Some([0.0; 4]),
        };
        // Virtual root box (index 0) represents the viewport for absolute
        // positioning and painting. Its own transform and opacity stay neutral;
        // the <html> box applies the root element's style.
        let root_transform = Transform::identity();
        let origin = (self.vw / 2.0, self.vh / 2.0);
        self.boxes.push(BoxLayout {
            node: usize::MAX,
            style_node: html,
            is_text: false,
            border: viewport,
            content: viewport,
            border_w: [0.0; 4],
            text: None,
            replaced: None,
            children: Vec::new(),
            pending_abs: Vec::new(),
            abs_transform: root_transform,
            abs_clip: None,
            abs_opacity: 1.0,
            pos_ancestor: Some(0),
            transform_origin: origin,
        });
        // Lay out <html> with its own style (including any transform).
        let html_idx = self.layout_box(html, &bc, 0, Some(&root_style));
        if html_idx != usize::MAX {
            self.boxes[0].children.push(html_idx);
        }
        // Resolve absolutely positioned boxes.
        let mut idx = 0usize;
        while idx < self.boxes.len() {
            let pending = std::mem::take(&mut self.boxes[idx].pending_abs);
            for child in pending {
                let anc = self.boxes[idx].pos_ancestor.unwrap_or(0);
                if let Some(abs_idx) = self.layout_absolute(child, anc, idx) {
                    // Mark as child of the DOM parent box (paint order) when
                    // that box exists, otherwise attach to the containing block.
                    let dom_parent = self.ctx.dom.nodes[child].parent;
                    let parent_box = dom_parent
                        .and_then(|p| self.boxes.iter().position(|b| !b.is_text && b.node == p));
                    match parent_box {
                        Some(pb) => self.boxes[pb].children.push(abs_idx),
                        None => self.boxes[anc].children.push(abs_idx),
                    }
                }
            }
            idx += 1;
        }
        std::mem::take(&mut self.boxes)
    }

    fn push_box(&mut self, layout: BoxLayout) -> usize {
        let idx = self.boxes.len();
        self.boxes.push(layout);
        idx
    }

    /// Lays out an element (or replaced element) under `parent_idx`.
    fn layout_box(&mut self, node: NodeId, bc: &BoxConstraints, parent_idx: usize, style_override: Option<&ComputedStyle>) -> usize {
        if self.depth >= 256 {
            return usize::MAX;
        }
        self.depth += 1;
        let result = self.layout_box_inner(node, bc, parent_idx, style_override);
        self.depth -= 1;
        result
    }

    fn layout_box_inner(&mut self, node: NodeId, bc: &BoxConstraints, parent_idx: usize, style_override: Option<&ComputedStyle>) -> usize {
        let style_owned = match style_override {
            Some(s) => s.clone(),
            None => self.style(node).clone(),
        };
        let style: &ComputedStyle = &style_owned;
        if style.display == Display::None {
            return usize::MAX;
        }
        if let Some(kind) = self.is_replaced(node) {
            return self.layout_replaced(node, style, kind, bc, parent_idx);
        }

        let fs = style.font_size;
        let vw = self.vw;
        let vh = self.vh;
        let cb = bc.cb;
        let mut margin = match bc.margin {
            Some(m) => m,
            None => [
                resolve(style.margin[0], Some(cb.width()), fs, vw, vh).unwrap_or(0.0),
                resolve(style.margin[1], Some(cb.width()), fs, vw, vh).unwrap_or(0.0),
                resolve(style.margin[2], Some(cb.width()), fs, vw, vh).unwrap_or(0.0),
                resolve(style.margin[3], Some(cb.width()), fs, vw, vh).unwrap_or(0.0),
            ],
        };
        let padding = [
            resolve(style.padding[0], Some(cb.width()), fs, vw, vh).unwrap_or(0.0).max(0.0),
            resolve(style.padding[1], Some(cb.width()), fs, vw, vh).unwrap_or(0.0).max(0.0),
            resolve(style.padding[2], Some(cb.width()), fs, vw, vh).unwrap_or(0.0).max(0.0),
            resolve(style.padding[3], Some(cb.width()), fs, vw, vh).unwrap_or(0.0).max(0.0),
        ];
        let border_w = [
            if style.border_visible[0] { style.border_width[0] } else { 0.0 },
            if style.border_visible[1] { style.border_width[1] } else { 0.0 },
            if style.border_visible[2] { style.border_width[2] } else { 0.0 },
            if style.border_visible[3] { style.border_width[3] } else { 0.0 },
        ];
        let hpad = padding[1] + padding[3] + border_w[1] + border_w[3];
        let vpad = padding[0] + padding[2] + border_w[0] + border_w[2];

        // Width. `bc.width` is already a border-box width.
        let avail = (cb.width() - margin[1] - margin[3]).max(0.0);
        let specified_w = bc.width.or_else(|| {
            style.width.and_then(|l| resolve(l, Some(cb.width()), fs, vw, vh)).map(|w| {
                if style.box_sizing == crate::css::BoxSizing::BorderBox {
                    w.max(0.0)
                } else {
                    (w + hpad).max(0.0)
                }
            })
        });
        let mut border_w_total = specified_w.unwrap_or(avail);
        // min/max width
        if let Some(mw) = style.max_width.and_then(|l| resolve(l, Some(cb.width()), fs, vw, vh)) {
            let limit = if style.box_sizing == crate::css::BoxSizing::BorderBox { mw } else { mw + hpad };
            border_w_total = border_w_total.min(limit.max(0.0));
        }
        if let Some(mw) = style.min_width.and_then(|l| resolve(l, Some(cb.width()), fs, vw, vh)) {
            let limit = if style.box_sizing == crate::css::BoxSizing::BorderBox { mw } else { mw + hpad };
            border_w_total = border_w_total.max(limit.max(0.0));
        }
        let content_w = (border_w_total - hpad).max(0.0);

        // `margin-left/right: auto` centers a block with a definite width in
        // its containing block (`margin: 0 auto` is very common).
        if bc.pos.is_none() && bc.margin.is_none() && specified_w.is_some() {
            let auto_l = style.margin[3].is_auto();
            let auto_r = style.margin[1].is_auto();
            if auto_l || auto_r {
                let remaining = (cb.width() - margin[1] - margin[3] - border_w_total).max(0.0);
                match (auto_l, auto_r) {
                    (true, true) => {
                        margin[3] = remaining / 2.0;
                        margin[1] = remaining / 2.0;
                    }
                    (true, false) => margin[3] = remaining,
                    (false, true) => margin[1] = remaining,
                    _ => {}
                }
            }
        }

        let (border_x, border_y) = match bc.pos {
            Some((x, y)) => (x, y),
            None => (cb.left() + margin[3], cb.top() + margin[0]),
        };

        // Height. `bc.height` is a border-box height when given.
        let specified_h = match bc.height {
            Some(h) => Some(h.max(0.0)),
            None => style.height.and_then(|l| resolve(l, bc.cb_h, fs, vw, vh)).map(|h| {
                if style.box_sizing == crate::css::BoxSizing::BorderBox {
                    h.max(0.0)
                } else {
                    (h + vpad).max(0.0)
                }
            }),
        };
        let (border_h, content_h, auto_height) = match specified_h {
            Some(bh) => (bh, (bh - vpad).max(0.0), false),
            None => (vpad, 0.0, true),
        };

        let content_x = border_x + border_w[3] + padding[3];
        let content_y = border_y + border_w[0] + padding[0];
        let content_rect = clamp_rect(content_x, content_y, content_w, content_h);
        let border_rect = clamp_rect(border_x, border_y, border_w_total, border_h);

        // Accumulated paint state.
        let parent = &self.boxes[parent_idx];
        let parent_transform = parent.abs_transform;
        let parent_clip = parent.abs_clip;
        let parent_opacity = parent.abs_opacity;
        let parent_pos = parent.pos_ancestor;
        let initial_rect = clamp_rect(border_x, border_y, border_w_total, border_h.max(1.0));
        let origin = transform_origin(style, initial_rect, (self.vw, self.vh));
        let local = local_transform_for(style, border_w_total, border_h.max(1.0), origin, (self.vw, self.vh));
        let abs_transform = parent_transform.pre_concat(local);
        let abs_opacity = parent_opacity * style.opacity.clamp(0.0, 1.0);
        let idx = self.push_box(BoxLayout {
            node,
            style_node: node,
            is_text: false,
            border: border_rect,
            content: content_rect,
            border_w,
            text: None,
            replaced: None,
            children: Vec::new(),
            pending_abs: Vec::new(),
            abs_transform,
            abs_clip: parent_clip,
            abs_opacity,
            pos_ancestor: if style.position != Position::Static { Some(self.boxes.len()) } else { parent_pos },
            transform_origin: origin,
        });
        // `push_box` appends at the index captured before the push, which is
        // also where a positioned box becomes its own containing block.
        self.boxes[idx].pos_ancestor = if style.position != Position::Static { Some(idx) } else { parent_pos };

        // Lay out children.
        let dom_children = self.ctx.dom.nodes[node].children.clone();
        let content_height = self.layout_children(idx, &dom_children, content_rect, if auto_height { None } else { Some(content_h) });

        let mut final_border_h = border_h;
        if auto_height {
            let mut final_content_h = content_height;
            final_border_h = content_height + vpad;
            if let Some(mh) = style.max_height.and_then(|l| resolve(l, bc.cb_h, fs, vw, vh)) {
                let limit = if style.box_sizing == crate::css::BoxSizing::BorderBox { mh } else { mh + vpad };
                final_border_h = final_border_h.min(limit.max(0.0));
                final_content_h = (final_border_h - vpad).max(0.0);
            }
            if let Some(mh) = style.min_height.and_then(|l| resolve(l, bc.cb_h, fs, vw, vh)) {
                let limit = if style.box_sizing == crate::css::BoxSizing::BorderBox { mh } else { mh + vpad };
                final_border_h = final_border_h.max(limit.max(0.0));
                final_content_h = (final_border_h - vpad).max(0.0);
            }
            self.boxes[idx].content = clamp_rect(content_x, content_y, content_w, final_content_h);
            self.boxes[idx].border = clamp_rect(border_x, border_y, border_w_total, final_border_h);
        }

        // A transform origin given in percentages depends on the final height,
        // which is only known now for auto-height boxes. Re-derive the local
        // transform around the final origin and correct this box and its
        // descendants when the origin moved.
        if auto_height && !style.transform.ops.is_empty() {
            let final_rect = clamp_rect(border_x, border_y, border_w_total, final_border_h.max(1.0));
            let final_origin = transform_origin(style, final_rect, (self.vw, self.vh));
            if final_origin != origin {
                let final_local = local_transform_for(
                    style,
                    border_w_total,
                    final_border_h.max(1.0),
                    final_origin,
                    (self.vw, self.vh),
                );
                if let Some(inverse) = local.invert() {
                    let delta = final_local.pre_concat(inverse);
                    self.apply_transform(idx, delta);
                    self.boxes[idx].transform_origin = final_origin;
                }
            }
        }

        // Relative positioning offsets the finished box and its children.
        if style.position == Position::Relative {
            let (dx, dy) = self.relative_offset(style, cb, bc.cb_h);
            if dx != 0.0 || dy != 0.0 {
                self.offset_box(idx, dx, dy);
            }
        }
        // Overflow hidden clips children (to the padding box).
        if style.overflow == Overflow::Hidden {
            let (bl, bt, bw_total, bh_total) = {
                let b = &self.boxes[idx];
                (b.border.left(), b.border.top(), b.border.width(), b.border.height())
            };
            let clip = clamp_rect(
                bl + border_w[3],
                bt + border_w[0],
                (bw_total - border_w[1] - border_w[3]).max(0.0),
                (bh_total - border_w[0] - border_w[2]).max(0.0),
            );
            self.apply_clip(idx, Some(clip));
        }
        idx
    }

    /// Pre-concatenates `delta` into the transform of `idx` and its subtree.
    fn apply_transform(&mut self, idx: usize, delta: Transform) {
        let mut stack = vec![idx];
        while let Some(cur) = stack.pop() {
            let b = &mut self.boxes[cur];
            b.abs_transform = delta.pre_concat(b.abs_transform);
            stack.extend(b.children.iter().copied());
        }
    }

    fn relative_offset(&self, style: &ComputedStyle, cb: Rect, cb_h: Option<f32>) -> (f32, f32) {
        let fs = style.font_size;
        let left = style.offsets[0].and_then(|l| resolve(l, Some(cb.width()), fs, self.vw, self.vh));
        let top = style.offsets[1].and_then(|l| resolve(l, cb_h, fs, self.vw, self.vh));
        let right = style.offsets[2].and_then(|l| resolve(l, Some(cb.width()), fs, self.vw, self.vh));
        let bottom = style.offsets[3].and_then(|l| resolve(l, cb_h, fs, self.vw, self.vh));
        let dx = left.or(right.map(|v| -v)).unwrap_or(0.0);
        let dy = top.or(bottom.map(|v| -v)).unwrap_or(0.0);
        (dx, dy)
    }

    fn offset_box(&mut self, idx: usize, dx: f32, dy: f32) {
        let delta = Transform::from_translate(dx, dy);
        let b = &mut self.boxes[idx];
        b.border = clamp_rect(b.border.left() + dx, b.border.top() + dy, b.border.width(), b.border.height());
        b.content = clamp_rect(b.content.left() + dx, b.content.top() + dy, b.content.width(), b.content.height());
        b.transform_origin = (b.transform_origin.0 + dx, b.transform_origin.1 + dy);
        b.abs_transform = delta.pre_concat(b.abs_transform);
        if let Some(clip) = b.abs_clip {
            b.abs_clip = Some(clamp_rect(clip.left() + dx, clip.top() + dy, clip.width(), clip.height()));
        }
        let children = b.children.clone();
        for child in children {
            self.offset_box(child, dx, dy);
        }
    }

    /// Intersects `extra` clip into this box and all of its descendants.
    fn apply_clip(&mut self, idx: usize, extra: Option<Rect>) {
        let new_clip = match (self.boxes[idx].abs_clip, extra) {
            (a, None) => a,
            (None, Some(b)) => Some(b),
            (Some(a), Some(b)) => intersect_opt(Some(a), b),
        };
        self.boxes[idx].abs_clip = new_clip;
        let children = self.boxes[idx].children.clone();
        for child in children {
            self.apply_clip(child, extra);
        }
    }

    fn layout_replaced(&mut self, node: NodeId, style: &ComputedStyle, kind: ReplacedKind, bc: &BoxConstraints, parent_idx: usize) -> usize {
        let fs = style.font_size;
        let vw = self.vw;
        let vh = self.vh;
        let cb = bc.cb;
        let margin = match bc.margin {
            Some(m) => m,
            None => [
                resolve(style.margin[0], Some(cb.width()), fs, vw, vh).unwrap_or(0.0),
                resolve(style.margin[1], Some(cb.width()), fs, vw, vh).unwrap_or(0.0),
                resolve(style.margin[2], Some(cb.width()), fs, vw, vh).unwrap_or(0.0),
                resolve(style.margin[3], Some(cb.width()), fs, vw, vh).unwrap_or(0.0),
            ],
        };
        let padding = [
            resolve(style.padding[0], Some(cb.width()), fs, vw, vh).unwrap_or(0.0).max(0.0),
            resolve(style.padding[1], Some(cb.width()), fs, vw, vh).unwrap_or(0.0).max(0.0),
            resolve(style.padding[2], Some(cb.width()), fs, vw, vh).unwrap_or(0.0).max(0.0),
            resolve(style.padding[3], Some(cb.width()), fs, vw, vh).unwrap_or(0.0).max(0.0),
        ];
        let border_w = [
            if style.border_visible[0] { style.border_width[0] } else { 0.0 },
            if style.border_visible[1] { style.border_width[1] } else { 0.0 },
            if style.border_visible[2] { style.border_width[2] } else { 0.0 },
            if style.border_visible[3] { style.border_width[3] } else { 0.0 },
        ];
        let avail_w = (cb.width() - margin[1] - margin[3]).max(0.0);
        let (mut w, mut h) = if let Some(fw) = bc.width {
            let hs = bc.height.or_else(|| {
                style.height.and_then(|l| resolve(l, bc.cb_h, fs, vw, vh)).map(|hv| {
                    if style.box_sizing == crate::css::BoxSizing::BorderBox {
                        hv
                    } else {
                        hv + padding[0] + padding[2] + border_w[0] + border_w[2]
                    }
                })
            });
            let hh = match hs {
                Some(hv) => hv,
                None => {
                    let (iw, ih) = match kind {
                        ReplacedKind::Canvas => self.canvas_intrinsic(node),
                        ReplacedKind::Video => self.video_intrinsic(node),
                        ReplacedKind::Image => self.image_intrinsic(node),
                    };
                    let inner_w = (fw - padding[1] - padding[3] - border_w[1] - border_w[3]).max(0.0);
                    let scaled = if iw > 0.0 { inner_w * ih / iw } else { ih };
                    scaled + padding[0] + padding[2] + border_w[0] + border_w[2]
                }
            };
            (fw, hh)
        } else {
            self.replaced_size(node, style, avail_w, bc.cb_h)
        };
        if let Some(fh) = bc.height {
            h = fh;
        }
        // min/max constraints
        let extra_w = padding[1] + padding[3] + border_w[1] + border_w[3];
        let extra_h = padding[0] + padding[2] + border_w[0] + border_w[2];
        let border_box = style.box_sizing == crate::css::BoxSizing::BorderBox;
        if let Some(mw) = style.max_width.and_then(|l| resolve(l, Some(cb.width()), fs, vw, vh)) {
            let lim = if border_box { mw } else { mw + extra_w };
            w = w.min(lim.max(0.0));
        }
        if let Some(mw) = style.min_width.and_then(|l| resolve(l, Some(cb.width()), fs, vw, vh)) {
            let lim = if border_box { mw } else { mw + extra_w };
            w = w.max(lim.max(0.0));
        }
        if let Some(mh) = style.max_height.and_then(|l| resolve(l, bc.cb_h, fs, vw, vh)) {
            let lim = if border_box { mh } else { mh + extra_h };
            h = h.min(lim.max(0.0));
        }
        if let Some(mh) = style.min_height.and_then(|l| resolve(l, bc.cb_h, fs, vw, vh)) {
            let lim = if border_box { mh } else { mh + extra_h };
            h = h.max(lim.max(0.0));
        }
        // Auto horizontal margins center a sized replaced element.
        let mut margin = margin;
        if bc.pos.is_none() && bc.margin.is_none() && bc.width.is_none() && style.width.is_some() {
            let auto_l = style.margin[3].is_auto();
            let auto_r = style.margin[1].is_auto();
            if auto_l || auto_r {
                let remaining = (cb.width() - margin[1] - margin[3] - w).max(0.0);
                match (auto_l, auto_r) {
                    (true, true) => {
                        margin[3] = remaining / 2.0;
                        margin[1] = remaining / 2.0;
                    }
                    (true, false) => margin[3] = remaining,
                    (false, true) => margin[1] = remaining,
                    _ => {}
                }
            }
        }
        let (border_x, border_y) = match bc.pos {
            Some((x, y)) => (x, y),
            None => (cb.left() + margin[3], cb.top() + margin[0]),
        };
        let content_x = border_x + border_w[3] + padding[3];
        let content_y = border_y + border_w[0] + padding[0];
        let content_w = (w - padding[1] - padding[3] - border_w[1] - border_w[3]).max(0.0);
        let content_h = (h - padding[0] - padding[2] - border_w[0] - border_w[2]).max(0.0);
        let border_rect = clamp_rect(border_x, border_y, w, h);
        let content_rect = clamp_rect(content_x, content_y, content_w, content_h);
        let parent = &self.boxes[parent_idx];
        let parent_transform = parent.abs_transform;
        let parent_clip = parent.abs_clip;
        let parent_opacity = parent.abs_opacity;
        let parent_pos = parent.pos_ancestor;
        let origin_point = transform_origin(style, border_rect, (self.vw, self.vh));
        let local = local_transform_for(style, w, h.max(1.0), origin_point, (self.vw, self.vh));
        let abs_transform = parent_transform.pre_concat(local);
        let abs_opacity = parent_opacity * style.opacity.clamp(0.0, 1.0);
        let idx = self.push_box(BoxLayout {
            node,
            style_node: node,
            is_text: false,
            border: border_rect,
            content: content_rect,
            border_w,
            text: None,
            replaced: Some(kind),
            children: Vec::new(),
            pending_abs: Vec::new(),
            abs_transform,
            abs_clip: parent_clip,
            abs_opacity,
            pos_ancestor: if style.position != Position::Static { Some(self.boxes.len()) } else { parent_pos },
            transform_origin: origin_point,
        });
        self.boxes[idx].pos_ancestor = if style.position != Position::Static { Some(idx) } else { parent_pos };
        if style.overflow == Overflow::Hidden {
            self.apply_clip(idx, Some(border_rect));
        }
        idx
    }

    /// Lays out the children of a block or flex container. Returns the total
    /// content height used.
    fn layout_children(&mut self, parent_idx: usize, children: &[NodeId], content: Rect, cb_h: Option<f32>) -> f32 {
        let parent_node = self.boxes[parent_idx].node;
        let parent_style = self.style(parent_node).clone();
        if parent_style.display == Display::Flex {
            return self.layout_flex(parent_idx, children, content, cb_h, &parent_style);
        }
        if matches!(parent_style.display, Display::Grid | Display::InlineGrid) {
            return self.layout_grid(parent_idx, children, content, cb_h, &parent_style);
        }
        let mut cursor_y = content.top();
        let mut inline: Vec<InlinePiece> = Vec::new();
        for &child in children {
            match &self.ctx.dom.nodes[child].kind {
                NodeKind::Text(text) => {
                    self.collect_words(text, parent_node, &parent_style, content.width(), &mut inline);
                }
                NodeKind::Element { .. } => {
                    let child_style = self.style(child).clone();
                    if child_style.display == Display::None {
                        continue;
                    }
                    if matches!(child_style.position, Position::Absolute | Position::Fixed) {
                        let anc = if child_style.position == Position::Fixed {
                            0
                        } else {
                            self.boxes[parent_idx].pos_ancestor.unwrap_or(0)
                        };
                        self.boxes[anc].pending_abs.push(child);
                        continue;
                    }
                    if matches!(child_style.display, Display::Block | Display::Flex | Display::Grid | Display::InlineGrid) {
                        self.flush_inline(parent_idx, std::mem::take(&mut inline), content, &parent_style, &mut cursor_y, cb_h);
                        let bc = BoxConstraints::flow(
                            clamp_rect(content.left(), cursor_y, content.width(), 0.0),
                            cb_h,
                        );
                        let idx = self.layout_box(child, &bc, parent_idx, None);
                        if idx != usize::MAX {
                            self.boxes[parent_idx].children.push(idx);
                            let b = &self.boxes[idx];
                            let m_top = resolve(child_style.margin[0], Some(content.width()), child_style.font_size, self.vw, self.vh).unwrap_or(0.0);
                            let m_bottom = resolve(child_style.margin[2], Some(content.width()), child_style.font_size, self.vw, self.vh).unwrap_or(0.0);
                            cursor_y = b.border.bottom() + m_bottom;
                            let _ = m_top;
                        }
                    } else {
                        self.collect_inline_element(child, content.width(), cb_h, &mut inline);
                    }
                }
                NodeKind::Document => {}
            }
        }
        self.flush_inline(parent_idx, inline, content, &parent_style, &mut cursor_y, cb_h);
        (cursor_y - content.top()).max(0.0)
    }

    fn collect_words(&self, text: &str, style_node: NodeId, style: &ComputedStyle, _avail: f32, out: &mut Vec<InlinePiece>) {
        let spec = text_spec(style);
        let (ascent, descent, _) = fonts::line_metrics(&spec);
        let space = fonts::measure(" ", &spec);
        let transformed = transform_text(text, style);
        if style.white_space == WhiteSpace::Pre {
            let mut lines = transformed.split('\n').peekable();
            while let Some(line) = lines.next() {
                let line = line.strip_suffix('\r').unwrap_or(line);
                if !line.is_empty() {
                    out.push(InlinePiece::Word {
                        text: line.to_string(),
                        style_node,
                        width: fonts::measure(line, &spec),
                        ascent,
                        descent,
                    });
                }
                if lines.peek().is_some() {
                    out.push(InlinePiece::ForcedBreak);
                }
            }
            return;
        }
        let mut current = String::new();
        let flush = |current: &mut String, out: &mut Vec<InlinePiece>| {
            if !current.is_empty() {
                let word = std::mem::take(current);
                let width = fonts::measure(&word, &spec);
                out.push(InlinePiece::Word { text: word, style_node, width, ascent, descent });
            }
        };
        for ch in transformed.chars() {
            if ch.is_whitespace() {
                // Collapsible white space: newlines, tabs and spaces only
                // separate words; they never force a line break. The space
                // becomes an explicit piece so that adjacent inline elements
                // without whitespace between them (`<b>A</b><i>B</i>`) are not
                // separated by a space.
                flush(&mut current, out);
                if matches!(
                    out.last(),
                    Some(InlinePiece::Word { .. }) | Some(InlinePiece::InlineBox { .. })
                ) {
                    out.push(InlinePiece::Space { width: space, style_node });
                }
            } else {
                current.push(ch);
            }
        }
        flush(&mut current, out);
    }

    fn collect_inline_element(&mut self, node: NodeId, avail_w: f32, cb_h: Option<f32>, out: &mut Vec<InlinePiece>) {
        let style = self.style(node).clone();
        if style.display == Display::None {
            return;
        }
        if let Some(kind) = self.is_replaced(node) {
            let (w, h) = self.replaced_size(node, &style, avail_w, cb_h);
            out.push(InlinePiece::InlineBox { node, width: w, height: h });
            let _ = kind;
            return;
        }
        // Inline elements that carry their own box decoration (background,
        // border, padding) are laid out as inline-block boxes so the
        // decoration is painted instead of being silently dropped. Plain inline
        // elements (`<b>`, `<span>` with only text styles) stay inline runs.
        let fs = style.font_size;
        let has_padding = (0..4).any(|i| {
            resolve(style.padding[i], Some(avail_w), fs, self.vw, self.vh).unwrap_or(0.0) > 0.01
        });
        let has_border = style.border_visible.iter().any(|v| *v);
        let decorated = style.display == Display::InlineBlock
            || has_padding
            || has_border
            || style.background_color.is_visible()
            || style.background_image.is_some();
        if decorated {
            let bc = BoxConstraints {
                cb: clamp_rect(0.0, 0.0, avail_w, 0.0),
                cb_h,
                pos: None,
                width: None,
                height: None,
                margin: Some([0.0; 4]),
            };
            // Estimate the shrink-to-fit size without committing a box.
            let (w, h) = self.estimate_inline_block(node, &style, &bc, avail_w);
            out.push(InlinePiece::InlineBox { node, width: w, height: h });
            return;
        }
        if matches!(style.position, Position::Absolute | Position::Fixed) {
            // Absolute inline elements are not supported in inline flow; treat
            // them as inline-block boxes in place.
        }
        let children = self.ctx.dom.nodes[node].children.clone();
        for child in children {
            match &self.ctx.dom.nodes[child].kind {
                NodeKind::Text(text) => self.collect_words(text, node, &style, avail_w, out),
                NodeKind::Element { .. } => self.collect_inline_element(child, avail_w, cb_h, out),
                NodeKind::Document => {}
            }
        }
    }

    fn estimate_inline_block(&self, node: NodeId, style: &ComputedStyle, bc: &BoxConstraints, avail_w: f32) -> (f32, f32) {
        let fs = style.font_size;
        let vw = self.vw;
        let vh = self.vh;
        let padding = [
            resolve(style.padding[0], Some(avail_w), fs, vw, vh).unwrap_or(0.0),
            resolve(style.padding[1], Some(avail_w), fs, vw, vh).unwrap_or(0.0),
            resolve(style.padding[2], Some(avail_w), fs, vw, vh).unwrap_or(0.0),
            resolve(style.padding[3], Some(avail_w), fs, vw, vh).unwrap_or(0.0),
        ];
        let border_w = [
            if style.border_visible[0] { style.border_width[0] } else { 0.0 },
            if style.border_visible[1] { style.border_width[1] } else { 0.0 },
            if style.border_visible[2] { style.border_width[2] } else { 0.0 },
            if style.border_visible[3] { style.border_width[3] } else { 0.0 },
        ];
        let hpad = padding[1] + padding[3] + border_w[1] + border_w[3];
        let vpad = padding[0] + padding[2] + border_w[0] + border_w[2];
        let spec = text_spec(style);
        let text_width = self.ctx.dom.text_content(node);
        let collapsed = text_width.split_whitespace().collect::<Vec<_>>().join(" ");
        let intrinsic_w = fonts::measure(&collapsed, &spec) + hpad;
        let w = match style.width.and_then(|l| resolve(l, Some(bc.cb.width()), fs, vw, vh)) {
            Some(w) if style.box_sizing == crate::css::BoxSizing::BorderBox => w,
            Some(w) => w + hpad,
            None => intrinsic_w.min(avail_w.max(1.0)).max(hpad),
        };
        let inner_w = (w - hpad).max(0.0);
        let natural_line = line_height_px(style);
        let lines = if inner_w > 0.0 && intrinsic_w > hpad {
            wrapped_line_count(&collapsed, &spec, inner_w) as f32
        } else {
            1.0
        };
        let intrinsic_h = lines * natural_line + vpad;
        let h = match style.height.and_then(|l| resolve(l, bc.cb_h, fs, vw, vh)) {
            Some(h) if style.box_sizing == crate::css::BoxSizing::BorderBox => h,
            Some(h) => h + vpad,
            None => intrinsic_h,
        };
        (w.max(hpad), h.max(vpad))
    }

    #[allow(clippy::too_many_arguments)]
    fn flush_inline(
        &mut self,
        parent_idx: usize,
        pieces: Vec<InlinePiece>,
        content: Rect,
        container_style: &ComputedStyle,
        cursor_y: &mut f32,
        cb_h: Option<f32>,
    ) {
        if pieces.is_empty() {
            return;
        }
        let wrap = container_style.white_space == WhiteSpace::Normal;
        let max_w = content.width().max(1.0);
        // Break pieces into lines. A Space piece becomes a real separator only
        // when the next piece stays on the same line.
        let space_width = |idx: usize| -> f32 {
            match &pieces[idx] {
                InlinePiece::Space { width, .. } => *width,
                _ => 0.0,
            }
        };
        let mut lines: Vec<Vec<usize>> = vec![Vec::new()];
        let mut line_w = 0.0f32;
        let mut pending_space: Option<usize> = None;
        for (i, piece) in pieces.iter().enumerate() {
            match piece {
                InlinePiece::ForcedBreak => {
                    pending_space = None;
                    if !lines.last().map(|l| l.is_empty()).unwrap_or(true) {
                        lines.push(Vec::new());
                        line_w = 0.0;
                    }
                }
                InlinePiece::Space { .. } => {
                    if !lines.last().map(|l| l.is_empty()).unwrap_or(true) {
                        pending_space = Some(i);
                    }
                }
                InlinePiece::Word { width, .. } | InlinePiece::InlineBox { width, .. } => {
                    let sep = pending_space.map(space_width).unwrap_or(0.0);
                    if wrap
                        && !lines.last().map(|l| l.is_empty()).unwrap_or(true)
                        && line_w + sep + *width > max_w + 0.5
                    {
                        lines.push(Vec::new());
                        line_w = 0.0;
                        pending_space = None;
                    } else if let Some(si) = pending_space.take() {
                        lines.last_mut().unwrap().push(si);
                        line_w += sep;
                    }
                    lines.last_mut().unwrap().push(i);
                    line_w += *width;
                }
            }
        }
        let align = container_style.text_align;
        let base_line_h = line_height_px(container_style).max(1.0);
        for line in lines {
            if line.is_empty() {
                *cursor_y += base_line_h;
                continue;
            }
            let mut total_w = 0.0f32;
            let mut natural_h = 0.0f32;
            for &pi in &line {
                match &pieces[pi] {
                    InlinePiece::Word { width, ascent, descent, .. } => {
                        total_w += *width;
                        natural_h = natural_h.max(ascent + descent);
                    }
                    InlinePiece::Space { width, .. } => {
                        total_w += *width;
                    }
                    InlinePiece::InlineBox { width, height, .. } => {
                        total_w += *width;
                        natural_h = natural_h.max(*height);
                    }
                    InlinePiece::ForcedBreak => {}
                }
            }
            let natural_h = if natural_h > 0.0 { natural_h } else { base_line_h };
            let line_h = match container_style.line_height {
                Some(m) => (m * container_style.font_size).max(natural_h),
                None => natural_h,
            };
            let line_top = *cursor_y;
            let mut x = content.left()
                + match align {
                    TextAlign::Left => 0.0,
                    TextAlign::Center => ((max_w - total_w) / 2.0).max(0.0),
                    TextAlign::Right => (max_w - total_w).max(0.0),
                };
            // Build the text runs for this line as words are placed. Inline
            // boxes are laid out immediately at their final position.
            let mut text = String::new();
            let mut runs: Vec<TextRun> = Vec::new();
            let mut current_run: Option<usize> = None;
            for &pi in &line {
                match &pieces[pi] {
                    InlinePiece::Space { width, style_node } => {
                        // Merge the space into the current run when the style is
                        // continuous; otherwise advance the pen by the space.
                        match current_run {
                            Some(ri) if runs[ri].style_node == *style_node => {
                                text.push(' ');
                                runs[ri].len += 1;
                            }
                            _ => x += *width,
                        }
                    }
                    InlinePiece::Word { text: word, style_node, width, .. } => {
                        let style = self.style(*style_node);
                        let spec = text_spec(style);
                        let (ascent, descent, _) = fonts::line_metrics(&spec);
                        let baseline = line_top + (line_h - (ascent + descent)) / 2.0 + ascent;
                        let join = current_run
                            .map(|ri| runs[ri].style_node == *style_node)
                            .unwrap_or(false);
                        if join {
                            if let Some(ri) = current_run {
                                text.push_str(word);
                                runs[ri].len += word.len();
                            }
                        } else {
                            let start = text.len();
                            text.push_str(word);
                            runs.push(TextRun { start, len: word.len(), x, baseline, style_node: *style_node });
                            current_run = Some(runs.len() - 1);
                        }
                        x += *width;
                    }
                    InlinePiece::InlineBox { node, width, height, .. } => {
                        let y = line_top + (line_h - height).max(0.0);
                        let bc = BoxConstraints {
                            cb: clamp_rect(0.0, 0.0, content.width(), 0.0),
                            cb_h,
                            pos: Some((x, y)),
                            width: Some(*width),
                            height: None,
                            margin: Some([0.0; 4]),
                        };
                        let child_idx = self.layout_box(*node, &bc, parent_idx, None);
                        if child_idx != usize::MAX {
                            self.boxes[parent_idx].children.push(child_idx);
                        }
                        x += *width;
                        current_run = None;
                    }
                    InlinePiece::ForcedBreak => {}
                }
            }
            if !runs.is_empty() {
                let parent = &self.boxes[parent_idx];
                let style_node = parent.style_node;
                let abs_transform = parent.abs_transform;
                let abs_clip = parent.abs_clip;
                let abs_opacity = parent.abs_opacity;
                let idx = self.boxes.len();
                self.boxes.push(BoxLayout {
                    node: parent.node,
                    style_node,
                    is_text: true,
                    border: clamp_rect(0.0, 0.0, 0.0, 0.0),
                    content: clamp_rect(0.0, 0.0, 0.0, 0.0),
                    border_w: [0.0; 4],
                    text: Some(TextBox { text, runs }),
                    replaced: None,
                    children: Vec::new(),
                    pending_abs: Vec::new(),
                    abs_transform,
                    abs_clip,
                    abs_opacity,
                    pos_ancestor: None,
                    transform_origin: (0.0, 0.0),
                });
                self.boxes[parent_idx].children.push(idx);
            }
            *cursor_y = line_top + line_h;
        }
    }

    fn layout_flex(&mut self, parent_idx: usize, children: &[NodeId], content: Rect, cb_h: Option<f32>, style: &ComputedStyle) -> f32 {
        let is_row = style.flex_direction == FlexDirection::Row;
        let gap = style.gap;
        let mut items: Vec<(NodeId, ComputedStyle)> = Vec::new();
        for &child in children {
            match &self.ctx.dom.nodes[child].kind {
                NodeKind::Element { .. } => {
                    let st = self.style(child).clone();
                    if st.display == Display::None {
                        continue;
                    }
                    if matches!(st.position, Position::Absolute | Position::Fixed) {
                        let anc = if st.position == Position::Fixed { 0 } else { self.boxes[parent_idx].pos_ancestor.unwrap_or(0) };
                        self.boxes[anc].pending_abs.push(child);
                        continue;
                    }
                    items.push((child, st));
                }
                NodeKind::Text(text)
                    if !text.trim().is_empty() => {
                        // Wrap loose text in an anonymous item handled as a block.
                        items.push((child, style.clone()));
                    }
                _ => {}
            }
        }
        if items.is_empty() {
            return 0.0;
        }
        let n = items.len();
        let total_gap = gap * (n.saturating_sub(1)) as f32;
        let main_size = if is_row { content.width() } else { cb_h.unwrap_or(0.0) };
        // Measure each item's base main size.
        let mut base: Vec<f32> = Vec::with_capacity(n);
        let mut grow: Vec<f32> = Vec::with_capacity(n);
        for (node, st) in &items {
            let fs = st.font_size;
            let base_size = if is_row {
                let spec = st.width.or(st.flex_basis).and_then(|l| resolve(l, Some(content.width()), fs, self.vw, self.vh));
                let hpad = {
                    let p = |i: usize| resolve(st.padding[i], Some(content.width()), fs, self.vw, self.vh).unwrap_or(0.0);
                    let b = |i: usize| if st.border_visible[i] { st.border_width[i] } else { 0.0 };
                    p(1) + p(3) + b(1) + b(3)
                };
                match spec {
                    Some(w) => {
                        if st.box_sizing == crate::css::BoxSizing::BorderBox {
                            w
                        } else {
                            w + hpad
                        }
                    }
                    None => {
                        if self.is_replaced(*node).is_some() {
                            self.replaced_size(*node, st, content.width(), cb_h).0
                        } else {
                            // Shrink-to-fit estimate from text content.
                            let text = self.ctx.dom.text_content(*node);
                            let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
                            fonts::measure(&collapsed, &text_spec(st)) + hpad
                        }
                    }
                }
            } else {
                let spec = st.height.or(st.flex_basis).and_then(|l| resolve(l, cb_h, fs, self.vw, self.vh));
                let vpad = {
                    let p = |i: usize| resolve(st.padding[i], Some(content.width()), fs, self.vw, self.vh).unwrap_or(0.0);
                    let b = |i: usize| if st.border_visible[i] { st.border_width[i] } else { 0.0 };
                    p(0) + p(2) + b(0) + b(2)
                };
                match spec {
                    Some(h) => {
                        if st.box_sizing == crate::css::BoxSizing::BorderBox {
                            h
                        } else {
                            h + vpad
                        }
                    }
                    None => {
                        if self.is_replaced(*node).is_some() {
                            self.replaced_size(*node, st, content.width(), cb_h).1
                        } else {
                            let lines = self.ctx.dom.text_content(*node).split('\n').count().max(1) as f32;
                            lines * line_height_px(st) + vpad
                        }
                    }
                }
            };
            base.push(base_size.max(0.0));
            grow.push(st.flex_grow.max(0.0));
        }
        let shrink: Vec<f32> = items.iter().map(|(_, st)| st.flex_shrink.max(0.0)).collect();
        let used: f32 = base.iter().sum::<f32>() + total_gap;
        // Rows always have a definite main size (the content width). Columns
        // only have one when the container has a definite height.
        let free = if is_row || cb_h.is_some() { main_size - used } else { 0.0 };
        if free > 0.0 {
            let total_grow: f32 = grow.iter().sum();
            if total_grow > 0.0 {
                for i in 0..n {
                    base[i] += free * (grow[i] / total_grow);
                }
            }
        } else if free < 0.0 {
            // Shrink proportionally to flex-shrink * base size.
            let weighted: f32 = (0..n).map(|i| shrink[i] * base[i]).sum();
            if weighted > 0.0 {
                for i in 0..n {
                    base[i] = (base[i] + free * (shrink[i] * base[i]) / weighted).max(0.0);
                }
            }
        }
        // Compute cross size for non-stretch items and container height.
        let mut cross_heights: Vec<Option<f32>> = Vec::with_capacity(n);
        for (_node, st) in &items {
            let spec = if is_row {
                st.height.and_then(|l| resolve(l, cb_h, st.font_size, self.vw, self.vh))
            } else {
                st.width.and_then(|l| resolve(l, Some(content.width()), st.font_size, self.vw, self.vh))
            };
            let hpad_or_vpad = if is_row {
                let p = |i: usize| resolve(st.padding[i], Some(content.width()), st.font_size, self.vw, self.vh).unwrap_or(0.0);
                let b = |i: usize| if st.border_visible[i] { st.border_width[i] } else { 0.0 };
                p(0) + p(2) + b(0) + b(2)
            } else {
                let p = |i: usize| resolve(st.padding[i], Some(content.width()), st.font_size, self.vw, self.vh).unwrap_or(0.0);
                let b = |i: usize| if st.border_visible[i] { st.border_width[i] } else { 0.0 };
                p(1) + p(3) + b(1) + b(3)
            };
            let v = spec.map(|s| {
                if st.box_sizing == crate::css::BoxSizing::BorderBox {
                    s
                } else {
                    s + hpad_or_vpad
                }
            });
            cross_heights.push(v);
        }
        // Determine the flex line's cross size.
        let cross_size = if is_row {
            let max_item = cross_heights.iter().enumerate().map(|(i, h)| match h {
                // (cross height for a row item)
                Some(v) => *v,
                None => {
                    let st = &items[i].1;
                    if self.is_replaced(items[i].0).is_some() {
                        self.replaced_size(items[i].0, st, base[i], cb_h).1
                    } else {
                        let lines = self.ctx.dom.text_content(items[i].0).split('\n').count().max(1) as f32;
                        lines * line_height_px(st) + 0.0
                    }
                }
            }).fold(0.0f32, f32::max);
            cb_h.unwrap_or(max_item)
        } else {
            0.0
        };
        // Main axis placement with justify-content.
        let total_main = base.iter().sum::<f32>() + total_gap;
        let inner_main = if is_row { content.width() } else { cb_h.unwrap_or(total_main) };
        let leftover = (inner_main - total_main).max(0.0);
        let (start, extra_gap) = match style.justify {
            Justify::Start => (0.0, 0.0),
            Justify::Center => (leftover / 2.0, 0.0),
            Justify::End => (leftover, 0.0),
            Justify::SpaceBetween => {
                if n > 1 {
                    (0.0, leftover / (n - 1) as f32)
                } else {
                    (0.0, 0.0)
                }
            }
            Justify::SpaceAround => (leftover / (2 * n) as f32, leftover / n as f32),
            Justify::SpaceEvenly => {
                let g = leftover / (n + 1) as f32;
                (g, g)
            }
        };
        let mut cursor = start;
        let row_cross = if is_row {
            cb_h.unwrap_or(cross_size)
        } else {
            content.height().max(0.0)
        };
        for (i, (node, st)) in items.iter().enumerate() {
            let main = base[i];
            let cross = cross_heights[i];
            let (x, y, w, h) = if is_row {
                let item_h = match cross {
                    Some(v) => Some(v),
                    None => {
                        if st.align_self_or(style.align_items) == AlignItems::Stretch && cb_h.is_some() {
                            Some(row_cross)
                        } else {
                            None
                        }
                    }
                };
                let y = match st.align_self_or(style.align_items) {
                    AlignItems::Start => content.top(),
                    AlignItems::Center => content.top() + ((row_cross - item_h.unwrap_or(0.0)) / 2.0).max(0.0),
                    AlignItems::End => content.top() + (row_cross - item_h.unwrap_or(0.0)).max(0.0),
                    AlignItems::Stretch => content.top(),
                };
                (content.left() + cursor, y, main, item_h.unwrap_or(0.0))
            } else {
                // Column: align each item on the cross (horizontal) axis.
                let align = st.align_self_or(style.align_items);
                let p = |i: usize| resolve(st.padding[i], Some(content.width()), st.font_size, self.vw, self.vh).unwrap_or(0.0);
                let b = |i: usize| if st.border_visible[i] { st.border_width[i] } else { 0.0 };
                let hpad = p(1) + p(3) + b(1) + b(3);
                let explicit = st.width.and_then(|l| resolve(l, Some(content.width()), st.font_size, self.vw, self.vh));
                let item_w = match explicit {
                    Some(w) => {
                        if st.box_sizing == crate::css::BoxSizing::BorderBox {
                            w.max(0.0)
                        } else {
                            (w + hpad).max(0.0)
                        }
                    }
                    None if align == AlignItems::Stretch => content.width(),
                    None => {
                        // Shrink-to-fit for non-stretching column items.
                        let natural = if self.is_replaced(*node).is_some() {
                            self.replaced_size(*node, st, content.width(), cb_h).0
                        } else {
                            let text = self.ctx.dom.text_content(*node);
                            let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
                            fonts::measure(&collapsed, &text_spec(st)) + hpad
                        };
                        natural.clamp(hpad, content.width().max(hpad))
                    }
                };
                let x = match align {
                    AlignItems::Center => content.left() + ((content.width() - item_w) / 2.0).max(0.0),
                    AlignItems::End => content.left() + (content.width() - item_w).max(0.0),
                    _ => content.left(),
                };
                (x, content.top() + cursor, item_w, main)
            };
            let bc = BoxConstraints {
                cb: clamp_rect(content.left(), content.top(), content.width(), 0.0),
                cb_h,
                pos: Some((x, y)),
                width: Some(w),
                height: if !is_row || cross.is_some() { Some(h) } else { cross },
                margin: Some([0.0; 4]),
            };
            let idx = match &self.ctx.dom.nodes[*node].kind {
                NodeKind::Text(_) => {
                    // Render loose flex text as a simple block-like text box.
                    let mut cursor_y = y;
                    let mut pieces = Vec::new();
                    if let NodeKind::Text(t) = &self.ctx.dom.nodes[*node].kind {
                        self.collect_words(t, parent_idx, st, w, &mut pieces);
                    }
                    let box_content = clamp_rect(x, y, w, h.max(0.0));
                    let mut inner_style = st.clone();
                    inner_style.text_align = style.text_align;
                    self.flush_inline(parent_idx, pieces, box_content, &inner_style, &mut cursor_y, cb_h);
                    let _ = cursor_y;
                    usize::MAX
                }
                _ => self.layout_box(*node, &bc, parent_idx, None),
            };
            if idx != usize::MAX {
                self.boxes[parent_idx].children.push(idx);
            }
            cursor += main + gap + extra_gap;
        }
        // Both row and column layouts report the lowest child edge, which is
        // also the natural cross-axis height for a wrapped flex line.
        let mut max_bottom = content.top();
        for &c in &self.boxes[parent_idx].children {
            let b = &self.boxes[c];
            if !b.is_text {
                max_bottom = max_bottom.max(b.border.bottom());
            }
        }
        (max_bottom - content.top()).max(0.0)
    }

    /// Horizontal padding + border of a style at `avail` width.
    fn hpad(&self, st: &ComputedStyle, avail: f32) -> f32 {
        let p = |i: usize| resolve(st.padding[i], Some(avail), st.font_size, self.vw, self.vh).unwrap_or(0.0).max(0.0);
        let b = |i: usize| if st.border_visible[i] { st.border_width[i] } else { 0.0 };
        p(1) + p(3) + b(1) + b(3)
    }

    /// Vertical padding + border of a style at `avail` width.
    fn vpad(&self, st: &ComputedStyle, avail: f32) -> f32 {
        let p = |i: usize| resolve(st.padding[i], Some(avail), st.font_size, self.vw, self.vh).unwrap_or(0.0).max(0.0);
        let b = |i: usize| if st.border_visible[i] { st.border_width[i] } else { 0.0 };
        p(0) + p(2) + b(0) + b(2)
    }

    /// Approximate max-content width of an element for `auto` grid tracks.
    fn intrinsic_width(&self, node: NodeId, st: &ComputedStyle, avail: f32, depth: usize) -> f32 {
        let fs = st.font_size;
        let hpad = self.hpad(st, avail);
        if let Some(w) = st.width.and_then(|l| resolve(l, Some(avail), fs, self.vw, self.vh)) {
            return if st.box_sizing == crate::css::BoxSizing::BorderBox {
                w.max(0.0)
            } else {
                (w + hpad).max(0.0)
            };
        }
        if depth > 24 {
            return hpad;
        }
        if self.is_replaced(node).is_some() {
            return self.replaced_size(node, st, avail, None).0;
        }
        let mut inner = 0.0f32;
        match &self.ctx.dom.nodes[node].kind {
            NodeKind::Text(t) => {
                inner = fonts::measure(t.trim(), &text_spec(st));
            }
            NodeKind::Element { .. } => {
                let children = &self.ctx.dom.nodes[node].children;
                for &child in children {
                    match &self.ctx.dom.nodes[child].kind {
                        NodeKind::Text(t) => {
                            inner = inner.max(fonts::measure(t.trim(), &text_spec(st)));
                        }
                        NodeKind::Element { .. } => {
                            let cst = self.style(child);
                            if cst.display == Display::None
                                || matches!(cst.position, Position::Absolute | Position::Fixed)
                            {
                                continue;
                            }
                            inner = inner.max(self.intrinsic_width(child, cst, avail, depth + 1));
                        }
                        _ => {}
                    }
                }
                if inner == 0.0 {
                    let t = self.ctx.dom.text_content(node);
                    inner = fonts::measure(t.trim(), &text_spec(st));
                }
            }
            _ => {}
        }
        (inner + hpad).min(avail.max(hpad))
    }

    fn estimate_text_height(&self, text: &str, st: &ComputedStyle, width: f32) -> f32 {
        let spec = text_spec(st);
        let lh = line_height_px(st);
        let w = width.max(1.0);
        let mut lines = 0.0f32;
        for para in text.split('\n') {
            let para = para.trim();
            if para.is_empty() {
                lines += 1.0;
                continue;
            }
            let tw = fonts::measure(para, &spec);
            lines += (tw / w).ceil().max(1.0);
        }
        lines.max(1.0) * lh
    }

    /// Approximate natural (auto) height of a grid item at `width`.
    fn estimate_grid_item_height(
        &self,
        node: NodeId,
        st: &ComputedStyle,
        is_text: bool,
        width: f32,
        cb_h: Option<f32>,
    ) -> f32 {
        let fs = st.font_size;
        let vpad = self.vpad(st, width);
        if let Some(h) = st.height.and_then(|l| resolve(l, cb_h, fs, self.vw, self.vh)) {
            return if st.box_sizing == crate::css::BoxSizing::BorderBox {
                h.max(0.0)
            } else {
                (h + vpad).max(0.0)
            };
        }
        if is_text {
            let text = match &self.ctx.dom.nodes[node].kind {
                NodeKind::Text(t) => t.clone(),
                _ => String::new(),
            };
            return self.estimate_text_height(&text, st, width);
        }
        if self.is_replaced(node).is_some() {
            return self.replaced_size(node, st, width, cb_h).1;
        }
        self.estimate_block_height(node, st, width, cb_h, 0)
    }

    fn estimate_block_height(
        &self,
        node: NodeId,
        st: &ComputedStyle,
        width: f32,
        cb_h: Option<f32>,
        depth: usize,
    ) -> f32 {
        let vpad = self.vpad(st, width);
        if depth > 12 {
            return vpad;
        }
        let inner_w = (width - self.hpad(st, width)).max(1.0);
        let mut total = 0.0f32;
        let mut has_child_elements = false;
        let mut text_buf = String::new();
        for &child in &self.ctx.dom.nodes[node].children {
            match &self.ctx.dom.nodes[child].kind {
                NodeKind::Text(t) => text_buf.push_str(t),
                NodeKind::Element { .. } => {
                    let cst = self.style(child);
                    if cst.display == Display::None
                        || matches!(cst.position, Position::Absolute | Position::Fixed)
                    {
                        continue;
                    }
                    has_child_elements = true;
                    if !text_buf.trim().is_empty() {
                        total += self.estimate_text_height(&text_buf, st, inner_w);
                        text_buf.clear();
                    }
                    let m = |i: usize| {
                        resolve(cst.margin[i], Some(inner_w), cst.font_size, self.vw, self.vh)
                            .unwrap_or(0.0)
                            .max(0.0)
                    };
                    if matches!(cst.display, Display::Inline | Display::InlineBlock) {
                        let text = self.ctx.dom.text_content(child);
                        let h = self.estimate_text_height(&text, cst, inner_w).max(line_height_px(cst));
                        total += h + m(0) + m(2);
                    } else {
                        let h = self.estimate_grid_item_height(child, cst, false, inner_w, cb_h);
                        total += h + m(0) + m(2);
                    }
                }
                _ => {}
            }
        }
        if !text_buf.trim().is_empty() {
            total += self.estimate_text_height(&text_buf, st, inner_w);
        }
        if !has_child_elements && total == 0.0 {
            let t = self.ctx.dom.text_content(node);
            if !t.trim().is_empty() {
                total = self.estimate_text_height(&t, st, inner_w);
            }
        }
        total + vpad
    }

    /// CSS grid layout: explicit tracks (`px`, `%`, `fr`, `auto`, `minmax`,
    /// `repeat`), gaps, line/span placement with row-major auto-placement,
    /// track distribution (`justify-content` / `align-content`) and item
    /// alignment (`justify-items` / `align-items` / `*-self`).
    fn layout_grid(
        &mut self,
        parent_idx: usize,
        children: &[NodeId],
        content: Rect,
        cb_h: Option<f32>,
        style: &ComputedStyle,
    ) -> f32 {
        let col_gap = style.column_gap.max(0.0);
        let row_gap = style.row_gap.max(0.0);
        let vw = self.vw;
        let vh = self.vh;

        let mut items: Vec<GridItemInfo> = Vec::new();
        for &child in children {
            match &self.ctx.dom.nodes[child].kind {
                NodeKind::Element { .. } => {
                    let st = self.style(child).clone();
                    if st.display == Display::None {
                        continue;
                    }
                    if matches!(st.position, Position::Absolute | Position::Fixed) {
                        let anc = if st.position == Position::Fixed {
                            0
                        } else {
                            self.boxes[parent_idx].pos_ancestor.unwrap_or(0)
                        };
                        self.boxes[anc].pending_abs.push(child);
                        continue;
                    }
                    items.push(GridItemInfo {
                        node: child,
                        style: st,
                        is_text: false,
                        col_start: 0,
                        col_span: 1,
                        row_start: 0,
                        row_span: 1,
                    });
                }
                NodeKind::Text(text) if !text.trim().is_empty() => {
                    items.push(GridItemInfo {
                        node: child,
                        style: style.clone(),
                        is_text: true,
                        col_start: 0,
                        col_span: 1,
                        row_start: 0,
                        row_span: 1,
                    });
                }
                _ => {}
            }
        }
        if items.is_empty() {
            return 0.0;
        }
        let ncols_explicit = style.grid_template_columns.len() as i32;
        let nrows_explicit = style.grid_template_rows.len() as i32;
        let resolve_line = |line: GridLine, explicit: i32| -> Option<i32> {
            match line {
                GridLine::Line(n) => Some(if n > 0 { n } else { (explicit + 1 + n).max(1) }),
                _ => None,
            }
        };
        let axis_placement = |p: GridPlacement, explicit: i32| -> (Option<i32>, u32) {
            let s = resolve_line(p.start, explicit);
            let e = resolve_line(p.end, explicit);
            let span_of = |l: GridLine| if let GridLine::Span(n) = l { n.clamp(1, 64) } else { 0 };
            match (s, e) {
                (Some(s), Some(e)) => (Some(s), ((e - s).max(1)) as u32),
                (Some(s), None) => (Some(s), if span_of(p.end) > 0 { span_of(p.end) } else { 1 }),
                (None, Some(e)) => {
                    let start = (e - 1).max(1);
                    (Some(start), 1)
                }
                (None, None) => (None, span_of(p.start).max(span_of(p.end)).max(1)),
            }
        };
        for it in items.iter_mut() {
            let (c, cspan) = axis_placement(it.style.grid_column, ncols_explicit);
            let (r, rspan) = axis_placement(it.style.grid_row, nrows_explicit);
            it.col_start = c.unwrap_or(0);
            it.col_span = cspan;
            it.row_start = r.unwrap_or(0);
            it.row_span = rspan;
        }

        // Auto-placement on an occupancy map (row-major, sparse).
        let mut occupied: HashSet<(i32, i32)> = HashSet::new();
        let col_limit = ncols_explicit.max(1);
        let mark = |occ: &mut HashSet<(i32, i32)>, r: i32, c: i32, rs: u32, cs: u32| {
            for rr in r..r + rs.max(1) as i32 {
                for cc in c..c + cs.max(1) as i32 {
                    occ.insert((rr, cc));
                }
            }
        };
        let free = |occ: &HashSet<(i32, i32)>, r: i32, c: i32, rs: u32, cs: u32| -> bool {
            for rr in r..r + rs.max(1) as i32 {
                for cc in c..c + cs.max(1) as i32 {
                    if occ.contains(&(rr, cc)) {
                        return false;
                    }
                }
            }
            true
        };
        let mut placed = vec![false; items.len()];
        // Pass A: definite row and column.
        for (i, it) in items.iter_mut().enumerate() {
            if it.col_start > 0 && it.row_start > 0 {
                mark(&mut occupied, it.row_start, it.col_start, it.row_span, it.col_span);
                placed[i] = true;
            }
        }
        // Pass B: definite row, auto column.
        for (i, it) in items.iter_mut().enumerate() {
            if !placed[i] && it.row_start > 0 && it.col_start == 0 {
                let mut c = 1;
                while !free(&occupied, it.row_start, c, it.row_span, it.col_span) {
                    c += 1;
                    if c > 4096 {
                        break;
                    }
                }
                it.col_start = c;
                mark(&mut occupied, it.row_start, c, it.row_span, it.col_span);
                placed[i] = true;
            }
        }
        // Pass C: auto row, definite or auto column.
        let mut cursor_row = 1;
        let mut cursor_col = 1;
        for (i, it) in items.iter_mut().enumerate() {
            if placed[i] {
                continue;
            }
            if it.col_start > 0 {
                let mut r = 1;
                while !free(&occupied, r, it.col_start, it.row_span, it.col_span) {
                    r += 1;
                    if r > 4096 {
                        break;
                    }
                }
                it.row_start = r;
                mark(&mut occupied, r, it.col_start, it.row_span, it.col_span);
            } else {
                let mut guard = 0;
                loop {
                    guard += 1;
                    if guard > 100_000 {
                        it.row_start = cursor_row;
                        it.col_start = cursor_col;
                        break;
                    }
                    if it.col_span as i32 <= col_limit
                        && cursor_col > col_limit - it.col_span as i32 + 1
                    {
                        cursor_row += 1;
                        cursor_col = 1;
                    }
                    if free(&occupied, cursor_row, cursor_col, it.row_span, it.col_span) {
                        it.row_start = cursor_row;
                        it.col_start = cursor_col;
                        mark(&mut occupied, cursor_row, cursor_col, it.row_span, it.col_span);
                        cursor_col += it.col_span as i32;
                        break;
                    }
                    cursor_col += 1;
                    if cursor_col > col_limit + 64 {
                        cursor_row += 1;
                        cursor_col = 1;
                    }
                }
            }
            placed[i] = true;
        }
        let total_cols = items
            .iter()
            .map(|it| it.col_start + it.col_span as i32 - 1)
            .max()
            .unwrap_or(0)
            .max(ncols_explicit)
            .max(1) as usize;
        let total_rows = items
            .iter()
            .map(|it| it.row_start + it.row_span as i32 - 1)
            .max()
            .unwrap_or(0)
            .max(nrows_explicit)
            .max(1) as usize;

        // Column tracks: fixed and intrinsic sizes first, then fr shares.
        let mut cols = resolve_grid_tracks(&style.grid_template_columns, content.width());
        while cols.len() < total_cols {
            cols.push(ResolvedTrack::Auto);
        }
        let mut auto_col_w = vec![0.0f32; total_cols];
        for it in &items {
            let w = if it.is_text {
                let text = match &self.ctx.dom.nodes[it.node].kind {
                    NodeKind::Text(t) => t.trim().to_string(),
                    _ => String::new(),
                };
                fonts::measure(&text, &text_spec(&it.style))
            } else {
                self.intrinsic_width(it.node, &it.style, content.width(), 0)
            };
            let last = (it.col_start - 1 + it.col_span as i32 - 1).max(0) as usize;
            if last < total_cols {
                // Spread a spanning item's width across its auto columns.
                let auto_in_span: Vec<usize> = ((it.col_start - 1).max(0) as usize..last + 1)
                    .filter(|&c| matches!(cols[c], ResolvedTrack::Auto))
                    .collect();
                if !auto_in_span.is_empty() {
                    let each = w / auto_in_span.len() as f32;
                    for c in auto_in_span {
                        auto_col_w[c] = auto_col_w[c].max(each);
                    }
                }
            }
        }
        let mut col_sizes = vec![0.0f32; total_cols];
        let mut fixed_w = 0.0f32;
        let mut fr_sum = 0.0f32;
        for i in 0..total_cols {
            match cols[i] {
                ResolvedTrack::Fixed(v) => {
                    col_sizes[i] = v;
                    fixed_w += v;
                }
                ResolvedTrack::Auto => {
                    col_sizes[i] = auto_col_w[i];
                    fixed_w += col_sizes[i];
                }
                ResolvedTrack::Fr { fr, min } => {
                    col_sizes[i] = min;
                    fixed_w += min;
                    fr_sum += fr.max(0.0);
                }
            }
        }
        let gaps_w = col_gap * total_cols.saturating_sub(1) as f32;
        let leftover_w = (content.width() - fixed_w - gaps_w).max(0.0);
        if fr_sum > 0.0 {
            for i in 0..total_cols {
                if let ResolvedTrack::Fr { fr, min } = cols[i] {
                    col_sizes[i] = col_sizes[i].max(min + leftover_w * fr.max(0.0) / fr_sum);
                }
            }
        }

        // Row tracks: fixed sizes, then intrinsic auto rows, then fr rows when
        // the container height is definite.
        let rows_definite = cb_h.is_some();
        let row_base = cb_h.unwrap_or(content.height());
        let mut rows = resolve_grid_tracks(&style.grid_template_rows, row_base);
        while rows.len() < total_rows {
            rows.push(ResolvedTrack::Auto);
        }
        let row_is_auto = |r: usize| -> bool {
            match rows[r] {
                ResolvedTrack::Auto => true,
                ResolvedTrack::Fr { .. } => !rows_definite,
                ResolvedTrack::Fixed(_) => false,
            }
        };
        let mut row_sizes = vec![0.0f32; total_rows];
        let mut row_fr_sum = 0.0f32;
        for i in 0..total_rows {
            match rows[i] {
                ResolvedTrack::Fixed(v) => row_sizes[i] = v,
                ResolvedTrack::Fr { min, fr } => {
                    row_sizes[i] = min;
                    if rows_definite {
                        row_fr_sum += fr.max(0.0);
                    }
                }
                ResolvedTrack::Auto => {}
            }
        }
        // Intrinsic auto row heights from the items in them.
        for it in &items {
            let r0 = (it.row_start - 1).max(0) as usize;
            let r1 = (r0 + it.row_span.max(1) as usize).min(total_rows);
            if r1 <= r0 {
                continue;
            }
            let auto_rows: Vec<usize> = (r0..r1).filter(|&r| row_is_auto(r)).collect();
            if auto_rows.is_empty() {
                continue;
            }
            let (_, cell_w) = Self::grid_span_info(it.col_start, it.col_span, &col_sizes, col_gap);
            let natural = self.estimate_grid_item_height(it.node, &it.style, it.is_text, cell_w.max(1.0), cb_h);
            let other: f32 = (r0..r1).filter(|r| !auto_rows.contains(r)).map(|r| row_sizes[r]).sum();
            let span_gaps = row_gap * (r1 - r0).saturating_sub(1) as f32;
            let need = ((natural - other - span_gaps).max(0.0)) / auto_rows.len() as f32;
            for r in auto_rows {
                if need > row_sizes[r] {
                    row_sizes[r] = need;
                }
            }
        }
        let gaps_h = row_gap * total_rows.saturating_sub(1) as f32;
        if rows_definite && row_fr_sum > 0.0 {
            let fixed_h: f32 = row_sizes.iter().sum();
            let leftover_h = (row_base - fixed_h - gaps_h).max(0.0);
            for i in 0..total_rows {
                if let ResolvedTrack::Fr { fr, min } = rows[i] {
                    row_sizes[i] = row_sizes[i].max(min + leftover_h * fr.max(0.0) / row_fr_sum);
                }
            }
        }
        let total_w: f32 = col_sizes.iter().sum::<f32>() + gaps_w;
        let total_h: f32 = row_sizes.iter().sum::<f32>() + gaps_h;
        let (start_x, extra_x) = distribute_tracks(style.justify, (content.width() - total_w).max(0.0), total_cols);
        let avail_h = if rows_definite { row_base } else { total_h };
        let (start_y, extra_y) = if rows_definite {
            distribute_tracks(style.align_content, (avail_h - total_h).max(0.0), total_rows)
        } else {
            (0.0, 0.0)
        };
        let col_x = track_positions(&col_sizes, col_gap, content.left() + start_x, extra_x);
        let row_y = track_positions(&row_sizes, row_gap, content.top() + start_y, extra_y);

        for it in &items {
            let c0 = (it.col_start - 1).max(0) as usize;
            let r0 = (it.row_start - 1).max(0) as usize;
            let c1 = (c0 + it.col_span.max(1) as usize).min(total_cols);
            let r1 = (r0 + it.row_span.max(1) as usize).min(total_rows);
            let cell_x = col_x.get(c0).copied().unwrap_or(content.left());
            let cell_y = row_y.get(r0).copied().unwrap_or(content.top());
            let cell_w = if c1 > c0 { col_x[c1 - 1] + col_sizes[c1 - 1] - cell_x } else { 0.0 };
            let cell_h = if r1 > r0 { row_y[r1 - 1] + row_sizes[r1 - 1] - cell_y } else { 0.0 };
            if it.is_text {
                let mut pieces = Vec::new();
                if let NodeKind::Text(t) = &self.ctx.dom.nodes[it.node].kind {
                    self.collect_words(t, parent_idx, &it.style, cell_w, &mut pieces);
                }
                let box_content = clamp_rect(cell_x, cell_y, cell_w, cell_h);
                let mut cursor_y = cell_y;
                self.flush_inline(parent_idx, pieces, box_content, &it.style, &mut cursor_y, cb_h);
                continue;
            }
            let h_align = it.style.justify_self.unwrap_or(style.justify_items);
            let v_align = it.style.align_self.unwrap_or(style.align_items);
            let fs_i = it.style.font_size;
            let border_box = it.style.box_sizing == crate::css::BoxSizing::BorderBox;
            let (item_x, item_w) = if h_align == AlignItems::Stretch {
                (cell_x, cell_w)
            } else {
                let spec_w = it.style.width.and_then(|l| resolve(l, Some(cell_w), fs_i, vw, vh)).map(|w| {
                    if border_box {
                        w.max(0.0)
                    } else {
                        (w + self.hpad(&it.style, cell_w)).max(0.0)
                    }
                });
                let w = spec_w
                    .unwrap_or_else(|| self.intrinsic_width(it.node, &it.style, cell_w, 0))
                    .min(cell_w.max(1.0));
                let x = cell_x
                    + match h_align {
                        AlignItems::Center => ((cell_w - w) / 2.0).max(0.0),
                        AlignItems::End => (cell_w - w).max(0.0),
                        _ => 0.0,
                    };
                (x, w)
            };
            let (item_y, item_h) = if v_align == AlignItems::Stretch {
                (cell_y, cell_h)
            } else {
                let spec_h = it.style.height.and_then(|l| resolve(l, Some(cell_h), fs_i, vw, vh)).map(|h| {
                    if border_box {
                        h.max(0.0)
                    } else {
                        (h + self.vpad(&it.style, cell_h)).max(0.0)
                    }
                });
                let h = spec_h
                    .unwrap_or_else(|| self.estimate_grid_item_height(it.node, &it.style, false, item_w.max(1.0), Some(cell_h)));
                let y = cell_y
                    + match v_align {
                        AlignItems::Center => ((cell_h - h) / 2.0).max(0.0),
                        AlignItems::End => (cell_h - h).max(0.0),
                        _ => 0.0,
                    };
                (y, h)
            };
            let bc = BoxConstraints {
                cb: clamp_rect(cell_x, cell_y, cell_w, cell_h),
                cb_h: Some(cell_h),
                pos: Some((item_x, item_y)),
                width: Some(item_w.max(0.0)),
                height: Some(item_h.max(0.0)),
                margin: Some([0.0; 4]),
            };
            let idx = self.layout_box(it.node, &bc, parent_idx, None);
            if idx != usize::MAX {
                self.boxes[parent_idx].children.push(idx);
            }
        }
        total_h.max(0.0)
    }

    /// Start offset and total size of a grid span on one axis.
    fn grid_span_info(start: i32, span: u32, sizes: &[f32], gap: f32) -> (f32, f32) {
        let s = (start - 1).max(0) as usize;
        let before = s.min(sizes.len());
        let offset = sizes[..before].iter().sum::<f32>() + gap * before as f32;
        let count = (span.max(1) as usize).min(sizes.len().saturating_sub(s));
        let size: f32 = sizes[s..s + count].iter().sum::<f32>()
            + gap * count.saturating_sub(1) as f32;
        (offset, size)
    }

    fn layout_absolute(&mut self, node: NodeId, anc_idx: usize, _dom_parent_box: usize) -> Option<usize> {
        let style = self.style(node).clone();
        if style.display == Display::None {
            return None;
        }
        let cb = if anc_idx == 0 {
            clamp_rect(0.0, 0.0, self.vw, self.vh)
        } else {
            let b = &self.boxes[anc_idx];
            clamp_rect(
                b.border.left() + b.border_w[3],
                b.border.top() + b.border_w[0],
                (b.border.width() - b.border_w[1] - b.border_w[3]).max(0.0),
                (b.border.height() - b.border_w[0] - b.border_w[2]).max(0.0),
            )
        };
        let cb_h = Some(cb.height());
        let fs = style.font_size;
        let vw = self.vw;
        let vh = self.vh;
        let m = [
            resolve(style.margin[0], Some(cb.width()), fs, vw, vh).unwrap_or(0.0),
            resolve(style.margin[1], Some(cb.width()), fs, vw, vh).unwrap_or(0.0),
            resolve(style.margin[2], Some(cb.width()), fs, vw, vh).unwrap_or(0.0),
            resolve(style.margin[3], Some(cb.width()), fs, vw, vh).unwrap_or(0.0),
        ];
        let padding = [
            resolve(style.padding[0], Some(cb.width()), fs, vw, vh).unwrap_or(0.0),
            resolve(style.padding[1], Some(cb.width()), fs, vw, vh).unwrap_or(0.0),
            resolve(style.padding[2], Some(cb.width()), fs, vw, vh).unwrap_or(0.0),
            resolve(style.padding[3], Some(cb.width()), fs, vw, vh).unwrap_or(0.0),
        ];
        let border_w = [
            if style.border_visible[0] { style.border_width[0] } else { 0.0 },
            if style.border_visible[1] { style.border_width[1] } else { 0.0 },
            if style.border_visible[2] { style.border_width[2] } else { 0.0 },
            if style.border_visible[3] { style.border_width[3] } else { 0.0 },
        ];
        let hpad = padding[1] + padding[3] + border_w[1] + border_w[3];
        let vpad = padding[0] + padding[2] + border_w[0] + border_w[2];
        let left = style.offsets[0].and_then(|l| resolve(l, Some(cb.width()), fs, vw, vh));
        let top = style.offsets[1].and_then(|l| resolve(l, cb_h, fs, vw, vh));
        let right = style.offsets[2].and_then(|l| resolve(l, Some(cb.width()), fs, vw, vh));
        let bottom = style.offsets[3].and_then(|l| resolve(l, cb_h, fs, vw, vh));
        let mut width = style.width.and_then(|l| resolve(l, Some(cb.width()), fs, vw, vh)).map(|w| {
            if style.box_sizing == crate::css::BoxSizing::BorderBox {
                w
            } else {
                w + hpad
            }
        });
        if let (None, Some(l), Some(r)) = (width, left, right) {
            let w = cb.width() - l - r - m[1] - m[3];
            width = Some(w.max(0.0));
        }
        if width.is_none() {
            // Shrink-to-fit approximation for absolute boxes without width.
            if let Some(kind) = self.is_replaced(node) {
                let _ = kind;
                width = Some(self.replaced_size(node, &style, cb.width(), cb_h).0);
            } else {
                let text = self.ctx.dom.text_content(node);
                let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
                let intrinsic = fonts::measure(&collapsed, &text_spec(&style)) + hpad;
                width = Some(intrinsic.clamp(hpad, cb.width().max(hpad)));
            }
        }
        let mut height = style.height.and_then(|l| resolve(l, cb_h, fs, vw, vh)).map(|h| {
            if style.box_sizing == crate::css::BoxSizing::BorderBox {
                h
            } else {
                h + vpad
            }
        });
        if let (None, Some(t), Some(b)) = (height, top, bottom) {
            let h = cb.height() - t - b - m[0] - m[2];
            height = Some(h.max(0.0));
        }
        let w = width.unwrap_or(hpad);
        let x = match (left, right) {
            (Some(l), _) => cb.left() + l + m[3],
            (None, Some(r)) => cb.left() + cb.width() - r - w - m[1],
            _ => cb.left() + m[3],
        };
        // For auto height, we do not know the final height yet; layout_box
        // places children from `y`.
        let y = match (top, bottom) {
            (Some(t), _) => cb.top() + t + m[0],
            (None, Some(b)) => {
                let h_known = height;
                match h_known {
                    Some(h) => cb.top() + cb.height() - b - h - m[2],
                    None => cb.top() + m[0],
                }
            }
            _ => cb.top() + m[0],
        };
        // If anchored from the bottom with auto height, lay out at y=0 first
        // then move up.
        let bc = BoxConstraints {
            cb,
            cb_h,
            pos: Some((x, y)),
            width: Some(w),
            height,
            margin: Some([0.0; 4]),
        };
        let idx = self.layout_box(node, &bc, anc_idx, Some(&style));
        if idx != usize::MAX
            && top.is_none() {
                if let Some(b) = bottom {
                    let bh = self.boxes[idx].border.height();
                    let target_y = cb.top() + cb.height() - b - bh - m[2];
                    let dy = target_y - self.boxes[idx].border.top();
                    if dy.abs() > 0.01 {
                        self.offset_box(idx, 0.0, dy);
                    }
                }
            }
        Some(idx)
    }
}

trait StyleFlexExt {
    fn align_self_or(&self, parent: AlignItems) -> AlignItems;
}

impl StyleFlexExt for ComputedStyle {
    fn align_self_or(&self, parent: AlignItems) -> AlignItems {
        parent
    }
}

fn intersect_opt(a: Option<Rect>, b: Rect) -> Option<Rect> {
    match a {
        None => Some(b),
        Some(a) => {
            let x0 = a.left().max(b.left());
            let y0 = a.top().max(b.top());
            let x1 = a.right().min(b.right());
            let y1 = a.bottom().min(b.bottom());
            Rect::from_ltrb(x0, y0, x1, y1)
        }
    }
}

/// Renders the current DOM to a new RGBA pixmap (premultiplied).
pub fn render_page(ctx: &RenderCtx<'_>) -> Pixmap {
    let (vw, vh) = viewport_size(ctx);
    let mut pixmap = Pixmap::new(vw, vh).unwrap_or_else(|| Pixmap::new(1, 1).expect("1x1 pixmap"));
    // Page background: html, then body, then white (browser default).
    let html_style = ctx.style(ctx.dom.html);
    let body_style = ctx.style(ctx.dom.body);
    let page_bg = if html_style.background_color.is_visible() {
        html_style.background_color
    } else if body_style.background_color.is_visible() {
        body_style.background_color
    } else {
        Color::WHITE
    };
    if page_bg.is_visible() {
        pixmap.fill(page_bg.to_skia(1.0));
    }
    let mut engine = LayoutEngine::new(ctx);
    let boxes = engine.layout();
    if boxes.is_empty() {
        return pixmap;
    }
    let propagated_body = engine.propagated_body_bg;
    let mut masks = HashMap::new();
    paint_box(&mut pixmap, ctx, &boxes, 0, 0, propagated_body, &mut masks);
    pixmap
}

/// Viewport size clamped to a sane maximum so a bogus viewport cannot force
/// gigabyte allocations or overflow the clip mask arithmetic.
fn viewport_size(ctx: &RenderCtx<'_>) -> (u32, u32) {
    const MAX_DIM: u32 = 8192;
    (ctx.viewport.0.clamp(1, MAX_DIM), ctx.viewport.1.clamp(1, MAX_DIM))
}

/// Bounding box of a laid-out box after applying its accumulated transform.
fn box_bounds(b: &BoxLayout) -> (f32, f32, f32, f32) {
    let r = b.border;
    if b.abs_transform.is_identity() {
        return (r.left(), r.top(), r.width(), r.height());
    }
    let pts = [
        (r.left(), r.top()),
        (r.right(), r.top()),
        (r.right(), r.bottom()),
        (r.left(), r.bottom()),
    ];
    let mut x0 = f32::INFINITY;
    let mut y0 = f32::INFINITY;
    let mut x1 = f32::NEG_INFINITY;
    let mut y1 = f32::NEG_INFINITY;
    for (px, py) in pts {
        let mut p = Point::from_xy(px, py);
        b.abs_transform.map_point(&mut p);
        if p.x.is_finite() && p.y.is_finite() {
            x0 = x0.min(p.x);
            y0 = y0.min(p.y);
            x1 = x1.max(p.x);
            y1 = y1.max(p.y);
        }
    }
    if x0.is_finite() && y0.is_finite() && x1 >= x0 && y1 >= y0 {
        (x0, y0, x1 - x0, y1 - y0)
    } else {
        (r.left(), r.top(), r.width(), r.height())
    }
}

/// Returns the laid-out border boxes of DOM nodes in paint order, with CSS
/// transforms applied (so `translate(-50%, -50%)` is reflected in
/// `getBoundingClientRect` and hit testing).
pub fn layout_rects(ctx: &RenderCtx<'_>) -> Vec<(NodeId, (f32, f32, f32, f32))> {
    let mut engine = LayoutEngine::new(ctx);
    let boxes = engine.layout();
    let mut out = Vec::new();
    for b in &boxes {
        if b.node == usize::MAX || b.node >= ctx.dom.nodes.len() {
            continue;
        }
        let r = b.border;
        if r.width() <= 0.0 && r.height() <= 0.0 {
            continue;
        }
        out.push((b.node, box_bounds(b)));
    }
    out
}

/// Returns the topmost element node at a viewport point.
#[cfg(test)]
pub fn hit_test(ctx: &RenderCtx<'_>, x: f32, y: f32) -> Option<NodeId> {
    let rects = layout_rects(ctx);
    for (node, (rx, ry, rw, rh)) in rects.iter().rev() {
        if x >= *rx
            && x <= rx + rw
            && y >= *ry
            && y <= ry + rh
            && ctx.dom.nodes.get(*node).map(|n| n.is_element()).unwrap_or(false)
        {
            return Some(*node);
        }
    }
    None
}

/// Returns the bounding rectangle of all boxes generated by one DOM node.
#[cfg(test)]
pub fn node_rect(ctx: &RenderCtx<'_>, node: NodeId) -> Option<(f32, f32, f32, f32)> {
    let mut engine = LayoutEngine::new(ctx);
    let boxes = engine.layout();
    let mut bounds: Option<(f32, f32, f32, f32)> = None;
    for b in &boxes {
        if b.node != node || b.is_text {
            continue;
        }
        let (x, y, w, h) = box_bounds(b);
        let (x0, y0, x1, y1) = (x, y, x + w, y + h);
        bounds = Some(match bounds {
            Some((ax0, ay0, ax1, ay1)) => (ax0.min(x0), ay0.min(y0), ax1.max(x1), ay1.max(y1)),
            None => (x0, y0, x1, y1),
        });
    }
    bounds.map(|(x0, y0, x1, y1)| (x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)))
}

/// Pixel bounds of a clip rectangle inside the viewport.
fn clip_pixel_bounds(ctx: &RenderCtx<'_>, clip: Rect) -> (u32, u32, u32, u32) {
    let (vw, vh) = viewport_size(ctx);
    // `as u32` saturates on overflow and maps NaN to 0, so extreme clip
    // rectangles stay safe.
    let x0 = clip.left().floor().max(0.0) as u32;
    let y0 = clip.top().floor().max(0.0) as u32;
    let x1 = (clip.right().ceil().max(0.0) as u32).min(vw);
    let y1 = (clip.bottom().ceil().max(0.0) as u32).min(vh);
    (x0.min(vw), y0.min(vh), x1, y1)
}

/// True when a clip rectangle covers no pixels of the viewport.
fn clip_is_empty(ctx: &RenderCtx<'_>, clip: Rect) -> bool {
    let (x0, y0, x1, y1) = clip_pixel_bounds(ctx, clip);
    x0 >= x1 || y0 >= y1
}

fn clip_mask(ctx: &RenderCtx<'_>, clip: Rect) -> Option<Mask> {
    let (vw, vh) = viewport_size(ctx);
    let (x0, y0, x1, y1) = clip_pixel_bounds(ctx, clip);
    if x0 >= x1 || y0 >= y1 {
        return Mask::new(1, 1);
    }
    if x0 == 0 && y0 == 0 && x1 == vw && y1 == vh {
        return None;
    }
    let total = (vw as usize).saturating_mul(vh as usize);
    let mut data = vec![0u8; total];
    for y in y0..y1 {
        let row = (y as usize) * (vw as usize);
        for x in x0..x1 {
            data[row + x as usize] = 255;
        }
    }
    Mask::from_vec(data, IntSize::from_wh(vw, vh)?)
}

fn solid_paint(color: Color, alpha: f32, blend: BlendMode) -> Option<Paint<'static>> {
    if !color.is_visible() || alpha <= 0.001 {
        return None;
    }
    let mut paint = Paint {
        anti_alias: true,
        blend_mode: blend,
        ..Default::default()
    };
    paint.set_color(color.to_skia(alpha));
    Some(paint)
}

fn gradient_shader(gradient: &Gradient, rect: Rect, alpha: f32) -> Option<Shader<'static>> {
    let stops: Vec<GradientStop> = gradient
        .skia_stops(alpha)
        .into_iter()
        .collect();
    if stops.is_empty() {
        return None;
    }
    let mode = SpreadMode::Pad;
    match &gradient.kind {
        GradientKind::Linear { angle_deg } => {
            // CSS angle: 0deg points up, 90deg points right.
            let rad = angle_deg.to_radians();
            let (sin, cos) = rad.sin_cos();
            let dx = sin;
            let dy = -cos;
            let cx = rect.left() + rect.width() / 2.0;
            let cy = rect.top() + rect.height() / 2.0;
            let half = (rect.width() * dx.abs() + rect.height() * dy.abs()) / 2.0;
            let start = Point::from_xy(cx - dx * half, cy - dy * half);
            let end = Point::from_xy(cx + dx * half, cy + dy * half);
            LinearGradient::new(start, end, stops, mode, Transform::identity())
        }
        GradientKind::Radial { circle } => {
            let cx = rect.left() + rect.width() / 2.0;
            let cy = rect.top() + rect.height() / 2.0;
            let radius = if *circle {
                rect.width().max(rect.height()) / 2.0
            } else {
                (rect.width().powi(2) + rect.height().powi(2)).sqrt() / 2.0
            }
            .max(1.0);
            // Use an elliptical gradient for `ellipse` by scaling the transform.
            let center = Point::from_xy(cx, cy);
            if *circle {
                RadialGradient::new(center, 0.0, center, radius, stops, mode, Transform::identity())
            } else {
                let sx = rect.width() / (2.0 * radius);
                let sy = rect.height() / (2.0 * radius);
                let t = Transform::from_translate(cx, cy).pre_concat(Transform::from_scale(sx.max(0.01), sy.max(0.01))).pre_concat(Transform::from_translate(-cx, -cy));
                RadialGradient::new(center, 0.0, center, radius, stops, mode, t)
            }
        }
    }
}

fn fill_rounded(pixmap: &mut Pixmap, rect: Rect, radii: [f32; 4], paint: &Paint, transform: Transform, mask: Option<&Mask>) {
    if radii.iter().all(|r| *r <= 0.01) {
        pixmap.fill_rect(rect, paint, transform, mask);
    } else if let Some(path) = rounded_rect_path(rect, radii) {
        pixmap.fill_path(&path, paint, FillRule::Winding, transform, mask);
    }
}

fn paint_background_image(
    pixmap: &mut Pixmap,
    ctx: &RenderCtx<'_>,
    box_layout: &BoxLayout,
    style: &ComputedStyle,
    alpha: f32,
    mask: Option<&Mask>,
) {
    let rect = box_layout.border;
    let radii = effective_radii(style, rect.width(), rect.height());
    match &style.background_image {
        Some(BackgroundImage::Gradient(gradient)) => {
            if let Some(shader) = gradient_shader(gradient, rect, alpha) {
                let paint = Paint {
                    shader,
                    anti_alias: true,
                    ..Default::default()
                };
                fill_rounded(pixmap, rect, radii, &paint, box_layout.abs_transform, mask);
            }
        }
        Some(BackgroundImage::Url(url)) => {
            let Some(asset) = ctx.image_for_url(url) else { return };
            let iw = asset.pixmap.width() as f32;
            let ih = asset.pixmap.height() as f32;
            if iw <= 0.0 || ih <= 0.0 || rect.width() <= 0.0 || rect.height() <= 0.0 {
                return;
            }
            let vw = ctx.viewport.0 as f32;
            let vh = ctx.viewport.1 as f32;
            let fs = style.font_size;
            let (fill_area, patt_transform) = match style.background_size {
                BackgroundSize::Cover => {
                    let s = (rect.width() / iw).max(rect.height() / ih);
                    let dw = iw * s;
                    let dh = ih * s;
                    let ox = rect.left() + (rect.width() - dw) * (style.background_pos.0 / 100.0);
                    let oy = rect.top() + (rect.height() - dh) * (style.background_pos.1 / 100.0);
                    (rect, Transform::from_row(s, 0.0, 0.0, s, ox, oy))
                }
                BackgroundSize::Contain => {
                    let s = (rect.width() / iw).min(rect.height() / ih);
                    let dw = iw * s;
                    let dh = ih * s;
                    let ox = rect.left() + (rect.width() - dw) * (style.background_pos.0 / 100.0);
                    let oy = rect.top() + (rect.height() - dh) * (style.background_pos.1 / 100.0);
                    (
                        clamp_rect(ox, oy, dw, dh),
                        Transform::from_row(s, 0.0, 0.0, s, ox, oy),
                    )
                }
                BackgroundSize::Explicit(lw, lh) => {
                    let w_spec = resolve(lw, Some(rect.width()), fs, vw, vh);
                    let dw = w_spec.unwrap_or(iw).max(0.001);
                    let dh = match lh {
                        Length::Auto => w_spec.map(|w| w * ih / iw).unwrap_or(ih).max(0.001),
                        other => resolve(other, Some(rect.height()), fs, vw, vh).unwrap_or(ih).max(0.001),
                    };
                    let ox = rect.left() + (rect.width() - dw) * (style.background_pos.0 / 100.0);
                    let oy = rect.top() + (rect.height() - dh) * (style.background_pos.1 / 100.0);
                    (
                        rect,
                        Transform::from_row(dw / iw, 0.0, 0.0, dh / ih, ox, oy),
                    )
                }
                BackgroundSize::Auto => {
                    let ox = rect.left() + (rect.width() - iw) * (style.background_pos.0 / 100.0);
                    let oy = rect.top() + (rect.height() - ih) * (style.background_pos.1 / 100.0);
                    (clamp_rect(ox, oy, iw, ih), Transform::from_row(1.0, 0.0, 0.0, 1.0, ox, oy))
                }
            };
            // Never paint the background image outside the element's box: the
            // Auto/Contain/Explicit branches used to draw an oversized image
            // over adjacent elements.
            let Some(fill_area) = Rect::from_ltrb(
                fill_area.left().max(rect.left()),
                fill_area.top().max(rect.top()),
                fill_area.right().min(rect.right()),
                fill_area.bottom().min(rect.bottom()),
            ) else {
                return;
            };
            let pattern = Pattern::new(
                asset.pixmap.as_ref(),
                SpreadMode::Pad,
                FilterQuality::Bilinear,
                alpha.clamp(0.0, 1.0),
                patt_transform,
            );
            let paint = Paint {
                shader: pattern,
                anti_alias: true,
                ..Default::default()
            };
            fill_rounded(pixmap, fill_area, radii, &paint, box_layout.abs_transform, mask);
        }
        None => {}
    }
}

fn paint_borders(pixmap: &mut Pixmap, box_layout: &BoxLayout, style: &ComputedStyle, alpha: f32, mask: Option<&Mask>) {
    let rect = box_layout.border;
    let bw = box_layout.border_w;
    let visible = style.border_visible;
    if !visible.iter().any(|v| *v) {
        return;
    }
    let radii = effective_radii(style, rect.width(), rect.height());
    let all_equal = bw.iter().all(|w| (*w - bw[0]).abs() < 0.01) && visible.iter().all(|v| *v);
    if all_equal && bw[0] > 0.0 && radii.iter().any(|r| *r > 0.01) {
        let inset = bw[0] / 2.0;
        if let Some(inner) = Rect::from_ltrb(rect.left() + inset, rect.top() + inset, rect.right() - inset, rect.bottom() - inset) {
            let inner_radii = [
                (radii[0] - inset).max(0.0),
                (radii[1] - inset).max(0.0),
                (radii[2] - inset).max(0.0),
                (radii[3] - inset).max(0.0),
            ];
            if let Some(path) = rounded_rect_path(inner, inner_radii) {
                let paint = Paint::default();
                let mut paint = paint;
                paint.anti_alias = true;
                paint.set_color(style.border_color[0].to_skia(alpha));
                let stroke = Stroke { width: bw[0], line_join: LineJoin::Miter, ..Default::default() };
                pixmap.stroke_path(&path, &paint, &stroke, box_layout.abs_transform, mask);
            }
        }
        return;
    }
    for side in 0..4 {
        if !visible[side] || bw[side] <= 0.0 {
            continue;
        }
        let w = bw[side];
        let r = match side {
            0 => clamp_rect(rect.left(), rect.top(), rect.width(), w),
            1 => clamp_rect(rect.right() - w, rect.top(), w, rect.height()),
            2 => clamp_rect(rect.left(), rect.bottom() - w, rect.width(), w),
            _ => clamp_rect(rect.left(), rect.top(), w, rect.height()),
        };
        if let Some(paint) = solid_paint(style.border_color[side], alpha, BlendMode::SourceOver) {
            pixmap.fill_rect(r, &paint, box_layout.abs_transform, mask);
        }
    }
}

fn paint_replaced(pixmap: &mut Pixmap, ctx: &RenderCtx<'_>, box_layout: &BoxLayout, style: &ComputedStyle, alpha: f32, mask: Option<&Mask>) {
    let dst = box_layout.content;
    if dst.width() <= 0.0 || dst.height() <= 0.0 {
        return;
    }
    let (src_pixmap, fit) = match box_layout.replaced {
        Some(ReplacedKind::Image) => {
            let node = box_layout.node;
            let Some(src) = ctx.dom.attr(node, "src") else { return };
            let Some(asset) = ctx.image_for_url(src) else { return };
            (&asset.pixmap, style.object_fit)
        }
        Some(ReplacedKind::Canvas) => {
            let Some(id) = ctx.node_canvas.get(&box_layout.node) else { return };
            let Some(canvas) = ctx.canvases.get(id) else { return };
            (&canvas.pixmap, ObjectFit::Fill)
        }
        Some(ReplacedKind::Video) => {
            let node = box_layout.node;
            let frame_key = media_frame_key(node);
            let looked_up = ctx
                .resolved_images
                .get(&frame_key)
                .and_then(|id| ctx.images.get(id))
                .or_else(|| {
                    ctx.dom
                        .attr(node, "poster")
                        .and_then(|url| ctx.image_for_url(url))
                        .or_else(|| ctx.dom.attr(node, "src").and_then(|url| ctx.image_for_url(url)))
                });
            match looked_up {
                Some(asset) => (&asset.pixmap, style.object_fit),
                None => {
                    // No decodable frame yet: paint a dark placeholder so the
                    // video box remains visible instead of vanishing.
                    if let Some(paint) = solid_paint(Color { r: 0.05, g: 0.07, b: 0.12, a: 1.0 }, alpha, BlendMode::SourceOver) {
                        pixmap.fill_rect(dst, &paint, box_layout.abs_transform, mask);
                    }
                    return;
                }
            }
        }
        None => return,
    };
    let iw = src_pixmap.width() as f32;
    let ih = src_pixmap.height() as f32;
    if iw <= 0.0 || ih <= 0.0 {
        return;
    }
    // Pattern transforms map source pixels to user space (tiny-skia inverts
    // them internally).
    let (scaled_rect, patt) = match fit {
        ObjectFit::Fill => {
            let t = Transform::from_row(
                dst.width() / iw,
                0.0,
                0.0,
                dst.height() / ih,
                dst.left(),
                dst.top(),
            );
            (dst, t)
        }
        ObjectFit::Cover => {
            let s = (dst.width() / iw).max(dst.height() / ih);
            let ox = (dst.width() - iw * s) / 2.0;
            let oy = (dst.height() - ih * s) / 2.0;
            let t = Transform::from_row(s, 0.0, 0.0, s, dst.left() - ox, dst.top() - oy);
            (dst, t)
        }
        ObjectFit::Contain => {
            let s = (dst.width() / iw).min(dst.height() / ih);
            let dw = iw * s;
            let dh = ih * s;
            let ox = dst.left() + (dst.width() - dw) / 2.0;
            let oy = dst.top() + (dst.height() - dh) / 2.0;
            let t = Transform::from_row(s, 0.0, 0.0, s, ox, oy);
            (clamp_rect(ox, oy, dw, dh), t)
        }
    };
    let pattern = Pattern::new(src_pixmap.as_ref(), SpreadMode::Pad, FilterQuality::Bilinear, alpha.clamp(0.0, 1.0), patt);
    let paint = Paint {
        shader: pattern,
        anti_alias: true,
        ..Default::default()
    };
    pixmap.fill_rect(scaled_rect, &paint, box_layout.abs_transform, mask);
}

/// Product of the CSS `opacity` values from `run_node` up to (excluding)
/// `stop_node`. Used so inline runs inside a box get their own opacity without
/// multiplying the box's already-accumulated opacity a second time.
fn inline_opacity(ctx: &RenderCtx<'_>, run_node: NodeId, stop_node: NodeId) -> f32 {
    if run_node == stop_node {
        return 1.0;
    }
    let mut op = 1.0f32;
    let mut cur = Some(run_node);
    let mut guard = 0usize;
    while let Some(n) = cur {
        if n == stop_node {
            return op;
        }
        op *= ctx.style(n).opacity.clamp(0.0, 1.0);
        cur = ctx.dom.nodes.get(n).and_then(|x| x.parent);
        guard += 1;
        if guard > 512 {
            break;
        }
    }
    op
}

type MaskCache = HashMap<(u32, u32, u32, u32), Option<std::rc::Rc<Mask>>>;

/// Cached clip mask lookup: many boxes share the same clip rectangle (for
/// example every clipped descendant of an `overflow: hidden` container).
fn cached_mask(ctx: &RenderCtx<'_>, clip: Rect, cache: &mut MaskCache) -> Option<std::rc::Rc<Mask>> {
    let key = clip_pixel_bounds(ctx, clip);
    cache
        .entry(key)
        .or_insert_with(|| clip_mask(ctx, clip).map(std::rc::Rc::new))
        .clone()
}

fn paint_box(
    pixmap: &mut Pixmap,
    ctx: &RenderCtx<'_>,
    boxes: &[BoxLayout],
    idx: usize,
    depth: usize,
    propagated_body: bool,
    masks: &mut MaskCache,
) {
    if depth > 256 {
        return;
    }
    let b = &boxes[idx];
    if b.is_text {
        let Some(text_box) = &b.text else { return };
        let mask_owned = match b.abs_clip {
            Some(clip) if clip_is_empty(ctx, clip) => return,
            Some(clip) => cached_mask(ctx, clip, masks),
            None => None,
        };
        let mask_ref: Option<&Mask> = mask_owned.as_deref();
        for run in &text_box.runs {
            let end = (run.start + run.len).min(text_box.text.len());
            if run.start >= end {
                continue;
            }
            let text = &text_box.text[run.start..end];
            if text.is_empty() {
                continue;
            }
            let style = ctx.style(run.style_node);
            if style.visibility == Visibility::Hidden {
                continue;
            }
            let spec = text_spec(style);
            // `b.abs_opacity` already contains the opacity of the box chain up
            // to the owning element; only inline descendants add their own.
            let alpha = b.abs_opacity * inline_opacity(ctx, run.style_node, b.style_node);
            fonts::draw_text(
                pixmap,
                text,
                run.x,
                run.baseline,
                style.color,
                alpha,
                &spec,
                b.abs_transform,
                mask_ref,
            );
        }
        return;
    }
    let style = ctx.style(b.style_node);
    if idx != 0 && style.display == Display::None {
        return;
    }
    let is_propagated_body = propagated_body && b.node == ctx.dom.body;
    let mask_owned = match b.abs_clip {
        Some(clip) if clip_is_empty(ctx, clip) => return,
        Some(clip) => cached_mask(ctx, clip, masks),
        None => None,
    };
    let mask_ref: Option<&Mask> = mask_owned.as_deref();
    if idx != 0 {
        // Background color
        if !is_propagated_body && style.visibility == Visibility::Visible {
            if style.background_color.is_visible() {
                let radii = effective_radii(style, b.border.width(), b.border.height());
                if let Some(paint) = solid_paint(style.background_color, b.abs_opacity, BlendMode::SourceOver) {
                    fill_rounded(pixmap, b.border, radii, &paint, b.abs_transform, mask_ref);
                }
            }
            paint_background_image(pixmap, ctx, b, style, b.abs_opacity, mask_ref);
            paint_borders(pixmap, b, style, b.abs_opacity, mask_ref);
            if b.replaced.is_some() && style.visibility == Visibility::Visible {
                paint_replaced(pixmap, ctx, b, style, b.abs_opacity, mask_ref);
            }
        }
    }
    // Children have their own accumulated clip; render them independently of
    // this box's mask. Paint in z-index order (stable) when any child uses it.
    let children: Vec<usize> = if b.children.iter().any(|&c| {
        let cb = &boxes[c];
        !cb.is_text && ctx.style(cb.style_node).z_index != 0
    }) {
        let mut sorted = b.children.clone();
        sorted.sort_by_key(|&c| {
            let cb = &boxes[c];
            if cb.is_text {
                0
            } else {
                ctx.style(cb.style_node).z_index
            }
        });
        sorted
    } else {
        b.children.clone()
    };
    for child in children {
        paint_box(pixmap, ctx, boxes, child, depth + 1, propagated_body, masks);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::{compute_styles, parse_stylesheet};

    fn render(html: &str, css: &str, size: (u32, u32)) -> Pixmap {
        let dom = Dom::parse(html);
        let mut sheets = parse_stylesheet(css, (size.0 as f32, size.1 as f32));
        for style in dom.collect_styles() {
            sheets.extend(parse_stylesheet(&style, (size.0 as f32, size.1 as f32)));
        }
        let styles = compute_styles(&dom, &sheets, size);
        let default_style = ComputedStyle::default();
        let images = HashMap::new();
        let resolved = HashMap::new();
        let node_canvas = HashMap::new();
        let canvases = HashMap::new();
        let ctx = RenderCtx {
            dom: &dom,
            styles: &styles,
            default_style: &default_style,
            viewport: size,
            images: &images,
            resolved_images: &resolved,
            node_canvas: &node_canvas,
            canvases: &canvases,
        };
        render_page(&ctx)
    }

    fn px(p: &Pixmap, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * p.width() + x) * 4) as usize;
        let d = p.data();
        [d[i], d[i + 1], d[i + 2], d[i + 3]]
    }

    fn opaque_at(p: &Pixmap, x: u32, y: u32, rgb: [u8; 3]) -> bool {
        let v = px(p, x, y);
        (v[0] as i32 - rgb[0] as i32).abs() <= 3 && (v[1] as i32 - rgb[1] as i32).abs() <= 3 && (v[2] as i32 - rgb[2] as i32).abs() <= 3
    }

    #[test]
    fn block_layout_colors_and_margins() {
        let p = render(
            "<body style='margin:0'><div id='a'></div><div id='b'></div></body>",
            "body { margin: 0; background: #000000 } #a { height: 20px; width: 40px; background: #ff0000 } #b { height: 20px; background: #00ff00; margin-left: 10px }",
            (60, 60),
        );
        assert!(opaque_at(&p, 5, 5, [255, 0, 0]), "{:?}", px(&p, 5, 5));
        assert!(opaque_at(&p, 50, 5, [0, 0, 0]));
        assert!(opaque_at(&p, 15, 25, [0, 255, 0]), "{:?}", px(&p, 15, 25));
        assert!(opaque_at(&p, 5, 25, [0, 0, 0]));
        assert!(opaque_at(&p, 50, 55, [0, 0, 0]));
    }

    #[test]
    fn default_background_is_white_and_body_background_propagates() {
        let p = render("<body style='background:#123456; margin:8px'><p style='margin:0'>x</p></body>", "", (20, 20));
        assert!(opaque_at(&p, 1, 1, [0x12, 0x34, 0x56]), "{:?}", px(&p, 1, 1));
        let p = render("<body><p>x</p></body>", "", (20, 20));
        assert!(opaque_at(&p, 1, 1, [255, 255, 255]));
    }

    #[test]
    fn absolute_and_fixed_positioning() {
        let p = render(
            "<body style='margin:0'><div id='root'><div id='abs'></div><div id='fill'></div></div></body>",
            "#root { position: relative; width: 100px; height: 100px; background: #000 } #abs { position: absolute; left: 10px; top: 20px; width: 30px; height: 10px; background: #f00 } #fill { position: absolute; left: 0; right: 0; bottom: 0; height: 5px; background: #0f0 }",
            (100, 100),
        );
        assert!(opaque_at(&p, 15, 25, [255, 0, 0]), "{:?}", px(&p, 15, 25));
        assert!(opaque_at(&p, 5, 25, [0, 0, 0]));
        assert!(opaque_at(&p, 50, 98, [0, 255, 0]), "{:?}", px(&p, 50, 98));
        // Centered with transform translate(-50%, -50%)
        let p = render(
            "<body style='margin:0'><div id='c'></div></body>",
            "#c { position: absolute; left: 50%; top: 50%; width: 20px; height: 10px; background: #00f; transform: translate(-50%, -50%); }",
            (100, 100),
        );
        assert!(opaque_at(&p, 45, 47, [0, 0, 255]), "{:?}", px(&p, 45, 47));
        assert!(opaque_at(&p, 45, 53, [0, 0, 255]));
        assert!(opaque_at(&p, 55, 47, [0, 0, 255]));
        // Box covers x 40..60, y 45..55 after the translate.
        assert!(opaque_at(&p, 55, 54, [0, 0, 255]));
        assert!(opaque_at(&p, 55, 57, [255, 255, 255]));
        assert!(opaque_at(&p, 35, 47, [255, 255, 255]));
    }

    #[test]
    fn flex_row_and_column_centering() {
        let p = render(
            "<body style='margin:0'><div id='row'><div class='item'></div><div class='item'></div></div></body>",
            "#row { display: flex; width: 100px; height: 40px; justify-content: center; align-items: center; background: #000 } .item { width: 20px; height: 10px; background: #f80; margin: 0 }",
            (100, 50),
        );
        // Items centered horizontally: total 40px wide, so x from 30..50 and 50..70, vertical center 15..25
        assert!(opaque_at(&p, 32, 17, [255, 136, 0]), "{:?}", px(&p, 32, 17));
        assert!(opaque_at(&p, 55, 22, [255, 136, 0]), "{:?}", px(&p, 55, 22));
        assert!(opaque_at(&p, 10, 20, [0, 0, 0]));
        let p = render(
            "<body style='margin:0'><div id='col'><div class='a'></div><div class='b'></div></div></body>",
            "#col { display: flex; flex-direction: column; width: 50px; height: 60px; gap: 10px } .a { height: 10px; background: #f00 } .b { flex: 1; background: #00f }",
            (50, 60),
        );
        assert!(opaque_at(&p, 5, 5, [255, 0, 0]), "{:?}", px(&p, 5, 5));
        assert!(opaque_at(&p, 5, 15, [255, 255, 255]));
        assert!(opaque_at(&p, 5, 25, [0, 0, 255]), "{:?}", px(&p, 5, 25));
    }

    #[test]
    fn border_radius_clips_background_shape() {
        let p = render(
            "<body style='margin:0'><div id='r'></div></body>",
            "#r { width: 40px; height: 40px; background: #f00; border-radius: 20px; }",
            (40, 40),
        );
        assert!(opaque_at(&p, 20, 20, [255, 0, 0]));
        assert!(opaque_at(&p, 1, 1, [255, 255, 255]));
        assert!(opaque_at(&p, 20, 2, [255, 0, 0]));
    }

    #[test]
    fn text_renders_and_overflow_clips() {
        let p = render(
            "<body style='margin:0; background:#000'><div id='t'>HELLO</div></body>",
            "body { margin: 0; background: #000 } #t { color: #fff; font-size: 24px; padding: 4px }",
            (120, 50),
        );
        assert!(p.data().chunks(4).any(|c| c[0] > 150 && c[3] > 150), "expected white text pixels");
        // Overflow hidden clips children.
        let p = render(
            "<body style='margin:0'><div id='clip'><div id='big'></div></div></body>",
            "body { margin: 0 } #clip { width: 20px; height: 20px; overflow: hidden; background: #000 } #big { width: 100px; height: 100px; background: #f00 }",
            (60, 60),
        );
        assert!(opaque_at(&p, 10, 10, [255, 0, 0]), "{:?}", px(&p, 10, 10));
        assert!(opaque_at(&p, 30, 10, [255, 255, 255]), "child should be clipped: {:?}", px(&p, 30, 10));
        assert!(opaque_at(&p, 10, 30, [255, 255, 255]));
    }

    #[test]
    fn inline_text_wraps_and_images_draw() {
        // A tiny red PNG as data in a temp folder is overkill; use an image
        // map with a generated pixmap instead.
        let dom = Dom::parse("<body style='margin:0;background:#000'><div id='wrap'>word word word word word word</div><img id='i' src='pic.png' width='20' height='20'></body>");
        let sheets = parse_stylesheet("#wrap { width: 80px; color: #fff; font-size: 16px }", (200.0, 200.0));
        let styles = compute_styles(&dom, &sheets, (200, 200));
        let default_style = ComputedStyle::default();
        let mut images = HashMap::new();
        let mut img = Pixmap::new(4, 4).unwrap();
        img.fill(SkColor::from_rgba8(0, 255, 0, 255));
        images.insert(1u32, ImageAsset { pixmap: img });
        let mut resolved = HashMap::new();
        resolved.insert("pic.png".to_string(), 1u32);
        let node_canvas = HashMap::new();
        let canvases = HashMap::new();
        let ctx = RenderCtx {
            dom: &dom,
            styles: &styles,
            default_style: &default_style,
            viewport: (200, 200),
            images: &images,
            resolved_images: &resolved,
            node_canvas: &node_canvas,
            canvases: &canvases,
        };
        let p = render_page(&ctx);
        // White text pixels in the wrapped block region.
        let text_pixels = (0..60).flat_map(|y| (0..90).map(move |x| (x, y))).filter(|&(x, y)| px(&p, x, y)[0] > 150).count();
        assert!(text_pixels > 50, "expected text pixels, got {text_pixels}");
        // Image drawn at y after the text block somewhere; find green pixels.
        let green = p.data().chunks(4).filter(|c| c[1] > 200 && c[0] < 40).count();
        assert!(green > 100, "expected green image pixels, got {green}");
    }

    #[test]
    fn gradients_paint_linear_and_radial() {
        let p = render(
            "<body style='margin:0'><div id='g'></div></body>",
            "#g { width: 100px; height: 20px; background: linear-gradient(to right, #ff0000, #0000ff); }",
            (100, 20),
        );
        let l = px(&p, 2, 10);
        let r = px(&p, 97, 10);
        assert!(l[0] > 200 && l[2] < 60, "{l:?}");
        assert!(r[2] > 200 && r[0] < 60, "{r:?}");
        let p = render(
            "<body style='margin:0'><div id='g'></div></body>",
            "#g { width: 60px; height: 60px; background: radial-gradient(circle, #ffffff 0%, #000000 100%); }",
            (60, 60),
        );
        assert!(px(&p, 30, 30)[0] > 200);
        assert!(px(&p, 1, 1)[0] < 80);
    }

    #[test]
    fn child_boxes_do_not_inherit_parent_background_or_size() {
        // #p is 20x20 red; the default block child #c has no size or colour of
        // its own. If it inherited the parent's background/width it would
        // paint red below the parent's box.
        let p = render(
            "<body style='margin:0'><div id='p'><div id='c'>x</div></div></body>",
            "#p { width: 20px; height: 20px; background: #f00 } #c { }",
            (60, 60),
        );
        assert!(opaque_at(&p, 5, 5, [255, 0, 0]));
        assert!(
            opaque_at(&p, 5, 30, [255, 255, 255]),
            "child must not paint the parent's background: {:?}",
            px(&p, 5, 30)
        );
    }

    #[test]
    fn adjacent_inline_elements_do_not_gain_a_space() {
        let spec = TextSpec { size: 20.0, weight: 400, mono: false, family: None, letter_spacing: 0.0 };
        let ab = fonts::measure("A", &spec) + fonts::measure("B", &spec);
        let space = fonts::measure(" ", &spec);
        assert!(space > 1.0);
        let count_below = |p: &Pixmap| -> usize {
            (40..100)
                .flat_map(|y| (0..100).map(move |x| (x, y)))
                .filter(|&(x, y)| px(p, x, y)[0] > 120 && px(p, x, y)[1] > 120)
                .count()
        };
        // `<span>` directly after `A`: no space in the source, so `AB` stays on
        // one line when the container is exactly wide enough for AB.
        let html = "<body style='margin:0;background:#000'><div id='t'>A<span>B</span></div></body>";
        let css = format!("#t {{ width: {:.2}px; color: #fff; font-size: 20px; }}", ab + 0.5);
        let p = render(html, &css, (100, 100));
        assert_eq!(count_below(&p), 0, "A<span>B</span> wrapped: a space was inserted between the runs");
        // With a real space in the source, the same container forces a wrap.
        let html = "<body style='margin:0;background:#000'><div id='t'>A <span>B</span></div></body>";
        let css = format!("#t {{ width: {:.2}px; color: #fff; font-size: 20px; }}", ab + space * 0.5);
        let p = render(html, &css, (100, 100));
        assert!(count_below(&p) > 0, "a real space must separate the words and force the wrap");
    }

    #[test]
    fn auto_margins_center_a_block() {
        let p = render(
            "<body style='margin:0'><div id='c'></div></body>",
            "#c { width: 40px; height: 10px; margin: 0 auto; background: #f00 }",
            (100, 30),
        );
        assert!(opaque_at(&p, 32, 5, [255, 0, 0]), "{:?}", px(&p, 32, 5));
        assert!(opaque_at(&p, 68, 5, [255, 0, 0]));
        assert!(opaque_at(&p, 10, 5, [255, 255, 255]));
        assert!(opaque_at(&p, 90, 5, [255, 255, 255]));
    }

    #[test]
    fn transform_origin_and_viewport_units_are_respected() {
        // scale(2) about the top-left corner: a 20x10 box covers 40x20 from (0,0).
        let p = render(
            "<body style='margin:0'><div id='r'></div></body>",
            "#r { position: absolute; left: 0; top: 0; width: 20px; height: 10px; background: #f00; transform-origin: 0 0; transform: scale(2) }",
            (100, 100),
        );
        assert!(opaque_at(&p, 35, 18, [255, 0, 0]), "top-left origin ignored: {:?}", px(&p, 35, 18));
        // Default origin is the centre: the scaled box spans x -10..30, y -5..15.
        let p = render(
            "<body style='margin:0'><div id='r'></div></body>",
            "#r { position: absolute; left: 0; top: 0; width: 20px; height: 10px; background: #f00; transform: scale(2) }",
            (100, 100),
        );
        assert!(opaque_at(&p, 35, 18, [255, 255, 255]), "default centre origin should not reach (35,18)");
        // 50vw is half the viewport (50px), not half of the 10px box.
        let p = render(
            "<body style='margin:0'><div id='r'></div></body>",
            "#r { position: absolute; left: 0; top: 0; width: 10px; height: 10px; background: #f00; transform: translateX(50vw) }",
            (100, 40),
        );
        assert!(opaque_at(&p, 55, 5, [255, 0, 0]), "vw resolved against the box: {:?}", px(&p, 55, 5));
        assert!(opaque_at(&p, 7, 5, [255, 255, 255]));
    }

    #[test]
    fn background_image_is_clipped_to_its_element() {
        let dom = Dom::parse("<body style='margin:0;background:#fff'><div id='a'></div><div id='b'></div></body>");
        let sheets = parse_stylesheet("#a { width: 10px; height: 10px; background: url(pic.png) left top } #b { height: 20px }", (60.0, 60.0));
        let styles = compute_styles(&dom, &sheets, (60, 60));
        let default_style = ComputedStyle::default();
        let mut images = HashMap::new();
        let mut img = Pixmap::new(20, 20).unwrap();
        img.fill(SkColor::from_rgba8(0, 200, 0, 255));
        images.insert(1u32, ImageAsset { pixmap: img });
        let mut resolved = HashMap::new();
        resolved.insert("pic.png".to_string(), 1u32);
        let node_canvas = HashMap::new();
        let canvases = HashMap::new();
        let ctx = RenderCtx {
            dom: &dom,
            styles: &styles,
            default_style: &default_style,
            viewport: (60, 60),
            images: &images,
            resolved_images: &resolved,
            node_canvas: &node_canvas,
            canvases: &canvases,
        };
        let p = render_page(&ctx);
        assert!(opaque_at(&p, 2, 2, [0, 200, 0]), "image drawn inside element: {:?}", px(&p, 2, 2));
        assert!(
            opaque_at(&p, 16, 16, [255, 255, 255]),
            "oversized auto background leaked outside its box: {:?}",
            px(&p, 16, 16)
        );
    }

    #[test]
    fn text_opacity_is_not_applied_twice() {
        let p = render(
            "<body style='margin:0;background:#000'><div id='t'>IIII</div></body>",
            "#t { color: #fff; font-size: 28px; opacity: 0.5; padding: 4px }",
            (120, 60),
        );
        let max = p.data().chunks(4).map(|c| c[0]).max().unwrap_or(0);
        assert!(max > 100 && max < 160, "50% white text should peak near 128, got {max}");
    }

    #[test]
    fn replaced_content_box_border_is_included_in_layout() {
        let dom = Dom::parse("<body style='margin:0'><img id='i' src='pic.png'></body>");
        let sheets = parse_stylesheet("#i { width: 20px; height: 20px; border: 5px solid #f00; box-sizing: content-box }", (100.0, 100.0));
        let styles = compute_styles(&dom, &sheets, (100, 100));
        let default_style = ComputedStyle::default();
        let mut images = HashMap::new();
        let mut img = Pixmap::new(4, 4).unwrap();
        img.fill(SkColor::from_rgba8(0, 0, 255, 255));
        images.insert(1u32, ImageAsset { pixmap: img });
        let mut resolved = HashMap::new();
        resolved.insert("pic.png".to_string(), 1u32);
        let node_canvas = HashMap::new();
        let canvases = HashMap::new();
        let ctx = RenderCtx {
            dom: &dom,
            styles: &styles,
            default_style: &default_style,
            viewport: (100, 100),
            images: &images,
            resolved_images: &resolved,
            node_canvas: &node_canvas,
            canvases: &canvases,
        };
        let p = render_page(&ctx);
        // Border box is 30x30: 5px red frame, then the blue image.
        assert!(opaque_at(&p, 2, 2, [255, 0, 0]), "border pixel: {:?}", px(&p, 2, 2));
        assert!(opaque_at(&p, 15, 15, [0, 0, 255]), "image pixel: {:?}", px(&p, 15, 15));
        assert!(opaque_at(&p, 27, 27, [255, 0, 0]), "bottom-right border: {:?}", px(&p, 27, 27));
        assert!(opaque_at(&p, 33, 15, [255, 255, 255]));
    }

    #[test]
    fn layout_rects_include_transforms() {
        let dom = Dom::parse("<body style='margin:0'><div id='c'></div></body>");
        let sheets = parse_stylesheet("#c { position: absolute; left: 50px; top: 50px; width: 20px; height: 10px; background: #00f; transform: translate(-50%, -50%); }", (100.0, 100.0));
        let styles = compute_styles(&dom, &sheets, (100, 100));
        let default_style = ComputedStyle::default();
        let images = HashMap::new();
        let resolved = HashMap::new();
        let node_canvas = HashMap::new();
        let canvases = HashMap::new();
        let ctx = RenderCtx {
            dom: &dom,
            styles: &styles,
            default_style: &default_style,
            viewport: (100, 100),
            images: &images,
            resolved_images: &resolved,
            node_canvas: &node_canvas,
            canvases: &canvases,
        };
        let rects = layout_rects(&ctx);
        let c = dom.get_element_by_id("c").unwrap();
        let r = rects.iter().find(|(n, _)| *n == c).map(|(_, r)| *r).unwrap();
        assert!((r.0 - 40.0).abs() < 0.01 && (r.1 - 45.0).abs() < 0.01, "transform not applied to rect: {r:?}");
        assert!((r.2 - 20.0).abs() < 0.01 && (r.3 - 10.0).abs() < 0.01, "{r:?}");
        assert_eq!(hit_test(&ctx, 45.0, 50.0), Some(c));
        assert_ne!(hit_test(&ctx, 20.0, 20.0), Some(c));
        let b = node_rect(&ctx, c).unwrap();
        assert!((b.0 - 40.0).abs() < 0.01 && (b.1 - 45.0).abs() < 0.01, "node_rect: {b:?}");
    }

    #[test]
    fn realistic_wallpaper_page_renders_expected_layers() {
        let html = "<body><div id='root'><div class='card'></div><div id='label'>HI</div></div></body>";
        let css = r#"
            html, body { margin: 0; height: 100%; overflow: hidden; background: #000; }
            #root { position: absolute; inset: 0; display: flex; flex-direction: column; justify-content: center; align-items: center; gap: 10px; background: linear-gradient(180deg, #000080, #000000); }
            .card { width: 60px; height: 20px; background: #ff6b3d; border-radius: 6px; margin: 0 auto; }
            #label { color: #fff; font-size: 14px; text-align: center; }
        "#;
        let p = render(html, css, (100, 80));
        // Top of the gradient is navy.
        let top = px(&p, 5, 4);
        assert!(top[2] > 60 && top[0] < 40, "gradient top: {top:?}");
        // The card is centred in the 80px column: 60x20 around y ~16..36.
        assert!(opaque_at(&p, 50, 26, [255, 107, 61]), "card: {:?}", px(&p, 50, 26));
        assert!(!opaque_at(&p, 5, 26, [255, 107, 61]), "card must not span the full row");
        // White label pixels appear below the card.
        let white_below = (44..80)
            .flat_map(|y| (0..100).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let v = px(&p, x, y);
                v[0] > 150 && v[1] > 150 && v[2] > 150
            })
            .count();
        assert!(white_below > 10, "label text missing ({white_below} white pixels)");
    }

    #[test]
    fn decorated_inline_elements_paint_their_box() {
        let p = render(
            "<body style='margin:0;background:#000'><div id='t'>A <span id='s'>B</span> C</div></body>",
            "#t { color: #fff; font-size: 14px } #s { background: #ffff00; color: #000; padding: 2px 4px }",
            (100, 30),
        );
        let yellow = p.data().chunks(4).filter(|c| c[0] > 200 && c[1] > 200 && c[2] < 60).count();
        assert!(yellow > 10, "decorated inline span background missing ({yellow} yellow pixels)");
    }

    #[test]
    fn deeply_nested_markup_renders_without_overflowing() {
        let html = format!("<body>{}x{}</body>", "<div>".repeat(1200), "</div>".repeat(1200));
        let p = render(&html, "body { margin: 0; background: #000 } div { color: #fff; font-size: 12px }", (80, 60));
        assert_eq!(p.width(), 80);
    }
}
