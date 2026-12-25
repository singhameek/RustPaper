//! CSS animations, transitions, `@keyframes`, `@font-face` and interpolated
//! computed styles.
//!
//! Everything here is pure and time-driven: the engine passes the virtual
//! clock (`now_ms`) in and gets back the animated styles. That keeps the
//! timing model deterministic and unit-testable without a display.

use std::collections::{BTreeMap, HashMap};

use crate::css::{
    apply_declarations, Color, ComputedStyle, Declaration, Length, Rule, Transform2D, TransformOp,
};

/// One `@keyframes` rule.
#[derive(Clone, Debug, Default)]
pub struct Keyframes {
    pub stops: Vec<KeyframeStop>,
}

/// One keyframe within a `@keyframes` rule.
#[derive(Clone, Debug)]
pub struct KeyframeStop {
    /// 0.0 = `from`, 1.0 = `to`.
    pub offset: f32,
    pub decls: Vec<Declaration>,
}

/// One local `@font-face` rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontFace {
    pub family: String,
    pub src: String,
}

/// Everything parsed from one `<style>` block.
#[derive(Clone, Debug, Default)]
pub struct Stylesheet {
    pub rules: Vec<Rule>,
    pub keyframes: BTreeMap<String, Keyframes>,
    pub font_faces: Vec<FontFace>,
}

/// Easing function of an animation or transition.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum TimingFunction {
    Linear,
    #[default]
    Ease,
    EaseIn,
    EaseOut,
    EaseInOut,
    CubicBezier(f32, f32, f32, f32),
    Steps(u32),
}

impl TimingFunction {
    /// Parses a timing function keyword or function. Unknown values give
    /// `None` so the caller keeps the previous value.
    pub fn parse(input: &str) -> Option<Self> {
        let s = input.trim().to_ascii_lowercase();
        if let Some(inner) = s.strip_prefix("cubic-bezier(").and_then(|r| r.strip_suffix(')')) {
            let nums: Vec<f32> = inner
                .split(',')
                .filter_map(|p| p.trim().parse::<f32>().ok())
                .collect();
            if nums.len() == 4 && nums.iter().all(|v| v.is_finite()) {
                return Some(TimingFunction::CubicBezier(nums[0], nums[1], nums[2], nums[3]));
            }
            return None;
        }
        if let Some(inner) = s.strip_prefix("steps(").and_then(|r| r.strip_suffix(')')) {
            let n = inner
                .split(',')
                .next()
                .and_then(|v| v.trim().parse::<u32>().ok())
                .unwrap_or(1)
                .clamp(1, 100);
            return Some(TimingFunction::Steps(n));
        }
        match s.as_str() {
            "linear" => Some(TimingFunction::Linear),
            "ease" => Some(TimingFunction::Ease),
            "ease-in" => Some(TimingFunction::EaseIn),
            "ease-out" => Some(TimingFunction::EaseOut),
            "ease-in-out" => Some(TimingFunction::EaseInOut),
            "step-start" => Some(TimingFunction::Steps(1)),
            "step-end" => Some(TimingFunction::Steps(1)),
            _ => None,
        }
    }

    /// Maps an input progress 0..=1 to the eased output progress 0..=1.
    pub fn apply(&self, t: f32) -> f32 {
        let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
        match *self {
            TimingFunction::Linear => t,
            TimingFunction::Ease => cubic_bezier(0.25, 0.1, 0.25, 1.0, t),
            TimingFunction::EaseIn => cubic_bezier(0.42, 0.0, 1.0, 1.0, t),
            TimingFunction::EaseOut => cubic_bezier(0.0, 0.0, 0.58, 1.0, t),
            TimingFunction::EaseInOut => cubic_bezier(0.42, 0.0, 0.58, 1.0, t),
            TimingFunction::CubicBezier(x1, y1, x2, y2) => cubic_bezier(x1, y1, x2, y2, t),
            TimingFunction::Steps(n) => {
                let n = n.max(1) as f32;
                (t * n).floor().min(n - 1.0) / n
            }
        }
    }
}

