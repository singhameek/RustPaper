//! CSS support for the built-in web engine: colors, lengths, selectors,
//! stylesheet parsing, cascade and computed styles.
//!
//! The supported subset targets wallpaper pages: block and inline layout,
//! absolute/fixed/relative positioning, basic flexbox, backgrounds (colors,
//! gradients, images), borders, border radius, opacity, 2D transforms and
//! common text properties. Unsupported properties are ignored safely.

use std::collections::BTreeMap;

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
        Self {
            r: r.clamp(0.0, 1.0),
            g: g.clamp(0.0, 1.0),
            b: b.clamp(0.0, 1.0),
            a: a.clamp(0.0, 1.0),
        }
    }

    pub fn from_u8(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self::new(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, a as f32 / 255.0)
    }

    pub fn with_alpha(self, a: f32) -> Self {
        Self::new(self.r, self.g, self.b, self.a * a.clamp(0.0, 1.0))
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
    if let Some(p) = t.strip_suffix('%') {
        return p.trim().parse::<f32>().ok().map(|v| (v / 100.0).clamp(0.0, 1.0));
    }
    t.parse::<f32>().ok().map(|v| (v / 255.0).clamp(0.0, 1.0))
}

fn parse_alpha(token: &str) -> Option<f32> {
    let t = token.trim();
    if let Some(p) = t.strip_suffix('%') {
        return p.trim().parse::<f32>().ok().map(|v| (v / 100.0).clamp(0.0, 1.0));
    }
    t.parse::<f32>().ok().map(|v| v.clamp(0.0, 1.0))
}

