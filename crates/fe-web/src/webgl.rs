//! Software WebGL 1 subset.
//!
//! Wallpaper pages increasingly draw with WebGL. The built-in engine therefore
//! ships a small GLSL ES 1.00 interpreter and a CPU triangle rasteriser that
//! writes into the same canvas pixmap the 2D context uses. It is a practical
//! subset, not a conformant implementation: vertex and fragment shaders with
//! attributes, uniforms, varyings, user functions, arithmetic, common builtins
//! and `texture2D`; buffers, indexed and non-indexed draws, viewport/scissor,
//! clearing, alpha blending and nearest-neighbour textures.
#![allow(clippy::too_many_arguments)]

use std::collections::HashMap;

use serde_json::{json, Value};

use crate::canvas::{Canvas, ImageAsset};

// ---- GL constants --------------------------------------------------------

pub const GL_TRIANGLES: u32 = 0x0004;
pub const GL_TRIANGLE_STRIP: u32 = 0x0005;
pub const GL_TRIANGLE_FAN: u32 = 0x0006;
pub const GL_POINTS: u32 = 0x0000;
pub const GL_LINES: u32 = 0x0001;

const GL_ARRAY_BUFFER: u32 = 0x8892;
const GL_ELEMENT_ARRAY_BUFFER: u32 = 0x8893;
const GL_VERTEX_SHADER: u32 = 0x8B31;
const GL_FRAGMENT_SHADER: u32 = 0x8B30;
const GL_COMPILE_STATUS: u32 = 0x8B81;
const GL_LINK_STATUS: u32 = 0x8B82;
const GL_ACTIVE_ATTRIBUTES: u32 = 0x8B89;
const GL_ACTIVE_UNIFORMS: u32 = 0x8B86;
#[allow(dead_code)]
const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_UNSIGNED_BYTE: u32 = 0x1401;
#[allow(dead_code)]
const GL_UNSIGNED_SHORT: u32 = 0x1403;
#[allow(dead_code)]
const GL_FLOAT: u32 = 0x1406;
const GL_BLEND: u32 = 0x0BE2;
const GL_DEPTH_TEST: u32 = 0x0B71;
const GL_SCISSOR_TEST: u32 = 0x0C11;
const GL_COLOR_BUFFER_BIT: u32 = 0x4000;
const GL_ONE: u32 = 1;
const GL_ZERO: u32 = 0;
const GL_SRC_ALPHA: u32 = 0x0302;
const GL_ONE_MINUS_SRC_ALPHA: u32 = 0x0303;
const GL_DST_ALPHA: u32 = 0x0304;
const GL_ONE_MINUS_DST_ALPHA: u32 = 0x0305;
const GL_UNPACK_FLIP_Y_WEBGL: u32 = 0x9240;
const GL_REPEAT: u32 = 0x2901;
const GL_VIEWPORT: u32 = 0x0BA2;
const GL_MAX_VERTEX_ATTRIBS: u32 = 0x8869;
const GL_MAX_TEXTURE_SIZE: u32 = 0x0D33;

/// Largest canvas side the software rasteriser fills on one draw call.
const MAX_DRAW_PIXELS: u32 = 4_000_000;
/// Cap on one vertex buffer.
const MAX_BUFFER_BYTES: usize = 32 * 1024 * 1024;
/// Cap on vertices processed per draw call.
const MAX_VERTICES: i64 = 300_000;
/// Instruction budget for one shader invocation.
const MAX_SHADER_STEPS: u32 = 200_000;

// ---- Values --------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum GlValue {
    F(f32),
    B(bool),
    V2(f32, f32),
    V3(f32, f32, f32),
    V4(f32, f32, f32, f32),
    M2([f32; 4]),
    M3([f32; 9]),
    M4([f32; 16]),
    Sampler(u32),
}

impl GlValue {
    fn comps(&self) -> Vec<f32> {
        match *self {
            GlValue::F(x) => vec![x],
            GlValue::B(b) => vec![if b { 1.0 } else { 0.0 }],
            GlValue::V2(x, y) => vec![x, y],
            GlValue::V3(x, y, z) => vec![x, y, z],
            GlValue::V4(x, y, z, w) => vec![x, y, z, w],
            GlValue::M2(m) => m.to_vec(),
            GlValue::M3(m) => m.to_vec(),
            GlValue::M4(m) => m.to_vec(),
            GlValue::Sampler(u) => vec![u as f32],
        }
    }

    fn as_f32(&self) -> f32 {
        self.comps().first().copied().unwrap_or(0.0)
    }

    fn truthy(&self) -> bool {
        match *self {
            GlValue::B(b) => b,
            other => other.comps().iter().any(|c| *c != 0.0),
        }
    }

    fn from_comps(ty: &str, comps: &[f32]) -> GlValue {
        let g = |i: usize| comps.get(i).copied().unwrap_or(0.0);
        match ty {
            "vec2" => GlValue::V2(g(0), g(1)),
            "vec3" => GlValue::V3(g(0), g(1), g(2)),
            "vec4" => GlValue::V4(g(0), g(1), g(2), g(3)),
            "int" => GlValue::F(g(0).trunc()),
            "bool" => GlValue::B(g(0) != 0.0),
            "mat2" => {
                let mut m = [0.0; 4];
                for (i, slot) in m.iter_mut().enumerate() {
                    *slot = g(i);
                }
                GlValue::M2(m)
            }
            "mat3" => {
                let mut m = [0.0; 9];
                for (i, slot) in m.iter_mut().enumerate() {
                    *slot = g(i);
                }
                GlValue::M3(m)
            }
            "mat4" => {
                let mut m = [0.0; 16];
                for (i, slot) in m.iter_mut().enumerate() {
                    *slot = g(i);
                }
                GlValue::M4(m)
            }
            "sampler2D" => GlValue::Sampler(g(0).max(0.0) as u32),
            _ => GlValue::F(g(0)),
        }
    }
}

fn gl_ty_default(ty: &str) -> GlValue {
    GlValue::from_comps(ty, &[])
}

fn swizzle_index(c: char) -> Option<usize> {
    match c {
        'x' | 'r' | 's' => Some(0),
        'y' | 'g' | 't' => Some(1),
        'z' | 'b' | 'p' => Some(2),
        'w' | 'a' | 'q' => Some(3),
        _ => None,
    }
}

fn swizzle(value: &GlValue, sw: &str) -> Option<GlValue> {
    let comps = value.comps();
    let mut out = Vec::with_capacity(sw.len());
    for c in sw.chars() {
        let idx = swizzle_index(c)?;
        out.push(comps.get(idx).copied().unwrap_or(0.0));
    }
    Some(match out.len() {
        1 => GlValue::F(out[0]),
        2 => GlValue::V2(out[0], out[1]),
        3 => GlValue::V3(out[0], out[1], out[2]),
        4 => GlValue::V4(out[0], out[1], out[2], out[3]),
        _ => return None,
    })
}

// ---- Lexer ---------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Ident(String),
    Num(f32),
    Sym(String),
}

fn lex(src: &str) -> Result<Vec<Tok>, String> {
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if b == b'#' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            out.push(Tok::Ident(src[start..i].to_string()));
            continue;
        }
        if b.is_ascii_digit() || (b == b'.' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit()) {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
                let save = i;
                i += 1;
                if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
                    i += 1;
                }
                if i < bytes.len() && bytes[i].is_ascii_digit() {
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                } else {
                    i = save;
                }
            }
            let text = &src[start..i];
            let n: f32 = text
                .parse()
                .map_err(|_| format!("invalid number '{text}'"))?;
            out.push(Tok::Num(n));
            continue;
        }
        if i + 1 < bytes.len() {
            let two = &src[i..i + 2];
            if matches!(
                two,
                "==" | "!=" | "<=" | ">=" | "&&" | "||" | "++" | "--" | "+=" | "-=" | "*=" | "/="
            ) {
                out.push(Tok::Sym(two.to_string()));
                i += 2;
                continue;
            }
        }
        if b"(){}[];,+-*/<>=!?:.".contains(&b) {
            out.push(Tok::Sym((b as char).to_string()));
            i += 1;
            continue;
        }
        return Err(format!("unexpected character '{}'", b as char));
    }
    Ok(out)
}

// ---- AST -----------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Lt,
    Gt,
    Le,
    Ge,
    Eq,
    Ne,
    And,
    Or,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum UnOp {
    Neg,
    Not,
}