/// Solves a CSS cubic-bezier curve `(x1, y1, x2, y2)` at input `x` (0..=1).
fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    // Control points P0=(0,0), P1=(x1,y1), P2=(x2,y2), P3=(1,1).
    let x1 = x1.clamp(0.0, 1.0);
    let x2 = x2.clamp(0.0, 1.0);
    let sample_x = |t: f32| ((1.0 - 3.0 * x2 + 3.0 * x1) * t + (3.0 * x2 - 6.0 * x1)) * t * t + 3.0 * x1 * t;
    let sample_y = |t: f32| ((1.0 - 3.0 * y2 + 3.0 * y1) * t + (3.0 * y2 - 6.0 * y1)) * t * t + 3.0 * y1 * t;
    let slope_x = |t: f32| (3.0 * (1.0 - 3.0 * x2 + 3.0 * x1) * t + 2.0 * (3.0 * x2 - 6.0 * x1)) * t + 3.0 * x1;
    // Newton-Raphson first, bisection as a fallback.
    let mut t = x;
    for _ in 0..8 {
        let err = sample_x(t) - x;
        if err.abs() < 1e-5 {
            return sample_y(t).clamp(0.0, 1.0);
        }
        let d = slope_x(t);
        if d.abs() < 1e-6 {
            break;
        }
        t = (t - err / d).clamp(0.0, 1.0);
    }
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    let mut t = x;
    for _ in 0..20 {
        let cx = sample_x(t);
        if (cx - x).abs() < 1e-5 {
            break;
        }
        if cx < x {
            lo = t;
        } else {
            hi = t;
        }
        t = (lo + hi) * 0.5;
    }
    sample_y(t).clamp(0.0, 1.0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum AnimationDirection {
    #[default]
    Normal,
    Reverse,
    Alternate,
    AlternateReverse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum AnimationFill {
    #[default]
    None,
    Forwards,
    Backwards,
    Both,
}

/// One entry of the CSS `animation-*` properties.
#[derive(Clone, Debug, PartialEq)]
pub struct AnimationSpec {
    pub name: String,
    pub duration_ms: f32,
    pub delay_ms: f32,
    /// Iteration count; `f32::INFINITY` means `infinite`.
    pub iterations: f32,
    pub direction: AnimationDirection,
    pub fill: AnimationFill,
    pub timing: TimingFunction,
    pub paused: bool,
}

impl Default for AnimationSpec {
    fn default() -> Self {
        Self {
            name: String::new(),
            duration_ms: 0.0,
            delay_ms: 0.0,
            iterations: 1.0,
            direction: AnimationDirection::Normal,
            fill: AnimationFill::None,
            timing: TimingFunction::Ease,
            paused: false,
        }
    }
}

/// One entry of the CSS `transition-*` properties.
#[derive(Clone, Debug, PartialEq)]
pub struct TransitionSpec {
    /// Property name (`"opacity"`, `"transform"`, ...) or `"all"`.
    pub property: String,
    pub duration_ms: f32,
    pub delay_ms: f32,
    pub timing: TimingFunction,
}

impl Default for TransitionSpec {
    fn default() -> Self {
        Self {
            property: "all".to_string(),
            duration_ms: 0.0,
            delay_ms: 0.0,
            timing: TimingFunction::Ease,
        }
    }
}

/// Splits a comma-separated CSS value list at top level.
fn split_layers(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut current = String::new();
    for ch in value.chars() {
        match ch {
            '(' => {
                depth += 1;
                current.push(ch);
            }
            ')' => {
                depth -= 1;
                current.push(ch);
            }
            ',' if depth <= 0 => {
                out.push(std::mem::take(&mut current));
            }
            _ => current.push(ch),
        }
    }
    out.push(current);
    out.into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Splits a value into whitespace-separated tokens, keeping functions and
/// quoted strings intact.
fn tokens(value: &str) -> Vec<String> {
    crate::css::split_value_tokens(value)
}

fn unquote(s: &str) -> String {
    s.trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim()
        .to_string()
}

/// Parses a CSS time (`300ms`, `0.5s`, `1.2s`). Bare numbers are invalid in
/// CSS time properties and give `None`.
pub fn parse_time_ms(input: &str) -> Option<f32> {
    let s = input.trim().to_ascii_lowercase();
    let (num, scale) = match s.strip_suffix("ms") {
        Some(v) => (v, 1.0),
        None => (s.strip_suffix('s')?, 1000.0),
    };
    let n: f32 = num.trim().parse().ok()?;
    if !n.is_finite() {
        return None;
    }
    Some(n * scale)
}

fn parse_direction(s: &str) -> Option<AnimationDirection> {
    match s.trim().to_ascii_lowercase().as_str() {
        "normal" => Some(AnimationDirection::Normal),
        "reverse" => Some(AnimationDirection::Reverse),
        "alternate" => Some(AnimationDirection::Alternate),
        "alternate-reverse" => Some(AnimationDirection::AlternateReverse),
        _ => None,
    }
}

fn parse_fill(s: &str) -> Option<AnimationFill> {
    match s.trim().to_ascii_lowercase().as_str() {
        "none" => Some(AnimationFill::None),
        "forwards" => Some(AnimationFill::Forwards),
        "backwards" => Some(AnimationFill::Backwards),
        "both" => Some(AnimationFill::Both),
        _ => None,
    }
}

fn parse_iterations(s: &str) -> Option<f32> {
    let s = s.trim().to_ascii_lowercase();
    if s == "infinite" {
        return Some(f32::INFINITY);
    }
    s.parse::<f32>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
}

/// Parses one layer of the `animation` shorthand.
pub fn parse_animation_layer(layer: &str) -> AnimationSpec {
    let mut spec = AnimationSpec::default();
    let mut saw_time = 0;
    for tok in tokens(layer) {
        let lower = tok.to_ascii_lowercase();
        if let Some(ms) = parse_time_ms(&lower) {
            if saw_time == 0 {
                spec.duration_ms = ms.max(0.0);
            } else if saw_time == 1 {
                spec.delay_ms = ms;
            }
            saw_time += 1;
            continue;
        }
        if let Some(timing) = TimingFunction::parse(&lower) {
            spec.timing = timing;
            continue;
        }
        if let Some(dir) = parse_direction(&lower) {
            spec.direction = dir;
            continue;
        }
        if let Some(fill) = parse_fill(&lower) {
            spec.fill = fill;
            continue;
        }
        if lower == "running" {
            spec.paused = false;
            continue;
        }
        if lower == "paused" {
            spec.paused = true;
            continue;
        }
        if let Some(iter) = parse_iterations(&lower) {
            spec.iterations = iter;
            continue;
        }
        if lower == "none" && spec.name.is_empty() {
            continue;
        }
        if spec.name.is_empty() {
            spec.name = unquote(&tok);
        }
    }
    spec
}

/// Parses one layer of the `transition` shorthand.
pub fn parse_transition_layer(layer: &str) -> TransitionSpec {
    let mut spec = TransitionSpec::default();
    let mut saw_time = 0;
    let mut saw_property = false;
    for tok in tokens(layer) {
        let lower = tok.to_ascii_lowercase();
        if let Some(ms) = parse_time_ms(&lower) {
            if saw_time == 0 {
                spec.duration_ms = ms.max(0.0);
            } else if saw_time == 1 {
                spec.delay_ms = ms;
            }
            saw_time += 1;
            continue;
        }
        if let Some(timing) = TimingFunction::parse(&lower) {
            spec.timing = timing;
            continue;
        }
        if !saw_property {
            spec.property = lower;
            saw_property = true;
        }
    }
    spec
}

fn resize_specs<T: Default + Clone>(list: &mut Vec<T>, len: usize) {
    if list.len() < len {
        list.resize(len, T::default());
    } else if list.len() > len {
        list.truncate(len);
    }
}

fn comma_layers(value: &str) -> Vec<String> {
    let layers = split_layers(value);
    if layers.is_empty() {
        vec![value.trim().to_string()]
    } else {
        layers
    }
}

/// Applies one `animation` or `animation-*` declaration to the style list.
pub fn apply_animation_property(animations: &mut Vec<AnimationSpec>, name: &str, value: &str) {
    let lower_value = value.trim().to_ascii_lowercase();
    if name == "animation" {
        if lower_value == "none" {
            animations.clear();
            return;
        }
        let mut out = Vec::new();
        for layer in comma_layers(value) {
            let spec = parse_animation_layer(&layer);
            if !spec.name.is_empty() {
                out.push(spec);
            }
        }
        *animations = out;
        return;
    }
    let layers = comma_layers(value);
    if name != "animation-name" && name != "animation-play-state" {
        resize_specs(animations, layers.len());
    }
    for (i, layer) in layers.iter().enumerate() {
        let lower = layer.trim().to_ascii_lowercase();
        match name {
            "animation-name" => {
                if animations.len() <= i {
                    animations.resize(i + 1, AnimationSpec::default());
                }
                animations[i].name = if lower == "none" { String::new() } else { unquote(layer) };
            }
            "animation-duration" => {
                if let Some(spec) = animations.get_mut(i) {
                    spec.duration_ms = parse_time_ms(&lower).unwrap_or(0.0).max(0.0);
                }
            }
            "animation-delay" => {
                if let Some(spec) = animations.get_mut(i) {
                    spec.delay_ms = parse_time_ms(&lower).unwrap_or(0.0);
                }
            }
            "animation-iteration-count" => {
                if let Some(spec) = animations.get_mut(i) {
                    if let Some(v) = parse_iterations(&lower) {
                        spec.iterations = v;
                    }
                }
            }
            "animation-direction" => {
                if let Some(spec) = animations.get_mut(i) {
                    if let Some(v) = parse_direction(&lower) {
                        spec.direction = v;
                    }
                }
            }
            "animation-fill-mode" => {
                if let Some(spec) = animations.get_mut(i) {
                    if let Some(v) = parse_fill(&lower) {
                        spec.fill = v;
                    }
                }
            }
            "animation-timing-function" => {
                if let Some(spec) = animations.get_mut(i) {
                    if let Some(v) = TimingFunction::parse(&lower) {
                        spec.timing = v;
                    }
                }
            }
            "animation-play-state" => {
                if let Some(spec) = animations.get_mut(i) {
                    spec.paused = lower == "paused";
                }
            }
            _ => {}
        }
    }
    if name == "animation-name" {
        animations.retain(|a| !a.name.is_empty());
    }
}

/// Applies one `transition` or `transition-*` declaration.
pub fn apply_transition_property(transitions: &mut Vec<TransitionSpec>, name: &str, value: &str) {
    let lower_value = value.trim().to_ascii_lowercase();
    if name == "transition" {
        if lower_value == "none" {
            transitions.clear();
            return;
        }
        let mut out = Vec::new();
        for layer in comma_layers(value) {
            let spec = parse_transition_layer(&layer);
            if spec.duration_ms > 0.0 || spec.delay_ms != 0.0 {
                out.push(spec);
            }
        }
        *transitions = out;
        return;
    }
    if name == "transition-property" && lower_value == "none" {
        transitions.clear();
        return;
    }
    let layers = comma_layers(value);
    resize_specs(transitions, layers.len());
    for (i, layer) in layers.iter().enumerate() {
        let lower = layer.trim().to_ascii_lowercase();
        match name {
            "transition-property" => {
                if let Some(spec) = transitions.get_mut(i) {
                    spec.property = lower;
                }
            }
            "transition-duration" => {
                if let Some(spec) = transitions.get_mut(i) {
                    spec.duration_ms = parse_time_ms(&lower).unwrap_or(0.0).max(0.0);
                }
            }
            "transition-delay" => {
                if let Some(spec) = transitions.get_mut(i) {
                    spec.delay_ms = parse_time_ms(&lower).unwrap_or(0.0);
                }
            }
            "transition-timing-function" => {
                if let Some(spec) = transitions.get_mut(i) {
                    if let Some(v) = TimingFunction::parse(&lower) {
                        spec.timing = v;
                    }
                }
            }
            _ => {}
        }
    }
    transitions.retain(|t| t.duration_ms > 0.0);
}

/// True when the animation still needs time ticks at `time_ms` (it is inside
/// its active interval or waiting for its delay to elapse).
pub fn animation_is_running(spec: &AnimationSpec, time_ms: f64) -> bool {
    if spec.name.is_empty() || spec.paused || spec.duration_ms <= 0.0 || !spec.duration_ms.is_finite() {
        return false;
    }
    if spec.iterations <= 0.0 {
        return false;
    }
    let t = time_ms - spec.delay_ms as f64;
    if t < 0.0 {
        return true;
    }
    if spec.iterations.is_infinite() {
        return true;
    }
    t < spec.duration_ms as f64 * spec.iterations as f64
}

/// Progress of `spec` at `time_ms`, or `None` when the animation does not
/// affect the element at that time (before/after its active interval and
/// without a matching fill mode).
pub fn animation_progress(spec: &AnimationSpec, time_ms: f64) -> Option<f32> {
    if spec.name.is_empty() || spec.iterations <= 0.0 {
        return None;
    }
    let t = time_ms - spec.delay_ms as f64;
    if t < 0.0 {
        return match spec.fill {
            AnimationFill::Backwards | AnimationFill::Both => Some(0.0),
            _ => None,
        };
    }
    let dur = spec.duration_ms as f64;
    if dur <= 0.0 || dur.is_nan() {
        // A zero-duration animation jumps straight to its end state.
        return Some(1.0);
    }
    let infinite = spec.iterations.is_infinite();
    let total = if infinite { f64::INFINITY } else { dur * spec.iterations as f64 };
    if t >= total {
        return match spec.fill {
            AnimationFill::Forwards | AnimationFill::Both => Some(1.0),
            _ => None,
        };
    }
    let iteration = (t / dur).floor();
    let local = ((t - iteration * dur) / dur).clamp(0.0, 1.0) as f32;
    let even = (iteration as i64) % 2 == 0;
    let forward = match spec.direction {
        AnimationDirection::Normal => true,
        AnimationDirection::Reverse => false,
        AnimationDirection::Alternate => even,
        AnimationDirection::AlternateReverse => !even,
    };
    let input = if forward { local } else { 1.0 - local };
    Some(spec.timing.apply(input))
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn lerp_color(a: Color, b: Color, t: f32) -> Color {
    Color::new(
        lerp(a.r, b.r, t),
        lerp(a.g, b.g, t),
        lerp(a.b, b.b, t),
        lerp(a.a, b.a, t),
    )
}

fn lerp_transform(a: &Transform2D, b: &Transform2D, t: f32) -> Transform2D {
    let compatible = a.ops.len() == b.ops.len()
        && a.ops.iter().zip(&b.ops).all(|(x, y)| {
            matches!(
                (x, y),
                (TransformOp::Translate(..), TransformOp::Translate(..))
                    | (TransformOp::Rotate(_), TransformOp::Rotate(_))
                    | (TransformOp::Scale(..), TransformOp::Scale(..))
            )
        });
    if !compatible {
        return if t < 0.5 { a.clone() } else { b.clone() };
    }
    let ops = a
        .ops
        .iter()
        .zip(&b.ops)
        .map(|(x, y)| match (x, y) {
            (TransformOp::Translate(x1, y1), TransformOp::Translate(x2, y2)) => {
                TransformOp::Translate(Length::lerp(*x1, *x2, t), Length::lerp(*y1, *y2, t))
            }
            (TransformOp::Rotate(a1), TransformOp::Rotate(a2)) => {
                TransformOp::Rotate(lerp(*a1, *a2, t))
            }
            (TransformOp::Scale(x1, y1), TransformOp::Scale(x2, y2)) => {
                TransformOp::Scale(lerp(*x1, *x2, t), lerp(*y1, *y2, t))
            }
            _ => x.clone(),
        })
        .collect();
    Transform2D {
        ops,
        origin: b.origin,
    }
}

fn lerp_opt_len(a: Option<Length>, b: Option<Length>, t: f32) -> Option<Length> {
    match (a, b) {
        (Some(x), Some(y)) => Some(Length::lerp(x, y, t)),
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    }
}

/// Blends every interpolable property of `a` and `b` at fraction `t`.
pub fn interpolate_styles(a: &ComputedStyle, b: &ComputedStyle, t: f32) -> ComputedStyle {
    let t = t.clamp(0.0, 1.0);
    let mut out = if t < 0.5 { a.clone() } else { b.clone() };
    out.opacity = lerp(a.opacity, b.opacity, t).clamp(0.0, 1.0);
    out.transform = lerp_transform(&a.transform, &b.transform, t);
    out.color = lerp_color(a.color, b.color, t);
    out.background_color = lerp_color(a.background_color, b.background_color, t);
    for i in 0..4 {
        out.border_color[i] = lerp_color(a.border_color[i], b.border_color[i], t);
        out.border_width[i] = lerp(a.border_width[i], b.border_width[i], t);
        out.border_radius[i] = lerp(a.border_radius[i], b.border_radius[i], t);
        out.margin[i] = Length::lerp(a.margin[i], b.margin[i], t);
        out.padding[i] = Length::lerp(a.padding[i], b.padding[i], t);
        out.offsets[i] = lerp_opt_len(a.offsets[i], b.offsets[i], t);
    }
    out.width = lerp_opt_len(a.width, b.width, t);
    out.height = lerp_opt_len(a.height, b.height, t);
    out.min_width = lerp_opt_len(a.min_width, b.min_width, t);
    out.max_width = lerp_opt_len(a.max_width, b.max_width, t);
    out.min_height = lerp_opt_len(a.min_height, b.min_height, t);
    out.max_height = lerp_opt_len(a.max_height, b.max_height, t);
    out.font_size = lerp(a.font_size, b.font_size, t).max(1.0);
    out.letter_spacing = lerp(a.letter_spacing, b.letter_spacing, t);
    out.gap = lerp(a.gap, b.gap, t);
    out.flex_grow = lerp(a.flex_grow, b.flex_grow, t);
    out
}

fn base_keyframe_style(
    base: &ComputedStyle,
    decls: &[Declaration],
    root_font_size: f32,
    viewport: (f32, f32),
) -> ComputedStyle {
    let mut s = base.clone();
    s.animations.clear();
    s.transitions.clear();
    apply_declarations(&mut s, decls, root_font_size, viewport);
    s
}

/// Finds the surrounding keyframe stops for progress `p`.
fn surrounding_stops(kf: &Keyframes, p: f32) -> (Option<&KeyframeStop>, Option<&KeyframeStop>) {
    let mut from: Option<&KeyframeStop> = None;
    let mut to: Option<&KeyframeStop> = None;
    for stop in &kf.stops {
        if stop.offset <= p + 1e-6 && from.map(|f| stop.offset >= f.offset).unwrap_or(true) {
            from = Some(stop);
        }
        if stop.offset >= p - 1e-6 && to.map(|t| stop.offset <= t.offset).unwrap_or(true) {
            to = Some(stop);
        }
    }
    if from.is_none() {
        to = kf.stops.iter().min_by(|a, b| a.offset.total_cmp(&b.offset));
    }
    if to.is_none() {
        from = kf.stops.iter().max_by(|a, b| a.offset.total_cmp(&b.offset));
    }
    (from, to)
}

/// Computes the animated style for one element: keyframe animations first,
/// then active transitions.
fn animated_element_style(
    base: &ComputedStyle,
    keyframes: &BTreeMap<String, Keyframes>,
    time_ms: f64,
    root_font_size: f32,
    viewport: (f32, f32),
) -> ComputedStyle {
    if base.animations.iter().all(|a| a.name.is_empty()) {
        return base.clone();
    }
    let mut out = base.clone();
    for spec in &base.animations {
        if spec.name.is_empty() {
            continue;
        }
        let Some(kf) = keyframes.get(&spec.name) else {
            continue;
        };
        if kf.stops.is_empty() {
            continue;
        }
        let Some(p) = animation_progress(spec, time_ms) else {
            continue;
        };
        let (from_stop, to_stop) = surrounding_stops(kf, p);
        let from = from_stop
            .map(|s| base_keyframe_style(base, &s.decls, root_font_size, viewport))
            .unwrap_or_else(|| base.clone());
        let to = to_stop
            .map(|s| base_keyframe_style(base, &s.decls, root_font_size, viewport))
            .unwrap_or_else(|| base.clone());
        let (o0, o1) = (
            from_stop.map(|s| s.offset).unwrap_or(0.0),
            to_stop.map(|s| s.offset).unwrap_or(1.0),
        );
        let fraction = if o1 > o0 + 1e-6 {
            ((p - o0) / (o1 - o0)).clamp(0.0, 1.0)
        } else {
            1.0
        };
        out = interpolate_styles(&from, &to, fraction);
    }
    out
}

/// One running CSS transition on one node.
#[derive(Clone, Debug)]
struct TransitionTrack {
    property: String,
    start_ms: f64,
    duration_ms: f32,
    delay_ms: f32,
    timing: TimingFunction,
    from: ComputedStyle,
    to: ComputedStyle,
}

/// Active transitions, keyed by DOM node id.
#[derive(Default)]
pub struct TransitionState {
    tracks: HashMap<usize, Vec<TransitionTrack>>,
}

/// Properties that transitions and `all` cover.
pub const TRANSITION_PROPERTIES: &[&str] = &[
    "opacity",
    "transform",
    "color",
    "background-color",
    "border-color",
    "border-radius",
    "width",
    "height",
    "left",
    "top",
    "right",
    "bottom",
    "font-size",
    "letter-spacing",
    "gap",
];

fn property_differs(property: &str, a: &ComputedStyle, b: &ComputedStyle) -> bool {
    match property {
        "opacity" => (a.opacity - b.opacity).abs() > 1e-4,
        "transform" => a.transform != b.transform,
        "color" => a.color != b.color,
        "background-color" => a.background_color != b.background_color,
        "border-color" => a.border_color != b.border_color,
        "border-radius" => a.border_radius != b.border_radius,
        "width" => a.width != b.width,
        "height" => a.height != b.height,
        "left" => a.offsets[0] != b.offsets[0],
        "top" => a.offsets[1] != b.offsets[1],
        "right" => a.offsets[2] != b.offsets[2],
        "bottom" => a.offsets[3] != b.offsets[3],
        "font-size" => (a.font_size - b.font_size).abs() > 1e-4,
        "letter-spacing" => (a.letter_spacing - b.letter_spacing).abs() > 1e-4,
        "gap" => (a.gap - b.gap).abs() > 1e-4,
        _ => false,
    }
}

fn apply_property(out: &mut ComputedStyle, property: &str, a: &ComputedStyle, b: &ComputedStyle, t: f32) {
    let t = t.clamp(0.0, 1.0);
    match property {
        "opacity" => out.opacity = lerp(a.opacity, b.opacity, t).clamp(0.0, 1.0),
        "transform" => out.transform = lerp_transform(&a.transform, &b.transform, t),
        "color" => out.color = lerp_color(a.color, b.color, t),
        "background-color" => out.background_color = lerp_color(a.background_color, b.background_color, t),
        "border-color" => {
            for i in 0..4 {
                out.border_color[i] = lerp_color(a.border_color[i], b.border_color[i], t);
            }
        }
        "border-radius" => {
            for i in 0..4 {
                out.border_radius[i] = lerp(a.border_radius[i], b.border_radius[i], t);
            }
        }
        "width" => out.width = lerp_opt_len(a.width, b.width, t),
        "height" => out.height = lerp_opt_len(a.height, b.height, t),
        "left" => out.offsets[0] = lerp_opt_len(a.offsets[0], b.offsets[0], t),
        "top" => out.offsets[1] = lerp_opt_len(a.offsets[1], b.offsets[1], t),
        "right" => out.offsets[2] = lerp_opt_len(a.offsets[2], b.offsets[2], t),
        "bottom" => out.offsets[3] = lerp_opt_len(a.offsets[3], b.offsets[3], t),
        "font-size" => out.font_size = lerp(a.font_size, b.font_size, t).max(1.0),
        "letter-spacing" => out.letter_spacing = lerp(a.letter_spacing, b.letter_spacing, t),
        "gap" => out.gap = lerp(a.gap, b.gap, t),
        _ => {}
    }
}

impl TransitionState {
    /// Drops all running transitions.
    #[allow(dead_code)]
    pub fn clear(&mut self) {
        self.tracks.clear();
    }

    /// Compares the previous base styles with newly computed ones and starts a
    /// transition for every property covered by a `transition-*` declaration.
    pub fn on_base_change(
        &mut self,
        old: &[Option<ComputedStyle>],
        new: &[Option<ComputedStyle>],
        now_ms: f64,
    ) {
        for (node, new_style) in new.iter().enumerate() {
            let Some(new_style) = new_style else {
                self.tracks.remove(&node);
                continue;
            };
            let Some(old_style) = old.get(node).and_then(|s| s.as_ref()) else {
                continue;
            };
            // Specs on the new style win; fall back to the old style's specs
            // (removing a transition property still animates the current change).
            let specs: Vec<TransitionSpec> = if !new_style.transitions.is_empty() {
                new_style.transitions.clone()
            } else {
                old_style.transitions.clone()
            };
            if specs.is_empty() {
                continue;
            }
            for spec in specs {
                if spec.duration_ms <= 0.0 {
                    continue;
                }
                let properties: Vec<String> = if spec.property == "all" {
                    TRANSITION_PROPERTIES.iter().map(|s| s.to_string()).collect()
                } else {
                    vec![spec.property.clone()]
                };
                for property in properties {
                    // Start from the current animated value of that property.
                    let mut from = old_style.clone();
                    if let Some(existing) = self.current_node_style(node, old_style, now_ms) {
                        apply_property(&mut from, &property, old_style, &existing, 1.0);
                    }
                    if !property_differs(&property, old_style, new_style) {
                        continue;
                    }
                    let track = TransitionTrack {
                        property: property.clone(),
                        start_ms: now_ms,
                        duration_ms: spec.duration_ms,
                        delay_ms: spec.delay_ms,
                        timing: spec.timing,
                        from: from.clone(),
                        to: new_style.clone(),
                    };
                    let list = self.tracks.entry(node).or_default();
                    list.retain(|t| t.property != property);
                    list.push(track);
                }
            }
        }
        // Remove tracks for nodes that no longer exist.
        let len = new.len();
        self.tracks.retain(|node, _| *node < len);
    }

    /// The node's style with its active transitions applied at `now_ms`.
    fn current_node_style(
        &self,
        node: usize,
        base: &ComputedStyle,
        now_ms: f64,
    ) -> Option<ComputedStyle> {
        let list = self.tracks.get(&node)?;
        let mut style = base.clone();
        for track in list {
            let Some(t) = self.track_progress(track, now_ms) else {
                continue;
            };
            apply_property(&mut style, &track.property, &track.from, &track.to, t);
        }
        Some(style)
    }

    fn track_progress(&self, track: &TransitionTrack, now_ms: f64) -> Option<f32> {
        let elapsed = now_ms - track.start_ms;
        if elapsed < track.delay_ms as f64 {
            return Some(0.0);
        }
        let active = elapsed - track.delay_ms as f64;
        let dur = track.duration_ms as f64;
        if active >= dur {
            return None;
        }
        Some(track.timing.apply((active / dur).clamp(0.0, 1.0) as f32))
    }

    /// True while any transition still needs ticks at `now_ms`.
    pub fn is_active(&self, now_ms: f64) -> bool {
        self.tracks.values().any(|list| {
            list.iter().any(|track| {
                let elapsed = now_ms - track.start_ms;
                elapsed < track.delay_ms as f64 + track.duration_ms as f64
            })
        })
    }

    /// Applies active transitions to `styles` and removes finished tracks.
    pub fn apply(&mut self, styles: &mut [Option<ComputedStyle>], now_ms: f64) {
        let mut finished = Vec::new();
        for (node, list) in self.tracks.iter_mut() {
            let Some(style) = styles.get_mut(*node).and_then(|s| s.as_mut()) else {
                continue;
            };
            list.retain(|track| {
                let elapsed = now_ms - track.start_ms;
                let total = track.delay_ms as f64 + track.duration_ms as f64;
                if elapsed >= total {
                    // Final value is already the target base style.
                    finished.push((*node, track.property.clone()));
                    return false;
                }
                let progress = if elapsed < track.delay_ms as f64 {
                    0.0
                } else {
                    let active = elapsed - track.delay_ms as f64;
                    track.timing.apply((active / track.duration_ms as f64).clamp(0.0, 1.0) as f32)
                };
                apply_property(style, &track.property, &track.from, &track.to, progress);
                true
            });
        }
        for (node, _) in finished {
            if self.tracks.get(&node).map(|l| l.is_empty()).unwrap_or(false) {
                self.tracks.remove(&node);
            }
        }
    }
}

/// True when any element has a keyframe animation that needs ticks.
pub fn any_animation_running(
    styles: &[Option<ComputedStyle>],
    time_ms: f64,
) -> bool {
    styles.iter().flatten().any(|style| {
        style
            .animations
            .iter()
            .any(|spec| animation_is_running(spec, time_ms))
    })
}

/// Builds the animated style list for `now_ms`: keyframes per element, then
/// active transitions. Returns the styles and whether anything is animating.
pub fn apply_animation_layer(
    base: &[Option<ComputedStyle>],
    keyframes: &BTreeMap<String, Keyframes>,
    transitions: &mut TransitionState,
    time_ms: f64,
    root_font_size: f32,
    viewport: (f32, f32),
) -> (Vec<Option<ComputedStyle>>, bool) {
    let mut styles: Vec<Option<ComputedStyle>> = base
        .iter()
        .map(|s| {
            s.as_ref()
                .map(|style| animated_element_style(style, keyframes, time_ms, root_font_size, viewport))
        })
        .collect();
    transitions.apply(&mut styles, time_ms);
    let animating = any_animation_running(base, time_ms) || transitions.is_active(time_ms);
    (styles, animating)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::{compute_styles, parse_stylesheet_full, parse_stylesheet_reduced};
    use crate::html::Dom;

    fn render_style(css: &str, html: &str, time_ms: f64) -> (ComputedStyle, bool) {
        let sheet = parse_stylesheet_full(css, (1000.0, 1000.0), false);
        let dom = Dom::parse(html);
        let base = compute_styles(&dom, &sheet.rules, (1000, 1000));
        let node = dom.query_selector(dom.root, ".target").unwrap();
        let mut transitions = TransitionState::default();
        let (styles, animating) = apply_animation_layer(
            &base,
            &sheet.keyframes,
            &mut transitions,
            time_ms,
            16.0,
            (1000.0, 1000.0),
        );
        (styles[node].clone().unwrap(), animating)
    }

    #[test]
    fn timing_functions_map_endpoints_and_are_monotonic() {
        for f in [
            TimingFunction::Linear,
            TimingFunction::Ease,
            TimingFunction::EaseIn,
            TimingFunction::EaseOut,
            TimingFunction::EaseInOut,
            TimingFunction::CubicBezier(0.1, 0.8, 0.2, 1.0),
            TimingFunction::Steps(4),
        ] {
            assert!((f.apply(0.0) - 0.0).abs() < 1e-4, "{f:?}");
            if !matches!(f, TimingFunction::Steps(_)) {
                assert!((f.apply(1.0) - 1.0).abs() < 1e-4, "{f:?}");
            }
            let mut prev = 0.0;
            for i in 1..=20 {
                let v = f.apply(i as f32 / 20.0);
                assert!(v >= prev - 1e-4, "{f:?} decreased at {i}: {v} < {prev}");
                assert!((0.0..=1.0).contains(&v));
                prev = v;
            }
        }
        assert_eq!(TimingFunction::parse("linear"), Some(TimingFunction::Linear));
        assert_eq!(TimingFunction::parse("ease-in-out"), Some(TimingFunction::EaseInOut));
        assert_eq!(
            TimingFunction::parse("cubic-bezier(0.1, 0.2, 0.3, 0.4)"),
            Some(TimingFunction::CubicBezier(0.1, 0.2, 0.3, 0.4))
        );
        assert_eq!(TimingFunction::parse("steps(4, end)"), Some(TimingFunction::Steps(4)));
        assert_eq!(TimingFunction::parse("bogus"), None);
        assert_eq!(TimingFunction::Steps(4).apply(0.3), 0.25);
        assert!((TimingFunction::EaseIn.apply(0.5) - 0.5).abs() > 0.1, "ease-in is not linear");
    }

    #[test]
    fn parses_times_and_shorthands() {
        assert_eq!(parse_time_ms("250ms"), Some(250.0));
        assert_eq!(parse_time_ms("0.5s"), Some(500.0));
        assert_eq!(parse_time_ms("-1s"), Some(-1000.0));
        assert_eq!(parse_time_ms("500"), None);
        assert_eq!(parse_time_ms("fast"), None);

        let spec = parse_animation_layer("spin 2s ease-in 0.5s infinite alternate both");
        assert_eq!(spec.name, "spin");
        assert_eq!(spec.duration_ms, 2000.0);
        assert_eq!(spec.delay_ms, 500.0);
        assert_eq!(spec.iterations, f32::INFINITY);
        assert_eq!(spec.timing, TimingFunction::EaseIn);
        assert_eq!(spec.direction, AnimationDirection::Alternate);
        assert_eq!(spec.fill, AnimationFill::Both);
        assert!(!spec.paused);

        // Durations without a unit inside the shorthand are iteration counts.
        let two = parse_animation_layer("glow 1s 3");
        assert_eq!(two.duration_ms, 1000.0);
        assert_eq!(two.iterations, 3.0);
        assert_eq!(two.delay_ms, 0.0);
        assert_eq!(two.timing, TimingFunction::Ease);

        let idle = parse_animation_layer("paused pulse 500ms");
        assert_eq!(idle.name, "pulse");
        assert_eq!(idle.duration_ms, 500.0);
        assert!(idle.paused);

        let t = parse_transition_layer("background-color 300ms ease-out 50ms");
        assert_eq!(t.property, "background-color");
        assert_eq!(t.duration_ms, 300.0);
        assert_eq!(t.delay_ms, 50.0);
        assert_eq!(t.timing, TimingFunction::EaseOut);
    }

    #[test]
    fn longhand_properties_build_lists() {
        let mut list = Vec::new();
        apply_animation_property(&mut list, "animation-name", "a, b");
        apply_animation_property(&mut list, "animation-duration", "1s, 2s");
        apply_animation_property(&mut list, "animation-delay", "0s, 100ms");
        apply_animation_property(&mut list, "animation-iteration-count", "infinite, 2");
        apply_animation_property(&mut list, "animation-direction", "alternate, reverse");
        apply_animation_property(&mut list, "animation-timing-function", "linear, ease-in");
        apply_animation_property(&mut list, "animation-play-state", "running, paused");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "a");
        assert_eq!(list[0].duration_ms, 1000.0);
        assert_eq!(list[0].iterations, f32::INFINITY);
        assert_eq!(list[0].direction, AnimationDirection::Alternate);
        assert_eq!(list[1].name, "b");
        assert_eq!(list[1].duration_ms, 2000.0);
        assert_eq!(list[1].delay_ms, 100.0);
        assert_eq!(list[1].iterations, 2.0);
        assert!(list[1].paused);
        apply_animation_property(&mut list, "animation", "none");
        assert!(list.is_empty());

        let mut trans = Vec::new();
        apply_transition_property(&mut trans, "transition", "opacity 200ms linear, transform 1s");
        assert_eq!(trans.len(), 2);
        assert_eq!(trans[0].property, "opacity");
        assert_eq!(trans[0].duration_ms, 200.0);
        assert_eq!(trans[1].property, "transform");
        assert_eq!(trans[1].duration_ms, 1000.0);
        apply_transition_property(&mut trans, "transition-duration", "300ms, 0ms");
        assert_eq!(trans.len(), 1, "zero-duration entries are dropped");
        assert_eq!(trans[0].duration_ms, 300.0);
        apply_transition_property(&mut trans, "transition", "none");
        assert!(trans.is_empty());
    }

    #[test]
    fn keyframes_progress_directions_and_fill() {
        let css = r#"
            @keyframes slide {
                from { opacity: 0; left: 0px; }
                to { opacity: 1; left: 100px; }
            }
            .target { animation: slide 1000ms linear 1; }
        "#;
        let (s, animating) = render_style(css, "<div class='target'></div>", 0.0);
        assert!(animating);
        assert!((s.opacity - 0.0).abs() < 1e-4);
        assert_eq!(s.offsets[0], Some(Length::Px(0.0)));

        let (s, _) = render_style(css, "<div class='target'></div>", 500.0);
        assert!((s.opacity - 0.5).abs() < 1e-3, "opacity {}", s.opacity);
        let left = s.offsets[0].unwrap();
        assert_eq!(left, Length::Px(50.0));

        let (s, _) = render_style(css, "<div class='target'></div>", 999.0);
        assert!(s.opacity > 0.99);

        // Without a fill mode the element returns to its base style after the end.
        let (s, animating) = render_style(css, "<div class='target'></div>", 1500.0);
        assert!(!animating);
        assert_eq!(s.opacity, 1.0);
        assert_eq!(s.offsets[0], None);

        // With forwards fill the last frame sticks.
        let forwards = css.replace("linear 1;", "linear 1 forwards;");
        let (s, animating) = render_style(&forwards, "<div class='target'></div>", 1500.0);
        assert!(!animating);
        assert!((s.opacity - 1.0).abs() < 1e-4);
        assert_eq!(s.offsets[0], Some(Length::Px(100.0)));

        // Delay + backwards fill shows the first frame while waiting.
        let delayed = css.replace("linear 1;", "linear 1 500ms backwards;");
        let (s, animating) = render_style(&delayed, "<div class='target'></div>", 200.0);
        assert!(animating);
        assert!((s.opacity - 0.0).abs() < 1e-4);
        let (s, _) = render_style(&delayed, "<div class='target'></div>", 1000.0);
        assert!((s.opacity - 0.5).abs() < 1e-3);

        // Reverse direction plays from the end to the start.
        let reverse = css.replace("linear 1;", "linear 1 reverse;");
        let (s, _) = render_style(&reverse, "<div class='target'></div>", 250.0);
        assert!((s.opacity - 0.75).abs() < 1e-3);

        // Alternate: the second iteration runs backwards.
        let alternate = css.replace("linear 1;", "linear 2 alternate;");
        let (s, _) = render_style(&alternate, "<div class='target'></div>", 1250.0);
        assert!((s.opacity - 0.75).abs() < 1e-3);
        let (s, animating) = render_style(&alternate, "<div class='target'></div>", 2000.0);
        assert!(!animating);
        // Without a fill mode the element returns to its base style after the end.
        assert!((s.opacity - 1.0).abs() < 1e-4, "returns to the base style after two iterations");
        assert_eq!(s.offsets[0], None);
        // With backwards fill the start frame shows during the delay.
        let alternate_back = css.replace("linear 1;", "linear 2 alternate backwards;");
        let (s, _) = render_style(&alternate_back, "<div class='target'></div>", 750.0);
        assert!((s.opacity - 0.75).abs() < 1e-3, "second iteration reverses");
    }

    #[test]
    fn keyframe_percentages_transform_and_colors_interpolate() {
        let css = r#"
            @keyframes pulse {
                0%   { transform: scale(1) rotate(0deg); background-color: rgb(0, 0, 0); }
                50%  { transform: scale(2) rotate(180deg); background-color: rgb(255, 0, 0); }
                100% { transform: scale(1) rotate(360deg); background-color: rgb(0, 255, 0); }
            }
            .target { animation: pulse 4s linear infinite; width: 10px; }
        "#;
        let (s, animating) = render_style(css, "<div class='target'></div>", 1000.0);
        assert!(animating, "infinite animations keep running");
        let ops = &s.transform.ops;
        assert_eq!(ops.len(), 2);
        match (&ops[0], &ops[1]) {
            (TransformOp::Scale(sx, sy), TransformOp::Rotate(deg)) => {
                assert!((sx - 1.5).abs() < 1e-3 && (sy - 1.5).abs() < 1e-3);
                assert!((deg - 90.0).abs() < 1e-2, "rotation {deg}");
            }
            other => panic!("unexpected transform {other:?}"),
        }
        // Halfway to 50%: red at half intensity.
        assert!((s.background_color.r - 0.5).abs() < 0.02, "{:?}", s.background_color);
        assert!(s.background_color.g < 0.01);

        let (s, _) = render_style(css, "<div class='target'></div>", 3000.0);
        assert!((s.background_color.g - 0.5).abs() < 0.02, "{:?}", s.background_color);
    }

    #[test]
    fn transitions_start_on_change_and_finish() {
        let sheet = parse_stylesheet_full(
            ".target { opacity: 0; transition: opacity 400ms linear; }",
            (1000.0, 1000.0),
            false,
        );
        let dom = Dom::parse("<div class='target'></div>");
        let node = dom.query_selector(dom.root, ".target").unwrap();
        let mut transitions = TransitionState::default();
        let base_old = compute_styles(&dom, &sheet.rules, (1000, 1000));
        // Simulate the page changing the style: new rules with opacity 1.
        let sheet2 = parse_stylesheet_full(
            ".target { opacity: 1; transition: opacity 400ms linear; }",
            (1000.0, 1000.0),
            false,
        );
        let base_new = compute_styles(&dom, &sheet2.rules, (1000, 1000));
        transitions.on_base_change(&base_old, &base_new, 1000.0);
        assert!(transitions.is_active(1000.0));

        let (styles, animating) =
            apply_animation_layer(&base_new, &sheet2.keyframes, &mut transitions, 1000.0, 16.0, (1000.0, 1000.0));
        assert!(animating);
        assert!((styles[node].as_ref().unwrap().opacity - 0.0).abs() < 1e-4);

        let (styles, animating) =
            apply_animation_layer(&base_new, &sheet2.keyframes, &mut transitions, 1200.0, 16.0, (1000.0, 1000.0));
        assert!(animating);
        assert!((styles[node].as_ref().unwrap().opacity - 0.5).abs() < 1e-3);

        let (styles, animating) =
            apply_animation_layer(&base_new, &sheet2.keyframes, &mut transitions, 1500.0, 16.0, (1000.0, 1000.0));
        assert!(!animating, "transition finished");
        assert!((styles[node].as_ref().unwrap().opacity - 1.0).abs() < 1e-4);
        assert!(!transitions.is_active(1500.0));

        // No change means no transition.
        let mut unchanged = TransitionState::default();
        unchanged.on_base_change(&base_new, &base_new, 0.0);
        assert!(!unchanged.is_active(0.0));
    }

    #[test]
    fn media_query_prefers_reduced_motion_follows_the_flag() {
        let css = "@media (prefers-reduced-motion: reduce) { .target { opacity: 0.25; } }";
        let dom = Dom::parse("<div class='target'></div>");
        let node = dom.query_selector(dom.root, ".target").unwrap();
        let normal = parse_stylesheet_reduced(css, (800.0, 600.0), false);
        let reduced = parse_stylesheet_reduced(css, (800.0, 600.0), true);
        let normal_styles = compute_styles(&dom, &normal.rules, (800, 600));
        let reduced_styles = compute_styles(&dom, &reduced.rules, (800, 600));
        assert_eq!(normal_styles[node].as_ref().unwrap().opacity, 1.0);
        assert_eq!(reduced_styles[node].as_ref().unwrap().opacity, 0.25);
    }

    #[test]
    fn font_faces_are_collected_from_the_stylesheet() {
        let css = r#"
            @font-face { font-family: "My Display"; src: url("fonts/display.ttf") format("truetype"); }
            body { font-family: "My Display", sans-serif; }
        "#;
        let sheet = parse_stylesheet_full(css, (800.0, 600.0), false);
        assert_eq!(sheet.font_faces.len(), 1);
        assert_eq!(sheet.font_faces[0].family, "my display");
        assert_eq!(sheet.font_faces[0].src, "fonts/display.ttf");
        let dom = Dom::parse("<body>Hi</body>");
        let styles = compute_styles(&dom, &sheet.rules, (800, 600));
        assert_eq!(
            styles[dom.body].as_ref().unwrap().font_family.as_deref(),
            Some("my display")
        );
    }
}
