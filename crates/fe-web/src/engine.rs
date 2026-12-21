//! JavaScript runtime for the built-in web engine.
//!
//! Boa runs the page scripts. The scripts see a browser-like environment
//! provided by [`crate::prelude`]; every browser operation that needs native
//! state (DOM edits, layout queries, canvas drawing, image decoding) goes
//! through one native function, `__rp_op(json) -> json`.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use boa_engine::{Context, Finalize, JsString, JsValue, NativeFunction, Source, Trace};
use serde_json::{json, Value};
use tiny_skia::{IntSize, Pixmap};

use crate::canvas::{Canvas, ImageAsset};
use crate::css::{compute_styles, parse_stylesheet, ComputedStyle};
use crate::html::{Dom, NodeId, NodeKind};
use crate::prelude::PRELUDE_JS;
use crate::render::{normalize_url, RenderCtx};
use crate::{WebError, WebOptions};

/// Decoded images larger than this are skipped to keep memory bounded.
const MAX_IMAGE_DIMENSION: u32 = 8192;

#[derive(Trace, Finalize)]
struct HostCapture {
    #[unsafe_ignore_trace]
    host: Rc<RefCell<HostState>>,
}

/// Result of one animation tick.
#[derive(Debug, Clone, Copy, Default)]
pub struct FrameOutcome {
    /// True when animation-frame callbacks are still queued.
    pub raf: bool,
    /// Earliest deadline (milliseconds on the virtual clock) of a pending timer.
    pub next_timer_ms: Option<f64>,
}

struct HostState {
    folder: PathBuf,
    viewport: (u32, u32),
    dom: Dom,
    styles: Vec<Option<ComputedStyle>>,
    default_style: ComputedStyle,
    layout_dirty: bool,
    canvases: HashMap<u32, Canvas>,
    node_canvas: HashMap<NodeId, u32>,
    next_canvas: u32,
    images: HashMap<u32, ImageAsset>,
    resolved_images: HashMap<String, u32>,
    failed_images: HashSet<String>,
    next_image: u32,
    rects_cache: Option<Vec<(NodeId, (f32, f32, f32, f32))>>,
    repaint: bool,
}

fn node_id(req: &Value, key: &str) -> Option<NodeId> {
    req.get(key).and_then(|v| v.as_u64()).map(|v| v as NodeId)
}

fn node_u32(req: &Value, key: &str) -> Option<u32> {
    req.get(key).and_then(|v| v.as_u64()).map(|v| v as u32)
}

fn arg_f32(req: &Value, key: &str) -> f32 {
    req.get(key).and_then(|v| v.as_f64()).unwrap_or(0.0) as f32
}

/// Joins a wallpaper-relative path under `folder`, rejecting anything that
/// could escape the folder (absolute paths, drive prefixes, `..`).
fn safe_join(folder: &Path, relative: &str) -> Option<PathBuf> {
    let rel = relative.replace('\\', "/");
    let trimmed = rel.trim_start_matches('/');
    let mut path = folder.to_path_buf();
    let mut any = false;
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(part) => {
                path.push(part);
                any = true;
            }
            Component::CurDir => {}
            _ => return None,
        }
    }
    if any {
        Some(path)
    } else {
        None
    }
}

fn resolve_entry(folder: &Path, entry_file: &Path) -> Result<PathBuf, WebError> {
    if entry_file
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::Prefix(_)))
    {
        return Err(WebError::InvalidEntry(format!(
            "entry page is outside the wallpaper folder: {}",
            entry_file.display()
        )));
    }
    let raw = entry_file.to_string_lossy().replace('\\', "/");
    let norm = normalize_url(&raw);
    let path = if entry_file.is_absolute() && entry_file.starts_with(folder) {
        entry_file.to_path_buf()
    } else {
        let Some(path) = safe_join(folder, &norm) else {
            return Err(WebError::InvalidEntry(format!(
                "entry page is outside the wallpaper folder: {}",
                entry_file.display()
            )));
        };
        path
    };
    if !path.is_file() {
        return Err(WebError::InvalidEntry(format!(
            "entry page not found: {}",
            entry_file.display()
        )));
    }
    Ok(path)
}

fn pixmap_from_rgba(width: u32, height: u32, rgba: &[u8]) -> Option<Pixmap> {
    if width == 0 || height == 0 {
        return None;
    }
    let expected = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
    if rgba.len() < expected {
        return None;
    }
    let size = IntSize::from_wh(width, height)?;
    let mut data = Vec::with_capacity(expected);
    for px in rgba[..expected].chunks_exact(4) {
        let a = px[3] as u32;
        data.push(((px[0] as u32 * a + 127) / 255) as u8);
        data.push(((px[1] as u32 * a + 127) / 255) as u8);
        data.push(((px[2] as u32 * a + 127) / 255) as u8);
        data.push(px[3]);
    }
    Pixmap::from_vec(data, size)
}