#[derive(Clone, Debug)]
enum Expr {
    Num(f32),
    Var(String),
    Call(String, Vec<Expr>),
    Bin(BinOp, Box<Expr>, Box<Expr>),
    Un(UnOp, Box<Expr>),
    Ternary(Box<Expr>, Box<Expr>, Box<Expr>),
    Swizzle(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
}

#[derive(Clone, Debug)]
enum Stmt {
    Block(Vec<Stmt>),
    Decl(String, String, Option<Expr>),
    Assign {
        name: String,
        swizzle: Option<String>,
        op: Option<BinOp>,
        expr: Expr,
    },
    Inc(String, bool),
    Expr(Expr),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    For {
        init: Box<Stmt>,
        cond: Option<Expr>,
        step: Box<Stmt>,
        body: Box<Stmt>,
    },
    While(Expr, Box<Stmt>),
    Return(Option<Expr>),
    Break,
    Continue,
    Discard,
}

#[derive(Clone, Debug)]
struct GlFunction {
    params: Vec<(String, String)>,
    body: Vec<Stmt>,
}

#[derive(Clone, Debug, Default)]
struct ParsedShader {
    attributes: Vec<(String, String)>,
    uniforms: Vec<(String, String)>,
    varyings: Vec<(String, String)>,
    globals: Vec<(String, String, Expr)>,
    functions: HashMap<String, GlFunction>,
}

fn is_type(name: &str) -> bool {
    matches!(
        name,
        "float"
            | "int"
            | "bool"
            | "vec2"
            | "vec3"
            | "vec4"
            | "mat2"
            | "mat3"
            | "mat4"
            | "sampler2D"
    )
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn is_sym(&self, s: &str) -> bool {
        matches!(self.peek(), Some(Tok::Sym(t)) if t == s)
    }

    fn is_ident(&self, s: &str) -> bool {
        matches!(self.peek(), Some(Tok::Ident(t)) if t == s)
    }

    fn eat_sym(&mut self, s: &str) -> bool {
        if self.is_sym(s) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect_sym(&mut self, s: &str) -> Result<(), String> {
        if self.eat_sym(s) {
            Ok(())
        } else {
            Err(format!("expected '{s}'"))
        }
    }

    fn expect_ident(&mut self) -> Result<String, String> {
        match self.next() {
            Some(Tok::Ident(s)) => Ok(s),
            other => Err(format!("expected identifier, got {other:?}")),
        }
    }

    fn skip_balanced(&mut self, open: &str, close: &str) -> Result<(), String> {
        self.expect_sym(open)?;
        let mut depth = 1;
        while let Some(t) = self.next() {
            if let Tok::Sym(s) = t {
                if s == open {
                    depth += 1;
                } else if s == close {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(());
                    }
                }
            }
        }
        Err("unexpected end of shader".into())
    }

    fn parse_shader(&mut self) -> Result<ParsedShader, String> {
        let mut shader = ParsedShader::default();
        while self.peek().is_some() {
            if self.is_ident("precision") {
                while let Some(t) = self.next() {
                    if matches!(&t, Tok::Sym(s) if s == ";") {
                        break;
                    }
                }
                continue;
            }
            if self.is_sym(";") {
                self.pos += 1;
                continue;
            }
            let kw = self.expect_ident()?;
            match kw.as_str() {
                "attribute" | "uniform" | "varying" => {
                    let ty = self.expect_ident()?;
                    if !is_type(&ty) {
                        return Err(format!("unknown type '{ty}'"));
                    }
                    loop {
                        let name = self.expect_ident()?;
                        if self.is_sym("[") {
                            self.skip_balanced("[", "]")?;
                        }
                        match kw.as_str() {
                            "attribute" => shader.attributes.push((name, ty.clone())),
                            "uniform" => shader.uniforms.push((name, ty.clone())),
                            _ => shader.varyings.push((name, ty.clone())),
                        }
                        if !self.eat_sym(",") {
                            break;
                        }
                    }
                    self.expect_sym(";")?;
                }
                "const" => {
                    let ty = self.expect_ident()?;
                    let name = self.expect_ident()?;
                    self.expect_sym("=")?;
                    let expr = self.parse_expr()?;
                    self.expect_sym(";")?;
                    shader.globals.push((name, ty, expr));
                }
                _ => {
                    // Function definition: <return type> <name>(params) { body }
                    let name = self.expect_ident()?;
                    self.expect_sym("(")?;
                    let mut params = Vec::new();
                    if !self.is_sym(")") {
                        loop {
                            let pty = self.expect_ident()?;
                            if !is_type(&pty) {
                                return Err(format!("unknown parameter type '{pty}'"));
                            }
                            let pname = self.expect_ident()?;
                            if self.is_sym("[") {
                                self.skip_balanced("[", "]")?;
                            }
                            params.push((pname, pty));
                            if !self.eat_sym(",") {
                                break;
                            }
                        }
                    }
                    self.expect_sym(")")?;
                    self.expect_sym("{")?;
                    let body = self.parse_block_until("}")?;
                    shader.functions.insert(name, GlFunction { params, body });
                }
            }
        }
        if !shader.functions.contains_key("main") {
            return Err("shader has no main() function".into());
        }
        Ok(shader)
    }

    fn parse_block_until(&mut self, end: &str) -> Result<Vec<Stmt>, String> {
        let mut out = Vec::new();
        while self.peek().is_some() && !self.is_sym(end) {
            out.push(self.parse_stmt()?);
        }
        self.expect_sym(end)?;
        Ok(out)
    }

    fn parse_stmt(&mut self) -> Result<Stmt, String> {
        if self.is_sym("{") {
            self.pos += 1;
            return Ok(Stmt::Block(self.parse_block_until("}")?));
        }
        if let Some(Tok::Ident(kw)) = self.peek() {
            match kw.as_str() {
                "if" => {
                    self.pos += 1;
                    self.expect_sym("(")?;
                    let cond = self.parse_expr()?;
                    self.expect_sym(")")?;
                    let then = Box::new(self.parse_stmt()?);
                    let otherwise = if self.is_ident("else") {
                        self.pos += 1;
                        Some(Box::new(self.parse_stmt()?))
                    } else {
                        None
                    };
                    return Ok(Stmt::If(cond, then, otherwise));
                }
                "for" => {
                    self.pos += 1;
                    self.expect_sym("(")?;
                    let init = Box::new(self.parse_simple_stmt()?);
                    self.expect_sym(";")?;
                    let cond = if self.is_sym(";") {
                        None
                    } else {
                        Some(self.parse_expr()?)
                    };
                    self.expect_sym(";")?;
                    let step = Box::new(self.parse_simple_stmt()?);
                    self.expect_sym(")")?;
                    let body = Box::new(self.parse_stmt()?);
                    return Ok(Stmt::For {
                        init,
                        cond,
                        step,
                        body,
                    });
                }
                "while" => {
                    self.pos += 1;
                    self.expect_sym("(")?;
                    let cond = self.parse_expr()?;
                    self.expect_sym(")")?;
                    let body = Box::new(self.parse_stmt()?);
                    return Ok(Stmt::While(cond, body));
                }
                "return" => {
                    self.pos += 1;
                    let value = if self.is_sym(";") {
                        None
                    } else {
                        Some(self.parse_expr()?)
                    };
                    self.expect_sym(";")?;
                    return Ok(Stmt::Return(value));
                }
                "break" => {
                    self.pos += 1;
                    self.expect_sym(";")?;
                    return Ok(Stmt::Break);
                }
                "continue" => {
                    self.pos += 1;
                    self.expect_sym(";")?;
                    return Ok(Stmt::Continue);
                }
                "discard" => {
                    self.pos += 1;
                    self.expect_sym(";")?;
                    return Ok(Stmt::Discard);
                }
                _ => {}
            }
        }
        let stmt = self.parse_simple_stmt()?;
        self.expect_sym(";")?;
        Ok(stmt)
    }

    fn parse_simple_stmt(&mut self) -> Result<Stmt, String> {
        if let Some(Tok::Ident(name)) = self.peek() {
            if is_type(name) {
                let ty = name.clone();
                self.pos += 1;
                let var = self.expect_ident()?;
                let init = if self.eat_sym("=") {
                    Some(self.parse_expr()?)
                } else {
                    None
                };
                return Ok(Stmt::Decl(ty, var, init));
            }
            // Assignment / increment starting with a variable name.
            let save = self.pos;
            let name = name.clone();
            self.pos += 1;
            let mut swizzle = None;
            if self.eat_sym(".") {
                if let Some(Tok::Ident(sw)) = self.peek() {
                    if sw.chars().all(|c| swizzle_index(c).is_some()) {
                        swizzle = Some(sw.clone());
                        self.pos += 1;
                    }
                }
            }
            if self.is_sym("++") || self.is_sym("--") {
                let dec = self.is_sym("--");
                self.pos += 1;
                return Ok(Stmt::Inc(name, dec));
            }
            let op = if self.eat_sym("=") {
                Some(None)
            } else if self.eat_sym("+=") {
                Some(Some(BinOp::Add))
            } else if self.eat_sym("-=") {
                Some(Some(BinOp::Sub))
            } else if self.eat_sym("*=") {
                Some(Some(BinOp::Mul))
            } else if self.eat_sym("/=") {
                Some(Some(BinOp::Div))
            } else {
                None
            };
            if let Some(op) = op {
                let expr = self.parse_expr()?;
                return Ok(Stmt::Assign {
                    name,
                    swizzle,
                    op,
                    expr,
                });
            }
            self.pos = save;
        }
        Ok(Stmt::Expr(self.parse_expr()?))
    }

    fn parse_expr(&mut self) -> Result<Expr, String> {
        self.parse_ternary()
    }

    fn parse_ternary(&mut self) -> Result<Expr, String> {
        let cond = self.parse_bin(0)?;
        if self.eat_sym("?") {
            let a = self.parse_expr()?;
            self.expect_sym(":")?;
            let b = self.parse_expr()?;
            return Ok(Expr::Ternary(Box::new(cond), Box::new(a), Box::new(b)));
        }
        Ok(cond)
    }

    fn parse_bin(&mut self, min_prec: u8) -> Result<Expr, String> {
        let mut left = self.parse_unary()?;
        while let Some((op, prec)) = self.peek_bin_op() {
            if prec < min_prec {
                break;
            }
            self.pos += 1;
            let right = self.parse_bin(prec + 1)?;
            left = Expr::Bin(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn peek_bin_op(&self) -> Option<(BinOp, u8)> {
        let Tok::Sym(s) = self.peek()? else {
            return None;
        };
        Some(match s.as_str() {
            "||" => (BinOp::Or, 1),
            "&&" => (BinOp::And, 2),
            "==" => (BinOp::Eq, 3),
            "!=" => (BinOp::Ne, 3),
            "<" => (BinOp::Lt, 4),
            ">" => (BinOp::Gt, 4),
            "<=" => (BinOp::Le, 4),
            ">=" => (BinOp::Ge, 4),
            "+" => (BinOp::Add, 5),
            "-" => (BinOp::Sub, 5),
            "*" => (BinOp::Mul, 6),
            "/" => (BinOp::Div, 6),
            _ => return None,
        })
    }

    fn parse_unary(&mut self) -> Result<Expr, String> {
        if self.eat_sym("-") {
            return Ok(Expr::Un(UnOp::Neg, Box::new(self.parse_unary()?)));
        }
        if self.eat_sym("+") {
            return self.parse_unary();
        }
        if self.eat_sym("!") {
            return Ok(Expr::Un(UnOp::Not, Box::new(self.parse_unary()?)));
        }
        self.parse_postfix()
    }

    fn parse_postfix(&mut self) -> Result<Expr, String> {
        let mut expr = self.parse_primary()?;
        loop {
            if self.eat_sym(".") {
                let sw = self.expect_ident()?;
                expr = Expr::Swizzle(Box::new(expr), sw);
            } else if self.eat_sym("[") {
                let idx = self.parse_expr()?;
                self.expect_sym("]")?;
                expr = Expr::Index(Box::new(expr), Box::new(idx));
            } else if self.is_sym("++") || self.is_sym("--") {
                // Postfix increment is only meaningful as a statement; treat it
                // as a no-op value for the expression parser.
                self.pos += 1;
            } else {
                break;
            }
        }
        Ok(expr)
    }

    fn parse_primary(&mut self) -> Result<Expr, String> {
        match self.next() {
            Some(Tok::Num(n)) => Ok(Expr::Num(n)),
            Some(Tok::Ident(name)) => {
                if name == "true" {
                    return Ok(Expr::Num(1.0));
                }
                if name == "false" {
                    return Ok(Expr::Num(0.0));
                }
                if self.eat_sym("(") {
                    let mut args = Vec::new();
                    if !self.is_sym(")") {
                        loop {
                            args.push(self.parse_expr()?);
                            if !self.eat_sym(",") {
                                break;
                            }
                        }
                    }
                    self.expect_sym(")")?;
                    Ok(Expr::Call(name, args))
                } else {
                    Ok(Expr::Var(name))
                }
            }
            Some(Tok::Sym(s)) if s == "(" => {
                let e = self.parse_expr()?;
                self.expect_sym(")")?;
                Ok(e)
            }
            other => Err(format!("unexpected token {other:?}")),
        }
    }
}

fn parse_shader(src: &str) -> Result<ParsedShader, String> {
    let toks = lex(src)?;
    let mut parser = Parser { toks, pos: 0 };
    let shader = parser.parse_shader()?;
    if parser.pos < parser.toks.len() {
        return Err("unexpected trailing tokens in shader".into());
    }
    Ok(shader)
}

// ---- Interpreter ---------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum Flow {
    Normal,
    Return,
    Break,
    Continue,
    Discard,
    Abort,
}

#[derive(Clone, Debug)]
struct Texture {
    width: u32,
    height: u32,
    /// RGBA8 rows in upload order (row 0 is v = 0).
    pixels: Vec<u8>,
    wrap_s: u32,
    wrap_t: u32,
}

impl Texture {
    fn sample(&self, u: f32, v: f32) -> [f32; 4] {
        if self.width == 0 || self.height == 0 || self.pixels.is_empty() {
            return [0.0, 0.0, 0.0, 1.0];
        }
        let wrap = |c: f32, limit: u32, mode: u32| -> f32 {
            let c = if c.is_finite() { c } else { 0.0 };
            if mode == GL_REPEAT {
                (c - c.floor()) * limit as f32
            } else {
                c.clamp(0.0, 1.0) * limit as f32
            }
        };
        let fx = wrap(u, self.width, self.wrap_s);
        let fy = wrap(v, self.height, self.wrap_t);
        let x = (fx.floor() as u32).min(self.width - 1);
        let y = (fy.floor() as u32).min(self.height - 1);
        let i = ((y * self.width + x) * 4) as usize;
        [
            self.pixels[i] as f32 / 255.0,
            self.pixels[i + 1] as f32 / 255.0,
            self.pixels[i + 2] as f32 / 255.0,
            self.pixels[i + 3] as f32 / 255.0,
        ]
    }
}

struct Exec<'a> {
    shader: &'a ParsedShader,
    uniforms: &'a HashMap<String, GlValue>,
    texture: Option<&'a Texture>,
    globals: Vec<(String, GlValue)>,
    steps: u32,
    depth: u8,
}

impl<'a> Exec<'a> {
    fn lookup(&self, locals: &[(String, GlValue)], name: &str) -> Option<GlValue> {
        if let Some((_, v)) = locals.iter().rev().find(|(n, _)| n == name) {
            return Some(*v);
        }
        if let Some((_, v)) = self.globals.iter().rev().find(|(n, _)| n == name) {
            return Some(*v);
        }
        if let Some(v) = self.uniforms.get(name) {
            return Some(*v);
        }
        None
    }

    fn set_var(&mut self, locals: &mut Vec<(String, GlValue)>, name: &str, value: GlValue) {
        if let Some((_, slot)) = locals.iter_mut().rev().find(|(n, _)| n == name) {
            *slot = value;
        } else if let Some((_, slot)) = self.globals.iter_mut().rev().find(|(n, _)| n == name) {
            *slot = value;
        } else {
            locals.push((name.to_string(), value));
        }
    }

    fn tick(&mut self) -> bool {
        self.steps += 1;
        self.steps < MAX_SHADER_STEPS
    }

    fn run_main(
        &mut self,
        builtins: Vec<(String, GlValue)>,
    ) -> Option<(Vec<(String, GlValue)>, bool)> {
        let globals_exprs = self.shader.globals.clone();
        let mut empty: Vec<(String, GlValue)> = Vec::new();
        for (name, ty, expr) in globals_exprs {
            let v = self.eval(&expr, &mut empty)?;
            let v = GlValue::from_comps(&ty, &v.comps());
            self.globals.push((name, v));
        }
        let main = self.shader.functions.get("main")?.clone();
        let mut locals = builtins;
        // Pre-declare varyings and uniforms with their declared types so an
        // assignment like `vColor = aColor;` keeps the vector type instead of
        // collapsing to a float.
        for (name, ty) in &self.shader.varyings {
            if !locals.iter().any(|(n, _)| n == name) {
                locals.push((name.clone(), gl_ty_default(ty)));
            }
        }
        for (name, ty) in &self.shader.uniforms {
            if !locals.iter().any(|(n, _)| n == name) {
                let v = self
                    .uniforms
                    .get(name)
                    .copied()
                    .unwrap_or_else(|| gl_ty_default(ty));
                locals.push((name.clone(), GlValue::from_comps(ty, &v.comps())));
            }
        }
        let flow = self.exec_block(&main.body, &mut locals);
        match flow {
            Flow::Abort => None,
            Flow::Discard => Some((locals, true)),
            _ => Some((locals, false)),
        }
    }

    fn exec_block(&mut self, stmts: &[Stmt], locals: &mut Vec<(String, GlValue)>) -> Flow {
        for s in stmts {
            match self.exec_stmt(s, locals) {
                Flow::Normal => {}
                other => return other,
            }
        }
        Flow::Normal
    }

    fn exec_stmt(&mut self, stmt: &Stmt, locals: &mut Vec<(String, GlValue)>) -> Flow {
        if !self.tick() {
            return Flow::Abort;
        }
        match stmt {
            Stmt::Block(stmts) => self.exec_block(stmts, locals),
            Stmt::Decl(ty, name, init) => {
                let value = match init {
                    Some(e) => match self.eval(e, locals) {
                        Some(v) => GlValue::from_comps(ty, &v.comps()),
                        None => return Flow::Abort,
                    },
                    None => gl_ty_default(ty),
                };
                locals.push((name.clone(), value));
                Flow::Normal
            }
            Stmt::Assign {
                name,
                swizzle,
                op,
                expr,
            } => {
                let Some(mut rhs) = self.eval(expr, locals) else {
                    return Flow::Abort;
                };
                let current = self.lookup(locals, name);
                if let Some(op) = op {
                    let Some(cur) = current else { return Flow::Abort };
                    rhs = match bin_op(*op, cur, rhs) {
                        Some(v) => v,
                        None => return Flow::Abort,
                    };
                }
                if let Some(sw) = swizzle {
                    let Some(mut base) = current else { return Flow::Abort };
                    let rhsc = rhs.comps();
                    let mut comps = base.comps();
                    for (i, c) in sw.chars().enumerate() {
                        if let Some(idx) = swizzle_index(c) {
                            if idx < comps.len() {
                                comps[idx] = rhsc.get(i).copied().unwrap_or(0.0);
                            }
                        }
                    }
                    let ty = match base {
                        GlValue::V2(..) => "vec2",
                        GlValue::V3(..) => "vec3",
                        GlValue::V4(..) => "vec4",
                        _ => "float",
                    };
                    base = GlValue::from_comps(ty, &comps);
                    self.set_var(locals, name, base);
                } else {
                    let target_ty = match current {
                        Some(GlValue::V2(..)) => "vec2",
                        Some(GlValue::V3(..)) => "vec3",
                        Some(GlValue::V4(..)) => "vec4",
                        Some(GlValue::M2(_)) => "mat2",
                        Some(GlValue::M3(_)) => "mat3",
                        Some(GlValue::M4(_)) => "mat4",
                        Some(GlValue::B(_)) => "bool",
                        _ => "float",
                    };
                    let out = GlValue::from_comps(target_ty, &rhs.comps());
                    self.set_var(locals, name, out);
                }
                Flow::Normal
            }
            Stmt::Inc(name, dec) => {
                let Some(cur) = self.lookup(locals, name) else {
                    return Flow::Abort;
                };
                let v = cur.as_f32() + if *dec { -1.0 } else { 1.0 };
                self.set_var(locals, name, GlValue::F(v));
                Flow::Normal
            }
            Stmt::Expr(e) => {
                if self.eval(e, locals).is_none() {
                    Flow::Abort
                } else {
                    Flow::Normal
                }
            }
            Stmt::If(cond, then, other) => {
                let Some(c) = self.eval(cond, locals) else {
                    return Flow::Abort;
                };
                if c.truthy() {
                    self.exec_stmt(then, locals)
                } else if let Some(other) = other {
                    self.exec_stmt(other, locals)
                } else {
                    Flow::Normal
                }
            }
            Stmt::For {
                init,
                cond,
                step,
                body,
            } => {
                let base_len = locals.len();
                let flow = match self.exec_stmt(init, locals) {
                    Flow::Normal => {
                        let mut result = Flow::Normal;
                        for _ in 0..4096 {
                            if !self.tick() {
                                result = Flow::Abort;
                                break;
                            }
                            if let Some(c) = cond {
                                match self.eval(c, locals) {
                                    Some(v) if v.truthy() => {}
                                    Some(_) => break,
                                    None => {
                                        result = Flow::Abort;
                                        break;
                                    }
                                }
                            }
                            let body_len = locals.len();
                            let body_flow = self.exec_stmt(body, locals);
                            locals.truncate(body_len);
                            match body_flow {
                                Flow::Normal | Flow::Continue => {}
                                Flow::Break => break,
                                other => {
                                    result = other;
                                    break;
                                }
                            }
                            if let Flow::Abort = self.exec_stmt(step, locals) {
                                result = Flow::Abort;
                                break;
                            }
                        }
                        result
                    }
                    other => other,
                };
                locals.truncate(base_len);
                flow
            }
            Stmt::While(cond, body) => {
                let mut result = Flow::Normal;
                for _ in 0..4096 {
                    if !self.tick() {
                        result = Flow::Abort;
                        break;
                    }
                    match self.eval(cond, locals) {
                        Some(v) if v.truthy() => {}
                        Some(_) => break,
                        None => {
                            result = Flow::Abort;
                            break;
                        }
                    }
                    let body_len = locals.len();
                    let body_flow = self.exec_stmt(body, locals);
                    locals.truncate(body_len);
                    match body_flow {
                        Flow::Normal | Flow::Continue => {}
                        Flow::Break => break,
                        other => {
                            result = other;
                            break;
                        }
                    }
                }
                result
            }
            Stmt::Return(expr) => {
                if let Some(e) = expr {
                    match self.eval(e, locals) {
                        Some(v) => self.set_var(locals, "__ret", v),
                        None => return Flow::Abort,
                    }
                }
                Flow::Return
            }
            Stmt::Break => Flow::Break,
            Stmt::Continue => Flow::Continue,
            Stmt::Discard => Flow::Discard,
        }
    }

    fn eval(&mut self, expr: &Expr, locals: &mut Vec<(String, GlValue)>) -> Option<GlValue> {
        if !self.tick() {
            return None;
        }
        match expr {
            Expr::Num(n) => Some(GlValue::F(*n)),
            Expr::Var(name) => self.lookup(locals, name).or(Some(GlValue::F(0.0))),
            Expr::Swizzle(inner, sw) => {
                let v = self.eval(inner, locals)?;
                swizzle(&v, sw)
            }
            Expr::Index(inner, idx) => {
                let v = self.eval(inner, locals)?;
                let i = self.eval(idx, locals)?.as_f32().max(0.0) as usize;
                Some(GlValue::F(v.comps().get(i).copied().unwrap_or(0.0)))
            }
            Expr::Un(op, inner) => {
                let v = self.eval(inner, locals)?;
                Some(match op {
                    UnOp::Neg => GlValue::from_comps(type_name(&v), &v.comps().iter().map(|c| -c).collect::<Vec<_>>()),
                    UnOp::Not => GlValue::B(!v.truthy()),
                })
            }
            Expr::Bin(op, a, b) => {
                if matches!(op, BinOp::And | BinOp::Or) {
                    let av = self.eval(a, locals)?;
                    let a_true = av.truthy();
                    if matches!(op, BinOp::And) && !a_true {
                        return Some(GlValue::B(false));
                    }
                    if matches!(op, BinOp::Or) && a_true {
                        return Some(GlValue::B(true));
                    }
                    let bv = self.eval(b, locals)?;
                    return Some(GlValue::B(bv.truthy()));
                }
                let av = self.eval(a, locals)?;
                let bv = self.eval(b, locals)?;
                bin_op(*op, av, bv)
            }
            Expr::Ternary(c, a, b) => {
                let cv = self.eval(c, locals)?;
                if cv.truthy() {
                    self.eval(a, locals)
                } else {
                    self.eval(b, locals)
                }
            }
            Expr::Call(name, args) => self.eval_call(name, args, locals),
        }
    }

    fn eval_call(
        &mut self,
        name: &str,
        args: &[Expr],
        locals: &mut Vec<(String, GlValue)>,
    ) -> Option<GlValue> {
        let mut vals = Vec::with_capacity(args.len());
        for a in args {
            vals.push(self.eval(a, locals)?);
        }
        // Type constructors.
        match name {
            "float" => return Some(GlValue::F(vals.first().map(|v| v.as_f32()).unwrap_or(0.0))),
            "int" => {
                return Some(GlValue::F(
                    vals.first().map(|v| v.as_f32().trunc()).unwrap_or(0.0),
                ))
            }
            "bool" => {
                return Some(GlValue::B(vals.first().map(|v| v.truthy()).unwrap_or(false)))
            }
            "vec2" | "vec3" | "vec4" | "mat2" | "mat3" | "mat4" => {
                let n = match name {
                    "vec2" => 2,
                    "vec3" => 3,
                    "vec4" => 4,
                    "mat2" => 4,
                    "mat3" => 9,
                    _ => 16,
                };
                let mut comps: Vec<f32> = Vec::with_capacity(n);
                if vals.len() == 1 && n > 1 {
                    let all = vals[0].comps();
                    if all.len() == 1 {
                        // vecN(scalar) fills every component; matN(scalar)
                        // builds a diagonal matrix.
                        if name.starts_with("mat") {
                            let side = match n {
                                4 => 2,
                                9 => 3,
                                _ => 4,
                            };
                            let mut m = vec![0.0f32; n];
                            for i in 0..side {
                                m[i * side + i] = all[0];
                            }
                            comps = m;
                        } else {
                            comps = vec![all[0]; n];
                        }
                    } else {
                        comps.extend(all);
                    }
                } else {
                    for v in &vals {
                        comps.extend(v.comps());
                    }
                }
                comps.resize(n, 0.0);
                return Some(GlValue::from_comps(name, &comps[..n]));
            }
            _ => {}
        }

        // Builtins.
        let f = |i: usize| vals.get(i).map(|v| v.as_f32()).unwrap_or(0.0);
        let map1 = |g: &dyn Fn(f32) -> f32| -> Option<GlValue> {
            let v = vals.first()?;
            Some(GlValue::from_comps(
                type_name(v),
                &v.comps().iter().map(|c| g(*c)).collect::<Vec<_>>(),
            ))
        };
        match name {
            "sin" => return map1(&f32::sin),
            "cos" => return map1(&f32::cos),
            "tan" => return map1(&f32::tan),
            "asin" => return map1(&f32::asin),
            "acos" => return map1(&f32::acos),
            "atan" => {
                if vals.len() >= 2 {
                    return map1(&|_| f(0).atan2(f(1)));
                }
                return map1(&f32::atan);
            }
            "abs" => return map1(&f32::abs),
            "floor" => return map1(&f32::floor),
            "ceil" => return map1(&f32::ceil),
            "fract" => return map1(&|x| x - x.floor()),
            "sqrt" => return map1(&|x| x.max(0.0).sqrt()),
            "exp" => return map1(&f32::exp),
            "exp2" => return map1(&|x| 2f32.powf(x)),
            "log" => return map1(&|x| x.max(1e-20).ln()),
            "log2" => return map1(&|x| x.max(1e-20).log2()),
            "sign" => return map1(&|x| if x > 0.0 { 1.0 } else if x < 0.0 { -1.0 } else { 0.0 }),
            "radians" => return map1(&f32::to_radians),
            "degrees" => return map1(&f32::to_degrees),
            "mod" => {
                return map1(&|_| {
                    let x = f(0);
                    let y = f(1);
                    if y == 0.0 {
                        0.0
                    } else {
                        x - y * (x / y).floor()
                    }
                })
            }
            "pow" => {
                return map1(&|_| f(0).powf(f(1)))
            }
            "min" => return map1(&|_| f(0).min(f(1))),
            "max" => return map1(&|_| f(0).max(f(1))),
            "clamp" => return map1(&|x| x.clamp(f(1).min(f(2)), f(2).max(f(1)))),
            "mix" => {
                let a = vals.first()?.comps();
                let b = vals.get(1)?.comps();
                let t = f(2);
                let out: Vec<f32> = a
                    .iter()
                    .zip(b.iter())
                    .map(|(x, y)| x + (y - x) * t)
                    .collect();
                return Some(GlValue::from_comps(type_name(vals.first()?), &out));
            }
            "step" => {
                // step(edge, x): 0 when x < edge, 1 otherwise.
                let edge = f(0);
                let v = vals.get(1)?;
                return Some(GlValue::from_comps(
                    type_name(v),
                    &v.comps().iter().map(|c| if *c < edge { 0.0 } else { 1.0 }).collect::<Vec<_>>(),
                ));
            }
            "smoothstep" => {
                let e0 = f(0);
                let e1 = f(1);
                let v = vals.get(2)?;
                return Some(GlValue::from_comps(
                    type_name(v),
                    &v.comps()
                        .iter()
                        .map(|c| {
                            let t = if (e1 - e0).abs() < 1e-9 {
                                0.0
                            } else {
                                ((c - e0) / (e1 - e0)).clamp(0.0, 1.0)
                            };
                            t * t * (3.0 - 2.0 * t)
                        })
                        .collect::<Vec<_>>(),
                ));
            }
            "length" => {
                let v = vals.first()?;
                let s: f32 = v.comps().iter().map(|c| c * c).sum();
                return Some(GlValue::F(s.sqrt()));
            }
            "distance" => {
                let a = vals.first()?.comps();
                let b = vals.get(1)?.comps();
                let s: f32 = a
                    .iter()
                    .zip(b.iter())
                    .map(|(x, y)| (x - y) * (x - y))
                    .sum();
                return Some(GlValue::F(s.sqrt()));
            }
            "dot" => {
                let a = vals.first()?.comps();
                let b = vals.get(1)?.comps();
                let s: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
                return Some(GlValue::F(s));
            }
            "cross" => {
                let a = vals.first()?.comps();
                let b = vals.get(1)?.comps();
                let g = |v: &[f32], i: usize| v.get(i).copied().unwrap_or(0.0);
                return Some(GlValue::V3(
                    g(&a, 1) * g(&b, 2) - g(&a, 2) * g(&b, 1),
                    g(&a, 2) * g(&b, 0) - g(&a, 0) * g(&b, 2),
                    g(&a, 0) * g(&b, 1) - g(&a, 1) * g(&b, 0),
                ));
            }
            "normalize" => {
                let v = vals.first()?;
                let c = v.comps();
                let len = c.iter().map(|x| x * x).sum::<f32>().sqrt();
                let out: Vec<f32> = if len > 1e-12 {
                    c.iter().map(|x| x / len).collect()
                } else {
                    c
                };
                return Some(GlValue::from_comps(type_name(v), &out));
            }
            "texture2D" => {
                let uv = vals.get(1).map(|v| v.comps()).unwrap_or_default();
                let u = uv.first().copied().unwrap_or(0.0);
                let v = uv.get(1).copied().unwrap_or(0.0);
                return Some(match self.texture {
                    Some(tex) => {
                        let s = tex.sample(u, v);
                        GlValue::V4(s[0], s[1], s[2], s[3])
                    }
                    None => GlValue::V4(0.0, 0.0, 0.0, 1.0),
                });
            }
            _ => {}
        }

        // User-defined function.
        let func = self.shader.functions.get(name)?.clone();
        if self.depth >= 12 {
            return None;
        }
        let mut call_locals = Vec::new();
        for (i, (pname, pty)) in func.params.iter().enumerate() {
            let v = vals.get(i).copied().unwrap_or(GlValue::F(0.0));
            call_locals.push((pname.clone(), GlValue::from_comps(pty, &v.comps())));
        }
        self.depth += 1;
        let mut result = GlValue::F(0.0);
        for s in &func.body {
            match self.exec_stmt(s, &mut call_locals) {
                Flow::Normal => {}
                Flow::Return => break,
                Flow::Abort | Flow::Discard => {
                    self.depth -= 1;
                    return None;
                }
                Flow::Break | Flow::Continue => {}
            }
        }
        self.depth -= 1;
        // `return expr` stores the value in the hidden slot `__ret`.
        if let Some((_, v)) = call_locals.iter().rev().find(|(n, _)| n == "__ret") {
            result = *v;
        }
        Some(result)
    }
}

fn type_name(v: &GlValue) -> &'static str {
    match v {
        GlValue::V2(..) => "vec2",
        GlValue::V3(..) => "vec3",
        GlValue::V4(..) => "vec4",
        GlValue::M2(_) => "mat2",
        GlValue::M3(_) => "mat3",
        GlValue::M4(_) => "mat4",
        GlValue::B(_) => "bool",
        _ => "float",
    }
}

fn bin_op(op: BinOp, a: GlValue, b: GlValue) -> Option<GlValue> {
    let ac = a.comps();
    let bc = b.comps();
    let count = ac.len().max(bc.len());
    let geta = |i: usize| ac.get(i).copied().or_else(|| ac.first().copied()).unwrap_or(0.0);
    let getb = |i: usize| bc.get(i).copied().or_else(|| bc.first().copied()).unwrap_or(0.0);
    match op {
        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge => {
            let (x, y) = (geta(0), getb(0));
            let r = match op {
                BinOp::Eq => (x - y).abs() < 1e-6,
                BinOp::Ne => (x - y).abs() >= 1e-6,
                BinOp::Lt => x < y,
                BinOp::Gt => x > y,
                BinOp::Le => x <= y,
                _ => x >= y,
            };
            Some(GlValue::B(r))
        }
        BinOp::And | BinOp::Or => Some(GlValue::B(if matches!(op, BinOp::And) {
            a.truthy() && b.truthy()
        } else {
            a.truthy() || b.truthy()
        })),
        _ => {
            // Matrix * vector / matrix * matrix support for matN values.
            if matches!(op, BinOp::Mul) {
                if let (GlValue::M4(m), GlValue::V4(x, y, z, w)) = (a, b) {
                    return Some(GlValue::V4(
                        m[0] * x + m[4] * y + m[8] * z + m[12] * w,
                        m[1] * x + m[5] * y + m[9] * z + m[13] * w,
                        m[2] * x + m[6] * y + m[10] * z + m[14] * w,
                        m[3] * x + m[7] * y + m[11] * z + m[15] * w,
                    ));
                }
                if let (GlValue::M3(m), GlValue::V3(x, y, z)) = (a, b) {
                    return Some(GlValue::V3(
                        m[0] * x + m[3] * y + m[6] * z,
                        m[1] * x + m[4] * y + m[7] * z,
                        m[2] * x + m[5] * y + m[8] * z,
                    ));
                }
                if let (GlValue::M2(m), GlValue::V2(x, y)) = (a, b) {
                    return Some(GlValue::V2(m[0] * x + m[2] * y, m[1] * x + m[3] * y));
                }
                if let (GlValue::M4(m), GlValue::M4(n)) = (a, b) {
                    let mut out = [0.0f32; 16];
                    for col in 0..4 {
                        for row in 0..4 {
                            let mut sum = 0.0;
                            for k in 0..4 {
                                sum += m[k * 4 + row] * n[col * 4 + k];
                            }
                            out[col * 4 + row] = sum;
                        }
                    }
                    return Some(GlValue::M4(out));
                }
            }
            let mut out = Vec::with_capacity(count);
            for i in 0..count {
                let (x, y) = (geta(i), getb(i));
                let v = match op {
                    BinOp::Add => x + y,
                    BinOp::Sub => x - y,
                    BinOp::Mul => x * y,
                    BinOp::Div => {
                        if y.abs() < 1e-12 {
                            0.0
                        } else {
                            x / y
                        }
                    }
                    _ => 0.0,
                };
                if !v.is_finite() {
                    return None;
                }
                out.push(v);
            }
            let ty = match count {
                1 => "float",
                2 => "vec2",
                3 => "vec3",
                4 => "vec4",
                _ => "float",
            };
            Some(GlValue::from_comps(ty, &out))
        }
    }
}

// ---- GL objects ----------------------------------------------------------

#[derive(Clone, Debug)]
struct GlShader {
    kind: u32,
    source: String,
    compiled: bool,
    log: String,
    parsed: Option<ParsedShader>,
}

#[derive(Clone, Debug)]
struct GlProgram {
    vertex: Option<u32>,
    fragment: Option<u32>,
    linked: bool,
    log: String,
    vs: Option<ParsedShader>,
    fs: Option<ParsedShader>,
    attrib_locations: HashMap<String, u32>,
    attrib_order: Vec<(String, u32, String)>,
    bindings: HashMap<String, u32>,
    uniform_locations: HashMap<String, u32>,
    uniform_types: Vec<(u32, String, String)>,
    uniform_values: HashMap<u32, GlValue>,
}

impl GlProgram {
    fn new() -> Self {
        Self {
            vertex: None,
            fragment: None,
            linked: false,
            log: String::new(),
            vs: None,
            fs: None,
            attrib_locations: HashMap::new(),
            attrib_order: Vec::new(),
            bindings: HashMap::new(),
            uniform_locations: HashMap::new(),
            uniform_types: Vec::new(),
            uniform_values: HashMap::new(),
        }
    }
}

#[derive(Clone, Debug)]
struct AttribState {
    enabled: bool,
    size: i32,
    stride: i32,
    offset: i32,
    buffer: Option<u32>,
}

impl Default for AttribState {
    fn default() -> Self {
        Self {
            enabled: false,
            size: 4,
            stride: 0,
            offset: 0,
            buffer: None,
        }
    }
}

/// One vertex after the vertex shader ran.
#[derive(Clone, Debug)]
struct VertexOut {
    clip: [f32; 4],
    varyings: Vec<(String, GlValue)>,
}

/// One WebGL rendering context attached to a canvas.
pub struct GlContext {
    clear_color: [f32; 4],
    viewport: Option<[i32; 4]>,
    scissor: [i32; 4],
    blend: bool,
    blend_src: u32,
    blend_dst: u32,
    scissor_test: bool,
    unpack_flip_y: bool,
    shaders: HashMap<u32, GlShader>,
    programs: HashMap<u32, GlProgram>,
    bound_program: Option<u32>,
    buffers: HashMap<u32, Vec<u8>>,
    bound_array_buffer: Option<u32>,
    bound_element_buffer: Option<u32>,
    attribs: Vec<AttribState>,
    textures: HashMap<u32, Texture>,
    bound_texture: Option<u32>,
    next_id: u32,
    last_error: u32,
}

impl Default for GlContext {
    fn default() -> Self {
        Self::new()
    }
}

fn arg_f32(args: &[Value], i: usize) -> f32 {
    match args.get(i) {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0) as f32,
        Some(Value::Bool(b)) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn arg_u32(args: &[Value], i: usize) -> u32 {
    let v = arg_f32(args, i);
    if v.is_finite() && v >= 0.0 {
        v as u32
    } else {
        0
    }
}

fn arg_i32(args: &[Value], i: usize) -> i32 {
    let v = arg_f32(args, i);
    if v.is_finite() {
        v as i32
    } else {
        0
    }
}

fn arg_str(args: &[Value], i: usize) -> &str {
    args.get(i).and_then(|v| v.as_str()).unwrap_or("")
}

fn arg_bool(args: &[Value], i: usize) -> bool {
    match args.get(i) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0) != 0.0,
        _ => false,
    }
}

