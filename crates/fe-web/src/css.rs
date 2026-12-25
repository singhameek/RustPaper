//! CSS support for the built-in web engine: colors, lengths, selectors,
//! stylesheet parsing, cascade and computed styles.
//!
//! The supported subset targets wallpaper pages: block and inline layout,
//! absolute/fixed/relative positioning, basic flexbox, backgrounds (colors,
//! gradients, images), borders, border radius, opacity, 2D transforms and
//! common text properties. Unsupported properties are ignored safely.

use std::collections::BTreeMap;

use crate::animation::{
    apply_animation_property, apply_transition_property, AnimationSpec, FontFace, KeyframeStop,
    Keyframes, Stylesheet, TransitionSpec,
};
use crate::html::{Dom, NodeId};

// ---------------------------------------------------------------------------
// Colors
// ---------------------------------------------------------------------------

/// Non-premultiplied RGBA color with components in 0..=1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const TRANSPARENT: Color = Color { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
    pub const BLACK: Color = Color { r: 0.0, g: 0.0, b: 0.0, a: 1.0 };
    pub const WHITE: Color = Color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 };

    pub fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        // Non-finite components (for example from `rgb(NaN, 0, 0)`) would
        // poison every later blend, so they collapse to zero.
        let fix = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        Self {
            r: fix(r),
            g: fix(g),
            b: fix(b),
            a: fix(a),
        }
    }

    pub fn from_u8(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self::new(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, a as f32 / 255.0)
    }

    /// Converts to a tiny-skia color, multiplying alpha by `alpha_mul`.
    pub fn to_skia(self, alpha_mul: f32) -> tiny_skia::Color {
        let a = (self.a * alpha_mul).clamp(0.0, 1.0);
        tiny_skia::Color::from_rgba(
            self.r.clamp(0.0, 1.0),
            self.g.clamp(0.0, 1.0),
            self.b.clamp(0.0, 1.0),
            a,
        )
        .unwrap_or(tiny_skia::Color::TRANSPARENT)
    }

    pub fn is_visible(self) -> bool {
        self.a > 0.001
    }

    /// CSS `rgb(...)`, `rgba(...)`, hex or named color.
    #[cfg(test)]
    pub fn parse(input: &str) -> Option<Color> {
        parse_color(input)
    }
}

fn named_color(name: &str) -> Option<Color> {
    let c = |r: u8, g: u8, b: u8| Some(Color::from_u8(r, g, b, 255));
    match name {
        "transparent" => Some(Color::TRANSPARENT),
        "black" => c(0, 0, 0),
        "white" => c(255, 255, 255),
        "red" => c(255, 0, 0),
        "lime" => c(0, 255, 0),
        "green" => c(0, 128, 0),
        "blue" => c(0, 0, 255),
        "yellow" => c(255, 255, 0),
        "cyan" | "aqua" => c(0, 255, 255),
        "magenta" | "fuchsia" => c(255, 0, 255),
        "silver" => c(192, 192, 192),
        "gray" | "grey" => c(128, 128, 128),
        "maroon" => c(128, 0, 0),
        "olive" => c(128, 128, 0),
        "purple" => c(128, 0, 128),
        "teal" => c(0, 128, 128),
        "navy" => c(0, 0, 128),
        "orange" => c(255, 165, 0),
        "orangered" => c(255, 69, 0),
        "darkorange" => c(255, 140, 0),
        "coral" => c(255, 127, 80),
        "tomato" => c(255, 99, 71),
        "crimson" => c(220, 20, 60),
        "firebrick" => c(178, 34, 34),
        "darkred" => c(139, 0, 0),
        "brown" => c(165, 42, 42),
        "chocolate" => c(210, 105, 30),
        "sandybrown" => c(244, 164, 96),
        "tan" => c(210, 180, 140),
        "gold" => c(255, 215, 0),
        "khaki" => c(240, 230, 140),
        "pink" => c(255, 192, 203),
        "hotpink" => c(255, 105, 180),
        "deeppink" => c(255, 20, 147),
        "salmon" => c(250, 128, 114),
        "indigo" => c(75, 0, 130),
        "violet" => c(238, 130, 238),
        "orchid" => c(218, 112, 214),
        "plum" => c(221, 160, 221),
        "lavender" => c(230, 230, 250),
        "rebeccapurple" => c(102, 51, 153),
        "darkviolet" => c(148, 0, 211),
        "darkmagenta" => c(139, 0, 139),
        "blueviolet" => c(138, 43, 226),
        "slateblue" => c(106, 90, 205),
        "royalblue" => c(65, 105, 225),
        "steelblue" => c(70, 130, 180),
        "dodgerblue" => c(30, 144, 255),
        "deepskyblue" => c(0, 191, 255),
        "skyblue" => c(135, 206, 235),
        "lightblue" => c(173, 216, 230),
        "cadetblue" => c(95, 158, 160),
        "midnightblue" => c(25, 25, 112),
        "turquoise" => c(64, 224, 208),
        "darkturquoise" => c(0, 206, 209),
        "lightgreen" => c(144, 238, 144),
        "palegreen" => c(152, 251, 152),
        "springgreen" => c(0, 255, 127),
        "mediumseagreen" => c(60, 179, 113),
        "seagreen" => c(46, 139, 87),
        "forestgreen" => c(34, 139, 34),
        "darkgreen" => c(0, 100, 0),
        "yellowgreen" => c(154, 205, 50),
        "beige" => c(245, 245, 220),
        "ivory" => c(255, 255, 240),
        "wheat" => c(245, 222, 179),
        "whitesmoke" => c(245, 245, 245),
        "snow" => c(255, 250, 250),
        "gainsboro" => c(220, 220, 220),
        "lightgray" | "lightgrey" => c(211, 211, 211),
        "darkgray" | "darkgrey" => c(169, 169, 169),
        "dimgray" | "dimgrey" => c(105, 105, 105),
        "slategray" | "slategrey" => c(112, 128, 144),
        "lightslategray" | "lightslategrey" => c(119, 136, 153),
        _ => None,
    }
}

fn parse_channel(token: &str) -> Option<f32> {
    let t = token.trim();
    let v = if let Some(p) = t.strip_suffix('%') {
        p.trim().parse::<f32>().ok()? / 100.0
    } else {
        t.parse::<f32>().ok()? / 255.0
    };
    if v.is_finite() {
        Some(v.clamp(0.0, 1.0))
    } else {
        None
    }
}

fn parse_alpha(token: &str) -> Option<f32> {
    let t = token.trim();
    let v = if let Some(p) = t.strip_suffix('%') {
        p.trim().parse::<f32>().ok()? / 100.0
    } else {
        t.parse::<f32>().ok()?
    };
    if v.is_finite() {
        Some(v.clamp(0.0, 1.0))
    } else {
        None
    }
}

fn parse_hue(token: &str) -> Option<f32> {
    let t = token.trim().to_ascii_lowercase();
    let v = if let Some(v) = t.strip_suffix("deg") {
        v.trim().parse::<f32>().ok()?
    } else if let Some(v) = t.strip_suffix("turn") {
        v.trim().parse::<f32>().ok()? * 360.0
    } else if let Some(v) = t.strip_suffix("rad") {
        v.trim().parse::<f32>().ok()?.to_degrees()
    } else if let Some(v) = t.strip_suffix("grad") {
        v.trim().parse::<f32>().ok()? * 0.9
    } else {
        t.parse::<f32>().ok()?
    };
    if v.is_finite() {
        Some(v)
    } else {
        None
    }
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (f32, f32, f32) {
    let h = ((h % 360.0) + 360.0) % 360.0 / 360.0;
    let s = s.clamp(0.0, 1.0);
    let l = l.clamp(0.0, 1.0);
    if s <= f32::EPSILON {
        return (l, l, l);
    }
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let hue = |mut t: f32| {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    (hue(h + 1.0 / 3.0), hue(h), hue(h - 1.0 / 3.0))
}

pub fn parse_color(input: &str) -> Option<Color> {
    let s = input.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    if let Some(hex) = s.strip_prefix('#') {
        let digits: Vec<char> = hex.chars().collect();
        let h = |c: char| c.to_digit(16).map(|v| v as u8);
        return match digits.len() {
            3 | 4 => {
                let r = h(digits[0])?;
                let g = h(digits[1])?;
                let b = h(digits[2])?;
                let a = if digits.len() == 4 { h(digits[3])? } else { 15 };
                Some(Color::from_u8(r * 17, g * 17, b * 17, a * 17))
            }
            6 | 8 => {
                let byte = |i: usize| -> Option<u8> { Some(h(digits[i])? * 16 + h(digits[i + 1])?) };
                let r = byte(0)?;
                let g = byte(2)?;
                let b = byte(4)?;
                let a = if digits.len() == 8 { byte(6)? } else { 255 };
                Some(Color::from_u8(r, g, b, a))
            }
            _ => None,
        };
    }
    if let Some(open) = s.find('(') {
        if !s.ends_with(')') {
            return None;
        }
        let name = s[..open].trim();
        let inner = &s[open + 1..s.len() - 1];
        // Support both "r, g, b, a" and "r g b / a" syntax.
        let normalized = inner.replace('/', " ");
        let parts: Vec<&str> = normalized
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|p| !p.is_empty())
            .collect();
        return match name {
            "rgb" | "rgba" if parts.len() >= 3 => {
                // An invalid alpha (for example `NaN`) rejects the colour
                // instead of silently becoming opaque.
                let a = match parts.get(3) {
                    Some(p) => parse_alpha(p)?,
                    None => 1.0,
                };
                Some(Color::new(
                    parse_channel(parts[0])?,
                    parse_channel(parts[1])?,
                    parse_channel(parts[2])?,
                    a,
                ))
            }
            "hsl" | "hsla" if parts.len() >= 3 => {
                let h = parse_hue(parts[0])?;
                let sat = parts[1].trim_end_matches('%').parse::<f32>().ok()? / 100.0;
                let light = parts[2].trim_end_matches('%').parse::<f32>().ok()? / 100.0;
                if !sat.is_finite() || !light.is_finite() {
                    return None;
                }
                let a = match parts.get(3) {
                    Some(p) => parse_alpha(p)?,
                    None => 1.0,
                };
                let (r, g, b) = hsl_to_rgb(h, sat, light);
                Some(Color::new(r, g, b, a))
            }
            _ => None,
        };
    }
    named_color(&s)
}

// ---------------------------------------------------------------------------
// Lengths
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Length {
    Px(f32),
    Percent(f32),
    Em(f32),
    Rem(f32),
    Vw(f32),
    Vh(f32),
    Vmin(f32),
    Vmax(f32),
    Auto,
    /// A `calc()` expression: a linear combination of up to eight units.
    Calc(CalcLength),
}

/// Unit of one term in a `calc()` expression.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CalcUnit {
    Px,
    Percent,
    Em,
    Rem,
    Vw,
    Vh,
    Vmin,
    Vmax,
}

impl CalcUnit {
    fn from_length(length: Length) -> Option<(CalcUnit, f32)> {
        Some(match length {
            Length::Px(v) => (CalcUnit::Px, v),
            Length::Percent(v) => (CalcUnit::Percent, v),
            Length::Em(v) => (CalcUnit::Em, v),
            Length::Rem(v) => (CalcUnit::Rem, v),
            Length::Vw(v) => (CalcUnit::Vw, v),
            Length::Vh(v) => (CalcUnit::Vh, v),
            Length::Vmin(v) => (CalcUnit::Vmin, v),
            Length::Vmax(v) => (CalcUnit::Vmax, v),
            Length::Auto | Length::Calc(_) => return None,
        })
    }

    fn to_length(self, value: f32) -> Length {
        match self {
            CalcUnit::Px => Length::Px(value),
            CalcUnit::Percent => Length::Percent(value),
            CalcUnit::Em => Length::Em(value),
            CalcUnit::Rem => Length::Rem(value),
            CalcUnit::Vw => Length::Vw(value),
            CalcUnit::Vh => Length::Vh(value),
            CalcUnit::Vmin => Length::Vmin(value),
            CalcUnit::Vmax => Length::Vmax(value),
        }
    }
}

/// A parsed `calc()` expression: the sum of up to two unit terms (for
/// example `100% - 10px`). Kept small because [`Length`] is stored inline in
/// every computed style; expressions that need three or more different units
/// are not supported and parse as `None`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CalcLength {
    units: [CalcUnit; 2],
    values: [f32; 2],
    len: u8,
}

impl CalcLength {
    pub fn zero() -> Self {
        Self {
            units: [CalcUnit::Px; 2],
            values: [0.0; 2],
            len: 0,
        }
    }

    pub fn from_unit(unit: CalcUnit, value: f32) -> Self {
        let mut out = Self::zero();
        if value.is_finite() && value != 0.0 {
            out.units[0] = unit;
            out.values[0] = value;
            out.len = 1;
        }
        out
    }

    /// Adds another expression. Returns `None` when the sum would need more
    /// than two different units.
    pub fn add(mut self, other: CalcLength) -> Option<CalcLength> {
        for i in 0..other.len as usize {
            let unit = other.units[i];
            let value = other.values[i];
            let mut merged = false;
            for j in 0..self.len as usize {
                if self.units[j] == unit {
                    let sum = self.values[j] + value;
                    if sum == 0.0 || !sum.is_finite() {
                        // Drop the term and compact the list.
                        let last = self.len as usize - 1;
                        self.units[j] = self.units[last];
                        self.values[j] = self.values[last];
                        self.len -= 1;
                    } else {
                        self.values[j] = sum;
                    }
                    merged = true;
                    break;
                }
            }
            if !merged {
                if self.len as usize >= 2 {
                    return None;
                }
                self.units[self.len as usize] = unit;
                self.values[self.len as usize] = value;
                self.len += 1;
            }
        }
        Some(self)
    }

    pub fn scale(mut self, factor: f32) -> Self {
        if !factor.is_finite() {
            return Self::zero();
        }
        for i in 0..self.len as usize {
            self.values[i] *= factor;
        }
        for i in 0..self.len as usize {
            if self.values[i] == 0.0 || !self.values[i].is_finite() {
                let last = self.len as usize - 1;
                self.units[i] = self.units[last];
                self.values[i] = self.values[last];
                self.len -= 1;
            }
        }
        self
    }

    /// Compact form when only one unit remains, otherwise `Calc`.
    pub fn into_length(self) -> Length {
        match self.len {
            0 => Length::Px(0.0),
            1 => self.units[0].to_length(self.values[0]),
            _ => Length::Calc(self),
        }
    }
}

impl Length {
    /// Linear interpolation used by CSS animations and transitions. Combines
    /// different units into a `calc()` expression, so `left: 0` -> `left: 50%`
    /// animates correctly.
    pub fn lerp(a: Length, b: Length, t: f32) -> Length {
        if a == b {
            return a;
        }
        let t = t.clamp(0.0, 1.0);
        let (Some((ua, va)), Some((ub, vb))) = (CalcUnit::from_length(a), CalcUnit::from_length(b)) else {
            return if t < 0.5 { a } else { b };
        };
        let mut acc = CalcLength::zero();
        if t < 1.0 {
            match acc.add(CalcLength::from_unit(ua, va * (1.0 - t))) {
                Some(next) => acc = next,
                None => return if t < 0.5 { a } else { b },
            }
        }
        if t > 0.0 {
            match acc.add(CalcLength::from_unit(ub, vb * t)) {
                Some(next) => acc = next,
                None => return if t < 0.5 { a } else { b },
            }
        }
        acc.into_length()
    }

    pub fn parse(input: &str) -> Option<Length> {
        let s = input.trim().to_ascii_lowercase();
        if s.is_empty() {
            return None;
        }
        if let Some(inner) = s.strip_prefix("calc(").and_then(|r| r.strip_suffix(')')) {
            let mut parser = CalcParser { s: inner.as_bytes(), pos: 0 };
            let value = parser.expr()?;
            parser.skip_ws();
            if parser.pos != inner.len() {
                return None;
            }
            return Some(value.into_length());
        }
        if s == "auto" {
            return Some(Length::Auto);
        }
        let split = s.find(|c: char| c.is_ascii_alphabetic() || c == '%').unwrap_or(s.len());
        let (num, unit) = s.split_at(split);
        let num: f32 = num.trim().parse().ok()?;
        if !num.is_finite() {
            return None;
        }
        Some(match unit.trim() {
            "" | "px" => Length::Px(num),
            "%" => Length::Percent(num),
            "em" => Length::Em(num),
            "rem" => Length::Rem(num),
            "vw" => Length::Vw(num),
            "vh" => Length::Vh(num),
            "vmin" => Length::Vmin(num),
            "vmax" => Length::Vmax(num),
            "pt" => Length::Px(num * 96.0 / 72.0),
            "in" => Length::Px(num * 96.0),
            "cm" => Length::Px(num * 96.0 / 2.54),
            "mm" => Length::Px(num * 96.0 / 25.4),
            "ch" => Length::Px(num * 8.0),
            "ex" => Length::Px(num * 8.0),
            _ => return None,
        })
    }

    pub fn is_auto(self) -> bool {
        matches!(self, Length::Auto)
    }

    pub fn px(self) -> Option<f32> {
        match self {
            Length::Px(v) => Some(v),
            _ => None,
        }
    }
}

/// Recursive-descent parser for the linear `calc()` subset: `+`, `-`, `*`
/// (by a number), `/` (by a non-zero number) and parentheses.
struct CalcParser<'a> {
    s: &'a [u8],
    pos: usize,
}