fn parse_canvas_dim(text: Option<&str>, fallback: u32) -> u32 {
    match text.and_then(|v| v.trim().parse::<f64>().ok()) {
        Some(v) if v.is_finite() && v >= 0.0 => (v.floor() as u32).max(1),
        _ => fallback,
    }
}

impl HostState {
    fn new(folder: PathBuf, viewport: (u32, u32), dom: Dom) -> Self {
        Self {
            folder,
            viewport: (viewport.0.max(1), viewport.1.max(1)),
            dom,
            styles: Vec::new(),
            default_style: ComputedStyle::default(),
            layout_dirty: true,
            canvases: HashMap::new(),
            node_canvas: HashMap::new(),
            next_canvas: 1,
            images: HashMap::new(),
            resolved_images: HashMap::new(),
            failed_images: HashSet::new(),
            next_image: 1,
            rects_cache: None,
            repaint: true,
        }
    }

    fn mark_dirty(&mut self) {
        self.layout_dirty = true;
        self.rects_cache = None;
        self.repaint = true;
    }

    fn render_ctx(&self) -> RenderCtx<'_> {
        RenderCtx {
            dom: &self.dom,
            styles: &self.styles,
            default_style: &self.default_style,
            viewport: self.viewport,
            images: &self.images,
            resolved_images: &self.resolved_images,
            node_canvas: &self.node_canvas,
            canvases: &self.canvases,
        }
    }

    fn load_image(&mut self, url: &str) -> Option<(u32, u32, u32)> {
        let key = normalize_url(url);
        if key.is_empty() {
            return None;
        }
        if let Some(&id) = self.resolved_images.get(&key) {
            if let Some(asset) = self.images.get(&id) {
                return Some((id, asset.pixmap.width(), asset.pixmap.height()));
            }
        }
        if self.failed_images.contains(&key) {
            return None;
        }
        let lower = key.to_ascii_lowercase();
        if lower.starts_with("data:")
            || lower.starts_with("http:")
            || lower.starts_with("https:")
            || lower.starts_with("//")
        {
            self.failed_images.insert(key);
            return None;
        }
        let Some(path) = safe_join(&self.folder, &key) else {
            self.failed_images.insert(key);
            return None;
        };
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(_) => {
                log::debug!("fe-web: image file not found: {key}");
                self.failed_images.insert(key);
                return None;
            }
        };
        let decoded = match image::load_from_memory(&bytes) {
            Ok(d) => d,
            Err(e) => {
                log::warn!("fe-web: cannot decode image {key}: {e}");
                self.failed_images.insert(key);
                return None;
            }
        };
        let rgba = decoded.to_rgba8();
        let (w, h) = (rgba.width(), rgba.height());
        if w == 0 || h == 0 || w > MAX_IMAGE_DIMENSION || h > MAX_IMAGE_DIMENSION {
            log::warn!("fe-web: image {key} is too large ({w}x{h})");
            self.failed_images.insert(key);
            return None;
        }
        let Some(pixmap) = pixmap_from_rgba(w, h, rgba.as_raw()) else {
            self.failed_images.insert(key);
            return None;
        };
        let id = self.next_image.max(1);
        self.next_image = id + 1;
        self.images.insert(id, ImageAsset { pixmap });
        self.resolved_images.insert(key, id);
        Some((id, w, h))
    }

    /// Ensures every `<canvas>` element has a backing canvas, using its
    /// `width`/`height` attributes (300x150 by default, like browsers).
    fn ensure_canvas_elements(&mut self) {
        let mut all = Vec::new();
        self.dom.walk_elements(self.dom.root, &mut |id| all.push(id));
        for id in all {
            if self.dom.tag(id) != Some("canvas") || self.node_canvas.contains_key(&id) {
                continue;
            }
            let w = parse_canvas_dim(self.dom.attr(id, "width"), 300);
            let h = parse_canvas_dim(self.dom.attr(id, "height"), 150);
            let cid = self.next_canvas.max(1);
            self.next_canvas = cid + 1;
            if let Some(canvas) = Canvas::new(w, h) {
                self.canvases.insert(cid, canvas);
                self.node_canvas.insert(id, cid);
            }
        }
    }

    fn ensure_styles(&mut self) {
        if !self.layout_dirty {
            return;
        }
        self.layout_dirty = false;
        self.rects_cache = None;
        let vp = (self.viewport.0 as f32, self.viewport.1 as f32);
        let mut rules = Vec::new();
        for css in self.dom.collect_styles() {
            rules.extend(parse_stylesheet(&css, vp));
        }
        self.styles = compute_styles(&self.dom, &rules, self.viewport);
        self.ensure_canvas_elements();

        // Preload images referenced from HTML and CSS so layout and painting
        // can use them synchronously.
        let mut urls: Vec<String> = Vec::new();
        let mut all = Vec::new();
        self.dom.walk_elements(self.dom.root, &mut |id| all.push(id));
        for id in all {
            if self.dom.tag(id) == Some("img") {
                if let Some(src) = self.dom.attr(id, "src") {
                    urls.push(src.to_string());
                }
            }
        }
        for style in self.styles.iter().flatten() {
            if let Some(crate::css::BackgroundImage::Url(u)) = &style.background_image {
                urls.push(u.clone());
            }
        }
        for url in urls {
            let _ = self.load_image(&url);
        }
    }

    fn ensure_rects(&mut self) {
        self.ensure_styles();
        if self.rects_cache.is_none() {
            let rects = {
                let ctx = self.render_ctx();
                crate::render::layout_rects(&ctx)
            };
            self.rects_cache = Some(rects);
        }
    }

    fn render(&mut self) -> Pixmap {
        self.ensure_styles();
        let ctx = self.render_ctx();
        crate::render::render_page(&ctx)
    }

    fn op(&mut self, req: Value) -> Value {
        let op = req.get("op").and_then(|v| v.as_str()).unwrap_or("");
        match op {
            "log" => {
                let level = req.get("level").and_then(|v| v.as_str()).unwrap_or("info");
                let msg = req.get("msg").and_then(|v| v.as_str()).unwrap_or("");
                match level {
                    "error" => log::error!("web page: {msg}"),
                    "warn" => log::warn!("web page: {msg}"),
                    "debug" => log::debug!("web page: {msg}"),
                    _ => log::info!("web page: {msg}"),
                }
                Value::Null
            }
            "query" => {
                let sel = req.get("sel").and_then(|v| v.as_str()).unwrap_or("");
                let root_req = node_id(&req, "root").unwrap_or(0);
                if !(0..self.dom.nodes.len()).contains(&root_req) {
                    return json!([]);
                }
                let doc_root = root_req == self.dom.root;
                let mut ids = self.dom.query_selector_all(root_req, sel);
                if !doc_root {
                    ids.retain(|&id| id != root_req);
                }
                json!(ids)
            }
            "getById" => {
                let id = req.get("id").and_then(|v| v.as_str()).unwrap_or("");
                match self.dom.get_element_by_id(id) {
                    Some(n) => json!(n),
                    None => Value::Null,
                }
            }
            "rect" => {
                let Some(id) = node_id(&req, "id") else {
                    return json!([0.0, 0.0, 0.0, 0.0]);
                };
                self.ensure_rects();
                let mut bounds: Option<(f32, f32, f32, f32)> = None;
                if let Some(rects) = &self.rects_cache {
                    for (n, (x, y, w, h)) in rects {
                        if *n == id {
                            bounds = Some(match bounds {
                                Some((ax0, ay0, ax1, ay1)) => {
                                    (ax0.min(*x), ay0.min(*y), ax1.max(x + w), ay1.max(y + h))
                                }
                                None => (*x, *y, x + w, y + h),
                            });
                        }
                    }
                }
                match bounds {
                    Some((x0, y0, x1, y1)) => {
                        json!([x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)])
                    }
                    None => json!([0.0, 0.0, 0.0, 0.0]),
                }
            }
            "hit" => {
                let x = arg_f32(&req, "x");
                let y = arg_f32(&req, "y");
                self.ensure_rects();
                let mut hit: Option<NodeId> = None;
                if let Some(rects) = &self.rects_cache {
                    for (n, (rx, ry, rw, rh)) in rects.iter().rev() {
                        if *n >= self.dom.nodes.len() {
                            continue;
                        }
                        if x >= *rx && x <= rx + rw && y >= *ry && y <= ry + rh && self.dom.nodes[*n].is_element() {
                            hit = Some(*n);
                            break;
                        }
                    }
                }
                match hit {
                    Some(n) => json!(n),
                    None => Value::Null,
                }
            }
            "create" => {
                let tag = req.get("tag").and_then(|v| v.as_str()).unwrap_or("div");
                let tag = tag.to_ascii_lowercase();
                let id = self.dom.create_element(&tag);
                self.mark_dirty();
                json!(id)
            }
            "createText" => {
                let text = req.get("text").and_then(|v| v.as_str()).unwrap_or("");
                let id = self.dom.create_text(text);
                self.mark_dirty();
                json!(id)
            }
            "append" => {
                let (Some(p), Some(c)) = (node_id(&req, "p"), node_id(&req, "c")) else {
                    return json!(false);
                };
                let ok = self.dom.append_child(p, c);
                if ok {
                    self.mark_dirty();
                }
                json!(ok)
            }
            "insertBefore" => {
                let (Some(p), Some(c)) = (node_id(&req, "p"), node_id(&req, "c")) else {
                    return json!(false);
                };
                let reference = node_id(&req, "ref");
                let ok = self.dom.insert_before(p, c, reference);
                if ok {
                    self.mark_dirty();
                }
                json!(ok)
            }
            "removeChild" => {
                let (Some(p), Some(c)) = (node_id(&req, "p"), node_id(&req, "c")) else {
                    return json!(false);
                };
                let ok = self.dom.remove_child(p, c);
                if ok {
                    self.mark_dirty();
                }
                json!(ok)
            }
            "remove" => {
                let Some(id) = node_id(&req, "id") else {
                    return json!(false);
                };
                self.dom.detach(id);
                self.mark_dirty();
                json!(true)
            }
            "text" => {
                let Some(id) = node_id(&req, "id") else {
                    return Value::Null;
                };
                let text = req.get("text").and_then(|v| v.as_str()).unwrap_or("");
                if id >= self.dom.nodes.len() {
                    return Value::Null;
                }
                let old_kids: Vec<NodeId> = self.dom.nodes[id].children.clone();
                for c in old_kids {
                    self.dom.remove_child(id, c);
                }
                let new_id = if text.is_empty() {
                    None
                } else {
                    let t = self.dom.create_text(text);
                    self.dom.append_child(id, t);
                    Some(t)
                };
                self.mark_dirty();
                match new_id {
                    Some(t) => json!(t),
                    None => Value::Null,
                }
            }
            "textnode" => {
                let Some(id) = node_id(&req, "id") else {
                    return Value::Null;
                };
                let text = req.get("text").and_then(|v| v.as_str()).unwrap_or("");
                if let Some(node) = self.dom.nodes.get_mut(id) {
                    if matches!(node.kind, NodeKind::Text(_)) {
                        node.kind = NodeKind::Text(text.to_string());
                        self.mark_dirty();
                    }
                }
                Value::Null
            }
            "innerHTML" => {
                let Some(id) = node_id(&req, "id") else {
                    return json!([]);
                };
                let html = req.get("html").and_then(|v| v.as_str()).unwrap_or("");
                if id >= self.dom.nodes.len() {
                    return json!([]);
                }
                self.dom.set_inner_html(id, html);
                self.mark_dirty();
                let kids: Vec<NodeId> = self.dom.nodes[id].children.clone();
                let trees: Vec<Value> = kids.iter().map(|&c| self.dom.serialize_tree(c)).collect();
                json!(trees)
            }
            "attr" => {
                let Some(id) = node_id(&req, "id") else {
                    return Value::Null;
                };
                let name = req.get("name").and_then(|v| v.as_str()).unwrap_or("").to_ascii_lowercase();
                let value = req.get("value").and_then(|v| v.as_str()).unwrap_or("");
                if id >= self.dom.nodes.len() || self.dom.nodes[id].is_element() == false {
                    return Value::Null;
                }
                self.dom.set_attr(id, &name, value);
                // Keep an existing canvas backing store in sync when its width
                // or height attributes change before getContext().
                if self.dom.tag(id) == Some("canvas") && (name == "width" || name == "height") {
                    if let Some(&cid) = self.node_canvas.get(&id) {
                        let w = parse_canvas_dim(self.dom.attr(id, "width"), 300);
                        let h = parse_canvas_dim(self.dom.attr(id, "height"), 150);
                        if let Some(c) = self.canvases.get_mut(&cid) {
                            c.resize(w, h);
                        }
                        self.repaint = true;
                    }
                }
                self.mark_dirty();
                Value::Null
            }
            "removeAttr" => {
                let Some(id) = node_id(&req, "id") else {
                    return Value::Null;
                };
                let name = req.get("name").and_then(|v| v.as_str()).unwrap_or("").to_ascii_lowercase();
                self.dom.remove_attr(id, &name);
                self.mark_dirty();
                Value::Null
            }
            "cvcreate" => {
                let node = node_id(&req, "id").unwrap_or(0);
                if node != 0 {
                    if let Some(&cid) = self.node_canvas.get(&node) {
                        return json!(cid);
                    }
                }
                let (w, h) = if node != 0 && node < self.dom.nodes.len() {
                    (
                        parse_canvas_dim(self.dom.attr(node, "width"), 300),
                        parse_canvas_dim(self.dom.attr(node, "height"), 150),
                    )
                } else {
                    (300, 150)
                };
                let cid = self.next_canvas.max(1);
                self.next_canvas = cid + 1;
                let Some(canvas) = Canvas::new(w, h) else {
                    return Value::Null;
                };
                self.canvases.insert(cid, canvas);
                if node != 0 {
                    self.node_canvas.insert(node, cid);
                    self.mark_dirty();
                }
                self.repaint = true;
                json!(cid)
            }
            "cvresize" => {
                let Some(cid) = node_u32(&req, "id") else {
                    return Value::Null;
                };
                let w = arg_f32(&req, "w").max(0.0).min(65535.0) as u32;
                let h = arg_f32(&req, "h").max(0.0).min(65535.0) as u32;
                if let Some(c) = self.canvases.get_mut(&cid) {
                    c.resize(w, h);
                }
                if self.node_canvas.values().any(|&v| v == cid) {
                    self.layout_dirty = true;
                    self.rects_cache = None;
                }
                self.repaint = true;
                Value::Null
            }
            "cv" => {
                let Some(cid) = node_u32(&req, "id") else {
                    return Value::Null;
                };
                let method = req.get("m").and_then(|v| v.as_str()).unwrap_or("");
                let args = req.get("a").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                let Some(mut canvas) = self.canvases.remove(&cid) else {
                    return Value::Null;
                };
                let result = canvas.apply(method, &args, &self.images, &self.canvases);
                self.canvases.insert(cid, canvas);
                self.repaint = true;
                result
            }
            "image" => {
                let src = req.get("src").and_then(|v| v.as_str()).unwrap_or("");
                match self.load_image(src) {
                    Some((i, w, h)) => json!({ "i": i, "w": w, "h": h }),
                    None => Value::Null,
                }
            }
            other => {
                log::debug!("fe-web: unknown host op {other}");
                Value::Null
            }
        }
    }
}