fn arg_f32_list(args: &[Value], i: usize) -> Vec<f32> {
    match args.get(i) {
        Some(Value::Array(arr)) => arr
            .iter()
            .map(|v| v.as_f64().unwrap_or(0.0) as f32)
            .collect(),
        Some(Value::Number(n)) => vec![n.as_f64().unwrap_or(0.0) as f32],
        _ => Vec::new(),
    }
}

impl GlContext {
    /// Creates an empty context. The backing canvas size is read from the
    /// canvas on every call, so resizes need no extra bookkeeping.
    pub fn new() -> Self {
        Self {
            clear_color: [0.0, 0.0, 0.0, 0.0],
            viewport: None,
            scissor: [0, 0, 0, 0],
            blend: false,
            blend_src: GL_ONE,
            blend_dst: GL_ZERO,
            scissor_test: false,
            unpack_flip_y: false,
            shaders: HashMap::new(),
            programs: HashMap::new(),
            bound_program: None,
            buffers: HashMap::new(),
            bound_array_buffer: None,
            bound_element_buffer: None,
            attribs: vec![AttribState::default(); 16],
            textures: HashMap::new(),
            bound_texture: None,
            next_id: 1,
            last_error: 0,
        }
    }

    fn alloc_id(&mut self) -> u32 {
        let id = self.next_id.max(1);
        self.next_id = id + 1;
        id
    }