impl CalcParser<'_> {
    fn skip_ws(&mut self) {
        while self.pos < self.s.len() && self.s[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.s.get(self.pos).copied()
    }

    fn expr(&mut self) -> Option<CalcLength> {
        let mut value = self.term()?;
        loop {
            match self.peek() {
                Some(b'+') => {
                    self.pos += 1;
                    value = value.add(self.term()?)?;
                }
                Some(b'-') => {
                    self.pos += 1;
                    value = value.add(self.term()?.scale(-1.0))?;
                }
                _ => return Some(value),
            }
        }
    }

    fn term(&mut self) -> Option<CalcLength> {
        let mut value = self.factor()?;
        loop {
            match self.peek() {
                Some(b'*') => {
                    self.pos += 1;
                    let factor = self.number()?;
                    value = value.scale(factor);
                }
                Some(b'/') => {
                    self.pos += 1;
                    let divisor = self.number()?;
                    if divisor == 0.0 || !divisor.is_finite() {
                        return None;
                    }
                    value = value.scale(1.0 / divisor);
                }
                _ => return Some(value),
            }
        }
    }

    fn factor(&mut self) -> Option<CalcLength> {
        match self.peek()? {
            b'(' => {
                self.pos += 1;
                let inner = self.expr()?;
                if self.peek()? != b')' {
                    return None;
                }
                self.pos += 1;
                Some(inner)
            }
            b'+' => {
                self.pos += 1;
                self.factor()
            }
            b'-' => {
                self.pos += 1;
                Some(self.factor()?.scale(-1.0))
            }
            _ => self.dimension(),
        }
    }

    fn number(&mut self) -> Option<f32> {
        self.skip_ws();
        let start = self.pos;
        while self.pos < self.s.len()
            && (self.s[self.pos].is_ascii_digit() || self.s[self.pos] == b'.')
        {
            self.pos += 1;
        }
        if self.pos == start {
            return None;
        }
        let text = std::str::from_utf8(&self.s[start..self.pos]).ok()?;
        if text.matches('.').count() > 1 {
            return None;
        }
        text.parse::<f32>().ok().filter(|v| v.is_finite())
    }

    fn dimension(&mut self) -> Option<CalcLength> {
        let value = self.number()?;
        self.skip_ws();
        let start = self.pos;
        if self.pos < self.s.len() && self.s[self.pos] == b'%' {
            self.pos += 1;
            return Some(CalcLength::from_unit(CalcUnit::Percent, value));
        }
        while self.pos < self.s.len() && self.s[self.pos].is_ascii_alphabetic() {
            self.pos += 1;
        }
        let unit = std::str::from_utf8(&self.s[start..self.pos]).ok()?;
        let (unit, factor) = match unit {
            "" => (CalcUnit::Px, 1.0),
            "px" => (CalcUnit::Px, 1.0),
            "em" => (CalcUnit::Em, 1.0),
            "rem" => (CalcUnit::Rem, 1.0),
            "vw" => (CalcUnit::Vw, 1.0),
            "vh" => (CalcUnit::Vh, 1.0),
            "vmin" => (CalcUnit::Vmin, 1.0),
            "vmax" => (CalcUnit::Vmax, 1.0),
            "pt" => (CalcUnit::Px, 96.0 / 72.0),
            "in" => (CalcUnit::Px, 96.0),
            "cm" => (CalcUnit::Px, 96.0 / 2.54),
            "mm" => (CalcUnit::Px, 96.0 / 25.4),
            "ch" | "ex" => (CalcUnit::Px, 8.0),
            _ => return None,
        };
        Some(CalcLength::from_unit(unit, value * factor))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct LengthCtx {
    pub percent: Option<f32>,
    pub font_size: f32,
    pub root_font_size: f32,
    pub vw: f32,
    pub vh: f32,
}

/// Largest resolved length (pixels, or percent multiplier before scaling).
/// Keeps absurd CSS values like `left: 1e30px` from overflowing geometry.
const MAX_RESOLVED_LENGTH: f32 = 1.0e6;

impl LengthCtx {
    pub fn resolve(&self, length: Length) -> Option<f32> {
        let v = match length {
            Length::Px(v) => v,
            Length::Percent(p) => self.percent? * p / 100.0,
            Length::Em(v) => v * self.font_size,
            Length::Rem(v) => v * self.root_font_size,
            Length::Vw(v) => v * self.vw / 100.0,
            Length::Vh(v) => v * self.vh / 100.0,
            Length::Vmin(v) => v * self.vw.min(self.vh) / 100.0,
            Length::Vmax(v) => v * self.vw.max(self.vh) / 100.0,
            Length::Auto => return None,
            Length::Calc(calc) => {
                let mut total = 0.0f32;
                for i in 0..calc.len as usize {
                    let unit = calc.units[i];
                    let value = calc.values[i];
                    let resolved = match unit {
                        CalcUnit::Px => value,
                        CalcUnit::Percent => self.percent? * value / 100.0,
                        CalcUnit::Em => value * self.font_size,
                        CalcUnit::Rem => value * self.root_font_size,
                        CalcUnit::Vw => value * self.vw / 100.0,
                        CalcUnit::Vh => value * self.vh / 100.0,
                        CalcUnit::Vmin => value * self.vw.min(self.vh) / 100.0,
                        CalcUnit::Vmax => value * self.vw.max(self.vh) / 100.0,
                    };
                    total += resolved;
                }
                total
            }
        };
        if v.is_finite() {
            Some(v.clamp(-MAX_RESOLVED_LENGTH, MAX_RESOLVED_LENGTH))
        } else {
            None
        }
    }
}

// ---------------------------------------------------------------------------
// Selectors
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Combinator {
    Descendant,
    Child,
    Adjacent,
    GeneralSibling,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Selector {
    pub parts: Vec<SelectorPart>,
    pub specificity: (u32, u32, u32),
    pub unsupported: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SelectorPart {
    /// Relationship between this part and the previous (left) part.
    pub combinator: Combinator,
    pub compound: Compound,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Compound {
    pub tag: Option<String>,
    pub id: Option<String>,
    pub classes: Vec<String>,
    pub attrs: Vec<AttrSelector>,
    pub pseudos: Vec<Pseudo>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AttrSelector {
    pub name: String,
    pub op: Option<AttrOp>,
    pub value: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttrOp {
    Equals,
    Includes,
    DashMatch,
    Prefix,
    Suffix,
    Substring,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Pseudo {
    FirstChild,
    LastChild,
    OnlyChild,
    NthChild(i32, i32),
    Root,
    Empty,
    Not(Box<Compound>),
    Is(Vec<Compound>),
    Never,
}

fn read_balanced(s: &str, open_idx: usize) -> Option<(String, usize)> {
    // `open_idx` points at '('.
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    let mut i = open_idx;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some((s[open_idx + 1..i].to_string(), i + 1));
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn parse_nth(arg: &str) -> Option<(i32, i32)> {
    let s = arg.trim().to_ascii_lowercase().replace(' ', "");
    match s.as_str() {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 0)),
        _ => {}
    }
    if let Some(n) = s.strip_prefix("n") {
        // "n", "n+3", "n-2"
        let b = if n.is_empty() { 0 } else { n.parse::<i32>().ok()? };
        return Some((1, b));
    }
    if let Some(n) = s.strip_prefix("-n") {
        let b = if n.is_empty() { 0 } else { n.parse::<i32>().ok()? };
        return Some((-1, b));
    }
    if let Some(pos) = s.find('n') {
        let a: i32 = s[..pos].parse().ok()?;
        let rest = &s[pos + 1..];
        let b = if rest.is_empty() { 0 } else { rest.parse::<i32>().ok()? };
        return Some((a, b));
    }
    s.parse::<i32>().ok().map(|b| (0, b))
}

fn parse_compound(s: &str) -> Option<(Compound, usize, bool)> {
    let mut compound = Compound::default();
    let mut unsupported = false;
    let mut i = 0usize;
    let bytes = s.as_bytes();
    // Optional tag or universal selector.
    if i < bytes.len() && bytes[i] != b'.' && bytes[i] != b'#' && bytes[i] != b'[' && bytes[i] != b':' {
        let start = i;
        while i < bytes.len() {
            let c = s[i..].chars().next()?;
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '*' || c >= '\u{80}' {
                i += c.len_utf8();
            } else {
                break;
            }
        }
        if i == start {
            return None;
        }
        let tag = s[start..i].to_ascii_lowercase();
        if tag != "*" {
            compound.tag = Some(tag);
        }
    }
    loop {
        if i >= bytes.len() {
            break;
        }
        match bytes[i] {
            b'#' => {
                i += 1;
                let start = i;
                while i < bytes.len() {
                    let c = s[i..].chars().next()?;
                    if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c >= '\u{80}' {
                        i += c.len_utf8();
                    } else {
                        break;
                    }
                }
                if i == start {
                    return None;
                }
                compound.id = Some(s[start..i].to_string());
            }
            b'.' => {
                i += 1;
                let start = i;
                while i < bytes.len() {
                    let c = s[i..].chars().next()?;
                    if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c >= '\u{80}' {
                        i += c.len_utf8();
                    } else {
                        break;
                    }
                }
                if i == start {
                    return None;
                }
                compound.classes.push(s[start..i].to_string());
            }
            b'[' => {
                let close = s[i..].find(']').map(|p| i + p)?;
                let inner = s[i + 1..close].trim();
                let (name, op, value) = if let Some(eq) = inner.find('=') {
                    // handle ~= |= ^= $= *=
                    let (op_start, op) = if eq > 0 {
                        match inner.as_bytes()[eq - 1] {
                            b'~' => (eq - 1, AttrOp::Includes),
                            b'|' => (eq - 1, AttrOp::DashMatch),
                            b'^' => (eq - 1, AttrOp::Prefix),
                            b'$' => (eq - 1, AttrOp::Suffix),
                            b'*' => (eq - 1, AttrOp::Substring),
                            _ => (eq, AttrOp::Equals),
                        }
                    } else {
                        (eq, AttrOp::Equals)
                    };
                    let name = inner[..op_start].trim().to_ascii_lowercase();
                    let mut val = inner[eq + 1..].trim().to_string();
                    if val.ends_with(" i") || val.ends_with(" I") {
                        val.truncate(val.len() - 2);
                        val = val.trim().to_string();
                    }
                    let val = unquote(&val).to_string();
                    (name, Some(op), val)
                } else {
                    (inner.to_ascii_lowercase(), None, String::new())
                };
                if name.is_empty() {
                    return None;
                }
                compound.attrs.push(AttrSelector { name, op, value });
                i = close + 1;
            }
            b':' => {
                let double = i + 1 < bytes.len() && bytes[i + 1] == b':';
                let name_start = i + if double { 2 } else { 1 };
                let mut j = name_start;
                while j < bytes.len() {
                    let c = s[j..].chars().next()?;
                    if c.is_ascii_alphanumeric() || c == '-' {
                        j += c.len_utf8();
                    } else {
                        break;
                    }
                }
                let name = s[name_start..j].to_ascii_lowercase();
                let mut arg = None;
                if j < bytes.len() && bytes[j] == b'(' {
                    let (inner, end) = read_balanced(s, j)?;
                    arg = Some(inner);
                    j = end;
                }
                i = j;
                if double || matches!(name.as_str(), "before" | "after" | "first-line" | "first-letter" | "placeholder" | "selection" | "marker") {
                    unsupported = true;
                    continue;
                }
                let pseudo = match name.as_str() {
                    "first-child" => Pseudo::FirstChild,
                    "last-child" => Pseudo::LastChild,
                    "only-child" => Pseudo::OnlyChild,
                    "root" => Pseudo::Root,
                    "empty" => Pseudo::Empty,
                    "nth-child" | "nth-last-child" => {
                        let (a, b) = arg.as_deref().and_then(parse_nth)?;
                        if name == "nth-child" {
                            Pseudo::NthChild(a, b)
                        } else {
                            // nth-last-child: approximate by matching only simple cases.
                            if a == 0 {
                                Pseudo::NthChild(0, -b) // never matches; rare in wallpapers
                            } else {
                                Pseudo::Never
                            }
                        }
                    }
                    "not" => {
                        let inner = arg.as_deref().unwrap_or("").trim();
                        match parse_compound(inner) {
                            Some((c, used, false)) if !inner.is_empty() && used == inner.len() => {
                                Pseudo::Not(Box::new(c))
                            }
                            _ => Pseudo::Never,
                        }
                    }
                    "is" | "where" | "matches" | "-webkit-any" => {
                        let list: Vec<Compound> = split_selector_list(arg.as_deref().unwrap_or(""))
                            .into_iter()
                            .filter_map(|p| {
                                let p = p.trim();
                                match parse_compound(p) {
                                    Some((c, used, false)) if used == p.len() && !p.is_empty() => Some(c),
                                    _ => None,
                                }
                            })
                            .collect();
                        if list.is_empty() {
                            Pseudo::Never
                        } else {
                            Pseudo::Is(list)
                        }
                    }
                    _ => Pseudo::Never,
                };
                compound.pseudos.push(pseudo);
            }
            _ => break,
        }
    }
    Some((compound, i, unsupported))
}

fn unquote(s: &str) -> &str {
    let t = s.trim();
    if t.len() >= 2 && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\''))) {
        &t[1..t.len() - 1]
    } else {
        t
    }
}

fn compound_specificity(c: &Compound) -> (u32, u32, u32) {
    let mut a = 0;
    let mut b = 0;
    let mut cc = 0;
    if c.id.is_some() {
        a += 1;
    }
    b += c.classes.len() as u32 + c.attrs.len() as u32;
    for p in &c.pseudos {
        match p {
            Pseudo::Not(inner) => {
                let (x, y, z) = compound_specificity(inner);
                a += x;
                b += y;
                cc += z;
            }
            Pseudo::Is(list) => {
                let best = list.iter().map(compound_specificity).max().unwrap_or((0, 0, 0));
                a += best.0;
                b += best.1;
                cc += best.2;
            }
            _ => b += 1,
        }
    }
    if c.tag.is_some() {
        cc += 1;
    }
    (a, b, cc)
}

/// Parses one complex selector (no commas). Returns `None` for invalid
/// selectors; pseudo-element selectors are returned with `unsupported = true`.
pub fn parse_selector(input: &str) -> Option<Selector> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }
    let mut parts: Vec<SelectorPart> = Vec::new();
    let mut specificity = (0u32, 0u32, 0u32);
    let mut unsupported = false;
    let mut rest = s;
    let mut combinator = Combinator::Descendant;
    loop {
        let (compound, consumed, pe) = parse_compound(rest)?;
        if pe {
            unsupported = true;
        }
        if consumed == 0 {
            return None;
        }
        let spec = compound_specificity(&compound);
        specificity.0 += spec.0;
        specificity.1 += spec.1;
        specificity.2 += spec.2;
        parts.push(SelectorPart { combinator, compound });
        rest = &rest[consumed..];
        if rest.trim().is_empty() {
            break;
        }
        let trimmed = rest.trim_start();
        let had_space = trimmed.len() != rest.len();
        let mut chars = trimmed.chars();
        let next_comb = match chars.next() {
            Some('>') => { rest = &trimmed[1..]; Combinator::Child }
            Some('+') => { rest = &trimmed[1..]; Combinator::Adjacent }
            Some('~') => { rest = &trimmed[1..]; Combinator::GeneralSibling }
            Some(_) if had_space => { rest = trimmed; Combinator::Descendant }
            _ => return None,
        };
        combinator = next_comb;
        if rest.trim().is_empty() {
            return None;
        }
        // After an explicit combinator, whitespace is allowed before the next compound.
        rest = rest.trim_start();
    }
    Some(Selector { parts, specificity, unsupported })
}

/// Splits a comma-separated list at top level, ignoring commas inside
/// parentheses, brackets and quoted strings (so `:is(.a, .b)` stays whole).
pub fn split_selector_list(input: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut quote: Option<u8> = None;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
        } else {
            match b {
                b'"' | b'\'' => quote = Some(b),
                b'(' => paren += 1,
                b')' => paren -= 1,
                b'[' => bracket += 1,
                b']' => bracket -= 1,
                b',' if paren <= 0 && bracket <= 0 => {
                    out.push(&input[start..i]);
                    start = i + 1;
                }
                _ => {}
            }
        }
        i += 1;
    }
    out.push(&input[start..]);
    out
}

/// Parses a comma-separated selector list, dropping invalid entries.
pub fn parse_selector_list(input: &str) -> Vec<Selector> {
    split_selector_list(input)
        .into_iter()
        .filter_map(|part| parse_selector(part.trim()))
        .collect()
}

/// True when `node` matches the complex selector.
pub fn matches_selector(dom: &Dom, node: NodeId, selector: &Selector) -> bool {
    if selector.unsupported || selector.parts.is_empty() || !dom.nodes.get(node).map(|n| n.is_element()).unwrap_or(false) {
        return false;
    }
    let last = selector.parts.len() - 1;
    match_parts(dom, node, &selector.parts, last)
}

fn match_parts(dom: &Dom, node: NodeId, parts: &[SelectorPart], idx: usize) -> bool {
    if !match_compound(dom, node, &parts[idx].compound) {
        return false;
    }
    if idx == 0 {
        return true;
    }
    match parts[idx].combinator {
        Combinator::Child => dom.nodes[node]
            .parent
            .filter(|&p| dom.nodes[p].is_element())
            .map(|p| match_parts(dom, p, parts, idx - 1))
            .unwrap_or(false),
        Combinator::Descendant => {
            let mut cur = dom.nodes[node].parent;
            while let Some(p) = cur {
                if dom.nodes[p].is_element() && match_parts(dom, p, parts, idx - 1) {
                    return true;
                }
                cur = dom.nodes[p].parent;
            }
            false
        }
        Combinator::Adjacent => dom
            .prev_element_sibling(node)
            .map(|s| match_parts(dom, s, parts, idx - 1))
            .unwrap_or(false),
        Combinator::GeneralSibling => {
            let mut cur = dom.prev_element_sibling(node);
            while let Some(s) = cur {
                if match_parts(dom, s, parts, idx - 1) {
                    return true;
                }
                cur = dom.prev_element_sibling(s);
            }
            false
        }
    }
}