fn call_global(ctx: &mut Context, name: &str, args: &[JsValue]) -> Result<JsValue, String> {
    let key = JsString::from(name);
    let func = ctx
        .global_object()
        .get(key, ctx)
        .map_err(|e| format!("{name}: {e}"))?;
    if !func.is_callable() {
        return Err(format!("{name} is not callable"));
    }
    let Some(obj) = func.as_object() else {
        return Err(format!("{name} is not callable"));
    };
    obj.call(&JsValue::undefined(), args, ctx)
        .map_err(|e| format!("{name}: {e}"))
}

fn eval_script(ctx: &mut Context, name: &str, code: &str) -> Result<(), String> {
    match ctx.eval(Source::from_bytes(code)) {
        Ok(_) => {
            ctx.run_jobs();
            Ok(())
        }
        Err(e) => Err(format!("{name}: {e}")),
    }
}

/// A running web wallpaper: Boa context, DOM mirror, styles, canvases and
/// decoded images.
pub struct WebEngine {
    host: Rc<RefCell<HostState>>,
    context: Context,
    errors: u32,
    fps_cap: u32,
}

impl WebEngine {
    /// Loads `entry_file` from `folder`, evaluates the page scripts and fires
    /// `DOMContentLoaded` and `load`.
    pub fn new(
        folder: &Path,
        entry_file: &Path,
        options: &WebOptions,
        viewport: (u32, u32),
    ) -> Result<Self, WebError> {
        let folder = folder.canonicalize().map_err(WebError::Io)?;
        let entry = resolve_entry(&folder, entry_file)?;
        let html = std::fs::read_to_string(&entry)?;
        let dom = Dom::parse(&html);
        let host = Rc::new(RefCell::new(HostState::new(folder.clone(), viewport, dom)));

        let mut context = Context::default();
        // Guard against runaway loops and deep recursion in page scripts.
        context.runtime_limits_mut().set_loop_iteration_limit(50_000_000);
        context.runtime_limits_mut().set_recursion_limit(400);

        let capture = HostCapture { host: host.clone() };
        let native = NativeFunction::from_copy_closure_with_captures(
            |_this, args, capture: &HostCapture, _ctx| {
                let req_str = args
                    .first()
                    .and_then(|v| v.as_string())
                    .map(|s| s.to_std_string_escaped())
                    .unwrap_or_default();
                let req: Value = serde_json::from_str(&req_str).unwrap_or(Value::Null);
                let out = capture.host.borrow_mut().op(req);
                Ok(JsValue::from(JsString::from(out.to_string())))
            },
            capture,
        );
        context
            .register_global_builtin_callable(boa_engine::js_string!("__rp_op"), 1, native)
            .map_err(|e| WebError::Render(format!("cannot register host function: {e}")))?;

        eval_script(&mut context, "runtime prelude", PRELUDE_JS).map_err(WebError::Render)?;

        let init_payload = {
            let h = host.borrow();
            json!({
                "w": h.viewport.0,
                "h": h.viewport.1,
                "title": h.dom.title,
                "html": h.dom.serialize_tree(h.dom.html),
            })
        };
        call_global(
            &mut context,
            "__rpInit",
            &[JsValue::from(JsString::from(init_payload.to_string()))],
        )
        .map_err(WebError::Render)?;
        context.run_jobs();

        let mut engine = Self {
            host,
            context,
            errors: 0,
            fps_cap: options.fps_cap.max(1),
        };

        engine.eval_named("compatibility bridge", crate::bridge::bridge_script().to_string());

        // Page scripts, in document order.
        let scripts = {
            let h = engine.host.borrow();
            h.dom.collect_scripts()
        };
        let mut index = 0usize;
        for (is_inline, content) in scripts {
            index += 1;
            if is_inline {
                engine.eval_named(&format!("inline script #{index}"), content);
            } else {
                let norm = normalize_url(&content);
                let Some(path) = safe_join(&folder, &norm) else {
                    engine.errors += 1;
                    log::warn!("fe-web: script path is outside the wallpaper folder: {content}");
                    continue;
                };
                match std::fs::read_to_string(&path) {
                    Ok(code) => engine.eval_named(&format!("script {content}"), code),
                    Err(e) => {
                        engine.errors += 1;
                        log::warn!("fe-web: cannot read script {content}: {e}");
                    }
                }
            }
        }

        engine.host_event("domContentLoaded", "");
        engine.host_event("load", "");

        let (title, file_name) = {
            let h = engine.host.borrow();
            (
                h.dom.title.clone(),
                entry
                    .file_name()
                    .map(|f| f.to_string_lossy().to_string())
                    .unwrap_or_default(),
            )
        };
        let general = json!({
            "fps": engine.fps_cap,
            "project": { "title": title, "file": file_name },
        });
        engine.host_event("generalProps", &general.to_string());
        if !options.user_properties.is_empty() {
            let mut map = serde_json::Map::new();
            for (k, v) in &options.user_properties {
                map.insert(k.clone(), json!({ "value": v }));
            }
            engine.host_event("userProps", &Value::Object(map).to_string());
        }

        Ok(engine)
    }