    fn viewport_for(&self, canvas: &Canvas) -> [i32; 4] {
        match self.viewport {
            Some(v) if v[2] > 0 && v[3] > 0 => v,
            _ => [0, 0, canvas.width as i32, canvas.height as i32],
        }
    }

    /// Applies one WebGL method call from JavaScript.
    pub fn apply(
        &mut self,
        method: &str,
        args: &[Value],
        canvas: &mut Canvas,
        images: &HashMap<u32, ImageAsset>,
        canvases: &HashMap<u32, Canvas>,
    ) -> Value {
        match method {
            "clearColor" => {
                self.clear_color = [
                    arg_f32(args, 0),
                    arg_f32(args, 1),
                    arg_f32(args, 2),
                    arg_f32(args, 3),
                ];
                null()
            }
            "viewport" => {
                self.viewport = Some([
                    arg_i32(args, 0),
                    arg_i32(args, 1),
                    arg_i32(args, 2).max(0),
                    arg_i32(args, 3).max(0),
                ]);
                null()
            }
            "scissor" => {
                self.scissor = [
                    arg_i32(args, 0),
                    arg_i32(args, 1),
                    arg_i32(args, 2).max(0),
                    arg_i32(args, 3).max(0),
                ];
                null()
            }
            "enable" => {
                match arg_u32(args, 0) {
                    GL_BLEND => self.blend = true,
                    GL_SCISSOR_TEST => self.scissor_test = true,
                    GL_DEPTH_TEST => {}
                    _ => {}
                }
                null()
            }
            "disable" => {
                match arg_u32(args, 0) {
                    GL_BLEND => self.blend = false,
                    GL_SCISSOR_TEST => self.scissor_test = false,
                    _ => {}
                }
                null()
            }
            "blendFunc" => {
                self.blend_src = arg_u32(args, 0);
                self.blend_dst = arg_u32(args, 1);
                null()
            }
            "blendFuncSeparate" => {
                self.blend_src = arg_u32(args, 0);
                self.blend_dst = arg_u32(args, 1);
                null()
            }
            "clear" => {
                if arg_u32(args, 0) & GL_COLOR_BUFFER_BIT != 0 {
                    self.clear(canvas);
                    canvas.dirty = true;
                }
                null()
            }
            "pixelStorei" => {
                if arg_u32(args, 0) == GL_UNPACK_FLIP_Y_WEBGL {
                    self.unpack_flip_y = arg_bool(args, 1);
                }
                null()
            }
            // ---- shaders ----
            "createShader" => {
                let id = self.alloc_id();
                self.shaders.insert(
                    id,
                    GlShader {
                        kind: arg_u32(args, 0),
                        source: String::new(),
                        compiled: false,
                        log: String::new(),
                        parsed: None,
                    },
                );
                json!(id)
            }
            "shaderSource" => {
                if let Some(sh) = self.shaders.get_mut(&arg_u32(args, 0)) {
                    sh.source = arg_str(args, 1).to_string();
                }
                null()
            }
            "compileShader" => {
                let id = arg_u32(args, 0);
                if let Some(sh) = self.shaders.get_mut(&id) {
                    match parse_shader(&sh.source) {
                        Ok(parsed) => {
                            sh.log.clear();
                            sh.compiled = true;
                            sh.parsed = Some(parsed);
                        }
                        Err(e) => {
                            sh.log = e;
                            sh.compiled = false;
                            sh.parsed = None;
                            log::warn!("fe-web: WebGL shader compile failed: {}", sh.log);
                        }
                    }
                }
                null()
            }
            "getShaderParameter" => {
                let sh = self.shaders.get(&arg_u32(args, 0));
                match arg_u32(args, 1) {
                    GL_COMPILE_STATUS => json!(sh.map(|s| s.compiled).unwrap_or(false)),
                    _ => json!(0),
                }
            }
            "getShaderInfoLog" => {
                let log = self
                    .shaders
                    .get(&arg_u32(args, 0))
                    .map(|s| s.log.clone())
                    .unwrap_or_default();
                json!(log)
            }
            "deleteShader" => {
                self.shaders.remove(&arg_u32(args, 0));
                null()
            }
            // ---- programs ----
            "createProgram" => {
                let id = self.alloc_id();
                self.programs.insert(id, GlProgram::new());
                json!(id)
            }
            "attachShader" => {
                let prog = self.programs.get_mut(&arg_u32(args, 0));
                let sid = arg_u32(args, 1);
                if let Some(prog) = prog {
                    if let Some(kind) = self.shaders.get(&sid).map(|s| s.kind) {
                        if kind == GL_VERTEX_SHADER {
                            prog.vertex = Some(sid);
                        } else if kind == GL_FRAGMENT_SHADER {
                            prog.fragment = Some(sid);
                        }
                    }
                }
                null()
            }
            "bindAttribLocation" => {
                if let Some(prog) = self.programs.get_mut(&arg_u32(args, 0)) {
                    prog.bindings
                        .insert(arg_str(args, 2).to_string(), arg_u32(args, 1));
                }
                null()
            }
            "linkProgram" => {
                self.link(arg_u32(args, 0));
                null()
            }
            "getProgramParameter" => {
                let prog = self.programs.get(&arg_u32(args, 0));
                match arg_u32(args, 1) {
                    GL_LINK_STATUS => json!(prog.map(|p| p.linked).unwrap_or(false)),
                    GL_ACTIVE_ATTRIBUTES => {
                        json!(prog.map(|p| p.attrib_order.len()).unwrap_or(0))
                    }
                    GL_ACTIVE_UNIFORMS => {
                        json!(prog.map(|p| p.uniform_types.len()).unwrap_or(0))
                    }
                    _ => json!(0),
                }
            }
            "getProgramInfoLog" => {
                let log = self
                    .programs
                    .get(&arg_u32(args, 0))
                    .map(|p| p.log.clone())
                    .unwrap_or_default();
                json!(log)
            }
            "useProgram" => {
                let id = arg_u32(args, 0);
                self.bound_program = if id == 0 { None } else { Some(id) };
                null()
            }
            "deleteProgram" => {
                let id = arg_u32(args, 0);
                self.programs.remove(&id);
                if self.bound_program == Some(id) {
                    self.bound_program = None;
                }
                null()
            }
            "getAttribLocation" => {
                let name = arg_str(args, 1);
                let loc = self
                    .programs
                    .get(&arg_u32(args, 0))
                    .and_then(|p| p.attrib_locations.get(name).copied())
                    .map(|v| v as i64)
                    .unwrap_or(-1);
                json!(loc)
            }
            "getUniformLocation" => {
                let name = arg_str(args, 1);
                match self
                    .programs
                    .get(&arg_u32(args, 0))
                    .and_then(|p| p.uniform_locations.get(name).copied())
                {
                    Some(loc) => json!(loc),
                    None => Value::Null,
                }
            }
            "uniform1f" | "uniform1i" => {
                self.set_uniform(arg_u32(args, 0), vec![arg_f32(args, 1)]);
                null()
            }
            "uniform2f" => {
                self.set_uniform(
                    arg_u32(args, 0),
                    vec![arg_f32(args, 1), arg_f32(args, 2)],
                );
                null()
            }
            "uniform3f" => {
                self.set_uniform(
                    arg_u32(args, 0),
                    vec![arg_f32(args, 1), arg_f32(args, 2), arg_f32(args, 3)],
                );
                null()
            }
            "uniform4f" => {
                self.set_uniform(
                    arg_u32(args, 0),
                    vec![
                        arg_f32(args, 1),
                        arg_f32(args, 2),
                        arg_f32(args, 3),
                        arg_f32(args, 4),
                    ],
                );
                null()
            }
            "uniform1fv" | "uniform2fv" | "uniform3fv" | "uniform4fv" | "uniformMatrix2fv"
            | "uniformMatrix3fv" | "uniformMatrix4fv" => {
                // The JS facade already drops the `transpose` argument, so the
                // value array is always args[1].
                self.set_uniform(arg_u32(args, 0), arg_f32_list(args, 1));
                null()
            }
            // ---- buffers and attributes ----
            "createBuffer" => {
                let id = self.alloc_id();
                self.buffers.insert(id, Vec::new());
                json!(id)
            }
            "bindBuffer" => {
                let target = arg_u32(args, 0);
                let id = arg_u32(args, 1);
                let bound = if id == 0 { None } else { Some(id) };
                if target == GL_ARRAY_BUFFER {
                    self.bound_array_buffer = bound;
                } else if target == GL_ELEMENT_ARRAY_BUFFER {
                    self.bound_element_buffer = bound;
                }
                null()
            }
            "bufferData" => {
                let target = arg_u32(args, 0);
                let mut bytes = Vec::new();
                if let Some(obj) = args.get(1).and_then(|v| v.as_object()) {
                    let kind = obj.get("kind").and_then(|v| v.as_str()).unwrap_or("f32");
                    let data = obj.get("data").and_then(|v| v.as_array());
                    if let Some(data) = data {
                        for v in data {
                            let n = v.as_f64().unwrap_or(0.0);
                            match kind {
                                "u8" => bytes.push(n.clamp(0.0, 255.0) as u8),
                                "u16" => bytes.extend_from_slice(&(n.clamp(0.0, 65535.0) as u16).to_le_bytes()),
                                _ => bytes.extend_from_slice(&(n as f32).to_le_bytes()),
                            }
                        }
                    }
                }
                if bytes.len() > MAX_BUFFER_BYTES {
                    bytes.truncate(MAX_BUFFER_BYTES);
                }
                let id = if target == GL_ELEMENT_ARRAY_BUFFER {
                    self.bound_element_buffer
                } else {
                    self.bound_array_buffer
                };
                if let Some(buf) = id.and_then(|id| self.buffers.get_mut(&id)) {
                    *buf = bytes;
                }
                null()
            }
            "enableVertexAttribArray" => {
                let idx = arg_u32(args, 0) as usize;
                if let Some(a) = self.attribs.get_mut(idx) {
                    a.enabled = true;
                }
                null()
            }
            "disableVertexAttribArray" => {
                let idx = arg_u32(args, 0) as usize;
                if let Some(a) = self.attribs.get_mut(idx) {
                    a.enabled = false;
                }
                null()
            }
            "vertexAttribPointer" => {
                let idx = arg_u32(args, 0) as usize;
                if let Some(a) = self.attribs.get_mut(idx) {
                    a.size = arg_i32(args, 1).clamp(1, 4);
                    a.stride = arg_i32(args, 4).max(0);
                    a.offset = arg_i32(args, 5).max(0);
                    a.buffer = self.bound_array_buffer;
                }
                null()
            }
            // ---- textures ----
            "createTexture" => {
                let id = self.alloc_id();
                self.textures.insert(
                    id,
                    Texture {
                        width: 0,
                        height: 0,
                        pixels: Vec::new(),
                        wrap_s: GL_REPEAT,
                        wrap_t: GL_REPEAT,
                    },
                );
                json!(id)
            }
            "bindTexture" => {
                let id = arg_u32(args, 1);
                self.bound_texture = if id == 0 { None } else { Some(id) };
                null()
            }
            "activeTexture" => null(),
            "texParameteri" => {
                let pname = arg_u32(args, 1);
                let param = arg_u32(args, 2);
                if let Some(tex) = self.bound_texture.and_then(|id| self.textures.get_mut(&id)) {
                    match pname {
                        0x2802 => tex.wrap_s = param,
                        0x2803 => tex.wrap_t = param,
                        _ => {}
                    }
                }
                null()
            }
            "texImage2D" => {
                let src = args.get(3).cloned().unwrap_or(Value::Null);
                self.tex_image_2d(canvas, &src, images, canvases);
                null()
            }
            "readPixels" => {
                let x = arg_i32(args, 0);
                let y = arg_i32(args, 1);
                let w = arg_i32(args, 2).clamp(0, 4096);
                let h = arg_i32(args, 3).clamp(0, 4096);
                let mut out = Vec::with_capacity((w * h * 4).max(0) as usize);
                let vp = self.viewport_for(canvas);
                let data = canvas.pixmap.data();
                for row in 0..h {
                    for col in 0..w {
                        let gx = vp[0] + x + col;
                        let gy = vp[1] + y + (h - 1 - row);
                        let px = gx.clamp(0, canvas.width as i32 - 1) as u32;
                        let py = (canvas.height as i32 - 1 - gy).clamp(0, canvas.height as i32 - 1) as u32;
                        let i = ((py * canvas.width + px) * 4) as usize;
                        out.extend_from_slice(&[
                            data[i] as f64,
                            data[i + 1] as f64,
                            data[i + 2] as f64,
                            data[i + 3] as f64,
                        ]);
                    }
                }
                json!(out)
            }
            // ---- draws ----
            "drawArrays" => {
                self.draw_arrays(
                    arg_u32(args, 0),
                    arg_i32(args, 1),
                    arg_i32(args, 2),
                    canvas,
                );
                null()
            }
            "drawElements" => {
                self.draw_elements(
                    arg_u32(args, 0),
                    arg_i32(args, 1),
                    arg_u32(args, 2),
                    arg_i32(args, 3),
                    canvas,
                );
                null()
            }
            // ---- queries ----
            "getParameter" => match arg_u32(args, 0) {
                GL_VIEWPORT => {
                    let vp = self.viewport_for(canvas);
                    json!([vp[0], vp[1], vp[2], vp[3]])
                }
                0x1F02 => json!("WebGL 1.0 (RustPaper software)"),
                0x1F01 => json!("RustPaper software rasteriser"),
                0x1F00 => json!("RustPaper"),
                0x8B8C => json!("WebGL GLSL ES 1.00 (subset)"),
                GL_MAX_TEXTURE_SIZE => json!(2048),
                GL_MAX_VERTEX_ATTRIBS => json!(16),
                _ => json!(0),
            },
            "getError" => {
                let e = self.last_error;
                self.last_error = 0;
                json!(e)
            }
            "getExtension" => Value::Null,
            "getSupportedExtensions" => json!([]),
            "getContextAttributes" => json!({
                "alpha": true, "antialias": false, "depth": false, "stencil": false,
                "premultipliedAlpha": true, "preserveDrawingBuffer": false
            }),
            _ => Value::Null,
        }
    }