fn match_compound(dom: &Dom, node: NodeId, compound: &Compound) -> bool {
    let Some(current) = dom.nodes.get(node) else { return false };
    let crate::html::NodeKind::Element { tag, .. } = &current.kind else { return false };
    if let Some(want) = &compound.tag {
        if !tag.eq_ignore_ascii_case(want) {
            return false;
        }
    }
    if let Some(id) = &compound.id {
        if dom.attr(node, "id") != Some(id.as_str()) {
            return false;
        }
    }
    if !compound.classes.is_empty() {
        let class_attr = dom.attr(node, "class").unwrap_or("");
        let classes: Vec<&str> = class_attr.split_whitespace().collect();
        for want in &compound.classes {
            if !classes.contains(&want.as_str()) {
                return false;
            }
        }
    }
    for attr in &compound.attrs {
        let Some(actual) = dom.attr(node, &attr.name) else { return false };
        let Some(op) = attr.op else { continue };
        let ok = match op {
            AttrOp::Equals => actual == attr.value,
            AttrOp::Includes => actual.split_whitespace().any(|p| p == attr.value),
            AttrOp::DashMatch => actual == attr.value || actual.starts_with(&format!("{}-", attr.value)),
            AttrOp::Prefix => actual.starts_with(&attr.value),
            AttrOp::Suffix => actual.ends_with(&attr.value),
            AttrOp::Substring => actual.contains(&attr.value),
        };
        if !ok {
            return false;
        }
    }
    for pseudo in &compound.pseudos {
        let ok = match pseudo {
            Pseudo::FirstChild => dom.prev_element_sibling(node).is_none(),
            Pseudo::LastChild => dom.next_element_sibling(node).is_none(),
            Pseudo::OnlyChild => dom.prev_element_sibling(node).is_none() && dom.next_element_sibling(node).is_none(),
            Pseudo::Root => node == dom.html,
            Pseudo::Empty => current.children.iter().all(|&c| match &dom.nodes[c].kind {
                crate::html::NodeKind::Element { .. } => false,
                crate::html::NodeKind::Text(t) => t.is_empty(),
                crate::html::NodeKind::Document => true,
            }),
            Pseudo::NthChild(a, b) => {
                let parent = current.parent;
                let index = parent
                    .map(|p| {
                        dom.nodes[p]
                            .children
                            .iter()
                            .take_while(|&&c| c != node)
                            .filter(|&&c| dom.nodes[c].is_element())
                            .count() as i32
                            + 1
                    })
                    .unwrap_or(1);
                let diff = index - b;
                if *a == 0 {
                    diff == 0
                } else {
                    // index = a*n + b for some integer n >= 0.
                    diff % *a == 0 && diff / *a >= 0
                }
            }
            Pseudo::Not(inner) => !match_compound(dom, node, inner),
            Pseudo::Is(list) => list.iter().any(|c| match_compound(dom, node, c)),
            Pseudo::Never => false,
        };
        if !ok {
            return false;
        }
    }
    true
}

// ---------------------------------------------------------------------------
// Stylesheets and declarations
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Declaration {
    pub name: String,
    pub value: String,
    pub important: bool,
}