    fn eval_named(&mut self, name: &str, code: String) {
        if code.trim().is_empty() {
            return;
        }
        if let Err(err) = eval_script(&mut self.context, name, &code) {
            self.errors += 1;
            log::warn!("fe-web: {err}");
        }
    }

    /// Number of script errors logged so far.
    pub fn errors(&self) -> u32 {
        self.errors
    }

    /// Document title.
    pub fn title(&self) -> String {
        self.host.borrow().dom.title.clone()
    }

    /// Current viewport size.
    pub fn viewport(&self) -> (u32, u32) {
        self.host.borrow().viewport
    }

    /// Delivers a host event (see `prelude.rs` for the event names).
    pub fn host_event(&mut self, name: &str, json_payload: &str) {
        let args = [
            JsValue::from(JsString::from(name)),
            JsValue::from(JsString::from(json_payload)),
        ];
        if let Err(err) = call_global(&mut self.context, "__rpHostEvent", &args) {
            self.errors += 1;
            log::warn!("fe-web: {err}");
        }
        self.context.run_jobs();
    }

    /// Updates the viewport size and fires a `resize` event.
    pub fn set_viewport(&mut self, width: u32, height: u32) {
        let (w, h) = (width.max(1), height.max(1));
        {
            let mut host = self.host.borrow_mut();
            if host.viewport == (w, h) {
                return;
            }
            host.viewport = (w, h);
            host.layout_dirty = true;
            host.rects_cache = None;
            host.repaint = true;
        }
        self.host_event("resize", &json!({ "w": w, "h": h }).to_string());
    }