    fn set_uniform(&mut self, loc: u32, values: Vec<f32>) {
        let Some(pid) = self.bound_program else {
            return;
        };
        let Some(prog) = self.programs.get_mut(&pid) else {
            return;
        };
        let ty = prog
            .uniform_types
            .iter()
            .find(|(l, _, _)| *l == loc)
            .map(|(_, _, t)| t.clone())
            .unwrap_or_else(|| "float".to_string());
        let count = match ty.as_str() {
            "vec2" => 2,
            "vec3" => 3,
            "vec4" => 4,
            "mat2" => 4,
            "mat3" => 9,
            "mat4" => 16,
            "sampler2D" => 1,
            _ => 1,
        };
        let value = GlValue::from_comps(&ty, &values[..values.len().min(count)]);
        prog.uniform_values.insert(loc, value);
    }

    fn link(&mut self, id: u32) {
        let Some(prog) = self.programs.get(&id).cloned() else {
            return;
        };
        let vs = prog.vertex.and_then(|id| self.shaders.get(&id).cloned());
        let fs = prog.fragment.and_then(|id| self.shaders.get(&id).cloned());
        let mut log = String::new();
        let mut ok = true;
        if !vs.as_ref().map(|s| s.compiled).unwrap_or(false) {
            log.push_str("vertex shader is missing or failed to compile\n");
            ok = false;
        }
        if !fs.as_ref().map(|s| s.compiled).unwrap_or(false) {
            log.push_str("fragment shader is missing or failed to compile\n");
            ok = false;
        }
        if ok {
            let vs_parsed = vs.as_ref().and_then(|s| s.parsed.clone()).unwrap();
            let fs_parsed = fs.as_ref().and_then(|s| s.parsed.clone()).unwrap();
            if !fs_parsed.attributes.is_empty() {
                log.push_str("fragment shader declares attributes\n");
                ok = false;
            }
            let mut attrib_locations = HashMap::new();
            let mut attrib_order = Vec::new();
            let mut used = [false; 16];
            // Explicit bindings first.
            for (name, ty) in &vs_parsed.attributes {
                if let Some(&loc) = prog.bindings.get(name) {
                    let loc = loc.min(15);
                    if !attrib_locations.contains_key(name) {
                        used[loc as usize] = true;
                        attrib_locations.insert(name.clone(), loc);
                        attrib_order.push((name.clone(), loc, ty.clone()));
                    }
                }
            }
            for (name, ty) in &vs_parsed.attributes {
                if attrib_locations.contains_key(name) {
                    continue;
                }
                if let Some(loc) = (0..16u32).find(|&i| !used[i as usize]) {
                    used[loc as usize] = true;
                    attrib_locations.insert(name.clone(), loc);
                    attrib_order.push((name.clone(), loc, ty.clone()));
                }
            }
            let mut uniform_locations = HashMap::new();
            let mut uniform_types = Vec::new();
            let mut next_loc = 1u32;
            for (name, ty) in vs_parsed.uniforms.iter().chain(fs_parsed.uniforms.iter()) {
                if uniform_locations.contains_key(name) {
                    continue;
                }
                uniform_locations.insert(name.clone(), next_loc);
                uniform_types.push((next_loc, name.clone(), ty.clone()));
                next_loc += 1;
            }
            let prog_mut = self.programs.get_mut(&id);
            if let Some(prog) = prog_mut {
                prog.vs = Some(vs_parsed);
                prog.fs = Some(fs_parsed);
                prog.attrib_locations = attrib_locations;
                prog.attrib_order = attrib_order;
                prog.uniform_locations = uniform_locations;
                prog.uniform_types = uniform_types;
                prog.linked = ok;
                prog.log = log.clone();
            }
            if !ok {
                log::warn!("fe-web: WebGL program link failed: {}", log.trim());
            }
        } else if let Some(prog) = self.programs.get_mut(&id) {
            prog.linked = false;
            prog.log = log.clone();
        }
    }