#[derive(Clone, Debug)]
pub struct Rule {
    pub selectors: Vec<Selector>,
    pub decls: Vec<Declaration>,
    pub order: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Display {
    Block,
    Inline,
    InlineBlock,
    Flex,
    Grid,
    InlineGrid,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Position {
    Static,
    Relative,
    Absolute,
    Fixed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlexDirection {
    Row,
    Column,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Justify {
    Start,
    Center,
    End,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlignItems {
    Stretch,
    Start,
    Center,
    End,
}

/// One track of a grid template (`grid-template-columns` / `-rows`).
#[derive(Clone, Debug, PartialEq)]
pub enum GridTrack {
    Px(f32),
    Percent(f32),
    /// Flexible track: a share of the leftover space (`1fr`).
    Fr(f32),
    /// Sized from the content of the items in the track.
    Auto,
    MinMax(Box<GridTrack>, Box<GridTrack>),
}

/// One edge of a grid item placement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridLine {
    Auto,
    /// 1-based grid line; negative counts from the end (`-1` = last line).
    Line(i32),
    /// Number of tracks spanned (`span 2`).
    Span(u32),
}

/// `grid-column` / `grid-row` placement: a start and an end line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridPlacement {
    pub start: GridLine,
    pub end: GridLine,
}

impl Default for GridPlacement {
    fn default() -> Self {
        Self { start: GridLine::Auto, end: GridLine::Auto }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overflow {
    Visible,
    Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoxSizing {
    ContentBox,
    BorderBox,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectFit {
    Fill,
    Cover,
    Contain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhiteSpace {
    Normal,
    NoWrap,
    Pre,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextTransform {
    None,
    Uppercase,
    Lowercase,
    Capitalize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    Visible,
    Hidden,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TransformOp {
    Translate(Length, Length),
    Rotate(f32),
    Scale(f32, f32),
}

#[derive(Clone, Debug, PartialEq)]
#[derive(Default)]
pub struct Transform2D {
    pub ops: Vec<TransformOp>,
    pub origin: (Option<Length>, Option<Length>),
}


#[derive(Clone, Debug, PartialEq)]
pub enum GradientKind {
    Linear { angle_deg: f32 },
    Radial { circle: bool },
}

#[derive(Clone, Debug, PartialEq)]
pub struct GradientStopDef {
    pub color: Color,
    pub position: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    pub kind: GradientKind,
    pub stops: Vec<GradientStopDef>,
    pub repeating: bool,
}

impl Gradient {
    /// Turns stops into tiny-skia stops with positions in 0..=1.
    pub fn skia_stops(&self, alpha_mul: f32) -> Vec<tiny_skia::GradientStop> {
        let n = self.stops.len();
        let mut positioned: Vec<(f32, Color)> = self
            .stops
            .iter()
            .enumerate()
            .map(|(i, stop)| {
                let fallback = if n <= 1 { 0.0 } else { i as f32 / (n - 1) as f32 };
                (stop.position.unwrap_or(fallback).clamp(0.0, 1.0), stop.color)
            })
            .collect();
        positioned.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        positioned
            .into_iter()
            .map(|(pos, color)| tiny_skia::GradientStop::new(pos, color.to_skia(alpha_mul)))
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum BackgroundImage {
    Url(String),
    Gradient(Gradient),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BackgroundSize {
    Auto,
    Cover,
    Contain,
    Explicit(Length, Length),
}

#[derive(Clone, Debug)]
pub struct ComputedStyle {
    pub display: Display,
    pub position: Position,
    /// left, top, right, bottom
    pub offsets: [Option<Length>; 4],
    pub width: Option<Length>,
    pub height: Option<Length>,
    pub min_width: Option<Length>,
    pub max_width: Option<Length>,
    pub min_height: Option<Length>,
    pub max_height: Option<Length>,
    /// top, right, bottom, left
    pub margin: [Length; 4],
    pub padding: [Length; 4],
    /// top, right, bottom, left (pixels)
    pub border_width: [f32; 4],
    pub border_color: [Color; 4],
    pub border_visible: [bool; 4],
    /// top-left, top-right, bottom-right, bottom-left
    pub border_radius: [f32; 4],
    pub background_color: Color,
    pub background_image: Option<BackgroundImage>,
    pub background_size: BackgroundSize,
    pub background_pos: (f32, f32),
    pub color: Color,
    pub font_size: f32,
    pub font_weight: u16,
    pub mono: bool,
    pub line_height: Option<f32>,
    pub letter_spacing: f32,
    pub text_align: TextAlign,
    pub text_transform: TextTransform,
    pub white_space: WhiteSpace,
    pub opacity: f32,
    pub transform: Transform2D,
    pub overflow: Overflow,
    pub box_sizing: BoxSizing,
    pub object_fit: ObjectFit,
    pub visibility: Visibility,
    pub flex_direction: FlexDirection,
    pub justify: Justify,
    pub align_items: AlignItems,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub flex_basis: Option<Length>,
    pub flex_wrap: bool,
    pub gap: f32,
    /// Grid row and column gaps (pixels). `gap` also holds the row gap for
    /// the flex layout code.
    pub row_gap: f32,
    pub column_gap: f32,
    pub grid_template_columns: Vec<GridTrack>,
    pub grid_template_rows: Vec<GridTrack>,
    /// Grid inline-axis item alignment (`justify-items`).
    pub justify_items: AlignItems,
    /// Grid item self-alignment (`align-self` / `justify-self`); `None` is `auto`.
    pub align_self: Option<AlignItems>,
    pub justify_self: Option<AlignItems>,
    /// Grid block-axis track distribution (`align-content`).
    pub align_content: Justify,
    pub grid_column: GridPlacement,
    pub grid_row: GridPlacement,
    pub z_index: i32,
    /// First family named in `font-family`, lower-cased, when it is a custom
    /// (`@font-face`) or named family; `None` uses the built-in faces.
    pub font_family: Option<String>,
    /// CSS keyframe animations declared on the element.
    pub animations: Vec<AnimationSpec>,
    /// CSS transitions declared on the element.
    pub transitions: Vec<TransitionSpec>,
    pub vars: BTreeMap<String, String>,
}

impl Default for ComputedStyle {
    fn default() -> Self {
        Self {
            display: Display::Inline,
            position: Position::Static,
            offsets: [None; 4],
            width: None,
            height: None,
            min_width: None,
            max_width: None,
            min_height: None,
            max_height: None,
            margin: [Length::Px(0.0); 4],
            padding: [Length::Px(0.0); 4],
            border_width: [0.0; 4],
            border_color: [Color::BLACK; 4],
            border_visible: [false; 4],
            border_radius: [0.0; 4],
            background_color: Color::TRANSPARENT,
            background_image: None,
            background_size: BackgroundSize::Auto,
            background_pos: (50.0, 50.0),
            color: Color::BLACK,
            font_size: 16.0,
            font_weight: 400,
            mono: false,
            line_height: None,
            letter_spacing: 0.0,
            text_align: TextAlign::Left,
            text_transform: TextTransform::None,
            white_space: WhiteSpace::Normal,
            opacity: 1.0,
            transform: Transform2D::default(),
            overflow: Overflow::Visible,
            box_sizing: BoxSizing::ContentBox,
            object_fit: ObjectFit::Fill,
            visibility: Visibility::Visible,
            flex_direction: FlexDirection::Row,
            justify: Justify::Start,
            align_items: AlignItems::Stretch,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: None,
            flex_wrap: false,
            gap: 0.0,
            row_gap: 0.0,
            column_gap: 0.0,
            grid_template_columns: Vec::new(),
            grid_template_rows: Vec::new(),
            justify_items: AlignItems::Stretch,
            align_self: None,
            justify_self: None,
            align_content: Justify::Start,
            grid_column: GridPlacement::default(),
            grid_row: GridPlacement::default(),
            z_index: 0,
            font_family: None,
            animations: Vec::new(),
            transitions: Vec::new(),
            vars: BTreeMap::new(),
        }
    }
}

impl ComputedStyle {
    fn inherit_from(&mut self, parent: &ComputedStyle) {
        self.color = parent.color;
        self.font_size = parent.font_size;
        self.font_weight = parent.font_weight;
        self.mono = parent.mono;
        self.line_height = parent.line_height;
        self.letter_spacing = parent.letter_spacing;
        self.text_align = parent.text_align;
        self.text_transform = parent.text_transform;
        self.white_space = parent.white_space;
        self.visibility = parent.visibility;
        self.font_family = parent.font_family.clone();
        self.vars = parent.vars.clone();
        self.display = Display::Inline;
        // animations and transitions are not inherited
        self.animations.clear();
        self.transitions.clear();
    }
}

fn strip_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let bytes = css.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            if let Some(end) = css[i + 2..].find("*/") {
                i = i + 2 + end + 2;
            } else {
                break;
            }
        } else {
            let ch = css[i..].chars().next().unwrap_or(' ');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn find_matching_brace(s: &str, open: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    let mut i = open;
    let mut in_string: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_string {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                in_string = None;
            }
        } else {
            match b {
                b'"' | b'\'' => in_string = Some(b),
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

/// Evaluates one media query (already split on top-level commas).
fn media_branch_matches(branch: &str, viewport: (f32, f32), reduced_motion: bool) -> bool {
    let q = branch.trim();
    if q.is_empty() || q == "all" || q == "screen" || q == "only screen" {
        return true;
    }
    if q == "print" || q.starts_with("print ") {
        return false;
    }
    if let Some(rest) = q.strip_prefix("not ") {
        // Only simple negation of media types is handled.
        if rest.trim() == "print" {
            return true;
        }
    }
    // All conditions joined by "and" must hold.
    for part in q.split(" and ") {
        let part = part.trim();
        if let Some(inner) = part.strip_prefix("(").and_then(|p| p.strip_suffix(')')) {
            let inner = inner.trim();
            let (feature, value) = match inner.split_once(':') {
                Some((f, v)) => (f.trim(), Some(v.trim())),
                None => (inner, None),
            };
            let pixels = |v: &str| -> Option<f32> {
                v.trim().trim_end_matches("px").trim().parse::<f32>().ok().filter(|v| v.is_finite())
            };
            match feature {
                "min-width" | "width" => {
                    if let Some(v) = value.and_then(pixels) {
                        if viewport.0 < v {
                            return false;
                        }
                    }
                }
                "max-width" => {
                    if let Some(v) = value.and_then(pixels) {
                        if viewport.0 > v {
                            return false;
                        }
                    }
                }
                "min-height" | "height" => {
                    if let Some(v) = value.and_then(pixels) {
                        if viewport.1 < v {
                            return false;
                        }
                    }
                }
                "max-height" => {
                    if let Some(v) = value.and_then(pixels) {
                        if viewport.1 > v {
                            return false;
                        }
                    }
                }
                "orientation" => {
                    let landscape = viewport.0 >= viewport.1;
                    match value.unwrap_or("") {
                        "landscape" if !landscape => return false,
                        "portrait" if landscape => return false,
                        _ => {}
                    }
                }
                "prefers-color-scheme" => {
                    if value == Some("dark") {
                        return false;
                    }
                }
                "prefers-reduced-motion" => {
                    if value == Some("reduce") && !reduced_motion {
                        return false;
                    }
                    if value == Some("no-preference") && reduced_motion {
                        return false;
                    }
                }
                _ => {}
            }
        } else if part == "screen" || part.is_empty() || part == "only screen" || part == "only" {
            // ok
        } else if part == "print" || part == "only print" {
            return false;
        }
    }
    true
}

/// Evaluates a small subset of media queries against the viewport.
/// Comma-separated queries are alternatives: any matching branch wins.
fn media_matches(query: &str, viewport: (f32, f32), reduced_motion: bool) -> bool {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return true;
    }
    split_top_level_commas(&q)
        .into_iter()
        .any(|branch| media_branch_matches(branch.trim(), viewport, reduced_motion))
}

/// Parses the contents of a `@media` or top-level block into `sheet`.
fn parse_rule_block(
    block: &str,
    sheet: &mut Stylesheet,
    order: &mut usize,
    viewport: (f32, f32),
    reduced_motion: bool,
) {
    let mut j = 0;
    let bb = block.as_bytes();
    while j < bb.len() {
        let open = match block[j..].find('{') {
            Some(p) => j + p,
            None => break,
        };
        let prelude = block[j..open].trim();
        let close = match find_matching_brace(block, open) {
            Some(c) => c,
            None => break,
        };
        let body = &block[open + 1..close];
        j = close + 1;
        if prelude.is_empty() {
            continue;
        }
        if let Some(inner) = prelude.strip_prefix('@') {
            let lower = format!("@{}", inner.to_ascii_lowercase());
            if let Some(cond) = lower.strip_prefix("@media") {
                if media_matches(cond, viewport, reduced_motion) {
                    parse_rule_block(body, sheet, order, viewport, reduced_motion);
                }
            } else {
                parse_at_rule(&lower, body, &mut sheet.keyframes, &mut sheet.font_faces);
            }
            continue;
        }
        let selectors = parse_selector_list(prelude);
        if selectors.is_empty() {
            continue;
        }
        let decls = parse_declarations(body);
        if decls.is_empty() {
            continue;
        }
        sheet.rules.push(Rule { selectors, decls, order: *order });
        *order += 1;
    }
}

/// Handles `@keyframes` and `@font-face` rules; other at-rules are ignored.
fn parse_at_rule(
    lower_prelude: &str,
    body: &str,
    keyframes: &mut BTreeMap<String, Keyframes>,
    font_faces: &mut Vec<FontFace>,
) {
    if let Some(rest) = lower_prelude
        .strip_prefix("@keyframes")
        .or_else(|| lower_prelude.strip_prefix("@-webkit-keyframes"))
    {
        let name = rest
            .trim()
            .trim_matches('"')
            .trim_matches('\'')
            .trim()
            .to_ascii_lowercase();
        if name.is_empty() {
            return;
        }
        let mut stops = Vec::new();
        let mut j = 0usize;
        while j < body.len() {
            let Some(open) = body[j..].find('{').map(|p| j + p) else { break };
            let selector = body[j..open].trim();
            let Some(close) = find_matching_brace(body, open) else { break };
            let decls = parse_declarations(&body[open + 1..close]);
            j = close + 1;
            if decls.is_empty() {
                continue;
            }
            for part in selector.split(',') {
                let p = part.trim().to_ascii_lowercase();
                let offset = if p == "from" {
                    Some(0.0)
                } else if p == "to" {
                    Some(1.0)
                } else if let Some(num) = p.strip_suffix('%') {
                    num.trim()
                        .parse::<f32>()
                        .ok()
                        .filter(|v| v.is_finite())
                        .map(|v| (v / 100.0).clamp(0.0, 1.0))
                } else {
                    None
                };
                if let Some(offset) = offset {
                    stops.push(KeyframeStop { offset, decls: decls.clone() });
                }
            }
        }
        if !stops.is_empty() {
            stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
            keyframes.insert(name, Keyframes { stops });
        }
    } else if lower_prelude.starts_with("@font-face") {
        let decls = parse_declarations(body);
        let family = decls
            .iter()
            .find(|d| d.name == "font-family")
            .map(|d| {
                d.value
                    .trim()
                    .trim_matches('"')
                    .trim_matches('\'')
                    .trim()
                    .to_ascii_lowercase()
            });
        let src = decls.iter().find(|d| d.name == "src").and_then(|d| {
            let v = &d.value;
            let lower = v.to_ascii_lowercase();
            let start = lower.find("url(")? + 4;
            let rest = &v[start..];
            let end = rest.find(')')?;
            let url = rest[..end]
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .trim()
                .to_string();
            if url.is_empty() {
                None
            } else {
                Some(url)
            }
        });
        if let (Some(family), Some(src)) = (family, src) {
            if !family.is_empty() {
                font_faces.push(FontFace { family, src });
            }
        }
    }
}

/// Parses a stylesheet into rules, `@keyframes` and `@font-face` blocks.
/// `@media` blocks are evaluated against the viewport and the reduced-motion
/// preference. Unknown at-rules are skipped.
pub fn parse_stylesheet_full(css: &str, viewport: (f32, f32), reduced_motion: bool) -> Stylesheet {
    let clean = strip_comments(css);
    let mut sheet = Stylesheet::default();
    let bytes = clean.as_bytes();
    let mut i = 0usize;
    let mut order = 0usize;
    while i < bytes.len() {
        // Skip whitespace and stray semicolons
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b';' || bytes[i] == b'}') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        if clean[i..].starts_with('@') {
            // At-rule: read prelude up to '{' or ';'
            let mut j = i;
            while j < bytes.len() && bytes[j] != b'{' && bytes[j] != b';' {
                j += 1;
            }
            if j >= bytes.len() {
                break;
            }
            let prelude = clean[i..j].trim().to_string();
            if bytes[j] == b';' {
                i = j + 1;
                continue;
            }
            let Some(close) = find_matching_brace(&clean, j) else { break };
            let body = &clean[j + 1..close];
            i = close + 1;
            let lower = prelude.to_ascii_lowercase();
            if let Some(cond) = lower.strip_prefix("@media") {
                if media_matches(cond, viewport, reduced_motion) {
                    parse_rule_block(body, &mut sheet, &mut order, viewport, reduced_motion);
                }
            } else {
                parse_at_rule(&lower, body, &mut sheet.keyframes, &mut sheet.font_faces);
            }
            continue;
        }
        let open = match clean[i..].find('{') {
            Some(p) => i + p,
            None => break,
        };
        let prelude = clean[i..open].trim();
        let Some(close) = find_matching_brace(&clean, open) else { break };
        let body = &clean[open + 1..close];
        i = close + 1;
        if prelude.is_empty() || prelude.starts_with('@') {
            continue;
        }
        let selectors = parse_selector_list(prelude);
        if selectors.is_empty() {
            continue;
        }
        let decls = parse_declarations(body);
        if decls.is_empty() {
            continue;
        }
        sheet.rules.push(Rule { selectors, decls, order });
        order += 1;
    }
    sheet
}

/// Parses a stylesheet into plain rules with the default motion preference.
#[allow(dead_code)]
pub fn parse_stylesheet(css: &str, viewport: (f32, f32)) -> Vec<Rule> {
    parse_stylesheet_full(css, viewport, false).rules
}

/// Parses a stylesheet with an explicit reduced-motion preference.
#[allow(dead_code)]
pub fn parse_stylesheet_reduced(css: &str, viewport: (f32, f32), reduced_motion: bool) -> Stylesheet {
    parse_stylesheet_full(css, viewport, reduced_motion)
}

/// Splits a declaration block into declarations, honouring parentheses and
/// quoted strings.
pub fn parse_declarations(input: &str) -> Vec<Declaration> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut start = 0usize;
    let mut depth = 0i32;
    let mut quote: Option<u8> = None;
    let mut i = 0usize;
    let push = |chunk: &str, out: &mut Vec<Declaration>| {
        let chunk = chunk.trim();
        if chunk.is_empty() {
            return;
        }
        let Some(colon) = chunk.find(':') else { return };
        let name = chunk[..colon].trim();
        if name.is_empty() {
            return;
        }
        let mut value = chunk[colon + 1..].trim().to_string();
        if value.is_empty() {
            return;
        }
        let lower = value.to_ascii_lowercase();
        let mut important = false;
        if let Some(pos) = lower.rfind("!important") {
            let is_ws = value[pos + 10..].trim().is_empty();
            if is_ws {
                important = true;
                value = value[..pos].trim().to_string();
            }
        }
        let name = if name.starts_with("--") {
            name.to_string()
        } else {
            name.to_ascii_lowercase()
        };
        out.push(Declaration { name, value, important });
    };
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
        } else {
            match b {
                b'"' | b'\'' => quote = Some(b),
                b'(' => depth += 1,
                b')' => depth -= 1,
                b';' if depth <= 0 => {
                    push(&input[start..i], &mut out);
                    start = i + 1;
                }
                _ => {}
            }
        }
        i += 1;
    }
    if start < input.len() {
        push(&input[start..], &mut out);
    }
    out
}

/// Splits a CSS value on top-level whitespace, keeping functions intact.
pub fn split_value_tokens(value: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    for ch in value.chars() {
        if let Some(q) = quote {
            current.push(ch);
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                current.push(ch);
            }
            '(' => {
                depth += 1;
                current.push(ch);
            }
            ')' => {
                depth -= 1;
                current.push(ch);
            }
            c if c.is_whitespace() && depth <= 0 => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(ch),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn split_top_level_commas(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    for ch in s.chars() {
        if let Some(q) = quote {
            current.push(ch);
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                current.push(ch);
            }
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
    if !current.trim().is_empty() {
        out.push(current);
    }
    out
}

fn four_values<T: Copy>(values: &[T]) -> [T; 4] {
    match values.len() {
        1 => [values[0], values[0], values[0], values[0]],
        2 => [values[0], values[1], values[0], values[1]],
        3 => [values[0], values[1], values[2], values[1]],
        _ => [
            values[0],
            values.get(1).copied().unwrap_or(values[0]),
            values.get(2).copied().unwrap_or(values[0]),
            values.get(3).copied().unwrap_or(values[0]),
        ],
    }
}

fn parse_lengths(tokens: &[String]) -> Option<Vec<Length>> {
    let mut out = Vec::new();
    for t in tokens {
        out.push(Length::parse(t)?);
        if out.len() == 4 {
            break;
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn extract_url(token: &str) -> Option<String> {
    let t = token.trim();
    let lower = t.to_ascii_lowercase();
    if !lower.starts_with("url(") || !t.ends_with(')') {
        return None;
    }
    let inner = t[4..t.len() - 1].trim();
    Some(unquote(inner).to_string())
}

/// Parses `linear-gradient(...)`, `radial-gradient(...)` or repeating forms.
pub fn parse_gradient(value: &str) -> Option<Gradient> {
    let v = value.trim();
    let lower = v.to_ascii_lowercase();
    let (repeating, kind_radial, prefix_len) = if lower.starts_with("repeating-linear-gradient(") {
        (true, false, "repeating-linear-gradient(".len())
    } else if lower.starts_with("repeating-radial-gradient(") {
        (true, true, "repeating-radial-gradient(".len())
    } else if lower.starts_with("linear-gradient(") {
        (false, false, "linear-gradient(".len())
    } else if lower.starts_with("radial-gradient(") {
        (false, true, "radial-gradient(".len())
    } else if lower.starts_with("-webkit-linear-gradient(") {
        (false, false, "-webkit-linear-gradient(".len())
    } else if lower.starts_with("-webkit-radial-gradient(") {
        (false, true, "-webkit-radial-gradient(".len())
    } else {
        return None;
    };
    if !v.ends_with(')') {
        return None;
    }
    let inner = &v[prefix_len..v.len() - 1];
    let args = split_top_level_commas(inner);
    if args.len() < 2 {
        // A single stop is still valid for a solid-ish gradient.
        if args.is_empty() {
            return None;
        }
    }
    let mut kind = if kind_radial {
        GradientKind::Radial { circle: true }
    } else {
        GradientKind::Linear { angle_deg: 180.0 }
    };
    let mut stop_args = args.as_slice();
    // Direction / shape prelude?
    let first = args[0].trim().to_ascii_lowercase();
    let first_is_direction = if kind_radial {
        first.starts_with("circle")
            || first.starts_with("ellipse")
            || first.starts_with("at ")
            || first.starts_with("closest")
            || first.starts_with("farthest")
    } else {
        first.starts_with("to ")
            || first.starts_with("from ")
            || Length::parse(&first).map(|l| matches!(l, Length::Px(_))).unwrap_or(false)
            || first.ends_with("deg")
            || first.ends_with("turn")
            || first.ends_with("rad")
            || first.ends_with("grad")
    };
    if first_is_direction {
        if kind_radial {
            if first.starts_with("circle") {
                kind = GradientKind::Radial { circle: true };
            } else if first.starts_with("ellipse") {
                kind = GradientKind::Radial { circle: false };
            }
        } else {
            let angle = if let Some(rest) = first.strip_prefix("to ") {
                match rest.trim() {
                    "top" => 0.0,
                    "right" => 90.0,
                    "bottom" => 180.0,
                    "left" => 270.0,
                    "top right" | "right top" => 45.0,
                    "bottom right" | "right bottom" => 135.0,
                    "bottom left" | "left bottom" => 225.0,
                    "top left" | "left top" => 315.0,
                    _ => 180.0,
                }
            } else {
                parse_angle(&first).unwrap_or(180.0)
            };
            kind = GradientKind::Linear { angle_deg: angle };
        }
        stop_args = &args[1..];
    }
    let mut stops = Vec::new();
    for arg in stop_args {
        let tokens = split_value_tokens(arg.trim());
        if tokens.is_empty() {
            continue;
        }
        // Color may itself contain spaces, e.g. "rgb(1, 2, 3)" stays one token
        // because tokenization respects parentheses.
        let mut idx = 0;
        while idx < tokens.len() {
            let Some(color) = parse_color(&tokens[idx]) else {
                idx += 1;
                continue;
            };
            let mut position = None;
            if let Some(next) = tokens.get(idx + 1) {
                if let Some(p) = parse_stop_position(next) {
                    position = Some(p);
                    idx += 1;
                }
            }
            stops.push(GradientStopDef { color, position });
            idx += 1;
        }
    }
    if stops.is_empty() {
        return None;
    }
    Some(Gradient { kind, stops, repeating })
}

fn parse_stop_position(token: &str) -> Option<f32> {
    let t = token.trim();
    let v = if let Some(p) = t.strip_suffix('%') {
        p.trim().parse::<f32>().ok()? / 100.0
    } else {
        let p = t.strip_suffix("px")?;
        // Positions in px are treated as a fraction of a nominal 1000px span.
        p.trim().parse::<f32>().ok()? / 1000.0
    };
    if v.is_finite() {
        Some(v.clamp(0.0, 1.0))
    } else {
        None
    }
}

fn parse_angle(token: &str) -> Option<f32> {
    let t = token.trim().to_ascii_lowercase();
    let v = if let Some(v) = t.strip_suffix("deg") {
        v.trim().parse::<f32>().ok()?
    } else if let Some(v) = t.strip_suffix("turn") {
        v.trim().parse::<f32>().ok()? * 360.0
    } else if let Some(v) = t.strip_suffix("rad") {
        v.trim().parse::<f32>().ok()?.to_degrees()
    } else if let Some(v) = t.strip_suffix("grad") {
        v.trim().parse::<f32>().ok()? * 0.9
    } else {
        t.parse::<f32>().ok()?
    };
    if v.is_finite() {
        Some(v)
    } else {
        None
    }
}

/// One `background-position` component: keyword or percentage. Pixel offsets
/// are not representable by the stored percentage pair and are ignored.
fn bg_position_component(t: &str) -> Option<f32> {
    match t {
        "left" | "top" => Some(0.0),
        "center" => Some(50.0),
        "right" | "bottom" => Some(100.0),
        _ => t
            .strip_suffix('%')
            .and_then(|p| p.trim().parse::<f32>().ok())
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 100.0)),
    }
}

fn is_bg_position_keyword(t: &str) -> bool {
    matches!(t, "left" | "right" | "top" | "bottom" | "center")
}

fn apply_background_position_tokens(style: &mut ComputedStyle, tokens: &[String]) {
    let Some(first) = tokens.first() else { return };
    let is_vertical = |t: &str| t == "top" || t == "bottom";
    if tokens.len() == 1 {
        if let Some(v) = bg_position_component(first) {
            if is_vertical(first) {
                style.background_pos = (50.0, v);
            } else {
                style.background_pos = (v, 50.0);
            }
        }
        return;
    }
    if let (Some(x), Some(y)) = (
        bg_position_component(&tokens[0]),
        bg_position_component(&tokens[1]),
    ) {
        // "top left" order is allowed: swap when the first token is vertical.
        if is_vertical(&tokens[0]) && !is_vertical(&tokens[1]) {
            style.background_pos = (y, x);
        } else {
            style.background_pos = (x, y);
        }
    }
}

fn apply_background_size_tokens(style: &mut ComputedStyle, tokens: &[String]) {
    let Some(first) = tokens.first() else { return };
    style.background_size = match first.as_str() {
        "cover" => BackgroundSize::Cover,
        "contain" => BackgroundSize::Contain,
        _ => match Length::parse(first) {
            Some(w) => {
                let h = tokens.get(1).and_then(|t| Length::parse(t)).unwrap_or(Length::Auto);
                BackgroundSize::Explicit(w, h)
            }
            None => BackgroundSize::Auto,
        },
    };
}

fn parse_background(style: &mut ComputedStyle, value: &str) {
    // Reset background longhands first (shorthand behaviour).
    style.background_color = Color::TRANSPARENT;
    style.background_image = None;
    style.background_size = BackgroundSize::Auto;
    style.background_pos = (50.0, 50.0);
    let tokens = split_value_tokens(value);
    let mut pos: Vec<String> = Vec::new();
    let mut size: Vec<String> = Vec::new();
    let mut in_size = false;
    for token in &tokens {
        let lower = token.to_ascii_lowercase();
        if lower == "/" {
            in_size = true;
            continue;
        }
        if let Some(url) = extract_url(token) {
            style.background_image = Some(BackgroundImage::Url(url));
            in_size = false;
            continue;
        }
        if lower.contains("gradient(") {
            if let Some(g) = parse_gradient(token) {
                style.background_image = Some(BackgroundImage::Gradient(g));
            }
            in_size = false;
            continue;
        }
        if lower == "none" {
            style.background_image = None;
            continue;
        }
        if !in_size {
            // Combined "position/size" token such as `center/cover`.
            if let Some((p, sz)) = lower.split_once('/') {
                let p_tokens: Vec<String> = split_value_tokens(p);
                let sz_tokens: Vec<String> = split_value_tokens(sz);
                apply_background_position_tokens(style, &p_tokens);
                apply_background_size_tokens(style, &sz_tokens);
                in_size = true;
                continue;
            }
            if matches!(lower.as_str(), "cover" | "contain") {
                style.background_size = if lower == "cover" { BackgroundSize::Cover } else { BackgroundSize::Contain };
                continue;
            }
            if matches!(
                lower.as_str(),
                "repeat" | "no-repeat" | "repeat-x" | "repeat-y" | "space" | "round" | "scroll"
                    | "fixed" | "local" | "padding-box" | "border-box" | "content-box"
            ) {
                continue;
            }
            if pos.len() < 2 && (is_bg_position_keyword(&lower) || matches!(Length::parse(&lower), Some(Length::Percent(_)))) {
                pos.push(lower);
                continue;
            }
            if let Some(c) = parse_color(token) {
                style.background_color = c;
                continue;
            }
        } else if size.len() < 2 {
            if matches!(lower.as_str(), "cover" | "contain") {
                size.clear();
                size.push(lower);
            } else if Length::parse(&lower).is_some() {
                size.push(lower);
            }
        }
    }
    apply_background_position_tokens(style, &pos);
    apply_background_size_tokens(style, &size);
}

fn parse_transform(value: &str) -> Transform2D {
    let mut ops = Vec::new();
    let mut rest = value.trim();
    let num = |s: &str| s.trim().parse::<f32>().ok().filter(|v: &f32| v.is_finite());
    while let Some(open) = rest.find('(') {
        let name = rest[..open].trim().to_ascii_lowercase();
        let Some(close) = rest[open..].find(')').map(|p| open + p) else { break };
        // Function arguments may be comma or whitespace separated.
        let args: Vec<String> = rest[open + 1..close]
            .split(|c: char| c == ',' || c.is_whitespace())
            .map(|a| a.trim())
            .filter(|a| !a.is_empty())
            .map(str::to_string)
            .collect();
        let len = |s: &str| Length::parse(s).unwrap_or(Length::Px(0.0));
        match name.as_str() {
            "translate" => {
                let x = args.first().map(|a| len(a)).unwrap_or(Length::Px(0.0));
                let y = args.get(1).map(|a| len(a)).unwrap_or(Length::Px(0.0));
                ops.push(TransformOp::Translate(x, y));
            }
            "translatex" => {
                if let Some(a) = args.first() {
                    ops.push(TransformOp::Translate(len(a), Length::Px(0.0)));
                }
            }
            "translatey" => {
                if let Some(a) = args.first() {
                    ops.push(TransformOp::Translate(Length::Px(0.0), len(a)));
                }
            }
            "translate3d" => {
                let x = args.first().map(|a| len(a)).unwrap_or(Length::Px(0.0));
                let y = args.get(1).map(|a| len(a)).unwrap_or(Length::Px(0.0));
                ops.push(TransformOp::Translate(x, y));
            }
            "rotate" | "rotatez" => {
                if let Some(a) = args.first().and_then(|a| parse_angle(a)) {
                    ops.push(TransformOp::Rotate(a));
                }
            }
            "scale" => {
                // A non-finite argument drops the whole function instead of
                // turning into an identity scale.
                if let Some(sx) = args.first().and_then(|a| num(a)) {
                    let sy = args.get(1).and_then(|a| num(a)).unwrap_or(sx);
                    ops.push(TransformOp::Scale(sx, sy));
                }
            }
            "scalex" => {
                if let Some(a) = args.first().and_then(|a| num(a)) {
                    ops.push(TransformOp::Scale(a, 1.0));
                }
            }
            "scaley" => {
                if let Some(a) = args.first().and_then(|a| num(a)) {
                    ops.push(TransformOp::Scale(1.0, a));
                }
            }
            "matrix" if args.len() >= 6 => {
                // Approximate matrix(a, b, c, d, e, f) with translate+rotate+scale.
                let a = num(&args[0]).unwrap_or(1.0);
                let b = num(&args[1]).unwrap_or(0.0);
                let c = num(&args[2]).unwrap_or(0.0);
                let d = num(&args[3]).unwrap_or(1.0);
                let e = num(&args[4]).unwrap_or(0.0);
                let f = num(&args[5]).unwrap_or(0.0);
                ops.push(TransformOp::Translate(Length::Px(e), Length::Px(f)));
                let sx = (a * a + b * b).sqrt();
                let sy = (c * c + d * d).sqrt();
                let rot = b.atan2(a).to_degrees();
                if sx.is_finite() && sy.is_finite() && rot.is_finite() {
                    ops.push(TransformOp::Rotate(rot));
                    ops.push(TransformOp::Scale(sx, sy));
                }
            }
            _ => {}
        }
        rest = &rest[close + 1..];
    }
    Transform2D { ops, origin: (None, None) }
}

fn parse_transform_origin(value: &str) -> (Option<Length>, Option<Length>) {
    let tokens = split_value_tokens(value);
    let keyword = |t: &str| -> Option<Length> {
        match t.to_ascii_lowercase().as_str() {
            "left" | "top" => Some(Length::Percent(0.0)),
            "center" => Some(Length::Percent(50.0)),
            "right" | "bottom" => Some(Length::Percent(100.0)),
            _ => Length::parse(t),
        }
    };
    match tokens.len() {
        0 => (None, None),
        1 => {
            let t = tokens[0].to_ascii_lowercase();
            if t == "top" || t == "bottom" {
                (Some(Length::Percent(50.0)), keyword(&tokens[0]))
            } else {
                (keyword(&tokens[0]), Some(Length::Percent(50.0)))
            }
        }
        _ => {
            let a = tokens[0].to_ascii_lowercase();
            let b = tokens[1].to_ascii_lowercase();
            let vertical = |t: &str| t == "top" || t == "bottom";
            // "top right" means x = right, y = top.
            if vertical(&a) && !vertical(&b) {
                (keyword(&tokens[1]), keyword(&tokens[0]))
            } else {
                (keyword(&tokens[0]), keyword(&tokens[1]))
            }
        }
    }
}

fn parse_font_shorthand(style: &mut ComputedStyle, value: &str) {
    let tokens = split_value_tokens(value);
    let mut size_found = false;
    let mut family = String::new();
    for token in &tokens {
        let lower = token.to_ascii_lowercase();
        if !size_found {
            // size token: "16px", "1.2em" possibly "16px/1.4"
            let size_part = token.split('/').next().unwrap_or(token);
            if let Some(len) = Length::parse(size_part) {
                if !len.is_auto() && !size_part.eq_ignore_ascii_case("0") {
                    style.font_size = resolve_font_size(len, style.font_size).clamp(1.0, 1000.0);
                    if let Some(slash) = token.find('/') {
                        if let Some(lh) = parse_line_height(&token[slash + 1..], style.font_size) {
                            style.line_height = Some(lh);
                        }
                    }
                    size_found = true;
                    continue;
                }
            }
            match lower.as_str() {
                "bold" | "bolder" => style.font_weight = 700,
                "normal" => {}
                "italic" | "oblique" => {}
                "100" | "200" | "300" | "400" | "500" | "600" | "700" | "800" | "900" => {
                    style.font_weight = lower.parse().unwrap_or(400)
                }
                "xx-small" => style.font_size = 9.0,
                "x-small" => style.font_size = 10.0,
                "small" => style.font_size = 13.0,
                "medium" => style.font_size = 16.0,
                "large" => style.font_size = 18.0,
                "x-large" => style.font_size = 24.0,
                "xx-large" => style.font_size = 32.0,
                _ => {}
            }
        } else {
            family.push(' ');
            family.push_str(token);
        }
    }
    if !family.is_empty() {
        let lower = family.to_ascii_lowercase();
        style.mono = lower.contains("mono") || lower.contains("courier") || lower.contains("consolas");
    }
}

fn resolve_font_size(len: Length, parent: f32) -> f32 {
    let v = match len {
        Length::Px(v) => v.max(0.0),
        Length::Percent(p) => parent * p / 100.0,
        Length::Em(v) => parent * v,
        Length::Rem(v) => 16.0 * v,
        _ => parent,
    };
    if v.is_finite() {
        v.clamp(1.0, 1000.0)
    } else {
        parent.clamp(1.0, 1000.0)
    }
}

/// Returns a line-height multiplier: plain numbers are used as-is; lengths
/// are converted against the element's font size and percentages become
/// multipliers (`line-height: 150%` is 1.5).
fn parse_line_height(value: &str, font_size: f32) -> Option<f32> {
    let v = value.trim();
    if v == "normal" {
        return None;
    }
    if let Ok(n) = v.parse::<f32>() {
        if n.is_finite() {
            return Some(n.clamp(0.1, 20.0));
        }
        return None;
    }
    match Length::parse(v)? {
        Length::Percent(p) if p.is_finite() => Some((p / 100.0).clamp(0.1, 20.0)),
        Length::Em(v) | Length::Rem(v) if v.is_finite() => Some(v.clamp(0.1, 20.0)),
        other => other
            .px()
            .filter(|px| px.is_finite())
            .map(|px| (px / font_size.max(1.0)).clamp(0.1, 20.0)),
    }
}

fn resolve_var(value: &str, vars: &BTreeMap<String, String>) -> Option<String> {
    resolve_var_depth(value, vars, 0)
}

fn resolve_var_depth(value: &str, vars: &BTreeMap<String, String>, depth: u32) -> Option<String> {
    // Custom properties can reference each other; the depth cap turns cycles
    // such as `--a: var(--b); --b: var(--a)` into "invalid" instead of a
    // stack overflow.
    if depth > 24 || value.len() > 32_768 {
        return None;
    }
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(pos) = rest.find("var(") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 4..];
        let end = after.find(')')?;
        let inner = &after[..end];
        let (name, fallback) = match inner.split_once(',') {
            Some((n, f)) => (n.trim(), Some(f.trim())),
            None => (inner.trim(), None),
        };
        let resolve_fallback = |fallback: Option<&str>| -> Option<String> {
            let f = fallback?;
            if f.contains("var(") {
                resolve_var_depth(f, vars, depth + 1)
            } else {
                Some(f.to_string())
            }
        };
        let resolved = match vars.get(name) {
            Some(v) => {
                let value = if v.contains("var(") {
                    resolve_var_depth(v, vars, depth + 1)
                } else {
                    Some(v.clone())
                };
                // An unresolvable reference (cycle or depth cap) falls back
                // to the `var(--name, fallback)` value when one is given.
                match value {
                    Some(value) => Some(value),
                    None => resolve_fallback(fallback),
                }
            }
            None => resolve_fallback(fallback),
        };
        let resolved = resolved?;
        out.push_str(&resolved);
        // Nested custom properties can expand exponentially; cap the result.
        if out.len() > 65_536 {
            return None;
        }
        rest = &after[end + 1..];
    }
    if out.len().saturating_add(rest.len()) > 65_536 {
        return None;
    }
    out.push_str(rest);
    Some(out)
}

/// Parses a `border` or `border-<side>` shorthand. Returns
/// `(width, visible, color)`. A border is only drawn when a non-`none` style
/// keyword is present and the width is positive: `border: 0` and
/// `border: none` both remove the border (the previous code turned a zero
/// width into a 3px border).
fn parse_border_shorthand(
    tokens: &[String],
    current_color: Color,
    color: &dyn Fn(&str) -> Option<Color>,
) -> (f32, bool, Color) {
    let mut width: Option<f32> = None;
    let mut style: Option<bool> = None;
    let mut col = current_color;
    for t in tokens {
        match t.as_str() {
            "none" | "hidden" => style = Some(false),
            "solid" | "dashed" | "dotted" | "double" | "groove" | "ridge" | "inset" | "outset" => {
                style = Some(true)
            }
            "thin" => width = Some(1.0),
            "medium" => width = Some(3.0),
            "thick" => width = Some(5.0),
            _ => {
                if let Some(c) = color(t) {
                    col = c;
                } else if let Some(l) = Length::parse(t) {
                    if let Some(px) = l.px() {
                        width = Some(px.max(0.0));
                    }
                }
            }
        }
    }
    let styled = style == Some(true);
    let w = width.unwrap_or(if styled { 3.0 } else { 0.0 }).max(0.0);
    let visible = styled && w > 0.0;
    (if visible { w } else { 0.0 }, visible, col)
}

/// Applies a set of declarations to `style`. `root_font_size` and `viewport`
/// provide the units context. `current_color` is used for `currentColor`.
fn parse_justify_keyword(lower: &str) -> Justify {
    match lower.trim() {
        "center" => Justify::Center,
        "flex-end" | "end" | "right" => Justify::End,
        "space-between" => Justify::SpaceBetween,
        "space-around" => Justify::SpaceAround,
        "space-evenly" => Justify::SpaceEvenly,
        _ => Justify::Start,
    }
}

fn parse_align_keyword(lower: &str) -> Option<AlignItems> {
    Some(match lower.trim() {
        "center" => AlignItems::Center,
        "flex-start" | "start" | "left" | "self-start" => AlignItems::Start,
        "flex-end" | "end" | "right" | "self-end" => AlignItems::End,
        "stretch" | "normal" | "auto" => AlignItems::Stretch,
        _ => return None,
    })
}

/// Parses one grid line value: `auto`, a 1-based line number (negative counts
/// from the end) or `span n`. Unknown values become `auto`.
pub fn parse_grid_line(input: &str) -> GridLine {
    let s = input.trim().to_ascii_lowercase();
    if s.is_empty() || s == "auto" {
        return GridLine::Auto;
    }
    if let Some(rest) = s.strip_prefix("span") {
        let n = rest.trim().parse::<i32>().unwrap_or(1).clamp(1, 64) as u32;
        return GridLine::Span(n);
    }
    if let Ok(n) = s.parse::<i32>() {
        if n == 0 {
            return GridLine::Auto;
        }
        return GridLine::Line(n.clamp(-64, 64));
    }
    GridLine::Auto
}

fn normalize_placement(start: GridLine, end: GridLine) -> GridPlacement {
    match (start, end) {
        (GridLine::Span(n), GridLine::Auto) | (GridLine::Span(n), GridLine::Span(_)) => {
            GridPlacement { start: GridLine::Auto, end: GridLine::Span(n) }
        }
        (s, e) => GridPlacement { start: s, end: e },
    }
}

/// Parses `grid-column` / `grid-row`: `start / end` (or one value).
pub fn parse_grid_placement(input: &str) -> GridPlacement {
    let parts: Vec<&str> = input
        .split('/')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    match parts.as_slice() {
        [] => GridPlacement::default(),
        [one] => normalize_placement(parse_grid_line(one), GridLine::Auto),
        [a, b, ..] => normalize_placement(parse_grid_line(a), parse_grid_line(b)),
    }
}

/// Parses a `grid-template-columns` / `grid-template-rows` value into tracks.
/// Supports px, %, other resolved lengths, `fr`, `auto`, `minmax(a, b)` and
/// `repeat(n, ...)`; caps the list at 64 tracks.
pub fn parse_grid_tracks(
    value: &str,
    font_size: f32,
    root_font_size: f32,
    viewport: (f32, f32),
) -> Vec<GridTrack> {
    let lower = value.trim().to_ascii_lowercase();
    if lower.is_empty() || lower == "none" {
        return Vec::new();
    }
    let ctx = LengthCtx {
        percent: None,
        font_size,
        root_font_size,
        vw: viewport.0,
        vh: viewport.1,
    };
    let mut out = Vec::new();
    for token in split_value_tokens(&lower) {
        let token = token.trim();
        if token.is_empty() || (token.starts_with('[') && token.ends_with(']')) {
            continue;
        }
        append_track_token(token, &ctx, &mut out);
        if out.len() >= 64 {
            out.truncate(64);
            break;
        }
    }
    out
}

fn append_track_token(token: &str, ctx: &LengthCtx, out: &mut Vec<GridTrack>) {
    if let Some(inner) = token.strip_prefix("repeat(").and_then(|s| s.strip_suffix(')')) {
        let parts = split_top_level_commas(inner);
        if parts.len() != 2 {
            return;
        }
        let Ok(count) = parts[0].trim().parse::<usize>() else {
            // `auto-fill` / `auto-fit` are not supported; skip the token.
            return;
        };
        let count = count.clamp(0, 64);
        let inner_tracks: Vec<GridTrack> = split_value_tokens(&parts[1])
            .iter()
            .filter_map(|t| parse_single_track(t, ctx))
            .collect();
        if inner_tracks.is_empty() {
            return;
        }
        for _ in 0..count {
            for t in &inner_tracks {
                if out.len() >= 64 {
                    return;
                }
                out.push(t.clone());
            }
        }
    } else if let Some(t) = parse_single_track(token, ctx) {
        out.push(t);
    }
}

fn parse_single_track(token: &str, ctx: &LengthCtx) -> Option<GridTrack> {
    let t = token.trim();
    if t.is_empty() {
        return None;
    }
    if matches!(t, "auto" | "min-content" | "max-content") {
        return Some(GridTrack::Auto);
    }
    if let Some(inner) = t.strip_prefix("minmax(").and_then(|s| s.strip_suffix(')')) {
        let parts = split_top_level_commas(inner);
        if parts.len() != 2 {
            return None;
        }
        let min = parse_single_track(&parts[0], ctx)?;
        let max = parse_single_track(&parts[1], ctx)?;
        return Some(GridTrack::MinMax(Box::new(min), Box::new(max)));
    }
    if t.starts_with("fit-content(") {
        return Some(GridTrack::Auto);
    }
    if let Some(num) = t.strip_suffix("fr") {
        let v: f32 = num.trim().parse().ok()?;
        if v.is_finite() && v >= 0.0 {
            return Some(GridTrack::Fr(v));
        }
        return None;
    }
    match Length::parse(t)? {
        Length::Percent(p) => Some(GridTrack::Percent(p)),
        Length::Auto => Some(GridTrack::Auto),
        other => ctx.resolve(other).map(|v| GridTrack::Px(v.max(0.0))),
    }
}

pub(crate) fn apply_declarations(style: &mut ComputedStyle, decls: &[Declaration], root_font_size: f32, viewport: (f32, f32)) {
    // Pass 1: custom properties.
    for decl in decls {
        if let Some(name) = decl.name.strip_prefix("--") {
            if name.is_empty() {
                continue;
            }
            style.vars.insert(format!("--{name}"), decl.value.clone());
        }
    }
    // Pass 2: font-size, font-weight, font-family and color first so `em`
    // and `currentColor` resolve against the final values.
    let ctx_for = |style: &ComputedStyle| LengthCtx {
        percent: None,
        font_size: style.font_size,
        root_font_size,
        vw: viewport.0,
        vh: viewport.1,
    };
    for decl in decls {
        let Some(value) = resolve_var(&decl.value, &style.vars) else { continue };
        let value = value.trim().to_string();
        let lower = value.to_ascii_lowercase();
        match decl.name.as_str() {
            "font-size" => {
                if let Some(len) = Length::parse(&lower) {
                    style.font_size = resolve_font_size(len, style.font_size).clamp(1.0, 1000.0);
                } else {
                    match lower.as_str() {
                        "xx-small" => style.font_size = 9.0,
                        "x-small" => style.font_size = 10.0,
                        "small" => style.font_size = 13.0,
                        "medium" => style.font_size = 16.0,
                        "large" => style.font_size = 18.0,
                        "x-large" => style.font_size = 24.0,
                        "xx-large" => style.font_size = 32.0,
                        _ => {}
                    }
                }
            }
            "font-weight" => {
                style.font_weight = match lower.as_str() {
                    "normal" => 400,
                    "bold" | "bolder" => 700,
                    "lighter" => 300,
                    other => other.parse().unwrap_or(style.font_weight),
                };
            }
            "font-family" => {
                style.mono = lower.contains("mono") || lower.contains("courier") || lower.contains("consolas");
                let first = value.split(',').next().map(|f| {
                    f.trim().trim_matches('"').trim_matches('\'').trim().to_ascii_lowercase()
                });
                style.font_family = first.filter(|f| {
                    !f.is_empty()
                        && !matches!(f.as_str(), "sans-serif" | "serif" | "monospace" | "cursive" | "fantasy" | "system-ui")
                });
            }
            "color" => {
                if let Some(c) = parse_color(&lower) {
                    style.color = c;
                } else if lower == "currentcolor" {
                    // no-op
                }
            }
            "font" => parse_font_shorthand(style, &value),
            _ => {}
        }
    }
    // Pass 3: everything else in declaration order.
    for decl in decls {
        let Some(value) = resolve_var(&decl.value, &style.vars) else { continue };
        let value = value.trim().to_string();
        let lower = value.to_ascii_lowercase();
        // Inherited properties already carry the parent's value; non-inherited
        // ones keep their initial value. Treat `inherit`/`unset` as a no-op.
        if lower == "inherit" || lower == "unset" {
            continue;
        }
        let color = |s: &str| -> Option<Color> {
            if s.eq_ignore_ascii_case("currentcolor") {
                Some(style.color)
            } else {
                parse_color(s)
            }
        };
        match decl.name.as_str() {
            "font-size" | "font-weight" | "font-family" | "color" | "font" => continue,
            "display" => {
                style.display = match lower.as_str() {
                    "block" | "table" | "list-item" | "flow-root" => Display::Block,
                    "inline" | "contents" => Display::Inline,
                    "inline-block" | "inline-flex" => Display::InlineBlock,
                    "flex" => Display::Flex,
                    "grid" => Display::Grid,
                    "inline-grid" => Display::InlineGrid,
                    "none" => Display::None,
                    other => {
                        // Unknown display value keeps the previous value.
                        let _ = other;
                        style.display
                    }
                };
            }
            "position" => {
                style.position = match lower.as_str() {
                    "relative" => Position::Relative,
                    "absolute" => Position::Absolute,
                    "fixed" => Position::Fixed,
                    // There is no scrolling: a sticky element behaves like a
                    // relatively positioned one instead of jumping to the
                    // top-left corner of the viewport.
                    "sticky" => Position::Relative,
                    _ => Position::Static,
                };
            }
            "left" | "top" | "right" | "bottom" => {
                let idx = match decl.name.as_str() {
                    "left" => 0,
                    "top" => 1,
                    "right" => 2,
                    _ => 3,
                };
                style.offsets[idx] = Length::parse(&lower).filter(|l| !l.is_auto());
            }
            "inset" => {
                // Shorthand for top/right/bottom/left (offsets are stored as
                // left, top, right, bottom).
                if let Some(lens) = parse_lengths(&split_value_tokens(&lower)) {
                    let v = four_values(&lens);
                    let values = [v[3], v[0], v[1], v[2]];
                    for i in 0..4 {
                        style.offsets[i] = Some(values[i]).filter(|l| !l.is_auto());
                    }
                }
            }
            "width" | "inline-size" => style.width = Length::parse(&lower).filter(|l| !l.is_auto()),
            "height" | "block-size" => style.height = Length::parse(&lower).filter(|l| !l.is_auto()),
            "min-width" => style.min_width = Length::parse(&lower).filter(|l| !l.is_auto()),
            "max-width" => style.max_width = Length::parse(&lower).filter(|l| !l.is_auto()),
            "min-height" => style.min_height = Length::parse(&lower).filter(|l| !l.is_auto()),
            "max-height" => style.max_height = Length::parse(&lower).filter(|l| !l.is_auto()),
            "margin" => {
                if let Some(lens) = parse_lengths(&split_value_tokens(&lower)) {
                    style.margin = four_values(&lens);
                }
            }
            "margin-top" | "margin-right" | "margin-bottom" | "margin-left" => {
                let idx = match decl.name.as_str() {
                    "margin-top" => 0,
                    "margin-right" => 1,
                    "margin-bottom" => 2,
                    _ => 3,
                };
                if let Some(l) = Length::parse(&lower) {
                    style.margin[idx] = l;
                }
            }
            "padding" => {
                if let Some(lens) = parse_lengths(&split_value_tokens(&lower)) {
                    style.padding = four_values(&lens);
                }
            }
            "padding-top" | "padding-right" | "padding-bottom" | "padding-left" => {
                let idx = match decl.name.as_str() {
                    "padding-top" => 0,
                    "padding-right" => 1,
                    "padding-bottom" => 2,
                    _ => 3,
                };
                if let Some(l) = Length::parse(&lower).filter(|l| !l.is_auto()) {
                    style.padding[idx] = l;
                }
            }
            "border" => {
                let tokens = split_value_tokens(&lower);
                let (width, visible, col) = parse_border_shorthand(&tokens, style.color, &color);
                style.border_width = [width; 4];
                style.border_visible = [visible; 4];
                style.border_color = [col; 4];
            }
            "border-top" | "border-right" | "border-bottom" | "border-left" => {
                let idx = match decl.name.as_str() {
                    "border-top" => 0,
                    "border-right" => 1,
                    "border-bottom" => 2,
                    _ => 3,
                };
                let tokens = split_value_tokens(&lower);
                let (width, visible, col) = parse_border_shorthand(&tokens, style.color, &color);
                style.border_width[idx] = width;
                style.border_visible[idx] = visible;
                style.border_color[idx] = col;
            }
            "border-width" => {
                let mut widths: Vec<f32> = Vec::new();
                for t in split_value_tokens(&lower) {
                    let w = match t.as_str() {
                        "thin" => 1.0,
                        "medium" => 3.0,
                        "thick" => 5.0,
                        _ => Length::parse(&t).and_then(|l| l.px()).unwrap_or(0.0).max(0.0),
                    };
                    widths.push(w);
                    if widths.len() == 4 {
                        break;
                    }
                }
                if !widths.is_empty() {
                    style.border_width = four_values(&widths);
                    for i in 0..4 {
                        style.border_visible[i] = style.border_width[i] > 0.0;
                    }
                }
            }
            "border-style" => {
                let visible = !matches!(lower.as_str(), "none" | "hidden");
                style.border_visible = [visible; 4];
                if visible {
                    for width in style.border_width.iter_mut() {
                        if *width <= 0.0 {
                            *width = 3.0;
                        }
                    }
                }
            }
            "border-color" => {
                let cols: Vec<Color> = split_value_tokens(&lower).iter().filter_map(|t| color(t)).collect();
                if !cols.is_empty() {
                    style.border_color = four_values(&cols);
                }
            }
            "border-radius" => {
                let first = value.split('/').next().unwrap_or(&value);
                let mut radii: Vec<f32> = Vec::new();
                for t in split_value_tokens(first) {
                    if let Some(l) = Length::parse(&t) {
                        // Percent radii are resolved against the box later;
                        // treat 50% as a large radius that clamps to half size.
                        let r = match l {
                            Length::Percent(p) => p / 100.0 * 1000.0,
                            other => other.px().unwrap_or(0.0),
                        };
                        radii.push(r.max(0.0));
                        if radii.len() == 4 {
                            break;
                        }
                    }
                }
                if !radii.is_empty() {
                    style.border_radius = four_values(&radii);
                }
            }
            "background" => parse_background(style, &value),
            "background-color" => {
                if let Some(c) = color(&lower) {
                    style.background_color = c;
                }
            }
            "background-image" => {
                let tokens = split_value_tokens(&value);
                let mut found = None;
                for t in tokens {
                    if let Some(url) = extract_url(&t) {
                        found = Some(BackgroundImage::Url(url));
                        break;
                    }
                    if t.to_ascii_lowercase().contains("gradient(") {
                        if let Some(g) = parse_gradient(&t) {
                            found = Some(BackgroundImage::Gradient(g));
                            break;
                        }
                    }
                }
                style.background_image = found;
            }
            "background-size" => {
                let tokens = split_value_tokens(&lower);
                apply_background_size_tokens(style, &tokens);
            }
            "background-position" => {
                let tokens = split_value_tokens(&lower);
                apply_background_position_tokens(style, &tokens);
            }
            "line-height" => {
                if lower == "normal" {
                    style.line_height = None;
                } else if let Some(lh) = parse_line_height(&lower, style.font_size) {
                    style.line_height = Some(lh);
                }
            }
            "letter-spacing" => {
                let ctx = ctx_for(style);
                if let Some(l) = Length::parse(&lower) {
                    style.letter_spacing = ctx.resolve(l).unwrap_or(0.0);
                }
            }
            "text-align" => {
                style.text_align = match lower.as_str() {
                    "center" => TextAlign::Center,
                    "right" | "end" => TextAlign::Right,
                    _ => TextAlign::Left,
                };
            }
            "text-transform" => {
                style.text_transform = match lower.as_str() {
                    "uppercase" => TextTransform::Uppercase,
                    "lowercase" => TextTransform::Lowercase,
                    "capitalize" => TextTransform::Capitalize,
                    _ => TextTransform::None,
                };
            }
            "white-space" => {
                style.white_space = match lower.as_str() {
                    "nowrap" => WhiteSpace::NoWrap,
                    "pre" | "pre-wrap" | "pre-line" => WhiteSpace::Pre,
                    _ => WhiteSpace::Normal,
                };
            }
            "opacity" => {
                let v = if let Some(p) = lower.strip_suffix('%') {
                    p.trim().parse::<f32>().ok().map(|v| v / 100.0)
                } else {
                    lower.parse::<f32>().ok()
                };
                if let Some(v) = v {
                    if v.is_finite() {
                        style.opacity = v.clamp(0.0, 1.0);
                    }
                }
            }
            "transform" => {
                // Keep the origin from an earlier `transform-origin` declaration.
                let origin = style.transform.origin;
                style.transform = if lower == "none" {
                    Transform2D::default()
                } else {
                    parse_transform(&value)
                };
                style.transform.origin = origin;
            }
            "transform-origin" => {
                let (x, y) = parse_transform_origin(&value);
                style.transform.origin = (x, y);
            }
            "overflow" | "overflow-x" | "overflow-y" => {
                style.overflow = if lower.contains("hidden") || lower.contains("clip") || lower.contains("auto") || lower.contains("scroll") {
                    Overflow::Hidden
                } else {
                    Overflow::Visible
                };
            }
            "box-sizing" => {
                style.box_sizing = if lower == "border-box" { BoxSizing::BorderBox } else { BoxSizing::ContentBox };
            }
            "object-fit" => {
                style.object_fit = match lower.as_str() {
                    "cover" => ObjectFit::Cover,
                    "contain" => ObjectFit::Contain,
                    _ => ObjectFit::Fill,
                };
            }
            "visibility" => {
                style.visibility = if lower == "hidden" || lower == "collapse" { Visibility::Hidden } else { Visibility::Visible };
            }
            "flex-direction" => {
                style.flex_direction = if lower.starts_with("column") { FlexDirection::Column } else { FlexDirection::Row };
            }
            "justify-content" => {
                style.justify = parse_justify_keyword(&lower);
            }
            "align-content" => {
                style.align_content = parse_justify_keyword(&lower);
            }
            "justify-items" => {
                style.justify_items = parse_align_keyword(&lower).unwrap_or(AlignItems::Stretch);
            }
            "align-items" => {
                style.align_items = parse_align_keyword(&lower).unwrap_or(AlignItems::Stretch);
            }
            "align-self" => {
                style.align_self = if lower == "auto" { None } else { parse_align_keyword(&lower) };
            }
            "justify-self" => {
                style.justify_self = if lower == "auto" { None } else { parse_align_keyword(&lower) };
            }
            "flex-grow" => {
                style.flex_grow = lower.parse::<f32>().unwrap_or(0.0).max(0.0);
            }
            "flex-shrink" => {
                style.flex_shrink = lower.parse::<f32>().unwrap_or(1.0).max(0.0);
            }
            "flex-basis" => {
                style.flex_basis = Length::parse(&lower).filter(|l| !l.is_auto());
            }
            "flex" => {
                let tokens = split_value_tokens(&lower);
                match tokens.as_slice() {
                    [one] if one == "none" => {
                        style.flex_grow = 0.0;
                        style.flex_shrink = 0.0;
                        style.flex_basis = Some(Length::Px(0.0));
                    }
                    [one] if one == "auto" => {
                        style.flex_grow = 1.0;
                        style.flex_shrink = 1.0;
                        style.flex_basis = None;
                    }
                    _ => {
                        if let Some(t) = tokens.first() {
                            if let Ok(g) = t.parse::<f32>() {
                                style.flex_grow = g.max(0.0);
                            } else if let Some(l) = Length::parse(t) {
                                style.flex_basis = Some(l);
                            }
                        }
                        if let Some(t) = tokens.get(1) {
                            if let Ok(s) = t.parse::<f32>() {
                                style.flex_shrink = s.max(0.0);
                            }
                        } else if tokens.len() == 1 && style.flex_grow > 0.0 {
                            style.flex_shrink = 1.0;
                            style.flex_basis = Some(Length::Px(0.0));
                        }
                        if let Some(t) = tokens.get(2) {
                            style.flex_basis = Length::parse(t).filter(|l| !l.is_auto());
                        }
                    }
                }
            }
            "flex-wrap" => style.flex_wrap = lower != "nowrap",
            "gap" | "row-gap" | "column-gap" => {
                let ctx = LengthCtx { percent: None, font_size: style.font_size, root_font_size, vw: viewport.0, vh: viewport.1 };
                let tokens = split_value_tokens(&lower);
                let len = |t: &str| Length::parse(t).and_then(|l| ctx.resolve(l)).map(|v| v.max(0.0));
                let first = tokens.first().and_then(|t| len(t));
                let second = tokens.get(1).and_then(|t| len(t)).or(first);
                match decl.name.as_str() {
                    "row-gap" => {
                        if let Some(v) = first {
                            style.row_gap = v;
                            style.gap = v;
                        }
                    }
                    "column-gap" => {
                        if let Some(v) = first {
                            style.column_gap = v;
                        }
                    }
                    _ => {
                        if let Some(v) = first {
                            style.gap = v;
                            style.row_gap = v;
                            style.column_gap = second.unwrap_or(v);
                        }
                    }
                }
            }
            "grid-template-columns" => {
                style.grid_template_columns = parse_grid_tracks(&lower, style.font_size, root_font_size, viewport);
            }
            "grid-template-rows" => {
                style.grid_template_rows = parse_grid_tracks(&lower, style.font_size, root_font_size, viewport);
            }
            "grid-column-start" => style.grid_column.start = parse_grid_line(&lower),
            "grid-column-end" => style.grid_column.end = parse_grid_line(&lower),
            "grid-row-start" => style.grid_row.start = parse_grid_line(&lower),
            "grid-row-end" => style.grid_row.end = parse_grid_line(&lower),
            "grid-column" => style.grid_column = parse_grid_placement(&lower),
            "grid-row" => style.grid_row = parse_grid_placement(&lower),
            "grid-area" => {
                let parts: Vec<&str> = lower.split('/').map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
                let line = |i: usize| parts.get(i).map(|s| parse_grid_line(s)).unwrap_or(GridLine::Auto);
                match parts.len() {
                    0 => {}
                    1 => {
                        let g = line(0);
                        let p = normalize_placement(g, g);
                        style.grid_row = p;
                        style.grid_column = p;
                    }
                    2 => {
                        style.grid_row = normalize_placement(line(0), GridLine::Auto);
                        style.grid_column = normalize_placement(line(1), GridLine::Auto);
                    }
                    3 => {
                        style.grid_row = normalize_placement(line(0), line(2));
                        style.grid_column = normalize_placement(line(1), GridLine::Auto);
                    }
                    _ => {
                        style.grid_row = normalize_placement(line(0), line(2));
                        style.grid_column = normalize_placement(line(1), line(3));
                    }
                }
            }
            "z-index" => {
                if let Ok(z) = lower.parse::<i32>() {
                    style.z_index = z;
                }
            }
            "animation" | "animation-name" | "animation-duration" | "animation-delay"
            | "animation-iteration-count" | "animation-direction" | "animation-fill-mode"
            | "animation-timing-function" | "animation-play-state" => {
                apply_animation_property(&mut style.animations, decl.name.as_str(), &value);
            }
            "transition" | "transition-property" | "transition-duration" | "transition-delay"
            | "transition-timing-function" => {
                apply_transition_property(&mut style.transitions, decl.name.as_str(), &value);
            }
            _ => {}
        }
    }
}

fn apply_ua_defaults(style: &mut ComputedStyle, tag: &str) {
    match tag {
        "html" | "body" | "div" | "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "ul" | "ol" | "li"
        | "section" | "header" | "footer" | "main" | "article" | "aside" | "nav" | "figure"
        | "figcaption" | "blockquote" | "pre" | "form" | "fieldset" | "hr" | "address" | "dl"
        | "dt" | "dd" | "table" | "video" | "audio" | "canvas" => {
            if tag == "canvas" {
                style.display = Display::InlineBlock;
            } else {
                style.display = Display::Block;
            }
        }
        "img" | "input" | "button" | "select" | "textarea" | "svg" | "label" => {
            style.display = Display::InlineBlock;
        }
        "span" | "a" | "strong" | "em" | "b" | "i" | "u" | "small" | "code" | "br" | "sub" | "sup"
        | "mark" | "time" | "abbr" => style.display = Display::Inline,
        "head" | "style" | "script" | "meta" | "link" | "title" | "noscript" | "template" | "base"
        | "param" | "source" | "track" | "area" | "datalist" | "option" => {
            style.display = Display::None;
        }
        _ => {}
    }
    match tag {
        "body" => {
            style.margin = [Length::Px(8.0); 4];
        }
        "p" | "blockquote" | "figure" | "dl" => {
            style.margin = [Length::Em(1.0), Length::Px(0.0), Length::Em(1.0), Length::Px(0.0)];
        }
        "ul" | "ol" => {
            style.margin = [Length::Em(1.0), Length::Px(0.0), Length::Em(1.0), Length::Px(0.0)];
            style.padding[3] = Length::Px(40.0);
        }
        "pre" => {
            style.margin = [Length::Em(1.0), Length::Px(0.0), Length::Em(1.0), Length::Px(0.0)];
            style.mono = true;
            style.white_space = WhiteSpace::Pre;
        }
        "h1" => {
            style.font_size = 32.0;
            style.font_weight = 700;
            style.margin = [Length::Em(0.67), Length::Px(0.0), Length::Em(0.67), Length::Px(0.0)];
        }
        "h2" => {
            style.font_size = 24.0;
            style.font_weight = 700;
            style.margin = [Length::Em(0.83), Length::Px(0.0), Length::Em(0.83), Length::Px(0.0)];
        }
        "h3" => {
            style.font_size = 18.72;
            style.font_weight = 700;
            style.margin = [Length::Em(1.0), Length::Px(0.0), Length::Em(1.0), Length::Px(0.0)];
        }
        "h4" => {
            style.font_size = 16.0;
            style.font_weight = 700;
            style.margin = [Length::Em(1.33), Length::Px(0.0), Length::Em(1.33), Length::Px(0.0)];
        }
        "h5" => {
            style.font_size = 13.28;
            style.font_weight = 700;
            style.margin = [Length::Em(1.67), Length::Px(0.0), Length::Em(1.67), Length::Px(0.0)];
        }
        "h6" => {
            style.font_size = 10.72;
            style.font_weight = 700;
            style.margin = [Length::Em(2.33), Length::Px(0.0), Length::Em(2.33), Length::Px(0.0)];
        }
        "strong" | "b" | "th" => style.font_weight = 700,
        "small" => style.font_size = 13.0,
        "code" | "kbd" | "samp" | "tt" => style.mono = true,
        "a" => {
            style.color = Color::from_u8(0, 0, 238, 255);
        }
        "hr" => {
            style.border_width = [1.0, 0.0, 1.0, 0.0];
            style.border_visible = [true, false, true, false];
            style.border_color = [Color::from_u8(128, 128, 128, 255); 4];
            style.margin = [Length::Em(0.5), Length::Px(0.0), Length::Em(0.5), Length::Px(0.0)];
        }
        _ => {}
    }
}

/// Computes styles for every element reachable from the document root.
/// The returned vector is indexed by node id; non-element nodes hold `None`.
pub fn compute_styles(dom: &Dom, rules: &[Rule], viewport: (u32, u32)) -> Vec<Option<ComputedStyle>> {
    let mut styles: Vec<Option<ComputedStyle>> = vec![None; dom.nodes.len()];
    let vw = viewport.0.max(1) as f32;
    let vh = viewport.1.max(1) as f32;
    let root_font_size = 16.0f32;

    #[allow(clippy::too_many_arguments)]
    fn walk(
        dom: &Dom,
        node: NodeId,
        parent: Option<&ComputedStyle>,
        rules: &[Rule],
        styles: &mut Vec<Option<ComputedStyle>>,
        root_font_size: f32,
        viewport: (f32, f32),
        walk_depth: usize,
    ) {
        let Some(n) = dom.nodes.get(node) else { return };
        let mut child_parent_style: Option<ComputedStyle> = None;
        if let crate::html::NodeKind::Element { tag, .. } = &n.kind {
            // Start from the initial value for every property and copy only
            // the inherited ones from the parent. (Cloning the parent leaked
            // background, borders, size, margin, padding, transform, opacity
            // and z-index into every descendant.)
            let mut style = ComputedStyle::default();
            if let Some(parent) = parent {
                style.inherit_from(parent);
            }
            apply_ua_defaults(&mut style, tag);
            // Presentational `width`/`height` attributes on replaced elements.
            if matches!(tag.as_str(), "img" | "canvas" | "video" | "iframe" | "embed" | "object") {
                let hint = |name: &str| -> Option<Length> {
                    let raw = dom.attr(node, name)?.trim().trim_end_matches("px").trim().to_string();
                    let v: f32 = raw.parse().ok()?;
                    if v.is_finite() && v >= 0.0 {
                        Some(Length::Px(v))
                    } else {
                        None
                    }
                };
                if let Some(w) = hint("width") {
                    style.width = Some(w);
                }
                if let Some(h) = hint("height") {
                    style.height = Some(h);
                }
            }
            // Collect matching declarations ranked by
            // (important, inline, specificity, rule order, declaration order).
            // This keeps author `!important` rules above normal inline
            // styles, as in CSS, instead of appending inline styles last.
            type MatchedDecl<'a> = ((bool, bool, (u32, u32, u32), usize, usize), &'a Declaration);
            let mut matched: Vec<MatchedDecl> = Vec::new();
            for rule in rules {
                let mut best: Option<(u32, u32, u32)> = None;
                for sel in &rule.selectors {
                    if matches_selector(dom, node, sel) {
                        let spec = sel.specificity;
                        if best.map(|b| spec >= b).unwrap_or(true) {
                            best = Some(spec);
                        }
                    }
                }
                if let Some(spec) = best {
                    for (di, decl) in rule.decls.iter().enumerate() {
                        matched.push(((decl.important, false, spec, rule.order, di), decl));
                    }
                }
            }
            let inline_decls: Vec<Declaration> = dom
                .attr(node, "style")
                .map(parse_declarations)
                .unwrap_or_default();
            for (di, decl) in inline_decls.iter().enumerate() {
                matched.push(((decl.important, true, (0, 0, 0), usize::MAX, di), decl));
            }
            matched.sort_by_key(|a| a.0);
            let decls: Vec<Declaration> = matched.into_iter().map(|(_, d)| d.clone()).collect();
            if !decls.is_empty() {
                apply_declarations(&mut style, &decls, root_font_size, viewport);
            }
            styles[node] = Some(style.clone());
            child_parent_style = Some(style);
        } else if let Some(parent) = parent {
            child_parent_style = Some(parent.clone());
        }
        // Cap the cascade depth so a pathological (for example JS-built) deep
        // tree cannot overflow the stack.
        if walk_depth >= MAX_CASCADE_DEPTH {
            return;
        }
        for &child in &n.children {
            walk(
                dom,
                child,
                child_parent_style.as_ref(),
                rules,
                styles,
                root_font_size,
                viewport,
                walk_depth + 1,
            );
        }
    }

    let viewport_f = (vw, vh);
    let root_parent = ComputedStyle {
        font_size: root_font_size,
        color: Color::BLACK,
        ..Default::default()
    };
    walk(dom, dom.root, Some(&root_parent), rules, &mut styles, root_font_size, viewport_f, 0);
    styles
}

/// Deepest element nesting that receives computed styles.
const MAX_CASCADE_DEPTH: usize = 256;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_colors() {
        assert_eq!(Color::parse("#ff0000"), Some(Color::new(1.0, 0.0, 0.0, 1.0)));
        assert_eq!(Color::parse("#f00"), Some(Color::new(1.0, 0.0, 0.0, 1.0)));
        let c = Color::parse("#11223380").unwrap();
        assert!((c.r - 0x11 as f32 / 255.0).abs() < 1e-4);
        assert!((c.a - 128.0 / 255.0).abs() < 1e-3);
        assert_eq!(Color::parse("rgb(255, 0, 0)"), Some(Color::new(1.0, 0.0, 0.0, 1.0)));
        assert_eq!(Color::parse("rgba(0 128 255 / 50%)"), Some(Color::new(0.0, 128.0 / 255.0, 1.0, 0.5)));
        let hsl = Color::parse("hsl(120, 100%, 50%)").unwrap();
        assert!((hsl.r - 0.0).abs() < 1e-3 && (hsl.g - 1.0).abs() < 1e-3);
        assert_eq!(Color::parse("transparent"), Some(Color::TRANSPARENT));
        assert_eq!(Color::parse("rebeccapurple"), Some(Color::from_u8(102, 51, 153, 255)));
        assert_eq!(Color::parse("notacolor"), None);
        assert_eq!(Color::parse("rgb(1,2)"), None);
    }

    #[test]
    fn parses_lengths_and_resolves() {
        assert_eq!(Length::parse("12px"), Some(Length::Px(12.0)));
        assert_eq!(Length::parse("50%"), Some(Length::Percent(50.0)));
        assert_eq!(Length::parse("-1.5em"), Some(Length::Em(-1.5)));
        assert_eq!(Length::parse("auto"), Some(Length::Auto));
        assert_eq!(Length::parse("10vw"), Some(Length::Vw(10.0)));
        assert_eq!(Length::parse("bogus"), None);
        let ctx = LengthCtx { percent: Some(400.0), font_size: 20.0, root_font_size: 16.0, vw: 1000.0, vh: 500.0 };
        assert_eq!(ctx.resolve(Length::Percent(25.0)), Some(100.0));
        assert_eq!(ctx.resolve(Length::Em(2.0)), Some(40.0));
        assert_eq!(ctx.resolve(Length::Rem(2.0)), Some(32.0));
        assert_eq!(ctx.resolve(Length::Vw(10.0)), Some(100.0));
        assert_eq!(ctx.resolve(Length::Vh(10.0)), Some(50.0));
        assert_eq!(ctx.resolve(Length::Auto), None);
    }

    #[test]
    fn selector_parsing_and_specificity() {
        let s = parse_selector("div#main.card > a.link[href^='https']:first-child").unwrap();
        assert_eq!(s.parts.len(), 2);
        assert_eq!(s.parts[1].combinator, Combinator::Child);
        assert_eq!(s.specificity, (1, 4, 2));
        assert!(!s.unsupported);
        let s = parse_selector("ul li + li").unwrap();
        assert_eq!(s.parts.len(), 3);
        assert_eq!(s.parts[1].combinator, Combinator::Descendant);
        assert_eq!(s.parts[2].combinator, Combinator::Adjacent);
        let s = parse_selector("div::before").unwrap();
        assert!(s.unsupported);
        assert!(parse_selector("").is_none());
        assert!(parse_selector("div >").is_none());
        assert_eq!(parse_nth("2n+1"), Some((2, 1)));
        assert_eq!(parse_nth("odd"), Some((2, 1)));
        assert_eq!(parse_nth("even"), Some((2, 0)));
        assert_eq!(parse_nth("-n+3"), Some((-1, 3)));
        assert_eq!(parse_nth("4"), Some((0, 4)));
    }

    #[test]
    fn grid_properties_parse() {
        let css = r#"
            #g { display: grid; grid-template-columns: 80px repeat(2, 1fr) minmax(40px, 20%); grid-template-rows: auto 1fr 25%; gap: 10px 20px; justify-content: space-between; align-content: center; justify-items: end; align-items: start; grid-column: 1 / span 2; grid-row: 2 / 4; }
            #ig { display: inline-grid; }
            #a { grid-column: 2; grid-row: span 2; align-self: center; justify-self: stretch; }
            #b { grid-area: 1 / 2 / 3 / 4; gap: 6px; }
        "#;
        let rules = parse_stylesheet(css, (1000.0, 800.0));
        let dom = Dom::parse("<body><div id='g'><div id='ig'></div><div id='a'></div><div id='b'></div></div></body>");
        let styles = compute_styles(&dom, &rules, (1000, 800));
        let g = styles[dom.get_element_by_id("g").unwrap()].as_ref().unwrap();
        assert_eq!(g.display, Display::Grid);
        assert_eq!(
            g.grid_template_columns,
            vec![
                GridTrack::Px(80.0),
                GridTrack::Fr(1.0),
                GridTrack::Fr(1.0),
                GridTrack::MinMax(Box::new(GridTrack::Px(40.0)), Box::new(GridTrack::Percent(20.0))),
            ]
        );
        assert_eq!(g.grid_template_rows, vec![GridTrack::Auto, GridTrack::Fr(1.0), GridTrack::Percent(25.0)]);
        assert_eq!(g.row_gap, 10.0);
        assert_eq!(g.column_gap, 20.0);
        assert_eq!(g.gap, 10.0);
        assert_eq!(g.justify, Justify::SpaceBetween);
        assert_eq!(g.align_content, Justify::Center);
        assert_eq!(g.justify_items, AlignItems::End);
        assert_eq!(g.align_items, AlignItems::Start);
        assert_eq!(g.grid_column, GridPlacement { start: GridLine::Line(1), end: GridLine::Span(2) });
        assert_eq!(g.grid_row, GridPlacement { start: GridLine::Line(2), end: GridLine::Line(4) });
        let ig = styles[dom.get_element_by_id("ig").unwrap()].as_ref().unwrap();
        assert_eq!(ig.display, Display::InlineGrid);
        let a = styles[dom.get_element_by_id("a").unwrap()].as_ref().unwrap();
        assert_eq!(a.grid_column, GridPlacement { start: GridLine::Line(2), end: GridLine::Auto });
        assert_eq!(a.grid_row, GridPlacement { start: GridLine::Auto, end: GridLine::Span(2) });
        assert_eq!(a.align_self, Some(AlignItems::Center));
        assert_eq!(a.justify_self, Some(AlignItems::Stretch));
        let b = styles[dom.get_element_by_id("b").unwrap()].as_ref().unwrap();
        assert_eq!(b.grid_row, GridPlacement { start: GridLine::Line(1), end: GridLine::Line(3) });
        assert_eq!(b.grid_column, GridPlacement { start: GridLine::Line(2), end: GridLine::Line(4) });
        assert_eq!(b.row_gap, 6.0);
        assert_eq!(b.column_gap, 6.0);
        // Negative lines and single-value placements.
        assert_eq!(parse_grid_line("-1"), GridLine::Line(-1));
        assert_eq!(parse_grid_line("span 3"), GridLine::Span(3));
        assert_eq!(parse_grid_line("auto"), GridLine::Auto);
        assert_eq!(parse_grid_line("junk"), GridLine::Auto);
        assert_eq!(
            parse_grid_placement("span 2"),
            GridPlacement { start: GridLine::Auto, end: GridLine::Span(2) }
        );
        let tracks = parse_grid_tracks("10px 2fr auto 50% 1em", 16.0, 16.0, (500.0, 400.0));
        assert_eq!(
            tracks,
            vec![
                GridTrack::Px(10.0),
                GridTrack::Fr(2.0),
                GridTrack::Auto,
                GridTrack::Percent(50.0),
                GridTrack::Px(16.0),
            ]
        );
        assert!(parse_grid_tracks("none", 16.0, 16.0, (500.0, 400.0)).is_empty());
    }

    #[test]
    fn selector_matching_combinators_and_pseudos() {
        let dom = Dom::parse(
            "<body><div id='wrap' class='a b'><p class='x'>1</p><span data-k='v-1'>2</span><p>3</p><em>4</em></div></body>",
        );
        let wrap = dom.get_element_by_id("wrap").unwrap();
        let q = |s: &str| dom.query_selector_all(dom.root, s).len();
        assert_eq!(q("#wrap.a.b"), 1);
        assert_eq!(q("div > p"), 2);
        assert_eq!(q("#wrap p:first-child"), 1);
        assert_eq!(q("#wrap p:last-child"), 0);
        assert_eq!(q("#wrap p:nth-child(3)"), 1);
        assert_eq!(q("span + p"), 1);
        assert_eq!(q("span ~ em"), 1);
        assert_eq!(q("[data-k^='v']"), 1);
        assert_eq!(q("[data-k='v-1']"), 1);
        assert_eq!(q("p:not(.x)"), 1);
        assert_eq!(q(":root"), 1);
        assert_eq!(q("p:hover"), 0);
        assert!(matches_selector(&dom, wrap, &parse_selector("body div").unwrap()));
    }

    #[test]
    fn stylesheet_parsing_cascade_and_media() {
        let css = r#"
            /* comment */
            body { margin: 0; background: #101010; color: rgb(255, 255, 255); font-family: 'Space Grotesk', sans-serif; }
            .card, #hero { width: 50%; padding: 10px 20px; border-radius: 12px; background: linear-gradient(135deg, #ff6b3d 0%, #45d6c2 100%); }
            #hero { background-color: rgba(0, 0, 0, 0.5) !important; }
            .hidden { display: none }
            @media (max-width: 500px) { .card { width: 10px } }
            @keyframes spin { from { transform: rotate(0deg) } to { transform: rotate(360deg) } }
            a:hover { color: red }
        "#;
        let rules = parse_stylesheet(css, (1280.0, 720.0));
        assert!(rules.iter().all(|r| r.selectors.iter().any(|s| !s.unsupported)));
        let dom = Dom::parse("<body style='font-size: 20px'><div id='hero' class='card' style='color: #00ff00'>x</div><div class='card hidden'></div></body>");
        let styles = compute_styles(&dom, &rules, (1280, 720));
        let body = styles[dom.body].as_ref().unwrap();
        assert_eq!(body.margin[0], Length::Px(0.0));
        assert_eq!(body.color, Color::WHITE);
        assert_eq!(body.background_color, Color::from_u8(0x10, 0x10, 0x10, 255));
        assert_eq!(body.font_size, 20.0);
        let hero = dom.get_element_by_id("hero").unwrap();
        let s = styles[hero].as_ref().unwrap();
        assert_eq!(s.width, Some(Length::Percent(50.0)));
        assert_eq!(s.padding, [Length::Px(10.0), Length::Px(20.0), Length::Px(10.0), Length::Px(20.0)]);
        assert_eq!(s.border_radius, [12.0; 4]);
        assert_eq!(s.color, Color::new(0.0, 1.0, 0.0, 1.0));
        assert!(s.background_color.is_visible());
        assert!(matches!(s.background_image, Some(BackgroundImage::Gradient(_))));
        let cards = dom.query_selector_all(dom.root, ".card");
        assert_eq!(styles[cards[1]].as_ref().unwrap().display, Display::None);
        // Media query did not apply at 1280px.
        assert_eq!(styles[cards[0]].as_ref().unwrap().width, Some(Length::Percent(50.0)));
    }

    #[test]
    fn media_queries_match_narrow_viewport() {
        let css = "@media screen and (max-width: 500px) { body { color: red } }";
        let rules = parse_stylesheet(css, (400.0, 800.0));
        let dom = Dom::parse("<body>x</body>");
        let styles = compute_styles(&dom, &rules, (400, 800));
        assert_eq!(styles[dom.body].as_ref().unwrap().color, Color::from_u8(255, 0, 0, 255));
        let wide = parse_stylesheet(css, (900.0, 800.0));
        assert!(wide.is_empty());
    }

    #[test]
    fn var_resolution_and_shorthands() {
        let css = ":root { --accent: #ff6b3d; --pad: 12px; } body { --bg: #000; } .x { color: var(--accent); background: var(--bg); padding: var(--pad); width: calc(100% - 10px); }";
        let rules = parse_stylesheet(css, (1000.0, 1000.0));
        let dom = Dom::parse("<body><div class='x'>hi</div></body>");
        let styles = compute_styles(&dom, &rules, (1000, 1000));
        let x = dom.query_selector(dom.root, ".x").unwrap();
        let s = styles[x].as_ref().unwrap();
        assert_eq!(s.color, Color::from_u8(0xff, 0x6b, 0x3d, 255));
        assert_eq!(s.background_color, Color::BLACK);
        assert_eq!(s.padding[0], Length::Px(12.0));
        // calc() resolves to a linear combination of percent and pixels.
        match s.width {
            Some(Length::Calc(calc)) => {
                let ctx = LengthCtx { percent: Some(1000.0), font_size: 16.0, root_font_size: 16.0, vw: 1000.0, vh: 1000.0 };
                assert_eq!(ctx.resolve(Length::Calc(calc)), Some(990.0));
                let none = LengthCtx { percent: None, ..ctx };
                assert_eq!(none.resolve(Length::Calc(calc)), None);
            }
            other => panic!("expected calc width, got {other:?}"),
        }

        let rules = parse_stylesheet("body { font: bold 20px/1.2 monospace; border: 2px solid #fff; transform: translate(-50%, -50%) rotate(45deg) scale(2); opacity: 0.5 }", (1000.0, 500.0));
        let styles = compute_styles(&dom, &rules, (1000, 500));
        let b = styles[dom.body].as_ref().unwrap();
        assert_eq!(b.font_size, 20.0);
        assert_eq!(b.font_weight, 700);
        assert!(b.mono);
        assert_eq!(b.line_height, Some(1.2));
        assert_eq!(b.border_width, [2.0; 4]);
        assert!(b.border_visible[0]);
        assert_eq!(b.transform.ops.len(), 3);
        assert_eq!(b.opacity, 0.5);
    }

    #[test]
    fn gradients_parse_stops_and_direction() {
        let g = parse_gradient("linear-gradient(to right, red, rgba(0,0,255,0.5) 60%, #0f0)").unwrap();
        match g.kind {
            GradientKind::Linear { angle_deg } => assert_eq!(angle_deg, 90.0),
            _ => panic!("expected linear"),
        }
        assert_eq!(g.stops.len(), 3);
        assert_eq!(g.stops[0].color, Color::from_u8(255, 0, 0, 255));
        assert_eq!(g.stops[1].position, Some(0.6));
        assert_eq!(g.stops[2].color, Color::from_u8(0, 255, 0, 255));
        let g = parse_gradient("radial-gradient(circle at center, #fff 0%, #000 100%)").unwrap();
        assert!(matches!(g.kind, GradientKind::Radial { circle: true }));
        assert_eq!(g.skia_stops(1.0).len(), 2);
        assert!(parse_gradient("url(x.png)").is_none());
    }

    #[test]
    fn non_inherited_properties_do_not_leak_to_children() {
        let css = ".p { background: #ff0000; width: 100px; height: 50px; border: 2px solid #00ff00; padding: 10px; margin: 5px; opacity: 0.5; transform: rotate(10deg); z-index: 7; overflow: hidden; color: #123456; font-size: 21px; text-align: center; letter-spacing: 2px; } #c { }";
        let rules = parse_stylesheet(css, (1000.0, 1000.0));
        let dom = Dom::parse("<body><div class='p'><span id='c'>hi</span></div></body>");
        let styles = compute_styles(&dom, &rules, (1000, 1000));
        let parent = styles[dom.query_selector(dom.root, ".p").unwrap()].as_ref().unwrap();
        assert!(parent.background_color.is_visible());
        let child = styles[dom.get_element_by_id("c").unwrap()].as_ref().unwrap();
        assert_eq!(child.background_color, Color::TRANSPARENT, "background leaked");
        assert_eq!(child.width, None, "width leaked");
        assert_eq!(child.height, None, "height leaked");
        assert!(!child.border_visible.iter().any(|v| *v), "border leaked");
        assert_eq!(child.padding, [Length::Px(0.0); 4], "padding leaked");
        assert_eq!(child.margin, [Length::Px(0.0); 4], "margin leaked");
        assert_eq!(child.opacity, 1.0, "opacity leaked");
        assert!(child.transform.ops.is_empty(), "transform leaked");
        assert_eq!(child.z_index, 0, "z-index leaked");
        assert_eq!(child.overflow, Overflow::Visible, "overflow leaked");
        assert_eq!(child.display, Display::Inline);
        // Inherited properties still flow to the child.
        assert_eq!(child.color, Color::from_u8(0x12, 0x34, 0x56, 255));
        assert_eq!(child.font_size, 21.0);
        assert_eq!(child.text_align, TextAlign::Center);
        assert_eq!(child.letter_spacing, 2.0);
    }

    #[test]
    fn border_zero_and_none_are_invisible() {
        let css = "#zero { border: 0 } #none { border: none } #solid { border: 2px solid #ffffff } #nopx { border: 0px solid red } #widthonly { border: 1px } #side { border-top: 0; border-bottom: 3px solid blue }";
        let rules = parse_stylesheet(css, (800.0, 600.0));
        let dom = Dom::parse("<body><div id='zero'></div><div id='none'></div><div id='solid'></div><div id='nopx'></div><div id='widthonly'></div><div id='side'></div></body>");
        let styles = compute_styles(&dom, &rules, (800, 600));
        let get = |id: &str| styles[dom.get_element_by_id(id).unwrap()].as_ref().unwrap();
        for id in ["zero", "none", "nopx", "widthonly"] {
            let s = get(id);
            assert!(!s.border_visible.iter().any(|v| *v), "{id} should have no border");
            assert_eq!(s.border_width, [0.0; 4], "{id} border width");
        }
        let solid = get("solid");
        assert_eq!(solid.border_width, [2.0; 4]);
        assert!(solid.border_visible.iter().all(|v| *v));
        let side = get("side");
        assert!(!side.border_visible[0]);
        assert!(side.border_visible[2]);
        assert_eq!(side.border_width[2], 3.0);
        assert_eq!(side.border_color[2], Color::from_u8(0, 0, 255, 255));
    }

    #[test]
    fn important_author_rule_beats_normal_inline_style() {
        let rules = parse_stylesheet(".x { color: red !important; background-color: #0000ff !important } .y { color: lime }", (800.0, 600.0));
        let dom = Dom::parse("<body><div id='a' class='x' style='color: #00ff00; background-color: #ff0000'>a</div><div id='b' class='y' style='color: #ff0000 !important'>b</div><div id='c' class='y' style='color: #ff0000'>c</div></body>");
        let styles = compute_styles(&dom, &rules, (800, 600));
        let a = styles[dom.get_element_by_id("a").unwrap()].as_ref().unwrap();
        assert_eq!(a.color, Color::from_u8(255, 0, 0, 255), "author !important beats normal inline");
        assert_eq!(a.background_color, Color::from_u8(0, 0, 255, 255));
        let b = styles[dom.get_element_by_id("b").unwrap()].as_ref().unwrap();
        assert_eq!(b.color, Color::from_u8(255, 0, 0, 255), "inline !important wins");
        let c = styles[dom.get_element_by_id("c").unwrap()].as_ref().unwrap();
        assert_eq!(c.color, Color::from_u8(255, 0, 0, 255), "normal inline beats author rule");
    }

    #[test]
    fn transform_origin_survives_a_later_transform_declaration() {
        let rules = parse_stylesheet("#a { transform-origin: left top; transform: rotate(45deg) } #b { transform: rotate(45deg); transform-origin: 25% 75% }", (800.0, 600.0));
        let dom = Dom::parse("<body><div id='a'></div><div id='b'></div></body>");
        let styles = compute_styles(&dom, &rules, (800, 600));
        let a = styles[dom.get_element_by_id("a").unwrap()].as_ref().unwrap();
        assert_eq!(a.transform.origin.0, Some(Length::Percent(0.0)));
        assert_eq!(a.transform.origin.1, Some(Length::Percent(0.0)));
        assert_eq!(a.transform.ops.len(), 1);
        let b = styles[dom.get_element_by_id("b").unwrap()].as_ref().unwrap();
        assert_eq!(b.transform.origin.0, Some(Length::Percent(25.0)));
        assert_eq!(b.transform.origin.1, Some(Length::Percent(75.0)));
    }

    #[test]
    fn cyclic_custom_properties_do_not_overflow_the_stack() {
        let rules = parse_stylesheet(":root { --a: var(--b); --b: var(--a); } #x { color: var(--a); background-color: var(--missing, #00ff00); padding: var(--a, 4px); }", (800.0, 600.0));
        let dom = Dom::parse("<body><div id='x'></div></body>");
        let styles = compute_styles(&dom, &rules, (800, 600));
        let x = styles[dom.get_element_by_id("x").unwrap()].as_ref().unwrap();
        // The cyclic declaration is dropped; the fallback still resolves.
        assert_eq!(x.color, Color::BLACK);
        assert_eq!(x.background_color, Color::from_u8(0, 255, 0, 255));
        assert_eq!(x.padding[0], Length::Px(4.0));
    }

    #[test]
    fn nan_colors_and_bad_hex_are_rejected() {
        assert_eq!(Color::parse("rgb(NaN, 0, 0)"), None);
        assert_eq!(Color::parse("rgba(0, 0, 0, NaN)"), None);
        assert_eq!(Color::parse("hsl(NaN, 50%, 50%)"), None);
        assert_eq!(Color::parse("hsl(120, NaN%, 50%)"), None);
        assert_eq!(Color::parse("#12345g"), None);
        assert_eq!(Color::parse("#1234567g"), None);
        assert!(Color::parse("#123456").is_some());
        // Color::new sanitises non-finite components.
        let c = Color::new(f32::NAN, 2.0, f32::INFINITY, 0.5);
        assert!(c.r.is_finite() && c.g == 1.0 && c.b == 0.0 && c.a == 0.5);
    }

    #[test]
    fn nth_child_formulas_match_css_semantics() {
        let dom = Dom::parse("<body><ul><li>1</li><li>2</li><li>3</li><li>4</li><li>5</li></ul></body>");
        let count = |sel: &str| dom.query_selector_all(dom.root, sel).len();
        assert_eq!(count("li:nth-child(odd)"), 3);
        assert_eq!(count("li:nth-child(even)"), 2);
        assert_eq!(count("li:nth-child(2n+1)"), 3);
        assert_eq!(count("li:nth-child(3n)"), 1);
        assert_eq!(count("li:nth-child(3n+1)"), 2);
        assert_eq!(count("li:nth-child(-n+3)"), 3);
        assert_eq!(count("li:nth-child(n+4)"), 2);
        assert_eq!(count("li:nth-child(1)"), 1);
    }

    #[test]
    fn selector_lists_keep_commas_inside_functions() {
        let list = parse_selector_list("div:is(.a, .b), #c > span, [data-x='1,2']");
        assert_eq!(list.len(), 3);
        let dom = Dom::parse("<body><p class='a'>1</p><p class='b'>2</p><p class='c'>3</p><i data-x='1,2'>4</i></body>");
        assert_eq!(dom.query_selector_all(dom.root, "p:is(.a, .c)").len(), 2);
        assert_eq!(dom.query_selector_all(dom.root, "[data-x='1,2']").len(), 1);
        assert_eq!(dom.query_selector_all(dom.root, ".a, .c").len(), 2);
    }

    #[test]
    fn line_height_accepts_percent_and_em() {
        let rules = parse_stylesheet("#a { line-height: 150% } #b { line-height: 24px; font-size: 16px } #c { line-height: 1.5em } #d { line-height: normal }", (800.0, 600.0));
        let dom = Dom::parse("<body><div id='a'></div><div id='b'></div><div id='c'></div><div id='d'></div></body>");
        let styles = compute_styles(&dom, &rules, (800, 600));
        let lh = |id: &str| styles[dom.get_element_by_id(id).unwrap()].as_ref().unwrap().line_height;
        assert_eq!(lh("a"), Some(1.5));
        assert_eq!(lh("b"), Some(1.5));
        assert_eq!(lh("c"), Some(1.5));
        assert_eq!(lh("d"), None);
    }

    #[test]
    fn background_shorthand_parses_position_and_size_after_slash() {
        let rules = parse_stylesheet("#a { background: #102030 url(bg.png) center/cover no-repeat } #b { background: url(x.png) 50% 100% / 100% 50% no-repeat } #c { background: linear-gradient(to right, red, blue) bottom right / contain }", (800.0, 600.0));
        let dom = Dom::parse("<body><div id='a'></div><div id='b'></div><div id='c'></div></body>");
        let styles = compute_styles(&dom, &rules, (800, 600));
        let a = styles[dom.get_element_by_id("a").unwrap()].as_ref().unwrap();
        assert_eq!(a.background_color, Color::from_u8(0x10, 0x20, 0x30, 255));
        assert!(matches!(&a.background_image, Some(BackgroundImage::Url(u)) if u == "bg.png"));
        assert_eq!(a.background_size, BackgroundSize::Cover);
        let b = styles[dom.get_element_by_id("b").unwrap()].as_ref().unwrap();
        assert_eq!(b.background_pos, (50.0, 100.0));
        assert_eq!(b.background_size, BackgroundSize::Explicit(Length::Percent(100.0), Length::Percent(50.0)));
        let c = styles[dom.get_element_by_id("c").unwrap()].as_ref().unwrap();
        assert!(matches!(c.background_image, Some(BackgroundImage::Gradient(_))));
        assert_eq!(c.background_size, BackgroundSize::Contain);
        assert_eq!(c.background_pos, (100.0, 100.0));
    }

    #[test]
    fn transform_space_separated_arguments_and_non_finite_values() {
        let rules = parse_stylesheet("#a { transform: translate(10px 20px) scale(2) } #b { transform: scale(NaN) rotate(0.5turn) } #c { transform: translate(10vw, 5vh) } #d { transform-origin: top right } #e { opacity: NaN }", (1000.0, 500.0));
        let dom = Dom::parse("<body><div id='a'></div><div id='b'></div><div id='c'></div><div id='d'></div><div id='e'></div></body>");
        let styles = compute_styles(&dom, &rules, (1000, 500));
        let a = styles[dom.get_element_by_id("a").unwrap()].as_ref().unwrap();
        assert_eq!(a.transform.ops, vec![TransformOp::Translate(Length::Px(10.0), Length::Px(20.0)), TransformOp::Scale(2.0, 2.0)]);
        let b = styles[dom.get_element_by_id("b").unwrap()].as_ref().unwrap();
        assert_eq!(b.transform.ops.len(), 1, "NaN scale is dropped, rotate stays");
        assert_eq!(b.transform.ops[0], TransformOp::Rotate(180.0));
        let c = styles[dom.get_element_by_id("c").unwrap()].as_ref().unwrap();
        assert_eq!(c.transform.ops, vec![TransformOp::Translate(Length::Vw(10.0), Length::Vh(5.0))]);
        let d = styles[dom.get_element_by_id("d").unwrap()].as_ref().unwrap();
        assert_eq!(d.transform.origin.0, Some(Length::Percent(100.0)));
        assert_eq!(d.transform.origin.1, Some(Length::Percent(0.0)));
        let e = styles[dom.get_element_by_id("e").unwrap()].as_ref().unwrap();
        assert_eq!(e.opacity, 1.0);
    }

    #[test]
    fn media_query_comma_list_is_an_or() {
        let css = "@media (max-width: 500px), (min-width: 1000px) { body { color: red } }";
        let dom = Dom::parse("<body>x</body>");
        let color_at = |w: u32| {
            let rules = parse_stylesheet(css, (w as f32, 800.0));
            let styles = compute_styles(&dom, &rules, (w, 800));
            styles[dom.body].as_ref().unwrap().color
        };
        assert_eq!(color_at(400), Color::from_u8(255, 0, 0, 255));
        assert_eq!(color_at(800), Color::BLACK);
        assert_eq!(color_at(1200), Color::from_u8(255, 0, 0, 255));
    }

    #[test]
    fn ua_defaults_for_pre_and_lists_are_reachable() {
        let dom = Dom::parse("<body><pre>a  b</pre><ul><li>x</li></ul></body>");
        let styles = compute_styles(&dom, &[], (800, 600));
        let pre = dom.query_selector(dom.root, "pre").unwrap();
        let ps = styles[pre].as_ref().unwrap();
        assert_eq!(ps.white_space, WhiteSpace::Pre);
        assert!(ps.mono);
        let ul = dom.query_selector(dom.root, "ul").unwrap();
        let us = styles[ul].as_ref().unwrap();
        assert_eq!(us.padding[3], Length::Px(40.0));
    }

    #[test]
    fn ua_defaults_and_inheritance() {
        let dom = Dom::parse("<body><h1>Title</h1><p>Text <b>bold</b><span>small</span></p><img src='a.png'><canvas></canvas></body>");
        let styles = compute_styles(&dom, &[], (800, 600));
        let h1 = dom.query_selector(dom.root, "h1").unwrap();
        assert_eq!(styles[h1].as_ref().unwrap().display, Display::Block);
        assert_eq!(styles[h1].as_ref().unwrap().font_size, 32.0);
        let b = dom.query_selector(dom.root, "b").unwrap();
        assert_eq!(styles[b].as_ref().unwrap().font_weight, 700);
        let span = dom.query_selector(dom.root, "span").unwrap();
        assert_eq!(styles[span].as_ref().unwrap().display, Display::Inline);
        let img = dom.query_selector(dom.root, "img").unwrap();
        assert_eq!(styles[img].as_ref().unwrap().display, Display::InlineBlock);
        let script = Dom::parse("<body><script>x</script></body>");
        let sc = script.query_selector(script.root, "script").unwrap();
        let ss = compute_styles(&script, &[], (800, 600));
        assert_eq!(ss[sc].as_ref().unwrap().display, Display::None);
    }
}