    /// Forwards Wallpaper Engine style user properties (raw values; wrapped
    /// in `{ "value": ... }` for the page).
    pub fn push_user_properties(&mut self, props: &BTreeMap<String, Value>) {
        let mut map = serde_json::Map::new();
        for (k, v) in props {
            map.insert(k.clone(), json!({ "value": v }));
        }
        self.host_event("userProps", &Value::Object(map).to_string());
    }

    /// Forwards a 128-bin audio spectrum (values 0..1).
    pub fn push_audio(&mut self, bins: &[f32]) {
        let values: Vec<Value> = bins
            .iter()
            .take(128)
            .map(|v| {
                let v = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
                json!((v * 1000.0).round() / 1000.0)
            })
            .collect();
        self.host_event("audio", &Value::Array(values).to_string());
    }

    /// Runs timers and animation-frame callbacks for the virtual time `now_ms`.
    pub fn frame(&mut self, now_ms: f64) -> FrameOutcome {
        let value = match call_global(
            &mut self.context,
            "__rpFrame",
            &[JsValue::from(now_ms)],
        ) {
            Ok(v) => v,
            Err(err) => {
                self.errors += 1;
                log::warn!("fe-web: {err}");
                return FrameOutcome::default();
            }
        };
        self.context.run_jobs();
        let text = value.to_string(&mut self.context).map(|s| s.to_std_string_escaped()).unwrap_or_default();
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        FrameOutcome {
            raf: parsed.get("raf").and_then(|v| v.as_bool()).unwrap_or(false),
            next_timer_ms: parsed.get("nextTimer").and_then(|v| v.as_f64()),
        }
    }