    fn clear(&mut self, canvas: &mut Canvas) {
        let c = self.clear_color;
        let a = c[3].clamp(0.0, 1.0);
        let premul = [
            (c[0].clamp(0.0, 1.0) * a * 255.0).round() as u8,
            (c[1].clamp(0.0, 1.0) * a * 255.0).round() as u8,
            (c[2].clamp(0.0, 1.0) * a * 255.0).round() as u8,
            (a * 255.0).round() as u8,
        ];
        let mut x0 = 0i32;
        let mut y0 = 0i32;
        let mut x1 = canvas.width as i32;
        let mut y1 = canvas.height as i32;
        if self.scissor_test {
            let sx0 = self.scissor[0].max(0);
            let sx1 = (self.scissor[0] + self.scissor[2]).min(canvas.width as i32);
            let sy0 = self.scissor[1].max(0);
            let sy1 = (self.scissor[1] + self.scissor[3]).min(canvas.height as i32);
            x0 = x0.max(sx0);
            x1 = x1.min(sx1);
            y0 = y0.max(sy0);
            y1 = y1.min(sy1);
        }
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let cw = canvas.width as usize;
        let data = canvas.pixmap.data_mut();
        for y in y0..y1 {
            for x in x0..x1 {
                let i = (y as usize * cw + x as usize) * 4;
                data[i..i + 4].copy_from_slice(&premul);
            }
        }
    }

    fn tex_image_2d(
        &mut self,
        canvas: &Canvas,
        src: &Value,
        images: &HashMap<u32, ImageAsset>,
        canvases: &HashMap<u32, Canvas>,
    ) {
        let Some(obj) = src.as_object() else {
            return;
        };
        let mut width = 0u32;
        let mut height = 0u32;
        let mut pixels: Vec<u8> = Vec::new();
        if let Some(img_id) = obj.get("img").and_then(|v| v.as_u64()) {
            if let Some(asset) = images.get(&(img_id as u32)) {
                let pm = &asset.pixmap;
                width = pm.width();
                height = pm.height();
                // The pixmap is premultiplied; WebGL textures are straight RGBA.
                let mut straight = Vec::with_capacity((width * height * 4) as usize);
                for px in pm.data().chunks_exact(4) {
                    let a = px[3] as u32;
                    straight.extend_from_slice(&[
                        unpremultiply(px[0], a),
                        unpremultiply(px[1], a),
                        unpremultiply(px[2], a),
                        px[3],
                    ]);
                }
                pixels = straight;
            }
        } else if let Some(cid) = obj.get("canvas").and_then(|v| v.as_u64()) {
            if let Some(c) = canvases.get(&(cid as u32)) {
                width = c.width;
                height = c.height;
                let pm = &c.pixmap;
                for px in pm.data().chunks_exact(4) {
                    let a = px[3] as u32;
                    pixels.extend_from_slice(&[
                        unpremultiply(px[0], a),
                        unpremultiply(px[1], a),
                        unpremultiply(px[2], a),
                        px[3],
                    ]);
                }
            }
        } else if let Some(arr) = obj.get("data").and_then(|v| v.as_array()) {
            width = obj.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            height = obj.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            if width == 0 || height == 0 {
                let side = ((arr.len() / 4) as f64).sqrt().floor() as u32;
                width = side;
                height = side;
            }
            if width > 0 && height > 0 && width <= 4096 && height <= 4096 {
                let needed = (width as usize) * (height as usize) * 4;
                pixels.reserve(needed);
                for v in arr {
                    pixels.push(v.as_f64().unwrap_or(0.0).clamp(0.0, 255.0) as u8);
                    if pixels.len() >= needed {
                        break;
                    }
                }
                pixels.resize(needed, 0);
            }
        } else {
            width = obj.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            height = obj.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            if width > 0 && height > 0 && width <= 4096 && height <= 4096 {
                pixels = vec![0u8; (width as usize) * (height as usize) * 4];
            }
        }
        if width == 0 || height == 0 || width > 4096 || height > 4096 {
            return;
        }
        if self.unpack_flip_y {
            let row = (width * 4) as usize;
            let mut flipped = Vec::with_capacity(pixels.len());
            for y in (0..height as usize).rev() {
                let start = y * row;
                if start + row <= pixels.len() {
                    flipped.extend_from_slice(&pixels[start..start + row]);
                }
            }
            pixels = flipped;
        }
        let _ = canvas;
        if let Some(tex) = self.bound_texture.and_then(|id| self.textures.get_mut(&id)) {
            tex.width = width;
            tex.height = height;
            tex.pixels = pixels;
        }
    }