fn parse_hue(token: &str) -> Option<f32> {
    let t = token.trim().to_ascii_lowercase();
    if let Some(v) = t.strip_suffix("deg") {
        v.trim().parse::<f32>().ok()
    } else if let Some(v) = t.strip_suffix("turn") {
        v.trim().parse::<f32>().ok().map(|v| v * 360.0)
    } else if let Some(v) = t.strip_suffix("rad") {
        v.trim().parse::<f32>().ok().map(|v| v.to_degrees())
    } else if let Some(v) = t.strip_suffix("grad") {
        v.trim().parse::<f32>().ok().map(|v| v * 0.9)
    } else {
        t.parse::<f32>().ok()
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
                let byte = |i: usize| -> Option<u8> { h(digits[i]).map(|hi| hi * 16 + h(digits[i + 1]).unwrap_or(0)) };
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
            "rgb" | "rgba" if parts.len() >= 3 => Some(Color::new(
                parse_channel(parts[0])?,
                parse_channel(parts[1])?,
                parse_channel(parts[2])?,
                parts.get(3).and_then(|p| parse_alpha(p)).unwrap_or(1.0),
            )),
            "hsl" | "hsla" if parts.len() >= 3 => {
                let h = parse_hue(parts[0])?;
                let sat = parts[1].trim_end_matches('%').parse::<f32>().ok()? / 100.0;
                let light = parts[2].trim_end_matches('%').parse::<f32>().ok()? / 100.0;
                let (r, g, b) = hsl_to_rgb(h, sat, light);
                let a = parts.get(3).and_then(|p| parse_alpha(p)).unwrap_or(1.0);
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
}

impl Length {
    pub fn parse(input: &str) -> Option<Length> {
        let s = input.trim().to_ascii_lowercase();
        if s.is_empty() {
            return None;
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

#[derive(Clone, Copy, Debug)]
pub struct LengthCtx {
    pub percent: Option<f32>,
    pub font_size: f32,
    pub root_font_size: f32,
    pub vw: f32,
    pub vh: f32,
}

impl LengthCtx {
    pub fn resolve(&self, length: Length) -> Option<f32> {
        match length {
            Length::Px(v) => Some(v),
            Length::Percent(p) => self.percent.map(|b| b * p / 100.0),
            Length::Em(v) => Some(v * self.font_size),
            Length::Rem(v) => Some(v * self.root_font_size),
            Length::Vw(v) => Some(v * self.vw / 100.0),
            Length::Vh(v) => Some(v * self.vh / 100.0),
            Length::Vmin(v) => Some(v * self.vw.min(self.vh) / 100.0),
            Length::Vmax(v) => Some(v * self.vw.max(self.vh) / 100.0),
            Length::Auto => None,
        }
    }

    pub fn resolve_or(&self, length: Length, fallback: f32) -> f32 {
        self.resolve(length).unwrap_or(fallback)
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
                let Some(close) = s[i..].find(']').map(|p| i + p) else { return None };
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
                        let Some((a, b)) = arg.as_deref().and_then(parse_nth) else { return None };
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
                            Some((c, _, false)) if !inner.is_empty() => Pseudo::Not(Box::new(c)),
                            _ => Pseudo::Never,
                        }
                    }
                    "is" | "where" | "matches" | "-webkit-any" => {
                        let list: Vec<Compound> = arg
                            .as_deref()
                            .unwrap_or("")
                            .split(',')
                            .filter_map(|p| parse_compound(p.trim()).map(|(c, _, _)| c))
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

/// Parses a comma-separated selector list, dropping invalid entries.
pub fn parse_selector_list(input: &str) -> Vec<Selector> {
    input
        .split(',')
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
                    diff % a == 0 && diff / a >= 1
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
pub struct Transform2D {
    pub ops: Vec<TransformOp>,
    pub origin: (Option<Length>, Option<Length>),
}

impl Default for Transform2D {
    fn default() -> Self {
        Self { ops: Vec::new(), origin: (None, None) }
    }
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
    pub z_index: i32,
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
            z_index: 0,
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
        self.vars = parent.vars.clone();
        self.display = Display::Inline;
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

/// Evaluates a small subset of media queries against the viewport.
fn media_matches(query: &str, viewport: (f32, f32)) -> bool {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() || q == "all" || q == "screen" || q == "only screen" {
        return true;
    }
    if q.contains("print") && !q.contains("screen") {
        return false;
    }
    // Split on "and"/commas; all conditions joined by "and" must hold.
    for part in q.split(" and ") {
        let part = part.trim();
        if let Some(inner) = part.strip_prefix("(").and_then(|p| p.strip_suffix(')')) {
            let inner = inner.trim();
            let (feature, value) = match inner.split_once(':') {
                Some((f, v)) => (f.trim(), Some(v.trim())),
                None => (inner, None),
            };
            let pixels = |v: &str| -> Option<f32> {
                v.trim_end_matches("px").trim().parse::<f32>().ok()
            };
            match feature {
                "min-width" => {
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
                "min-height" => {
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
                    if value == Some("reduce") {
                        return false;
                    }
                }
                _ => {}
            }
        } else if part == "screen" || part.is_empty() || part == "only screen" {
            // ok
        } else if part == "print" {
            return false;
        }
    }
    true
}

/// Parses a CSS stylesheet into rules. `@media` blocks are evaluated against
/// the viewport; `@keyframes`, `@font-face`, `@import` and unknown at-rules are
/// skipped.
pub fn parse_stylesheet(css: &str, viewport: (f32, f32)) -> Vec<Rule> {
    let clean = strip_comments(css);
    let mut rules: Vec<Rule> = Vec::new();
    let bytes = clean.as_bytes();
    let mut i = 0usize;
    let mut order = 0usize;
    let mut parse_block = |block: &str, rules: &mut Vec<Rule>, order: &mut usize| {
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
            let selectors = parse_selector_list(prelude);
            if selectors.is_empty() {
                continue;
            }
            let decls = parse_declarations(body);
            if decls.is_empty() {
                continue;
            }
            rules.push(Rule { selectors, decls, order: *order });
            *order += 1;
        }
    };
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
                if media_matches(cond, viewport) {
                    parse_block(body, &mut rules, &mut order);
                }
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
        rules.push(Rule { selectors, decls, order });
        order += 1;
    }
    rules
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
    let mut push = |chunk: &str, out: &mut Vec<Declaration>| {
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
    if let Some(p) = t.strip_suffix('%') {
        return p.trim().parse::<f32>().ok().map(|v| v / 100.0);
    }
    if let Some(p) = t.strip_suffix("px") {
        // Positions in px are treated as a fraction of a nominal 1000px span.
        return p.trim().parse::<f32>().ok().map(|v| v / 1000.0);
    }
    None
}

fn parse_angle(token: &str) -> Option<f32> {
    let t = token.trim().to_ascii_lowercase();
    if let Some(v) = t.strip_suffix("deg") {
        v.trim().parse::<f32>().ok()
    } else if let Some(v) = t.strip_suffix("turn") {
        v.trim().parse::<f32>().ok().map(|v| v * 360.0)
    } else if let Some(v) = t.strip_suffix("rad") {
        v.trim().parse::<f32>().ok().map(|v| v.to_degrees())
    } else if let Some(v) = t.strip_suffix("grad") {
        v.trim().parse::<f32>().ok().map(|v| v * 0.9)
    } else {
        t.parse::<f32>().ok()
    }
}

fn parse_background(style: &mut ComputedStyle, value: &str) {
    // Reset background longhands first (shorthand behaviour).
    style.background_color = Color::TRANSPARENT;
    style.background_image = None;
    style.background_size = BackgroundSize::Auto;
    style.background_pos = (50.0, 50.0);
    let tokens = split_value_tokens(value);
    let mut i = 0;
    while i < tokens.len() {
        let token = &tokens[i];
        let lower = token.to_ascii_lowercase();
        if let Some(url) = extract_url(token) {
            style.background_image = Some(BackgroundImage::Url(url));
        } else if lower.contains("gradient(") {
            if let Some(g) = parse_gradient(token) {
                style.background_image = Some(BackgroundImage::Gradient(g));
            }
        } else if lower == "none" {
            style.background_image = None;
        } else if lower == "cover" {
            style.background_size = BackgroundSize::Cover;
        } else if lower == "contain" {
            style.background_size = BackgroundSize::Contain;
        } else if let Some(c) = parse_color(token) {
            style.background_color = c;
        }
        i += 1;
    }
    // background-position keywords
    let first = tokens.first().map(|t| t.to_ascii_lowercase()).unwrap_or_default();
    let _ = first;
}

fn parse_transform(value: &str) -> Transform2D {
    let mut ops = Vec::new();
    let mut rest = value.trim();
    while let Some(open) = rest.find('(') {
        let name = rest[..open].trim().to_ascii_lowercase();
        let Some(close) = rest[open..].find(')').map(|p| open + p) else { break };
        let args: Vec<String> = rest[open + 1..close]
            .split(',')
            .map(|a| a.trim().to_string())
            .filter(|a| !a.is_empty())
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
                let sx = args.first().and_then(|a| a.parse::<f32>().ok()).unwrap_or(1.0);
                let sy = args.get(1).and_then(|a| a.parse::<f32>().ok()).unwrap_or(sx);
                ops.push(TransformOp::Scale(sx, sy));
            }
            "scalex" => {
                if let Some(a) = args.first().and_then(|a| a.parse::<f32>().ok()) {
                    ops.push(TransformOp::Scale(a, 1.0));
                }
            }
            "scaley" => {
                if let Some(a) = args.first().and_then(|a| a.parse::<f32>().ok()) {
                    ops.push(TransformOp::Scale(1.0, a));
                }
            }
            "matrix" if args.len() >= 6 => {
                // Approximate matrix(a, b, c, d, e, f) with translate+rotate+scale.
                let a: f32 = args[0].parse().unwrap_or(1.0);
                let b: f32 = args[1].parse().unwrap_or(0.0);
                let c: f32 = args[2].parse().unwrap_or(0.0);
                let d: f32 = args[3].parse().unwrap_or(1.0);
                let e: f32 = args[4].parse().unwrap_or(0.0);
                let f: f32 = args[5].parse().unwrap_or(0.0);
                ops.push(TransformOp::Translate(Length::Px(e), Length::Px(f)));
                let sx = (a * a + b * b).sqrt();
                let sy = (c * c + d * d).sqrt();
                let rot = b.atan2(a).to_degrees();
                ops.push(TransformOp::Rotate(rot));
                ops.push(TransformOp::Scale(sx, sy));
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
        _ => (keyword(&tokens[0]), keyword(&tokens[1])),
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
                    style.font_size = resolve_font_size(len, style.font_size);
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
    match len {
        Length::Px(v) => v.max(0.0),
        Length::Percent(p) => parent * p / 100.0,
        Length::Em(v) => parent * v,
        Length::Rem(v) => 16.0 * v,
        _ => parent,
    }
}

/// Returns a line-height multiplier: plain numbers are used as-is; lengths
/// are converted against the element's font size.
fn parse_line_height(value: &str, font_size: f32) -> Option<f32> {
    let v = value.trim();
    if v == "normal" {
        return None;
    }
    if let Ok(n) = v.parse::<f32>() {
        return Some(n.clamp(0.1, 20.0));
    }
    Length::parse(v).and_then(|l| l.px()).map(|px| (px / font_size.max(1.0)).clamp(0.1, 20.0))
}

fn resolve_var(value: &str, vars: &BTreeMap<String, String>) -> Option<String> {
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
        let resolved = match vars.get(name) {
            Some(v) => {
                if v.contains("var(") {
                    resolve_var(v, vars)?
                } else {
                    v.clone()
                }
            }
            None => match fallback {
                Some(f) => {
                    if f.contains("var(") {
                        resolve_var(f, vars)?
                    } else {
                        f.to_string()
                    }
                }
                None => return None,
            },
        };
        out.push_str(&resolved);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Some(out)
}

/// Applies a set of declarations to `style`. `root_font_size` and `viewport`
/// provide the units context. `current_color` is used for `currentColor`.
fn apply_declarations(style: &mut ComputedStyle, decls: &[Declaration], root_font_size: f32, viewport: (f32, f32)) {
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
                    "inline-block" | "inline-flex" | "inline-grid" => Display::InlineBlock,
                    "flex" | "grid" => Display::Flex,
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
                    "fixed" | "sticky" => Position::Fixed,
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
                let mut width = 0.0f32;
                let mut visible = false;
                let mut col = style.color;
                let mut is_none = false;
                for t in &tokens {
                    if matches!(t.as_str(), "none" | "hidden") {
                        is_none = true;
                    } else if matches!(t.as_str(), "solid" | "dashed" | "dotted" | "double" | "groove" | "ridge" | "inset" | "outset") {
                        visible = true;
                    } else if let Some(l) = Length::parse(t) {
                        width = l.px().unwrap_or(0.0).max(0.0);
                        visible = true;
                    } else if t == "thin" {
                        width = 1.0;
                        visible = true;
                    } else if t == "medium" {
                        width = 3.0;
                        visible = true;
                    } else if t == "thick" {
                        width = 5.0;
                        visible = true;
                    } else if let Some(c) = color(t) {
                        col = c;
                        visible = true;
                    }
                }
                if is_none {
                    visible = false;
                    width = 0.0;
                }
                if visible && width <= 0.0 {
                    width = 3.0;
                }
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
                let mut width = 0.0f32;
                let mut visible = false;
                let mut col = style.color;
                let mut is_none = false;
                for t in &tokens {
                    if matches!(t.as_str(), "none" | "hidden") {
                        is_none = true;
                    } else if matches!(t.as_str(), "solid" | "dashed" | "dotted" | "double") {
                        visible = true;
                    } else if let Some(l) = Length::parse(t) {
                        width = l.px().unwrap_or(0.0).max(0.0);
                        visible = true;
                    } else if let Some(c) = color(t) {
                        col = c;
                        visible = true;
                    }
                }
                if is_none {
                    visible = false;
                    width = 0.0;
                }
                if visible && width <= 0.0 {
                    width = 3.0;
                }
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
                for i in 0..4 {
                    if visible && style.border_width[i] <= 0.0 {
                        style.border_width[i] = 3.0;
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
                if let Some(first) = tokens.first() {
                    style.background_size = match first.as_str() {
                        "cover" => BackgroundSize::Cover,
                        "contain" => BackgroundSize::Contain,
                        _ => {
                            let w = Length::parse(first);
                            let h = tokens.get(1).and_then(|t| Length::parse(t));
                            match w {
                                Some(w) => BackgroundSize::Explicit(w, h.unwrap_or(Length::Auto)),
                                None => BackgroundSize::Auto,
                            }
                        }
                    };
                }
            }
            "background-position" => {
                let tokens = split_value_tokens(&lower);
                let pos = |t: &str| -> Option<f32> {
                    match t {
                        "left" | "top" => Some(0.0),
                        "center" => Some(50.0),
                        "right" | "bottom" => Some(100.0),
                        _ => t.strip_suffix('%').and_then(|p| p.trim().parse::<f32>().ok()),
                    }
                };
                if let Some(x) = tokens.first().and_then(|t| pos(t)) {
                    let y = tokens.get(1).and_then(|t| pos(t)).unwrap_or(50.0);
                    style.background_pos = (x, y);
                }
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
                    style.opacity = v.clamp(0.0, 1.0);
                }
            }
            "transform" => {
                style.transform = if lower == "none" {
                    Transform2D::default()
                } else {
                    parse_transform(&value)
                };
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
                style.justify = match lower.as_str() {
                    "center" => Justify::Center,
                    "flex-end" | "end" | "right" => Justify::End,
                    "space-between" => Justify::SpaceBetween,
                    "space-around" => Justify::SpaceAround,
                    "space-evenly" => Justify::SpaceEvenly,
                    _ => Justify::Start,
                };
            }
            "align-items" => {
                style.align_items = match lower.as_str() {
                    "center" => AlignItems::Center,
                    "flex-start" | "start" => AlignItems::Start,
                    "flex-end" | "end" => AlignItems::End,
                    _ => AlignItems::Stretch,
                };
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
                if let Some(first) = split_value_tokens(&lower).first() {
                    if let Some(l) = Length::parse(first) {
                        style.gap = ctx.resolve(l).unwrap_or(0.0).max(0.0);
                    }
                }
            }
            "z-index" => {
                if let Ok(z) = lower.parse::<i32>() {
                    style.z_index = z;
                }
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
        "p" | "ul" | "ol" | "blockquote" | "pre" | "figure" | "dl" => {
            style.margin = [Length::Em(1.0), Length::Px(0.0), Length::Em(1.0), Length::Px(0.0)];
        }
        "ul" | "ol" => {
            style.padding[3] = Length::Px(40.0);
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
        "strong" | "b" => style.font_weight = 700,
        "small" => style.font_size = 13.0,
        "code" | "pre" | "kbd" | "samp" => style.mono = true,
        "pre" => style.white_space = WhiteSpace::Pre,
        "a" => {
            style.color = Color::from_u8(0, 0, 238, 255);
        }
        "th" => style.font_weight = 700,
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

    fn walk(
        dom: &Dom,
        node: NodeId,
        parent: Option<&ComputedStyle>,
        rules: &[Rule],
        styles: &mut Vec<Option<ComputedStyle>>,
        root_font_size: f32,
        viewport: (f32, f32),
    ) {
        let Some(n) = dom.nodes.get(node) else { return };
        let mut child_parent_style: Option<ComputedStyle> = None;
        if let crate::html::NodeKind::Element { tag, .. } = &n.kind {
            let mut style = parent.cloned().unwrap_or_default();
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
            // Collect matching declarations with (specificity, rule order, decl order).
            let mut matched: Vec<((u32, u32, u32), usize, usize, &Declaration)> = Vec::new();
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
                        matched.push((spec, rule.order, di, decl));
                    }
                }
            }
            // Stable sort by specificity and source order; !important last.
            matched.sort_by(|a, b| {
                (a.3.important, a.0, a.1, a.2).cmp(&(b.3.important, b.0, b.1, b.2))
            });
            let mut decls: Vec<Declaration> = matched.into_iter().map(|(_, _, _, d)| d.clone()).collect();
            if let Some(inline) = dom.attr(node, "style") {
                let mut inline_decls = parse_declarations(inline);
                // Inline declarations outrank author rules of the same importance.
                for d in &mut inline_decls {
                    let _ = d;
                }
                decls.extend(inline_decls);
            }
            if !decls.is_empty() {
                apply_declarations(&mut style, &decls, root_font_size, viewport);
            }
            // Clamp radius percentage placeholders.
            styles[node] = Some(style.clone());
            child_parent_style = Some(style);
        } else if let Some(parent) = parent {
            child_parent_style = Some(parent.clone());
        }
        for &child in &n.children {
            walk(dom, child, child_parent_style.as_ref(), rules, styles, root_font_size, viewport);
        }
    }

    let viewport_f = (vw, vh);
    let root_parent = ComputedStyle {
        font_size: root_font_size,
        color: Color::BLACK,
        ..Default::default()
    };
    walk(dom, dom.root, Some(&root_parent), rules, &mut styles, root_font_size, viewport_f);
    styles
}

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
        // calc() is unsupported: width stays unset.
        assert_eq!(s.width, None);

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