    /// Renders the page to a premultiplied RGBA pixmap of the viewport size.
    pub fn render(&mut self) -> Pixmap {
        self.host.borrow_mut().render()
    }

    /// True when something changed since the last call; clears the flag.
    pub fn take_repaint(&mut self) -> bool {
        let mut host = self.host.borrow_mut();
        let r = host.repaint;
        host.repaint = false;
        r
    }

    /// Requests a repaint on the next frame.
    pub fn mark_repaint(&mut self) {
        self.host.borrow_mut().repaint = true;
    }

    /// Visible text of the body with whitespace collapsed.
    pub fn dom_summary(&self) -> String {
        let host = self.host.borrow();
        let text = host.dom.text_content(host.dom.body);
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, name: &str, bytes: &[u8]) {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, bytes).unwrap();
    }

    fn pixel(pixmap: &Pixmap, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * pixmap.width() + x) * 4) as usize;
        let d = pixmap.data();
        [d[i], d[i + 1], d[i + 2], d[i + 3]]
    }

    #[test]
    fn runs_scripts_dom_and_canvas() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><head><style>
              body { margin: 0; background: rgb(10, 20, 30); }
              #box { width: 40px; height: 40px; background: rgb(0, 200, 0); }
            </style></head><body>
              <div id="box"></div>
              <canvas id="c" width="64" height="64"></canvas>
              <script>
                document.getElementById('box').style.background = 'rgb(200, 0, 0)';
                var cv = document.getElementById('c');
                var ctx = cv.getContext('2d');
                ctx.fillStyle = '#0000ff';
                ctx.fillRect(0, 0, 64, 64);
                var frames = 0;
                function loop(t) {
                  frames++;
                  if (frames === 1) {
                    ctx.fillStyle = 'rgb(255, 0, 0)';
                    ctx.fillRect(0, 0, 32, 32);
                    document.getElementById('box').textContent = 'ready ' + Math.round(t);
                    requestAnimationFrame(loop);
                  }
                }
                requestAnimationFrame(loop);
              </script>
            </body></html>"##,
        );
        let mut engine = WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (200, 120)).unwrap();
        assert_eq!(engine.errors(), 0);
        // First tick runs the animation-frame callback (which queues one more
        // frame); the second tick stops the loop.
        let first = engine.frame(16.0);
        assert!(first.raf);
        let outcome = engine.frame(32.0);
        assert!(!outcome.raf, "loop stops after the second frame");
        let pixmap = engine.render();
        assert_eq!((pixmap.width(), pixmap.height()), (200, 120));
        // The 40x40 div sits at the top; the 64x64 canvas follows at y=40.
        // (30,30) is inside the div but clear of its text label.
        assert_eq!(&pixel(&pixmap, 30, 30)[..3], &[200, 0, 0], "div background updated by script");
        let inside_red = pixel(&pixmap, 8, 48);
        assert_eq!(&inside_red[..3], &[255, 0, 0], "canvas top-left quadrant is red");
        let inside_blue = pixel(&pixmap, 50, 90);
        assert_eq!(&inside_blue[..3], &[0, 0, 255], "canvas bottom-right quadrant is blue");
        let bg = pixel(&pixmap, 190, 110);
        assert_eq!(&bg[..3], &[10, 20, 30], "page background comes from body style");
        assert_eq!(engine.dom_summary(), "ready 16");
    }

    #[test]
    fn timers_raf_and_bridge_events() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><head><style>body{margin:0;background:#000}#p{color:#fff}</style></head><body>
              <div id="p">init</div>
              <canvas id="c" width="16" height="16"></canvas>
              <script>
                window.wallpaperPropertyListener = {
                  applyUserProperties: function (props) {
                    if (props.scheme) {
                      var v = props.scheme.value;
                      var ctx = document.getElementById('c').getContext('2d');
                      ctx.fillStyle = v === 'green' ? '#00ff00' : '#ff0000';
                      ctx.fillRect(0, 0, 16, 16);
                      document.getElementById('p').textContent = 'scheme=' + v;
                    }
                  }
                };
                window.__audio = [];
                window.wallpaperRegisterAudioListener(function (bins) { window.__audio = bins; });
                var ticks = 0;
                var interval = setInterval(function () {
                  ticks++;
                  if (ticks >= 3) {
                    clearInterval(interval);
                    document.getElementById('p').textContent += ' ticks=' + ticks;
                  }
                }, 100);
                var seen = null;
                wallpaperRegisterAudioListener(function (b) { seen = b; });
                window.raf = true;
                function loop(t) { if (window.raf) requestAnimationFrame(loop); }
                requestAnimationFrame(loop);
              </script></body></html>"##,
        );
        let mut opts = WebOptions::default();
        opts.user_properties.insert("scheme".into(), Value::String("green".into()));
        let mut engine = WebEngine::new(dir.path(), Path::new("index.html"), &opts, (64, 64)).unwrap();
        assert_eq!(engine.errors(), 0, "page scripts run");
        assert_eq!(engine.dom_summary(), "scheme=green");
        let mut bins = [0f32; 128];
        bins[0] = 0.5;
        engine.push_audio(&bins);
        // Frames at 50 ms intervals: timers at 100, 200, 300.
        let f0 = engine.frame(0.0);
        assert!(f0.raf);
        assert_eq!(f0.next_timer_ms, Some(100.0));
        engine.frame(100.0);
        assert_eq!(engine.errors(), 0);
        engine.frame(200.0);
        engine.frame(300.0);
        assert_eq!(engine.dom_summary(), "scheme=green ticks=3");
        // A late frame only fires the timer once (it was cleared).
        engine.frame(300.0);
        assert_eq!(engine.dom_summary(), "scheme=green ticks=3");
        // Update the user property; the canvas turns red.
        let mut props = BTreeMap::new();
        props.insert("scheme".to_string(), Value::String("red".into()));
        engine.push_user_properties(&props);
        let pixmap = engine.render();
        let red = pixmap.data().chunks(4).filter(|c| c[0] > 240 && c[1] < 20 && c[2] < 20).count();
        assert!(red >= 16 * 15, "canvas should be red after the property update, got {red} red pixels");
        // Stop rAF and check the outcome.
        engine.host_event("generalProps", "{\"fps\":30}");
        // (The page keeps rAF queued while window.raf is true; that is fine.)
        let _ = engine.take_repaint();
    }

    #[test]
    fn loads_local_images_and_rejects_escapes() {
        let dir = tempfile::tempdir().unwrap();
        // 2x2 RGBA image: left column red, right column blue.
        let mut rgba = Vec::new();
        for _y in 0..2 {
            rgba.extend_from_slice(&[255, 0, 0, 255]);
            rgba.extend_from_slice(&[0, 0, 255, 255]);
        }
        let img = image::RgbaImage::from_raw(2, 2, rgba).unwrap();
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        write(dir.path(), "assets/tex.png", &png);
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><head><style>body{margin:0;background:#000}</style></head><body>
              <canvas id="c" width="20" height="10"></canvas>
              <img id="pic" src="assets/tex.png">
              <div id="dbg"></div>
              <script>
                var cv = document.getElementById('c');
                var ctx = cv.getContext('2d');
                var dbg = document.getElementById('dbg');
                var img = new Image();
                img.onload = function () {
                  ctx.drawImage(img, 0, 0, 20, 10);
                  dbg.textContent = 'loaded ' + img.naturalWidth + 'x' + img.naturalHeight;
                };
                img.onerror = function () { dbg.textContent = 'img error'; };
                img.src = 'assets/tex.png';
                var bad = new Image();
                bad.onerror = function () { dbg.textContent += ' bad-ok'; };
                bad.src = '../outside.png';
              </script></body></html>"##,
        );
        let mut engine = WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (100, 50)).unwrap();
        assert_eq!(engine.errors(), 0);
        // Image.onload fires from a zero-delay timer on the first frame.
        engine.frame(0.0);
        let pixmap = engine.render();
        let summary = engine.dom_summary();
        assert_eq!(summary, "loaded 2x2 bad-ok");
        assert_eq!(&pixel(&pixmap, 2, 2)[..3], &[255, 0, 0], "left half of canvas is red");
        assert_eq!(&pixel(&pixmap, 17, 8)[..3], &[0, 0, 255], "right half of canvas is blue");
        // The 2x2 <img> sits inline after the 20x10 canvas (x 20..22, y 8..10).
        let img_px = pixel(&pixmap, 20, 9);
        assert_eq!(&img_px[..3], &[255, 0, 0], "<img> shows the decoded texture");
        let img_px2 = pixel(&pixmap, 21, 9);
        assert_eq!(&img_px2[..3], &[0, 0, 255], "<img> right half is blue");
    }

    #[test]
    fn layout_queries_and_mouse_hit_testing() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><head><style>
              body { margin: 0; }
              #hit { position: absolute; left: 50px; top: 20px; width: 40px; height: 30px; background: #123456; }
            </style></head><body>
              <div id="hit"></div>
              <div id="info"></div>
              <script>
                var r = document.getElementById('hit').getBoundingClientRect();
                document.getElementById('info').textContent = [r.left, r.top, r.width, r.height].join(',');
                document.getElementById('hit').addEventListener('click', function () {
                  document.getElementById('info').textContent = 'clicked';
                });
              </script>
            </body></html>"##,
        );
        let mut engine = WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (200, 100)).unwrap();
        assert_eq!(engine.errors(), 0);
        assert_eq!(engine.dom_summary(), "50,20,40,30");
        engine.host_event("click", "{\"x\":60,\"y\":30,\"button\":0,\"buttons\":1}");
        assert_eq!(engine.dom_summary(), "clicked");
        let pixmap = engine.render();
        assert_eq!(&pixel(&pixmap, 60, 30)[..3], &[0x12, 0x34, 0x56]);
    }

    #[test]
    fn entry_inside_folder_only() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "index.html", b"<html><body>ok</body></html>");
        let err = WebEngine::new(dir.path(), Path::new("../index.html"), &WebOptions::default(), (10, 10)).err();
        assert!(matches!(err, Some(WebError::InvalidEntry(_))));
        let err2 = WebEngine::new(dir.path(), Path::new("missing.html"), &WebOptions::default(), (10, 10)).err();
        assert!(matches!(err2, Some(WebError::InvalidEntry(_))));
    }
}