    fn buffer_f32(&self, buffer: Option<u32>, offset: usize, count: usize) -> Option<Vec<f32>> {
        let id = buffer?;
        let bytes = self.buffers.get(&id)?;
        if offset + count * 4 > bytes.len() {
            return None;
        }
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let p = offset + i * 4;
            out.push(f32::from_le_bytes([bytes[p], bytes[p + 1], bytes[p + 2], bytes[p + 3]]));
        }
        Some(out)
    }

    /// Runs the vertex shader for vertex indices `indices`.
    fn run_vertices(&self, prog: &GlProgram, indices: &[i64]) -> Option<Vec<VertexOut>> {
        let vs = prog.vs.as_ref()?;
        let uniforms = self.uniform_values(prog);
        let texture = self.bound_texture.and_then(|id| self.textures.get(&id));
        let mut out = Vec::with_capacity(indices.len());
        for &vi in indices {
            if vi < 0 {
                return None;
            }
            let mut inputs: Vec<(String, GlValue)> = Vec::new();
            for (name, loc, ty) in &prog.attrib_order {
                let attr = self.attribs.get(*loc as usize);
                let value = match attr {
                    Some(a) if a.enabled => {
                        let stride = if a.stride > 0 {
                            a.stride as usize
                        } else {
                            (a.size.max(1) as usize) * 4
                        };
                        let off = a.offset as usize + (vi as usize) * stride;
                        let size = a.size.clamp(1, 4) as usize;
                        match self.buffer_f32(a.buffer, off, size) {
                            Some(comps) => GlValue::from_comps(ty, &comps),
                            None => gl_ty_default(ty),
                        }
                    }
                    _ => gl_ty_default(ty),
                };
                inputs.push((name.clone(), value));
            }
            inputs.push(("gl_Position".into(), GlValue::V4(0.0, 0.0, 0.0, 1.0)));
            inputs.push(("gl_PointSize".into(), GlValue::F(1.0)));
            let mut exec = Exec {
                shader: vs,
                uniforms: &uniforms,
                texture,
                globals: Vec::new(),
                steps: 0,
                depth: 0,
            };
            let (locals, _discard) = exec.run_main(inputs)?;
            let clip = locals
                .iter()
                .rev()
                .find(|(n, _)| n == "gl_Position")
                .map(|(_, v)| v.comps())
                .unwrap_or_else(|| vec![0.0, 0.0, 0.0, 1.0]);
            let clip = [
                clip.first().copied().unwrap_or(0.0),
                clip.get(1).copied().unwrap_or(0.0),
                clip.get(2).copied().unwrap_or(0.0),
                clip.get(3).copied().unwrap_or(1.0),
            ];
            let mut varyings = Vec::new();
            for (name, ty) in &vs.varyings {
                let v = locals
                    .iter()
                    .rev()
                    .find(|(n, _)| n == name)
                    .map(|(_, v)| *v)
                    .unwrap_or_else(|| gl_ty_default(ty));
                varyings.push((name.clone(), v));
            }
            out.push(VertexOut { clip, varyings });
        }
        Some(out)
    }

    fn uniform_values(&self, prog: &GlProgram) -> HashMap<String, GlValue> {
        let mut map = HashMap::new();
        for (loc, name, ty) in &prog.uniform_types {
            let v = prog
                .uniform_values
                .get(loc)
                .copied()
                .unwrap_or_else(|| gl_ty_default(ty));
            map.insert(name.clone(), v);
        }
        map
    }

    fn draw_arrays(&mut self, mode: u32, first: i32, count: i32, canvas: &mut Canvas) {
        if first < 0 || count <= 0 || count as i64 > MAX_VERTICES {
            return;
        }
        let indices: Vec<i64> = (0..count as i64).map(|i| first as i64 + i).collect();
        self.draw(mode, &indices, canvas);
    }

    fn draw_elements(
        &mut self,
        mode: u32,
        count: i32,
        index_type: u32,
        offset: i32,
        canvas: &mut Canvas,
    ) {
        if count <= 0 || count as i64 > MAX_VERTICES || offset < 0 {
            return;
        }
        let Some(buf) = self.bound_element_buffer.and_then(|id| self.buffers.get(&id)) else {
            return;
        };
        let mut indices = Vec::with_capacity(count as usize);
        let size = if index_type == GL_UNSIGNED_BYTE { 1 } else { 2 };
        for i in 0..count as usize {
            let p = offset as usize + i * size;
            if p + size > buf.len() {
                return;
            }
            let idx = if size == 1 {
                buf[p] as i64
            } else {
                u16::from_le_bytes([buf[p], buf[p + 1]]) as i64
            };
            indices.push(idx);
        }
        self.draw(mode, &indices, canvas);
    }

    fn draw(&mut self, mode: u32, indices: &[i64], canvas: &mut Canvas) {
        let Some(pid) = self.bound_program else {
            return;
        };
        let Some(prog) = self.programs.get(&pid).cloned() else {
            return;
        };
        if !prog.linked {
            return;
        }
        if canvas.width.saturating_mul(canvas.height) > MAX_DRAW_PIXELS {
            return;
        }
        let Some(vertices) = self.run_vertices(&prog, indices) else {
            return;
        };
        let tris: Vec<[usize; 3]> = match mode {
            GL_TRIANGLES => (0..vertices.len() / 3)
                .map(|i| [i * 3, i * 3 + 1, i * 3 + 2])
                .collect(),
            GL_TRIANGLE_STRIP => (0..vertices.len().saturating_sub(2))
                .map(|i| {
                    if i % 2 == 0 {
                        [i, i + 1, i + 2]
                    } else {
                        [i + 1, i, i + 2]
                    }
                })
                .collect(),
            GL_TRIANGLE_FAN => (1..vertices.len().saturating_sub(1))
                .map(|i| [0, i, i + 1])
                .collect(),
            GL_POINTS | GL_LINES => Vec::new(),
            _ => Vec::new(),
        };
        let fs = prog.fs.as_ref();
        let Some(fs) = fs else { return };
        let uniforms = self.uniform_values(&prog);
        let texture = self.bound_texture.and_then(|id| self.textures.get(&id));
        let vp = self.viewport_for(canvas);
        let cw = canvas.width as i32;
        let ch = canvas.height as i32;
        let clip = if self.scissor_test {
            let x0 = (self.scissor[0]).max(vp[0]).max(0);
            let y0 = (self.scissor[1]).max(vp[1]).max(0);
            let x1 = (self.scissor[0] + self.scissor[2]).min(vp[0] + vp[2]).min(cw);
            let y1 = (self.scissor[1] + self.scissor[3]).min(vp[1] + vp[3]).min(ch);
            (x0, y0, x1, y1)
        } else {
            (
                vp[0].max(0),
                vp[1].max(0),
                (vp[0] + vp[2]).min(cw),
                (vp[1] + vp[3]).min(ch),
            )
        };
        if clip.2 <= clip.0 || clip.3 <= clip.1 {
            return;
        }
        // GL window coordinates: x right, y up from the bottom of the canvas.
        let mut screen: Vec<[f32; 3]> = Vec::with_capacity(vertices.len());
        for v in &vertices {
            let w = v.clip[3];
            if !w.is_finite() || w <= 1e-6 {
                screen.push([f32::NAN, f32::NAN, w]);
                continue;
            }
            let nx = v.clip[0] / w;
            let ny = v.clip[1] / w;
            let x = vp[0] as f32 + (nx * 0.5 + 0.5) * vp[2] as f32;
            let y = vp[1] as f32 + (ny * 0.5 + 0.5) * vp[3] as f32;
            screen.push([x, y, w]);
        }
        let blend = self.blend;
        let (bs, bd) = (self.blend_src, self.blend_dst);
        for tri in tris {
            let (i0, i1, i2) = (tri[0], tri[1], tri[2]);
            let (p0, p1, p2) = (screen[i0], screen[i1], screen[i2]);
            if p0[0].is_nan() || p1[0].is_nan() || p2[0].is_nan() {
                continue;
            }
            let min_x = p0[0].min(p1[0]).min(p2[0]);
            let max_x = p0[0].max(p1[0]).max(p2[0]);
            let min_y = p0[1].min(p1[1]).min(p2[1]);
            let max_y = p0[1].max(p1[1]).max(p2[1]);
            let bx0 = (min_x.floor() as i32).max(clip.0);
            let bx1 = (max_x.ceil() as i32).min(clip.2);
            let by0 = (min_y.floor() as i32).max(clip.1);
            let by1 = (max_y.ceil() as i32).min(clip.3);
            if bx0 >= bx1 || by0 >= by1 {
                continue;
            }
            let edge = |a: [f32; 3], b: [f32; 3], c: f32, d: f32| -> f32 {
                (b[0] - a[0]) * (d - a[1]) - (b[1] - a[1]) * (c - a[0])
            };
            let area = edge(p0, p1, p2[0], p2[1]);
            if area.abs() < 1e-9 {
                continue;
            }
            let sign = if area > 0.0 { 1.0 } else { -1.0 };
            let inv_w = [1.0 / p0[2], 1.0 / p1[2], 1.0 / p2[2]];
            let varyings_frag: Vec<(String, String)> = fs
                .varyings
                .iter()
                .map(|(n, t)| (n.clone(), t.clone()))
                .collect();
            for py in by0..by1 {
                for px in bx0..bx1 {
                    // Pixel center in GL window coordinates.
                    let cx = px as f32 + 0.5;
                    let cy_gl = ch as f32 - (py as f32 + 0.5);
                    let w0 = edge(p1, p2, cx, cy_gl) * sign;
                    let w1 = edge(p2, p0, cx, cy_gl) * sign;
                    let w2 = edge(p0, p1, cx, cy_gl) * sign;
                    if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                        continue;
                    }
                    let sum = w0 + w1 + w2;
                    if sum <= 1e-9 {
                        continue;
                    }
                    let (b0, b1, b2) = (w0 / sum, w1 / sum, w2 / sum);
                    let mut frag_inputs: Vec<(String, GlValue)> = Vec::new();
                    for (name, ty) in &varyings_frag {
                        let get = |idx: usize| -> Option<GlValue> {
                            vertices[idx]
                                .varyings
                                .iter()
                                .find(|(n, _)| n == name)
                                .map(|(_, v)| *v)
                        };
                        let (v0, v1, v2) = match (get(i0), get(i1), get(i2)) {
                            (Some(a), Some(b), Some(c)) => (a.comps(), b.comps(), c.comps()),
                            _ => {
                                frag_inputs.push((name.clone(), gl_ty_default(ty)));
                                continue;
                            }
                        };
                        let comps: Vec<f32> = (0..v0.len().max(v1.len()).max(v2.len()))
                            .map(|k| {
                                let g = |v: &[f32]| v.get(k).copied().unwrap_or(0.0);
                                let denom = b0 * inv_w[0] + b1 * inv_w[1] + b2 * inv_w[2];
                                if denom.abs() < 1e-12 {
                                    0.0
                                } else {
                                    (b0 * g(&v0) * inv_w[0]
                                        + b1 * g(&v1) * inv_w[1]
                                        + b2 * g(&v2) * inv_w[2])
                                        / denom
                                }
                            })
                            .collect();
                        frag_inputs.push((name.clone(), GlValue::from_comps(ty, &comps)));
                    }
                    frag_inputs.push((
                        "gl_FragCoord".into(),
                        GlValue::V4(cx, cy_gl, 0.0, 1.0),
                    ));
                    frag_inputs.push(("gl_FragColor".into(), GlValue::V4(0.0, 0.0, 0.0, 1.0)));
                    let mut exec = Exec {
                        shader: fs,
                        uniforms: &uniforms,
                        texture,
                        globals: Vec::new(),
                        steps: 0,
                        depth: 0,
                    };
                    let Some((locals, discard)) = exec.run_main(frag_inputs) else {
                        continue;
                    };
                    if discard {
                        continue;
                    }
                    let color = locals
                        .iter()
                        .rev()
                        .find(|(n, _)| n == "gl_FragColor")
                        .map(|(_, v)| v.comps())
                        .unwrap_or_else(|| vec![0.0, 0.0, 0.0, 1.0]);
                    let r = color.first().copied().unwrap_or(0.0).clamp(0.0, 1.0);
                    let g = color.get(1).copied().unwrap_or(0.0).clamp(0.0, 1.0);
                    let b = color.get(2).copied().unwrap_or(0.0).clamp(0.0, 1.0);
                    let a = color.get(3).copied().unwrap_or(1.0).clamp(0.0, 1.0);
                    let idx = ((py as u32 * canvas.width + px as u32) * 4) as usize;
                    let data = canvas.pixmap.data_mut();
                    if !blend {
                        data[idx] = (r * a * 255.0).round() as u8;
                        data[idx + 1] = (g * a * 255.0).round() as u8;
                        data[idx + 2] = (b * a * 255.0).round() as u8;
                        data[idx + 3] = (a * 255.0).round() as u8;
                    } else {
                        let da = data[idx + 3] as f32 / 255.0;
                        let factor = |f: u32, sa: f32, da: f32| -> f32 {
                            match f {
                                GL_ONE => 1.0,
                                GL_ZERO => 0.0,
                                GL_SRC_ALPHA => sa,
                                GL_ONE_MINUS_SRC_ALPHA => 1.0 - sa,
                                GL_DST_ALPHA => da,
                                GL_ONE_MINUS_DST_ALPHA => 1.0 - da,
                                _ => 1.0,
                            }
                        };
                        let fs_ = factor(bs, a, da);
                        let fd = factor(bd, a, da);
                        let sr = r * a * fs_;
                        let sg = g * a * fs_;
                        let sb = b * a * fs_;
                        let sa = a * fs_;
                        let dr = data[idx] as f32 / 255.0;
                        let dg = data[idx + 1] as f32 / 255.0;
                        let db = data[idx + 2] as f32 / 255.0;
                        data[idx] = ((sr + dr * fd).clamp(0.0, 1.0) * 255.0).round() as u8;
                        data[idx + 1] = ((sg + dg * fd).clamp(0.0, 1.0) * 255.0).round() as u8;
                        data[idx + 2] = ((sb + db * fd).clamp(0.0, 1.0) * 255.0).round() as u8;
                        data[idx + 3] = ((sa + da * fd).clamp(0.0, 1.0) * 255.0).round() as u8;
                    }
                }
            }
        }
        canvas.dirty = true;
    }
}

fn null() -> Value {
    Value::Null
}

/// Converts a premultiplied colour channel back to straight alpha (0 when the
/// pixel is fully transparent).
fn unpremultiply(c: u8, a: u32) -> u8 {
    (c as u32 * 255 + a / 2)
        .checked_div(a)
        .map(|v| v.min(255) as u8)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shader_ok(src: &str) -> ParsedShader {
        parse_shader(src).unwrap_or_else(|e| panic!("shader should parse: {e}\n{src}"))
    }

    #[test]
    fn parses_declarations_functions_and_loops() {
        let vs = shader_ok(
            r#"
            precision mediump float;
            attribute vec2 aPos;
            attribute vec3 aColor;
            uniform float uScale;
            varying vec3 vColor;
            vec3 tint(vec3 c, float k) { return c * k; }
            void main() {
                gl_Position = vec4(aPos * uScale, 0.0, 1.0);
                vColor = tint(aColor, 1.0);
            }
            "#,
        );
        assert_eq!(vs.attributes.len(), 2);
        assert_eq!(vs.uniforms.len(), 1);
        assert_eq!(vs.varyings.len(), 1);
        assert!(vs.functions.contains_key("tint"));
        let fs = shader_ok(
            r#"
            precision mediump float;
            varying vec3 vColor;
            uniform float uT;
            void main() {
                float sum = 0.0;
                for (int i = 0; i < 4; i++) { sum += 0.25; }
                vec3 c = vColor;
                if (uT > 0.5) { c = c * sum; } else { c = vec3(0.1); }
                gl_FragColor = vec4(c, 1.0);
            }
            "#,
        );
        assert!(fs.functions.contains_key("main"));
        assert!(parse_shader("void main() { gl_FragColor = vec4(1.0); ").is_err());
        assert!(parse_shader("attribute vec2 a;").is_err(), "no main");
    }

    #[test]
    fn value_swizzles_and_operators() {
        let v = GlValue::V4(1.0, 2.0, 3.0, 0.5);
        assert_eq!(swizzle(&v, "xyz"), Some(GlValue::V3(1.0, 2.0, 3.0)));
        assert_eq!(swizzle(&v, "w"), Some(GlValue::F(0.5)));
        assert_eq!(swizzle(&v, "q"), Some(GlValue::F(0.5)), "q is the 4th component");
        assert_eq!(swizzle(&v, "k"), None);
        assert_eq!(swizzle(&v, "rg"), Some(GlValue::V2(1.0, 2.0)));
        let b = bin_op(BinOp::Mul, GlValue::V2(1.0, 2.0), GlValue::F(3.0)).unwrap();
        assert_eq!(b, GlValue::V2(3.0, 6.0));
        let m = GlValue::M4([
            1.0, 0.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 5.0, 0.0, 0.0, 1.0,
        ]);
        let mv = bin_op(BinOp::Mul, m, GlValue::V4(1.0, 1.0, 0.0, 1.0)).unwrap();
        assert_eq!(mv, GlValue::V4(6.0, 2.0, 0.0, 1.0));
        assert_eq!(
            bin_op(BinOp::Lt, GlValue::F(1.0), GlValue::F(2.0)),
            Some(GlValue::B(true))
        );
    }

    #[test]
    fn fragment_shader_computes_color_and_discard() {
        let src = r#"
            precision mediump float;
            uniform vec4 uColor;
            varying vec2 vUv;
            void main() {
                if (vUv.x < 0.5) { gl_FragColor = uColor; }
                else if (vUv.y < 0.5) { discard; }
                else { gl_FragColor = vec4(abs(vUv.x - 1.0), 0.5, 0.25, 1.0); }
            }
        "#;
        let fs = shader_ok(src);
        let uniforms = HashMap::from([("uColor".to_string(), GlValue::V4(1.0, 0.0, 0.5, 1.0))]);
        let run = |uv: GlValue| {
            let mut exec = Exec {
                shader: &fs,
                uniforms: &uniforms,
                texture: None,
                globals: Vec::new(),
                steps: 0,
                depth: 0,
            };
            exec.run_main(vec![
                ("vUv".into(), uv),
                ("gl_FragColor".into(), GlValue::V4(0.0, 0.0, 0.0, 1.0)),
            ])
        };
        let (locals, discard) = run(GlValue::V2(0.25, 0.5)).unwrap();
        assert!(!discard);
        let c = locals.iter().find(|(n, _)| n == "gl_FragColor").unwrap().1;
        assert_eq!(c, GlValue::V4(1.0, 0.0, 0.5, 1.0));
        let (_, discard) = run(GlValue::V2(0.75, 0.25)).unwrap();
        assert!(discard);
        let (locals, discard) = run(GlValue::V2(0.75, 0.75)).unwrap();
        assert!(!discard);
        let c = locals.iter().find(|(n, _)| n == "gl_FragColor").unwrap().1;
        assert_eq!(c, GlValue::V4(0.25, 0.5, 0.25, 1.0));
    }

    #[test]
    fn user_functions_return_values() {
        let src = r#"
            precision mediump float;
            uniform float uTime;
            vec3 palette(float t) {
                return 0.5 + 0.5 * cos(6.28318 * (t + vec3(0.0, 0.33, 0.67)));
            }
            float wave(float x) { return sin(x * 3.0) * 0.5 + 0.5; }
            void main() {
                vec3 c = palette(uTime);
                float w = wave(uTime);
                gl_FragColor = vec4(c * w, 1.0);
            }
        "#;
        let fs = shader_ok(src);
        let uniforms = HashMap::from([("uTime".to_string(), GlValue::F(0.0))]);
        let mut exec = Exec {
            shader: &fs,
            uniforms: &uniforms,
            texture: None,
            globals: Vec::new(),
            steps: 0,
            depth: 0,
        };
        let (locals, _) = exec
            .run_main(vec![("gl_FragColor".into(), GlValue::V4(0.0, 0.0, 0.0, 1.0))])
            .unwrap();
        let c = locals.iter().find(|(n, _)| n == "gl_FragColor").unwrap().1;
        let comps = c.comps();
        assert_eq!(comps.len(), 4);
        assert!(comps[3] == 1.0);
        // sin(0) * 0.5 + 0.5 = 0.5, so every colour channel is halved.
        assert!((comps[0] - 0.5).abs() < 0.02, "{comps:?}");
    }

    fn test_gl() -> GlContext {
        GlContext::new()
    }

    #[test]
    fn full_triangle_pipeline_draws_expected_pixels() {
        let mut gl = test_gl();
        let mut canvas = Canvas::new(64, 64).unwrap();
        let images = HashMap::new();
        let canvases = HashMap::new();
        let call = |gl: &mut GlContext, m: &str, a: Value, canvas: &mut Canvas| {
            let args = a.as_array().cloned().unwrap_or_default();
            gl.apply(m, &args, canvas, &images, &canvases)
        };
        let vs = call(&mut gl, "createShader", json!([GL_VERTEX_SHADER]), &mut canvas);
        let vs_id = vs.as_u64().unwrap() as u32;
        call(
            &mut gl,
            "shaderSource",
            json!([
                vs_id,
                "attribute vec2 aPos; attribute vec3 aColor; varying vec3 vColor; void main() { gl_Position = vec4(aPos, 0.0, 1.0); vColor = aColor; }"
            ]),
            &mut canvas,
        );
        call(&mut gl, "compileShader", json!([vs_id]), &mut canvas);
        assert_eq!(
            call(&mut gl, "getShaderParameter", json!([vs_id, GL_COMPILE_STATUS]), &mut canvas),
            json!(true)
        );
        let fs = call(&mut gl, "createShader", json!([GL_FRAGMENT_SHADER]), &mut canvas);
        let fs_id = fs.as_u64().unwrap() as u32;
        call(
            &mut gl,
            "shaderSource",
            json!([
                fs_id,
                "precision mediump float; varying vec3 vColor; uniform float uBias; void main() { gl_FragColor = vec4(vColor + uBias, 1.0); }"
            ]),
            &mut canvas,
        );
        call(&mut gl, "compileShader", json!([fs_id]), &mut canvas);
        assert_eq!(
            call(&mut gl, "getShaderInfoLog", json!([fs_id]), &mut canvas),
            json!("")
        );
        let prog = call(&mut gl, "createProgram", json!([]), &mut canvas);
        let prog_id = prog.as_u64().unwrap() as u32;
        call(&mut gl, "attachShader", json!([prog_id, vs_id]), &mut canvas);
        call(&mut gl, "attachShader", json!([prog_id, fs_id]), &mut canvas);
        call(&mut gl, "linkProgram", json!([prog_id]), &mut canvas);
        assert_eq!(
            call(&mut gl, "getProgramParameter", json!([prog_id, GL_LINK_STATUS]), &mut canvas),
            json!(true),
            "log: {}",
            call(&mut gl, "getProgramInfoLog", json!([prog_id]), &mut canvas)
        );
        call(&mut gl, "useProgram", json!([prog_id]), &mut canvas);
        let a_pos = call(&mut gl, "getAttribLocation", json!([prog_id, "aPos"]), &mut canvas);
        let a_col = call(&mut gl, "getAttribLocation", json!([prog_id, "aColor"]), &mut canvas);
        assert_eq!(a_pos, json!(0));
        assert_eq!(a_col, json!(1));
        let u_bias = call(&mut gl, "getUniformLocation", json!([prog_id, "uBias"]), &mut canvas);
        assert!(u_bias.as_u64().is_some());
        call(&mut gl, "uniform1f", json!([u_bias, 0.0]), &mut canvas);

        // Interleaved vertex data: pos(2) + color(3), 3 vertices.
        let data: Vec<f64> = vec![
            -1.0, -1.0, 1.0, 0.0, 0.0, // bottom-left red
            1.0, -1.0, 0.0, 1.0, 0.0, // bottom-right green
            -1.0, 1.0, 0.0, 0.0, 1.0, // top-left blue
        ];
        let buf = call(&mut gl, "createBuffer", json!([]), &mut canvas);
        let buf_id = buf.as_u64().unwrap();
        call(&mut gl, "bindBuffer", json!([GL_ARRAY_BUFFER, buf_id]), &mut canvas);
        call(
            &mut gl,
            "bufferData",
            json!([GL_ARRAY_BUFFER, { "kind": "f32", "data": data }]),
            &mut canvas,
        );
        call(&mut gl, "enableVertexAttribArray", json!([0]), &mut canvas);
        call(
            &mut gl,
            "vertexAttribPointer",
            json!([0, 2, GL_FLOAT, false, 20, 0]),
            &mut canvas,
        );
        call(&mut gl, "enableVertexAttribArray", json!([1]), &mut canvas);
        call(
            &mut gl,
            "vertexAttribPointer",
            json!([1, 3, GL_FLOAT, false, 20, 8]),
            &mut canvas,
        );
        call(&mut gl, "clearColor", json!([0.0, 0.0, 0.0, 1.0]), &mut canvas);
        call(&mut gl, "clear", json!([GL_COLOR_BUFFER_BIT]), &mut canvas);
        call(&mut gl, "drawArrays", json!([GL_TRIANGLES, 0, 3]), &mut canvas);

        let px = |x: u32, y: u32| -> [u8; 4] {
            let i = ((y * canvas.width + x) * 4) as usize;
            let d = canvas.pixmap.data();
            [d[i], d[i + 1], d[i + 2], d[i + 3]]
        };
        // Near bottom-left: red dominant. Near bottom-right: green dominant.
        let bl = px(8, 55);
        let br = px(50, 58);
        let tl = px(8, 8);
        assert!(bl[0] > 150 && bl[1] < 60 && bl[3] == 255, "bottom-left {bl:?}");
        assert!(br[1] > 150 && br[0] < 60, "bottom-right {br:?}");
        assert!(tl[2] > 150 && tl[0] < 60, "top-left {tl:?}");
    }

    #[test]
    fn indexed_draw_texture_and_blend_work() {
        let mut gl = test_gl();
        let mut canvas = Canvas::new(16, 16).unwrap();
        let images = HashMap::new();
        let canvases = HashMap::new();
        let call = |gl: &mut GlContext, m: &str, a: Value, canvas: &mut Canvas| {
            let args = a.as_array().cloned().unwrap_or_default();
            gl.apply(m, &args, canvas, &images, &canvases)
        };
        let vs = "attribute vec2 aPos; attribute vec2 aUv; varying vec2 vUv; void main() { gl_Position = vec4(aPos, 0.0, 1.0); vUv = aUv; }";
        let fs = "precision mediump float; varying vec2 vUv; uniform sampler2D uTex; void main() { vec4 c = texture2D(uTex, vUv); gl_FragColor = vec4(c.rgb, 0.5); }";
        let v = call(&mut gl, "createShader", json!([GL_VERTEX_SHADER]), &mut canvas).as_u64().unwrap() as u32;
        call(&mut gl, "shaderSource", json!([v, vs]), &mut canvas);
        call(&mut gl, "compileShader", json!([v]), &mut canvas);
        let f = call(&mut gl, "createShader", json!([GL_FRAGMENT_SHADER]), &mut canvas).as_u64().unwrap() as u32;
        call(&mut gl, "shaderSource", json!([f, fs]), &mut canvas);
        call(&mut gl, "compileShader", json!([f]), &mut canvas);
        let p = call(&mut gl, "createProgram", json!([]), &mut canvas).as_u64().unwrap();
        call(&mut gl, "attachShader", json!([p, v]), &mut canvas);
        call(&mut gl, "attachShader", json!([p, f]), &mut canvas);
        call(&mut gl, "bindAttribLocation", json!([p, 0, "aPos"]), &mut canvas);
        call(&mut gl, "bindAttribLocation", json!([p, 1, "aUv"]), &mut canvas);
        call(&mut gl, "linkProgram", json!([p]), &mut canvas);
        assert_eq!(call(&mut gl, "getProgramParameter", json!([p, GL_LINK_STATUS]), &mut canvas), json!(true));
        call(&mut gl, "useProgram", json!([p]), &mut canvas);

        // Two triangles covering the canvas with a 2x2 checker texture.
        let verts: Vec<f64> = vec![
            -1.0, -1.0, 0.0, 0.0, 1.0, -1.0, 1.0, 0.0, 1.0, 1.0, 1.0, 1.0, -1.0, 1.0, 0.0, 1.0,
        ];
        let vb = call(&mut gl, "createBuffer", json!([]), &mut canvas).as_u64().unwrap();
        call(&mut gl, "bindBuffer", json!([GL_ARRAY_BUFFER, vb]), &mut canvas);
        call(&mut gl, "bufferData", json!([GL_ARRAY_BUFFER, { "kind": "f32", "data": verts }]), &mut canvas);
        call(&mut gl, "enableVertexAttribArray", json!([0]), &mut canvas);
        call(&mut gl, "vertexAttribPointer", json!([0, 2, GL_FLOAT, false, 16, 0]), &mut canvas);
        call(&mut gl, "enableVertexAttribArray", json!([1]), &mut canvas);
        call(&mut gl, "vertexAttribPointer", json!([1, 2, GL_FLOAT, false, 16, 8]), &mut canvas);
        let ib = call(&mut gl, "createBuffer", json!([]), &mut canvas).as_u64().unwrap();
        call(&mut gl, "bindBuffer", json!([GL_ELEMENT_ARRAY_BUFFER, ib]), &mut canvas);
        call(
            &mut gl,
            "bufferData",
            json!([GL_ELEMENT_ARRAY_BUFFER, { "kind": "u16", "data": [0, 1, 2, 0, 2, 3] }]),
            &mut canvas,
        );

        // 2x2 texture: red, green / blue, white (straight RGBA).
        let tex = call(&mut gl, "createTexture", json!([]), &mut canvas).as_u64().unwrap();
        call(&mut gl, "bindTexture", json!([GL_TEXTURE_2D, tex]), &mut canvas);
        call(
            &mut gl,
            "texImage2D",
            json!([GL_TEXTURE_2D, 0, 0x1908, {
                "width": 2, "height": 2,
                "data": [255,0,0,255, 0,255,0,255, 0,0,255,255, 255,255,255,255]
            }]),
            &mut canvas,
        );

        call(&mut gl, "clearColor", json!([0.0, 0.0, 0.0, 1.0]), &mut canvas);
        call(&mut gl, "clear", json!([GL_COLOR_BUFFER_BIT]), &mut canvas);
        call(&mut gl, "enable", json!([GL_BLEND]), &mut canvas);
        call(&mut gl, "blendFunc", json!([GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA]), &mut canvas);
        call(&mut gl, "drawElements", json!([GL_TRIANGLES, 6, GL_UNSIGNED_SHORT, 0]), &mut canvas);

        let px = |x: u32, y: u32| -> [u8; 4] {
            let i = ((y * canvas.width + x) * 4) as usize;
            let d = canvas.pixmap.data();
            [d[i], d[i + 1], d[i + 2], d[i + 3]]
        };
        // Texture row 0 maps to v = 0 which is the bottom of the canvas: at the
        // bottom-left the texel is red (alpha 0.5 over black => ~128).
        let bl = px(5, 12);
        let br = px(13, 12);
        // Red texel (alpha 0.5) blended over opaque black with SRC_ALPHA:
        // colour 0.5 * 0.5 = 0.25 (~64), alpha 0.25 + 1 * 0.5 = 0.75 (~191).
        assert!(bl[0] > 50 && bl[0] < 90 && bl[1] < 20, "bottom-left {bl:?}");
        assert!(br[1] > 50 && br[1] < 90 && br[0] < 20, "bottom-right {br:?}");
        let top_right = px(13, 1);
        assert!(
            top_right[0] > 50 && top_right[1] > 50 && top_right[2] > 50,
            "top-right {top_right:?}"
        );
        assert!(bl[3] > 170 && bl[3] < 210, "alpha blended {bl:?}");
    }
}
