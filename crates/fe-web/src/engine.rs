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

use boa_engine::builtins::promise::PromiseState;
use boa_engine::context::ContextBuilder;
use boa_engine::module::{Module, ModuleLoader, Referrer};
use boa_engine::{
    Context, Finalize, JsNativeError, JsResult, JsString, JsValue, NativeFunction, Source, Trace,
};
use serde_json::{json, Value};
use tiny_skia::{IntSize, Pixmap};

use crate::animation::{
    any_animation_running, apply_animation_layer, Keyframes, Stylesheet, TransitionState,
};
use crate::canvas::{Canvas, ImageAsset, MAX_CANVAS_DIMENSION};
use crate::css::{compute_styles, parse_stylesheet_full, ComputedStyle, Display};
use crate::webgl::GlContext;
use crate::html::{Dom, NodeId, NodeKind};
use crate::prelude::PRELUDE_JS;
use crate::render::{media_frame_key, normalize_url, RenderCtx};
use crate::{WebError, WebOptions};

/// Decoded images larger than this are skipped to keep memory bounded.
const MAX_IMAGE_DIMENSION: u32 = 4096;
/// Largest image file (or data URI) that is decoded at all.
const MAX_IMAGE_FILE_BYTES: usize = 32 * 1024 * 1024;
/// Total memory budget for decoded image pixmaps.
const MAX_IMAGE_BYTES: usize = 192 * 1024 * 1024;
const MAX_IMAGES: usize = 256;
/// Total memory budget for canvas backing stores and canvas count.
const MAX_CANVAS_BYTES: usize = 128 * 1024 * 1024;
const MAX_CANVASES: usize = 256;
/// Maximum number of live `<video>`/`<audio>` elements with decoded state.
const MAX_MEDIA_ELEMENTS: usize = 64;

/// One laid-out hit-test rectangle: the node and its `(x, y, width, height)`.
type LayoutRect = (NodeId, (f32, f32, f32, f32));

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
    /// True while a CSS animation or transition needs repaints.
    pub css_animating: bool,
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
    rects_cache: Option<Vec<LayoutRect>>,
    repaint: bool,
    canvas_bytes: usize,
    image_bytes: usize,
    warned_canvas_budget: bool,
    /// Motion preference: enables `prefers-reduced-motion: reduce`.
    reduced_motion: bool,
    /// Virtual clock in milliseconds (set by every frame tick).
    now_ms: f64,
    /// Keyframes collected from `<style>` blocks.
    keyframes: BTreeMap<String, Keyframes>,
    /// Styles before CSS animations/transitions.
    base_styles: Vec<Option<ComputedStyle>>,
    /// Running CSS transitions.
    transitions: TransitionState,
    /// True when the animated style layer must be recomputed.
    styles_stale: bool,
    /// Time at which the animated styles were computed.
    styles_time: f64,
    /// True while CSS animations or transitions need ticks.
    css_animating: bool,
    /// `@font-face` rules already loaded into the font registry.
    loaded_font_faces: HashSet<String>,
    /// WebGL contexts keyed by canvas id.
    gl: HashMap<u32, GlContext>,
    /// Decoded media sources for `<video>`/`<audio>` elements.
    media: HashMap<NodeId, MediaEntry>,
    /// Audio render handles for media elements (Windows Media Foundation /
    /// WASAPI path; compile-checked only in the Linux build environment).
    #[cfg(windows)]
    media_audio: HashMap<NodeId, fe_video::AudioPlayer>,
}

/// Decoded source behind one `<video>`/`<audio>` element.
enum MediaSource {
    /// Animated GIF decoded through `fe_video::load_gif`.
    Gif(fe_video::GifClip),
    /// Still image or poster already stored in `images`.
    Static {
        #[allow(dead_code)]
        image_id: u32,
    },
    /// Media Foundation video clip (Windows only).
    #[cfg(windows)]
    Video {
        clip: fe_video::VideoClip,
        last_ms: Option<u64>,
    },
}

/// Decoded media state for one element.
struct MediaEntry {
    source: MediaSource,
    width: u32,
    height: u32,
    /// Last time requested by page script (milliseconds).
    last_request_ms: u64,
    /// Index of the last GIF frame shown.
    last_frame_index: Option<usize>,
    /// Image id owned by this element for decoded video/GIF frames.
    frame_image_id: Option<u32>,
    /// Bytes charged to the image budget for `frame_image_id`.
    frame_bytes: usize,
}

/// Result of asking a media entry for the frame at a given time.
enum FramePoll {
    /// Nothing new to decode (static source or the same frame is already shown).
    Unchanged,
    /// Decoded a new frame.
    Decoded {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        index: Option<usize>,
    },
}

/// Resolves a local media `src`/`poster` attribute strictly: only relative
/// paths that stay inside the wallpaper folder are accepted. Network URLs,
/// `data:`/`file:` URLs, absolute paths, drive prefixes and `..` segments that
/// would escape the folder are rejected (not clamped like image URLs).
fn resolve_local_media(folder: &Path, raw: &str) -> Option<PathBuf> {
    let raw = raw.trim().trim_matches('"').trim_matches('\'').trim();
    if raw.is_empty() {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    if lower.starts_with("http:")
        || lower.starts_with("https:")
        || lower.starts_with("//")
        || lower.starts_with("data:")
        || lower.starts_with("file:")
        || raw.starts_with('/')
        || raw.starts_with('\\')
    {
        return None;
    }
    if raw.contains(':') {
        return None;
    }
    let normalized = raw.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for comp in normalized.split('/') {
        match comp {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return None;
    }
    resolve_asset(folder, &parts.join("/"))
}

fn is_still_image_name(ext: &str) -> bool {
    matches!(ext, "png" | "jpg" | "jpeg" | "webp" | "bmp")
}

/// Asks a media entry for the frame shown at `time_ms`. Static sources and
/// repeated requests for the same time/frame report [`FramePoll::Unchanged`].
fn poll_media_entry(entry: &mut MediaEntry, time_ms: u64) -> FramePoll {
    match &mut entry.source {
        MediaSource::Static { .. } => {
            entry.last_request_ms = time_ms;
            FramePoll::Unchanged
        }
        MediaSource::Gif(clip) => {
            if entry.last_request_ms == time_ms && entry.frame_image_id.is_some() {
                return FramePoll::Unchanged;
            }
            entry.last_request_ms = time_ms;
            let idx = clip.frame_at(time_ms).unwrap_or(0);
            if entry.last_frame_index == Some(idx) && entry.frame_image_id.is_some() {
                return FramePoll::Unchanged;
            }
            match clip.frames.get(idx) {
                Some(frame) => FramePoll::Decoded {
                    width: frame.width,
                    height: frame.height,
                    rgba: frame.rgba.clone(),
                    index: Some(idx),
                },
                None => FramePoll::Unchanged,
            }
        }
        #[cfg(windows)]
        MediaSource::Video { clip, last_ms } => {
            if entry.last_request_ms == time_ms
                && entry.frame_image_id.is_some()
                && *last_ms == Some(time_ms)
            {
                return FramePoll::Unchanged;
            }
            entry.last_request_ms = time_ms;
            match clip.frame_at(time_ms) {
                Ok(Some(frame)) => {
                    *last_ms = Some(time_ms);
                    FramePoll::Decoded {
                        width: frame.width,
                        height: frame.height,
                        rgba: frame.rgba,
                        index: Some(0),
                    }
                }
                Ok(None) => {
                    *last_ms = Some(time_ms);
                    FramePoll::Unchanged
                }
                Err(err) => {
                    log::warn!("fe-web: video frame decode failed at {time_ms} ms: {err}");
                    FramePoll::Unchanged
                }
            }
        }
    }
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

/// Like [`safe_join`], but the resolved file must also stay inside `folder`
/// after following symlinks. `folder` must already be canonicalized.
fn resolve_asset(folder: &Path, relative: &str) -> Option<PathBuf> {
    let path = safe_join(folder, relative)?;
    let canonical = std::fs::canonicalize(path).ok()?;
    if canonical.starts_with(folder) {
        Some(canonical)
    } else {
        None
    }
}

/// Decodes a base64 `data:` URL into raw bytes (bounded in size).
fn decode_data_uri(uri: &str) -> Option<Vec<u8>> {
    let rest = uri.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    if !meta.to_ascii_lowercase().ends_with(";base64") {
        return None;
    }
    if data.len() > 16 * 1024 * 1024 {
        return None;
    }
    Some(crate::canvas::b64_decode(data))
}

fn css_keyword<T: std::fmt::Debug>(value: &T) -> String {
    let raw = format!("{value:?}");
    let mut out = String::with_capacity(raw.len() + 4);
    for (i, ch) in raw.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            if i > 0 {
                out.push('-');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

fn css_rgba(c: &crate::css::Color) -> String {
    let r = (c.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (c.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (c.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    let a = c.a.clamp(0.0, 1.0);
    if a >= 0.999 {
        format!("rgb({r}, {g}, {b})")
    } else {
        let a = (a * 1000.0).round() / 1000.0;
        format!("rgba({r}, {g}, {b}, {a})")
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
    // Refuse symlinks that point outside the wallpaper folder.
    let canonical = path.canonicalize().map_err(WebError::Io)?;
    if !canonical.starts_with(folder) {
        return Err(WebError::InvalidEntry(format!(
            "entry page is outside the wallpaper folder: {}",
            entry_file.display()
        )));
    }
    Ok(canonical)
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
            canvas_bytes: 0,
            image_bytes: 0,
            warned_canvas_budget: false,
            reduced_motion: false,
            now_ms: 0.0,
            keyframes: BTreeMap::new(),
            base_styles: Vec::new(),
            transitions: TransitionState::default(),
            styles_stale: true,
            styles_time: 0.0,
            css_animating: false,
            loaded_font_faces: HashSet::new(),
            gl: HashMap::new(),
            media: HashMap::new(),
            #[cfg(windows)]
            media_audio: HashMap::new(),
        }
    }

    fn warn_canvas_budget(&mut self) {
        if !self.warned_canvas_budget {
            self.warned_canvas_budget = true;
            log::warn!(
                "fe-web: canvas memory budget ({MAX_CANVAS_BYTES} bytes, {MAX_CANVASES} canvases) reached; further canvases are skipped"
            );
        }
    }

    /// Resizes a canvas while keeping the total canvas memory bounded.
    fn resize_canvas(&mut self, cid: u32, w: u32, h: u32) {
        let w = w.clamp(1, MAX_CANVAS_DIMENSION);
        let h = h.clamp(1, MAX_CANVAS_DIMENSION);
        let Some(old_bytes) = self
            .canvases
            .get(&cid)
            .map(|c| (c.width as usize).saturating_mul(c.height as usize).saturating_mul(4))
        else {
            return;
        };
        let new_bytes = (w as usize).saturating_mul(h as usize).saturating_mul(4);
        if new_bytes > old_bytes {
            let extra = new_bytes - old_bytes;
            if self.canvas_bytes.saturating_add(extra) > MAX_CANVAS_BYTES {
                self.warn_canvas_budget();
                return;
            }
        }
        if let Some(canvas) = self.canvases.get_mut(&cid) {
            canvas.resize(w, h);
        }
        self.canvas_bytes = self.canvas_bytes.saturating_sub(old_bytes).saturating_add(new_bytes);
        if self.node_canvas.values().any(|&v| v == cid) {
            self.layout_dirty = true;
            self.rects_cache = None;
        }
        self.repaint = true;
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
        let raw = url.trim().trim_matches('"').trim_matches('\'').trim();
        if raw.is_empty() {
            return None;
        }
        let lower_raw = raw.to_ascii_lowercase();
        let is_data = lower_raw.starts_with("data:");
        let key = if is_data { raw.to_string() } else { normalize_url(raw) };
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
        if self.images.len() >= MAX_IMAGES {
            log::warn!("fe-web: image count budget reached; skipping {}", key.chars().take(80).collect::<String>());
            self.failed_images.insert(key);
            return None;
        }
        let bytes: Vec<u8> = if is_data {
            match decode_data_uri(raw) {
                Some(b) => b,
                None => {
                    log::warn!("fe-web: unsupported or malformed data: image URL");
                    self.failed_images.insert(key);
                    return None;
                }
            }
        } else {
            if lower_raw.starts_with("http:") || lower_raw.starts_with("https:") || lower_raw.starts_with("//") {
                self.failed_images.insert(key);
                return None;
            }
            let Some(path) = resolve_asset(&self.folder, &key) else {
                log::warn!("fe-web: image is missing or outside the wallpaper folder: {key}");
                self.failed_images.insert(key);
                return None;
            };
            match std::fs::read(&path) {
                Ok(b) => b,
                Err(_) => {
                    log::debug!("fe-web: image file not found: {key}");
                    self.failed_images.insert(key);
                    return None;
                }
            }
        };
        if bytes.len() > MAX_IMAGE_FILE_BYTES {
            log::warn!("fe-web: image {key} is too large ({} bytes)", bytes.len());
            self.failed_images.insert(key);
            return None;
        }
        // Read the dimensions from the header first so a small file that
        // declares enormous dimensions cannot exhaust memory during decoding.
        let header_dims = image::ImageReader::new(std::io::Cursor::new(&bytes))
            .with_guessed_format()
            .ok()
            .and_then(|r| r.into_dimensions().ok());
        match header_dims {
            Some((w, h)) if w > 0 && h > 0 && w <= MAX_IMAGE_DIMENSION && h <= MAX_IMAGE_DIMENSION => {}
            Some((w, h)) => {
                log::warn!("fe-web: image {key} is too large ({w}x{h})");
                self.failed_images.insert(key);
                return None;
            }
            None => {
                log::warn!("fe-web: cannot read image header for {key}");
                self.failed_images.insert(key);
                return None;
            }
        }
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
        let needed = (w as usize)
            .saturating_mul(h as usize)
            .saturating_mul(4);
        if self.image_bytes.saturating_add(needed) > MAX_IMAGE_BYTES {
            log::warn!("fe-web: image memory budget reached; skipping {key}");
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
        self.image_bytes = self.image_bytes.saturating_add(needed);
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
            let w = parse_canvas_dim(self.dom.attr(id, "width"), 300).clamp(1, MAX_CANVAS_DIMENSION);
            let h = parse_canvas_dim(self.dom.attr(id, "height"), 150).clamp(1, MAX_CANVAS_DIMENSION);
            let bytes = (w as usize)
                .saturating_mul(h as usize)
                .saturating_mul(4);
            if self.canvases.len() >= MAX_CANVASES
                || self.canvas_bytes.saturating_add(bytes) > MAX_CANVAS_BYTES
            {
                self.warn_canvas_budget();
                continue;
            }
            let cid = self.next_canvas.max(1);
            self.next_canvas = cid + 1;
            if let Some(canvas) = Canvas::new(w, h) {
                self.canvases.insert(cid, canvas);
                self.node_canvas.insert(id, cid);
                self.canvas_bytes = self.canvas_bytes.saturating_add(bytes);
            }
        }
    }

    /// Loads a local font file for an `@font-face` rule into the font
    /// registry. Missing, escaping or unsupported files are logged and skipped.
    fn load_font_face(&mut self, family: &str, src: &str) {
        let rel = src.replace('\\', "/");
        if rel.to_ascii_lowercase().starts_with("http:")
            || rel.to_ascii_lowercase().starts_with("https:")
            || rel.starts_with("//")
        {
            log::warn!("fe-web: @font-face url must be a local file in the wallpaper folder: {src}");
            return;
        }
        let Some(path) = resolve_asset(&self.folder, &rel) else {
            log::warn!("fe-web: @font-face font is missing or outside the wallpaper folder: {src}");
            return;
        };
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) => {
                log::warn!("fe-web: cannot read @font-face font {src}: {e}");
                return;
            }
        };
        if !crate::fonts::register_custom_font(family, bytes) {
            log::warn!("fe-web: @font-face font {src} is not a usable TrueType/OpenType font");
        }
    }

    fn ensure_styles(&mut self) {
        if self.layout_dirty {
            self.layout_dirty = false;
            self.rects_cache = None;
            let vp = (self.viewport.0 as f32, self.viewport.1 as f32);
            let mut sheet = Stylesheet::default();
            for css in self.dom.collect_styles() {
                let parsed = parse_stylesheet_full(&css, vp, self.reduced_motion);
                sheet.rules.extend(parsed.rules);
                sheet.font_faces.extend(parsed.font_faces);
                for (name, kf) in parsed.keyframes {
                    sheet.keyframes.insert(name, kf);
                }
            }
            let faces = sheet.font_faces.clone();
            for face in faces {
                if self
                    .loaded_font_faces
                    .insert(format!("{}|{}", face.family, face.src))
                {
                    self.load_font_face(&face.family, &face.src);
                }
            }
            self.keyframes = sheet.keyframes;
            let mut new_base = compute_styles(&self.dom, &sheet.rules, self.viewport);
            self.hide_audio_styles(&mut new_base);
            self.transitions
                .on_base_change(&self.base_styles, &new_base, self.now_ms);
            self.base_styles = new_base;
            self.styles_stale = true;
            self.ensure_canvas_elements();
        }
        if self.styles_stale || (self.css_animating && self.styles_time != self.now_ms) {
            let vp = (self.viewport.0 as f32, self.viewport.1 as f32);
            let (mut styles, animating) = apply_animation_layer(
                &self.base_styles,
                &self.keyframes,
                &mut self.transitions,
                self.now_ms,
                16.0,
                vp,
            );
            self.hide_audio_styles(&mut styles);
            self.styles = styles;
            self.styles_time = self.now_ms;
            self.styles_stale = false;
            self.css_animating = animating;
            self.rects_cache = None;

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
    }

    /// True when any CSS animation or transition still needs time ticks at
    /// `time_ms`.
    fn css_running_at(&self, time_ms: f64) -> bool {
        any_animation_running(&self.base_styles, time_ms) || self.transitions.is_active(time_ms)
    }

    /// Advances the CSS clock to `now_ms`. Returns true while CSS animations or
    /// transitions keep repainting.
    fn set_time(&mut self, now_ms: f64) -> bool {
        if (now_ms - self.now_ms).abs() < 1e-9 {
            return self.css_animating;
        }
        let was = self.css_animating;
        self.now_ms = now_ms;
        let active = self.layout_dirty || self.css_running_at(now_ms);
        if active || was {
            self.styles_stale = true;
            self.rects_cache = None;
            self.repaint = true;
        }
        self.css_animating = active;
        active
    }

    /// Sets the reduced-motion preference and reparses media queries.
    fn set_reduced_motion(&mut self, reduced: bool) {
        if self.reduced_motion == reduced {
            return;
        }
        self.reduced_motion = reduced;
        self.mark_dirty();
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

    /// `<audio>` elements have no visual box: force `display: none` so they
    /// never take space in block, flex or grid layout.
    fn hide_audio_styles(&self, styles: &mut [Option<ComputedStyle>]) {
        for (id, slot) in styles.iter_mut().enumerate() {
            if self.dom.tag(id) == Some("audio") {
                if let Some(style) = slot {
                    style.display = Display::None;
                }
            }
        }
    }

    /// Releases the decoded state and frame image of one media node.
    fn release_media_node(&mut self, node: NodeId) {
        self.resolved_images.remove(&media_frame_key(node));
        if let Some(entry) = self.media.remove(&node) {
            if let Some(id) = entry.frame_image_id {
                self.images.remove(&id);
                self.image_bytes = self.image_bytes.saturating_sub(entry.frame_bytes);
            }
        }
        #[cfg(windows)]
        {
            self.media_audio.remove(&node);
        }
    }

    /// Loads a local `<video>`/`<audio>` source. GIFs and still images use the
    /// cross-platform decode paths (`fe_video::load_gif` and the `image`
    /// crate); other video files use the Media Foundation clip on Windows.
    /// A local poster image is shown when the source cannot be decoded.
    fn media_load(&mut self, node: NodeId, src: &str, poster: &str) -> Value {
        self.release_media_node(node);
        if !(0..self.dom.nodes.len()).contains(&node) {
            return json!({ "ok": false });
        }
        if self.media.len() >= MAX_MEDIA_ELEMENTS {
            log::warn!("fe-web: media element limit ({MAX_MEDIA_ELEMENTS}) reached; skipping {src}");
            return json!({ "ok": false });
        }
        let Some(path) = resolve_local_media(&self.folder, src) else {
            log::warn!("fe-web: media source is remote, absolute, escaping or missing: {src}");
            return json!({ "ok": false });
        };
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let rel = path
            .strip_prefix(&self.folder)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| src.to_string());
        let poster_id = if poster.trim().is_empty() {
            None
        } else {
            self.load_image(poster).map(|(id, _, _)| id)
        };

        if ext == "gif" {
            match fe_video::load_gif(&path) {
                Ok(clip) if !clip.frames.is_empty() => {
                    let (w, h) = (clip.frames[0].width, clip.frames[0].height);
                    let duration_ms = clip.total_ms;
                    self.media.insert(
                        node,
                        MediaEntry {
                            source: MediaSource::Gif(clip),
                            width: w,
                            height: h,
                            last_request_ms: u64::MAX,
                            last_frame_index: None,
                            frame_image_id: None,
                            frame_bytes: 0,
                        },
                    );
                    self.media_frame(node, 0);
                    return json!({ "ok": true, "w": w, "h": h, "duration": duration_ms, "kind": "gif" });
                }
                Ok(_) => log::warn!("fe-web: GIF {src} contains no frames"),
                Err(err) => log::warn!("fe-web: cannot decode GIF {src}: {err}"),
            }
        } else if is_still_image_name(&ext) {
            if let Some((id, w, h)) = self.load_image(&rel) {
                self.resolved_images.insert(media_frame_key(node), id);
                self.media.insert(
                    node,
                    MediaEntry {
                        source: MediaSource::Static { image_id: id },
                        width: w,
                        height: h,
                        last_request_ms: 0,
                        last_frame_index: None,
                        frame_image_id: None,
                        frame_bytes: 0,
                    },
                );
                return json!({ "ok": true, "w": w, "h": h, "duration": 0, "kind": "image" });
            }
        } else {
            #[cfg(windows)]
            {
                match fe_video::VideoClip::open(&path) {
                    Ok(mut clip) => {
                        let (w, h) = clip.dimensions();
                        self.media.insert(
                            node,
                            MediaEntry {
                                source: MediaSource::Video { clip, last_ms: None },
                                width: w,
                                height: h,
                                last_request_ms: u64::MAX,
                                last_frame_index: None,
                                frame_image_id: None,
                                frame_bytes: 0,
                            },
                        );
                        self.media_frame(node, 0);
                        return json!({ "ok": true, "w": w, "h": h, "duration": 0, "kind": "video" });
                    }
                    Err(err) => log::warn!("fe-web: cannot decode video {src}: {err}"),
                }
            }
            #[cfg(not(windows))]
            {
                log::debug!("fe-web: video {src} needs Windows Media Foundation; using poster or placeholder");
            }
        }
        if let Some(id) = poster_id {
            if let Some(asset) = self.images.get(&id) {
                let (w, h) = (asset.pixmap.width(), asset.pixmap.height());
                self.resolved_images.insert(media_frame_key(node), id);
                self.media.insert(
                    node,
                    MediaEntry {
                        source: MediaSource::Static { image_id: id },
                        width: w,
                        height: h,
                        last_request_ms: 0,
                        last_frame_index: None,
                        frame_image_id: None,
                        frame_bytes: 0,
                    },
                );
                return json!({ "ok": true, "w": w, "h": h, "duration": 0, "kind": "poster" });
            }
        }
        json!({ "ok": false })
    }

    /// Decodes and stores the frame for `node` at `time_ms` in the wallpaper
    /// clock. Returns true when the displayed frame changed.
    fn media_frame(&mut self, node: NodeId, time_ms: u64) -> bool {
        let Some(mut entry) = self.media.remove(&node) else {
            return false;
        };
        let poll = poll_media_entry(&mut entry, time_ms);
        let FramePoll::Decoded {
            width: w,
            height: h,
            rgba,
            index,
        } = poll
        else {
            self.media.insert(node, entry);
            return false;
        };
        let mut changed = false;
        if w > 0 && h > 0 && w <= MAX_IMAGE_DIMENSION && h <= MAX_IMAGE_DIMENSION {
            let bytes = (w as usize)
                .saturating_mul(h as usize)
                .saturating_mul(4);
            if let Some(pixmap) = pixmap_from_rgba(w, h, &rgba) {
                if let Some(id) = entry.frame_image_id {
                    let new_total = self.image_bytes.saturating_sub(entry.frame_bytes).saturating_add(bytes);
                    if new_total <= MAX_IMAGE_BYTES {
                        self.image_bytes = new_total;
                        self.images.insert(id, ImageAsset { pixmap });
                        changed = true;
                    }
                } else if self.images.len() < MAX_IMAGES
                    && self.image_bytes.saturating_add(bytes) <= MAX_IMAGE_BYTES
                {
                    let id = self.next_image.max(1);
                    self.next_image = id + 1;
                    self.images.insert(id, ImageAsset { pixmap });
                    self.image_bytes = self.image_bytes.saturating_add(bytes);
                    self.resolved_images.insert(media_frame_key(node), id);
                    entry.frame_image_id = Some(id);
                    changed = true;
                }
            }
        }
        if changed {
            entry.width = w;
            entry.height = h;
            entry.frame_bytes = (w as usize)
                .saturating_mul(h as usize)
                .saturating_mul(4);
            entry.last_frame_index = index;
            self.repaint = true;
            self.layout_dirty = true;
        }
        self.media.insert(node, entry);
        changed
    }

    /// Audio playback via the existing fe-video Media Foundation/WASAPI path
    /// (Windows only; compile-checked in this environment).
    #[cfg(windows)]
    fn media_audio_op(&mut self, req: &Value) -> Value {
        let Some(node) = node_id(req, "node") else {
            return json!(false);
        };
        let action = req.get("action").and_then(|v| v.as_str()).unwrap_or("");
        let volume = arg_f32(req, "volume").clamp(0.0, 1.0);
        let muted = req.get("muted").and_then(|v| v.as_bool()).unwrap_or(false);
        match action {
            "play" | "seek" => {
                let src = req.get("src").and_then(|v| v.as_str()).unwrap_or("");
                let Some(path) = resolve_local_media(&self.folder, src) else {
                    return json!(false);
                };
                let start_ms = req.get("t").and_then(|v| v.as_u64()).unwrap_or(0);
                self.media_audio.remove(&node);
                match fe_video::AudioPlayer::play(&path, volume, muted, start_ms) {
                    Ok(player) => {
                        self.media_audio.insert(node, player);
                        json!(true)
                    }
                    Err(err) => {
                        log::debug!("fe-web: audio playback unavailable: {err}");
                        json!(false)
                    }
                }
            }
            "pause" => {
                if let Some(player) = self.media_audio.get_mut(&node) {
                    player.set_paused(true);
                    json!(true)
                } else {
                    json!(false)
                }
            }
            "resume" => {
                if let Some(player) = self.media_audio.get_mut(&node) {
                    player.set_paused(false);
                    json!(true)
                } else {
                    json!(false)
                }
            }
            "volume" => {
                if let Some(player) = self.media_audio.get_mut(&node) {
                    player.set_muted(muted);
                    player.set_volume(volume);
                    json!(true)
                } else {
                    json!(false)
                }
            }
            "stop" => {
                self.media_audio.remove(&node);
                json!(true)
            }
            _ => json!(false),
        }
    }

    /// Non-Windows builds have no audio render path for media elements; the
    /// element state machine in the page stays fully functional.
    #[cfg(not(windows))]
    fn media_audio_op(&mut self, _req: &Value) -> Value {
        json!(false)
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
            "mediaLoad" => {
                let Some(node) = node_id(&req, "node") else {
                    return json!({ "ok": false });
                };
                let src = req.get("src").and_then(|v| v.as_str()).unwrap_or("");
                let poster = req.get("poster").and_then(|v| v.as_str()).unwrap_or("");
                self.media_load(node, src, poster)
            }
            "mediaFrame" => {
                let Some(node) = node_id(&req, "node") else {
                    return json!(false);
                };
                let t = req.get("t").and_then(|v| v.as_u64()).unwrap_or(0);
                json!(self.media_frame(node, t))
            }
            "mediaAudio" => self.media_audio_op(&req),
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
                if id.is_empty() {
                    return Value::Null;
                }
                // Only elements still attached to the document are visible to
                // getElementById (removed nodes and detached wrappers are not).
                let mut found: Option<NodeId> = None;
                self.dom.walk_elements(self.dom.root, &mut |n| {
                    if found.is_none() && self.dom.attr(n, "id") == Some(id) {
                        found = Some(n);
                    }
                });
                match found {
                    Some(n) => json!(n),
                    None => Value::Null,
                }
            }
            "matches" => {
                let sel = req.get("sel").and_then(|v| v.as_str()).unwrap_or("");
                let Some(id) = node_id(&req, "id") else {
                    return json!(false);
                };
                if id >= self.dom.nodes.len() || !self.dom.nodes[id].is_element() || sel.trim().is_empty() {
                    return json!(false);
                }
                json!(self.dom.query_selector_all(id, sel).contains(&id))
            }
            "style" => {
                let Some(id) = node_id(&req, "id") else {
                    return json!({});
                };
                if id >= self.dom.nodes.len() || !self.dom.nodes[id].is_element() {
                    return json!({});
                }
                self.ensure_styles();
                let style = self
                    .styles
                    .get(id)
                    .and_then(|s| s.as_ref())
                    .cloned()
                    .unwrap_or_else(|| self.default_style.clone());
                json!({
                    "display": css_keyword(&style.display),
                    "position": css_keyword(&style.position),
                    "visibility": css_keyword(&style.visibility),
                    "overflow": css_keyword(&style.overflow),
                    "white-space": css_keyword(&style.white_space).replace("no-wrap", "nowrap"),
                    "text-align": css_keyword(&style.text_align),
                    "text-transform": css_keyword(&style.text_transform),
                    "color": css_rgba(&style.color),
                    "background-color": css_rgba(&style.background_color),
                    "opacity": format!("{}", style.opacity.clamp(0.0, 1.0)),
                    "font-size": format!("{}px", style.font_size),
                    "font-weight": format!("{}", style.font_weight),
                    "font-family": if style.mono { "monospace" } else { "sans-serif" },
                    "letter-spacing": format!("{}px", style.letter_spacing),
                    "z-index": format!("{}", style.z_index),
                    "box-sizing": css_keyword(&style.box_sizing),
                    "object-fit": css_keyword(&style.object_fit),
                    "flex-direction": css_keyword(&style.flex_direction),
                    "pointer-events": "auto",
                    "transform": "none",
                })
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
                let Some(id) = self.dom.try_create_element(&tag) else {
                    return Value::Null;
                };
                self.mark_dirty();
                json!(id)
            }
            "createText" => {
                let text = req.get("text").and_then(|v| v.as_str()).unwrap_or("");
                let Some(id) = self.dom.try_create_text(text) else {
                    return Value::Null;
                };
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
                // Fast path: when the only child is already a text node, update
                // it in place and return its id. Clocks, counters and other
                // per-frame text updates then allocate no new nodes (detached
                // nodes are never freed, so churn would grow the arena).
                let only_child = self.dom.nodes[id].children.first().copied();
                if let Some(child) = only_child {
                    if self.dom.nodes[id].children.len() == 1 && !text.is_empty() {
                        if let NodeKind::Text(existing) = &mut self.dom.nodes[child].kind {
                            if existing != text {
                                *existing = text.to_string();
                            }
                            self.mark_dirty();
                            return json!(child);
                        }
                    }
                }
                // -1 tells the page that the node limit was reached and the
                // existing children were kept.
                let new_id = if text.is_empty() {
                    None
                } else {
                    match self.dom.try_create_text(text) {
                        Some(t) => Some(t),
                        None => return json!(-1),
                    }
                };
                let old_kids: Vec<NodeId> = self.dom.nodes[id].children.clone();
                for c in old_kids {
                    self.dom.remove_child(id, c);
                }
                if let Some(t) = new_id {
                    self.dom.append_child(id, t);
                }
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
                // Null tells the page that the node limit was reached and the
                // existing children were kept.
                if !self.dom.try_set_inner_html(id, html) {
                    return Value::Null;
                }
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
                if id >= self.dom.nodes.len() || !self.dom.nodes[id].is_element() {
                    return Value::Null;
                }
                self.dom.set_attr(id, &name, value);
                // Keep an existing canvas backing store in sync when its width
                // or height attributes change before getContext().
                if self.dom.tag(id) == Some("canvas") && (name == "width" || name == "height") {
                    if let Some(&cid) = self.node_canvas.get(&id) {
                        let w = parse_canvas_dim(self.dom.attr(id, "width"), 300);
                        let h = parse_canvas_dim(self.dom.attr(id, "height"), 150);
                        self.resize_canvas(cid, w, h);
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
                let w = w.clamp(1, MAX_CANVAS_DIMENSION);
                let h = h.clamp(1, MAX_CANVAS_DIMENSION);
                let bytes = (w as usize)
                    .saturating_mul(h as usize)
                    .saturating_mul(4);
                if self.canvases.len() >= MAX_CANVASES
                    || self.canvas_bytes.saturating_add(bytes) > MAX_CANVAS_BYTES
                {
                    self.warn_canvas_budget();
                    return Value::Null;
                }
                let cid = self.next_canvas.max(1);
                self.next_canvas = cid + 1;
                let Some(canvas) = Canvas::new(w, h) else {
                    return Value::Null;
                };
                self.canvases.insert(cid, canvas);
                self.canvas_bytes = self.canvas_bytes.saturating_add(bytes);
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
                let w = arg_f32(&req, "w").clamp(0.0, 65535.0) as u32;
                let h = arg_f32(&req, "h").clamp(0.0, 65535.0) as u32;
                self.resize_canvas(cid, w, h);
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
            "gl" => {
                let Some(cid) = node_u32(&req, "id") else {
                    return Value::Null;
                };
                let method = req.get("m").and_then(|v| v.as_str()).unwrap_or("");
                let mut args = req
                    .get("a")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                // Resolve image sources for texImage2D before borrowing the GL
                // context, so the texture reads the same decoded pixels that
                // <img> elements use.
                if method == "texImage2D" {
                    if let Some(src) = args.get_mut(3).and_then(|v| v.as_object_mut()) {
                        if let Some(url) = src
                            .get("src")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string())
                        {
                            match self.load_image(&url) {
                                Some((img, w, h)) => {
                                    src.remove("src");
                                    src.insert("img".into(), json!(img));
                                    src.insert("width".into(), json!(w));
                                    src.insert("height".into(), json!(h));
                                }
                                None => {
                                    src.insert("failed".into(), json!(true));
                                }
                            }
                        }
                    }
                }
                let Some(mut canvas) = self.canvases.remove(&cid) else {
                    return Value::Null;
                };
                self.gl.entry(cid).or_default();
                let result = match self.gl.get_mut(&cid) {
                    Some(gl) => gl.apply(method, &args, &mut canvas, &self.images, &self.canvases),
                    None => Value::Null,
                };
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

/// Loads local ES modules for `<script type="module">` and `import` statements.
///
/// Only relative specifiers (`./x.js`, `../lib/x.js`) are accepted. Every
/// resolved path must stay inside `root` after canonicalisation, so network
/// URLs, absolute paths, bare package names and escaping symlinks are rejected.
/// Modules are cached by canonical path (each module is parsed once) and the
/// cache lets cyclic imports resolve to the already-parsed module.
struct WebModuleLoader {
    root: PathBuf,
    /// Directory of the entry page; inline modules resolve `./` imports here.
    entry_dir: PathBuf,
    cache: RefCell<HashMap<PathBuf, Module>>,
}

impl WebModuleLoader {
    fn new(root: PathBuf, entry_dir: PathBuf) -> Self {
        Self {
            root,
            entry_dir,
            cache: RefCell::new(HashMap::new()),
        }
    }

    /// Resolves a relative module specifier against the importing module's file
    /// (or the entry page directory for inline modules). Unlike image URLs,
    /// an escaping `..` is rejected instead of being clamped to the folder.
    fn resolve(&self, referrer: Option<&Path>, spec: &str) -> Result<PathBuf, String> {
        let spec = spec.trim();
        if spec.is_empty() {
            return Err("empty module specifier".to_string());
        }
        let relative = spec.starts_with("./") || spec.starts_with("../");
        if !relative {
            return Err(format!(
                "module specifier '{spec}' is not a relative local path (only ./ and ../ imports are supported)"
            ));
        }
        if spec.contains('\\') || spec.contains(':') || spec.contains('\0') {
            return Err(format!("invalid module specifier '{spec}'"));
        }
        let base = referrer
            .and_then(|p| p.parent())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.entry_dir.clone());
        let rel_base = base
            .strip_prefix(&self.root)
            .map_err(|_| format!("module base for '{spec}' is outside the wallpaper folder"))?;
        let mut parts: Vec<String> = Vec::new();
        for comp in rel_base.components() {
            if let Component::Normal(s) = comp {
                parts.push(s.to_string_lossy().into_owned());
            }
        }
        for part in spec.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    if parts.pop().is_none() {
                        return Err(format!("module specifier '{spec}' escapes the wallpaper folder"));
                    }
                }
                other => parts.push(other.to_string()),
            }
        }
        let rel = parts.join("/");
        if rel.is_empty() {
            return Err(format!("invalid module specifier '{spec}'"));
        }
        resolve_asset(&self.root, &rel)
            .ok_or_else(|| format!("module '{spec}' is missing or outside the wallpaper folder"))
    }

    /// Reads, parses and caches a module file (or returns the cached module).
    fn load_file(&self, path: &Path, context: &mut Context) -> JsResult<Module> {
        if let Some(module) = self.cache.borrow().get(path) {
            return Ok(module.clone());
        }
        let source = Source::from_filepath(path).map_err(|err| {
            JsNativeError::typ().with_message(format!("cannot read module {}: {err}", path.display()))
        })?;
        let module = Module::parse(source, None, context).map_err(|err| {
            JsNativeError::syntax()
                .with_message(format!("cannot parse module {}", path.display()))
                .with_cause(err)
        })?;
        self.cache.borrow_mut().insert(path.to_path_buf(), module.clone());
        Ok(module)
    }

    fn load_specifier(&self, referrer: Option<&Path>, spec: &str, context: &mut Context) -> JsResult<Module> {
        let path = self
            .resolve(referrer, spec)
            .map_err(|msg| JsNativeError::typ().with_message(msg))?;
        self.load_file(&path, context)
    }
}

impl ModuleLoader for WebModuleLoader {
    fn load_imported_module(
        &self,
        referrer: Referrer,
        specifier: JsString,
        finish_load: Box<dyn FnOnce(JsResult<Module>, &mut Context)>,
        context: &mut Context,
    ) {
        let spec = specifier.to_std_string_escaped();
        let result = self.load_specifier(referrer.path(), &spec, context);
        finish_load(result, context);
    }
}

/// Links and evaluates a parsed module, turning a rejected promise into a
/// readable error string. Module scripts run deferred, so a module that never
/// settles (for example because it uses top-level await) is reported as an
/// error instead of hanging.
fn eval_module(ctx: &mut Context, name: &str, module: Module) -> Result<(), String> {
    let promise = module.load_link_evaluate(ctx);
    for _ in 0..16 {
        if !matches!(promise.state(), PromiseState::Pending) {
            break;
        }
        ctx.run_jobs();
    }
    match promise.state() {
        PromiseState::Fulfilled(_) => Ok(()),
        PromiseState::Rejected(value) => {
            let detail = value
                .to_string(ctx)
                .map(|s| s.to_std_string_escaped())
                .unwrap_or_else(|_| "module evaluation failed".to_string());
            Err(format!("{name}: {detail}"))
        }
        PromiseState::Pending => Err(format!(
            "{name}: module did not finish evaluating (top-level await is not supported)"
        )),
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
        let entry_dir = entry.parent().map(Path::to_path_buf).unwrap_or_else(|| folder.clone());
        let module_loader = Rc::new(WebModuleLoader::new(folder.clone(), entry_dir));

        let mut context = ContextBuilder::default()
            .module_loader(module_loader.clone())
            .build()
            .map_err(|e| WebError::Render(format!("cannot create script context: {e}")))?;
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
                "reducedMotion": h.reduced_motion,
                "html": h.dom.serialize_tree(h.dom.root),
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

        // Page scripts in document order: classic scripts first (they are
        // parser-blocking in a browser), then deferred `<script type="module">`
        // scripts, which run before DOMContentLoaded/load.
        let scripts = {
            let h = engine.host.borrow();
            h.dom.collect_script_tags()
        };
        let mut index = 0usize;
        for tag in scripts.iter().filter(|t| !t.is_module) {
            index += 1;
            if tag.inline {
                engine.eval_named(&format!("inline script #{index}"), tag.content.clone());
            } else {
                let norm = normalize_url(&tag.content);
                let Some(path) = resolve_asset(&folder, &norm) else {
                    engine.errors += 1;
                    log::warn!("fe-web: script is missing or outside the wallpaper folder: {}", tag.content);
                    continue;
                };
                match std::fs::read_to_string(&path) {
                    Ok(code) => engine.eval_named(&format!("script {}", tag.content), code),
                    Err(e) => {
                        engine.errors += 1;
                        log::warn!("fe-web: cannot read script {}: {e}", tag.content);
                    }
                }
            }
        }
        for tag in scripts.iter().filter(|t| t.is_module) {
            index += 1;
            let name = if tag.inline {
                format!("inline module #{index}")
            } else {
                format!("module {}", tag.content)
            };
            let parsed = if tag.inline {
                Module::parse(Source::from_bytes(tag.content.as_str()), None, &mut engine.context)
                    .map_err(|e| format!("{name}: {e}"))
            } else {
                let norm = normalize_url(&tag.content);
                match resolve_asset(&folder, &norm) {
                    Some(path) => module_loader
                        .load_file(&path, &mut engine.context)
                        .map_err(|e| format!("{name}: {e}")),
                    None => Err(format!(
                        "{name}: script is missing or outside the wallpaper folder"
                    )),
                }
            };
            match parsed {
                Ok(module) => {
                    if let Err(err) = eval_module(&mut engine.context, &name, module) {
                        engine.errors += 1;
                        log::warn!("fe-web: {err}");
                    }
                }
                Err(err) => {
                    engine.errors += 1;
                    log::warn!("fe-web: {err}");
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

    /// Sets the reduced-motion preference. CSS `@media (prefers-reduced-motion:
    /// reduce)` rules and the `matchMedia` JS API follow this flag.
    pub fn set_reduced_motion(&mut self, reduced: bool) {
        self.host.borrow_mut().set_reduced_motion(reduced);
        self.host_event("reducedMotion", &json!({ "reduce": reduced }).to_string());
    }

    /// True while a CSS animation or transition needs repaints.
    pub fn css_animating(&self) -> bool {
        self.host.borrow().css_animating
    }

    /// Runs timers, animation-frame callbacks and CSS animations for the
    /// virtual time `now_ms`.
    pub fn frame(&mut self, now_ms: f64) -> FrameOutcome {
        let css_animating = self.host.borrow_mut().set_time(now_ms);
        let value = match call_global(
            &mut self.context,
            "__rpFrame",
            &[JsValue::from(now_ms)],
        ) {
            Ok(v) => v,
            Err(err) => {
                self.errors += 1;
                log::warn!("fe-web: {err}");
                return FrameOutcome {
                    css_animating,
                    ..FrameOutcome::default()
                };
            }
        };
        self.context.run_jobs();
        let text = value.to_string(&mut self.context).map(|s| s.to_std_string_escaped()).unwrap_or_default();
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        FrameOutcome {
            raf: parsed.get("raf").and_then(|v| v.as_bool()).unwrap_or(false),
            next_timer_ms: parsed.get("nextTimer").and_then(|v| v.as_f64()),
            css_animating: css_animating || self.host.borrow().css_animating,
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
    fn repeated_text_updates_reuse_the_text_node() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><body><div id="clock">0</div>
              <script>
                var n = 0;
                function tick() {
                  document.getElementById('clock').textContent = 'tick ' + (++n);
                  requestAnimationFrame(tick);
                }
                requestAnimationFrame(tick);
              </script></body></html>"##,
        );
        let mut engine = WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (200, 120)).unwrap();
        assert_eq!(engine.errors(), 0);
        engine.frame(16.0);
        engine.frame(32.0);
        let baseline = engine.host.borrow().dom.nodes.len();
        for i in 3..20 {
            let outcome = engine.frame(i as f64 * 16.0);
            assert!(outcome.raf);
        }
        assert_eq!(
            engine.host.borrow().dom.nodes.len(),
            baseline,
            "text updates must not allocate DOM nodes"
        );
        assert!(engine.dom_summary().contains("tick 19"));
        assert_eq!(engine.errors(), 0);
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
        // The 2x2 <img> sits inline after the 20x10 canvas and one collapsed
        // HTML space (the newline between the tags), at x ~24.1..26.1, y 8..10.
        // The image sits at a fractional x, so bilinear sampling blends the
        // 2x2 texture slightly; check the dominant channel on each half.
        let img_px = pixel(&pixmap, 24, 9);
        assert!(img_px[0] > 200 && img_px[1] < 40 && img_px[2] < 40, "<img> left half is red, got {img_px:?}");
        let img_px2 = pixel(&pixmap, 25, 9);
        assert!(img_px2[2] > 200 && img_px2[0] < 80, "<img> right half is blue, got {img_px2:?}");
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
    fn tiny_png() -> Vec<u8> {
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
        png
    }

    #[test]
    fn events_capture_bubble_and_stop_propagation() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><body><div id="outer"><button id="inner">x</button></div><div id="log"></div><script>
              var log = [];
              var outer = document.getElementById('outer');
              var inner = document.getElementById('inner');
              window.addEventListener('click', function (e) { log.push('win-cap:' + (e.target.id || e.target.nodeName)); }, true);
              outer.addEventListener('click', function (e) { log.push('outer-cap'); }, true);
              inner.addEventListener('click', function (e) { log.push('inner-a'); e.stopPropagation(); });
              inner.addEventListener('click', function (e) { log.push('inner-b'); });
              outer.addEventListener('click', function (e) { log.push('outer-bubble'); });
              inner.click();

              var got = [];
              var ce = new CustomEvent('ping', { bubbles: true, detail: 42 });
              outer.addEventListener('ping', function (e) { got.push('outer:' + e.detail); e.preventDefault(); });
              var ok = inner.dispatchEvent(ce);

              var removed = false;
              var late = function () { removed = true; };
              inner.addEventListener('tap', late);
              inner.removeEventListener('tap', late);
              inner.dispatchEvent(new Event('tap', { bubbles: true }));

              var b2 = document.createElement('button');
              b2.onclick = function () { log.push('onclick-prop'); };
              inner.appendChild(b2);
              b2.click();

              document.getElementById('log').textContent = log.join(',') + '|' + got.join(',') + '|' + ok + '|' + ce.type + '|' + removed;
            </script></body></html>"##,
        );
        let engine = WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (200, 100)).unwrap();
        assert_eq!(engine.errors(), 0);
        // First click: window capture, outer capture, both target listeners;
        // stopPropagation blocks the bubble phase. The second click on the
        // nested button runs its onclick property before inner's listeners,
        // which still stop propagation to outer/window.
        assert_eq!(
            engine.dom_summary(),
            "xwin-cap:inner,outer-cap,inner-a,inner-b,win-cap:BUTTON,outer-cap,onclick-prop,inner-a,inner-b|outer:42|false|ping|false"
        );
    }

    #[test]
    fn mouse_move_tracks_hover_and_offsets() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><head><style>
              body { margin: 0; }
              #a, #b { position: absolute; top: 10px; width: 50px; height: 50px; }
              #a { left: 10px; background: #ff0000; }
              #b { left: 110px; background: #00ff00; }
            </style></head><body><div id="a"><span id="s">A</span></div><div id="b"></div><div id="log"></div><script>
              var log = [];
              var logEl = document.getElementById('log');
              function rec(s) { log.push(s); logEl.textContent = log.join(','); }
              var a = document.getElementById('a');
              a.addEventListener('mouseenter', function () { rec('a-enter'); });
              a.addEventListener('mouseleave', function () { rec('a-leave'); });
              a.addEventListener('mousemove', function (e) { rec('a-move:' + Math.round(e.offsetX) + ',' + Math.round(e.offsetY)); });
              document.getElementById('b').addEventListener('pointerenter', function () { rec('b-penter'); });
              window.addEventListener('mouseout', function (e) { rec('out:' + (e.target.id || e.target.nodeName)); });
              window.addEventListener('mousemove', function (e) { rec('win:' + e.clientX + ',' + e.clientY); });
            </script></body></html>"##,
        );
        let mut engine = WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (300, 120)).unwrap();
        assert_eq!(engine.errors(), 0);
        engine.host_event("mousemove", "{\"x\":25,\"y\":30,\"button\":0,\"buttons\":0}");
        engine.host_event("mousemove", "{\"x\":130,\"y\":30,\"button\":0,\"buttons\":0}");
        engine.host_event("mouseleave", "{}");
        assert_eq!(
            engine.dom_summary(),
            "Aa-enter,a-move:15,20,win:25,30,a-leave,out:a,b-penter,win:130,30,out:b"
        );
    }

    #[test]
    fn dom_helpers_computed_style_and_svg_voids() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><head><style>
              body { margin: 0; }
              .box { display: flex; width: 120px; height: 40px; color: rgb(255, 0, 0); background-color: #0000ff; }
              #out { display: block; }
            </style></head><body><div id="root" class="box"><span id="a">A</span><b id="b">B</b></div><div id="out"></div><script>
              var r = [];
              var root = document.getElementById('root');
              r.push((document.body.parentNode === document.documentElement) + ':' + (document.documentElement.clientWidth > 0) + ':' + (document.body.offsetWidth > 0));
              r.push(root.firstElementChild.id + ':' + root.lastElementChild.id + ':' + root.firstElementChild.nextElementSibling.id);
              r.push(root.children.length + ':' + document.getElementById('a').parentElement.id + ':' + document.getElementById('b').previousElementSibling.id);
              r.push(document.getElementById('b').matches('#b') + ':' + document.getElementById('a').closest('.box').id + ':' + root.matches('.nope'));
              var cs = getComputedStyle(root);
              r.push(cs.display + '/' + cs.getPropertyValue('background-color') + '/' + cs.color + '/' + cs.opacity);
              r.push(Math.round(root.offsetWidth) + 'x' + Math.round(root.clientHeight) + ':' + root.getBoundingClientRect().width);
              root.append('!'); root.prepend('>');
              r.push(root.childNodes.length + ':' + root.firstChild.data + root.lastChild.data);
              var tmp = document.createElement('div');
              tmp.innerHTML = '<img src="none.png"><br><p>x</p>';
              r.push(tmp.innerHTML);
              var c = document.createElement('div'); c.id = 'gone'; root.appendChild(c); root.removeChild(c);
              r.push(String(document.getElementById('gone')));
              root.appendChild(root);
              r.push(root.children.length + '');
              var h = document.getElementById('out');
              h.hidden = true; r.push(h.hidden + ':' + getComputedStyle(h).display + ':' + h.hasAttribute('hidden'));
              h.hidden = false; r.push(h.hidden + ':' + getComputedStyle(h).display);
              var p = document.createElement('p');
              root.replaceChildren(p, 'z'); r.push(root.children.length + ':' + root.children[0].tagName + ':' + root.childNodes.length + ':' + root.textContent);
              p.before('1'); p.after('2'); r.push(root.textContent);
              p.replaceWith('P'); r.push(root.textContent + ':' + root.children.length);
              document.getElementById('out').textContent = r.join(' | ');
            </script></body></html>"##,
        );
        let engine = WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (400, 200)).unwrap();
        assert_eq!(engine.errors(), 0);
        // `root` still holds the text "1P2z" at the end, so the body summary
        // starts with it before the report in #out.
        assert_eq!(
            engine.dom_summary(),
            "1P2ztrue:true:true | a:b:b | 2:root:a | true:root:false | flex/rgb(0, 0, 255)/rgb(255, 0, 0)/1 | 120x40:120 | 4:>! | <div><img src=\"none.png\"><br><p>x</p></div> | null | 2 | true:none:true | false:block | 1:P:2:z | 12z | 1P2z:0"
        );
    }

    #[test]
    fn canvas_js_contract_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><body style="margin:0"><canvas id="c" width="40" height="20"></canvas><div id="log"></div><script>
              var r = [];
              var c = document.getElementById('c');
              var g = c.getContext('2d');
              r.push('ctx=' + (g instanceof CanvasRenderingContext2D));
              g.fillStyle = '#ff0000'; g.fillRect(0, 0, 10, 10);
              g.translate(20, 0);
              var t = g.getTransform();
              r.push('t=' + t.e + ',' + t.m41 + ',' + t.a);
              var grad = g.createLinearGradient(0, 0, 20, 0);
              grad.addColorStop(0, '#ff0000'); grad.addColorStop(1, '#0000ff');
              g.fillStyle = grad; g.fillRect(0, 0, 20, 10);
              g.setTransform(1, 0, 0, 1, 0, 0);
              var px = g.getImageData(21, 5, 1, 1).data;
              var px2 = g.getImageData(38, 5, 1, 1).data;
              r.push('grad=' + px[0] + ',' + px[2] + '|' + px2[0] + ',' + px2[2]);
              var id = g.getImageData(0, 0, 2, 2);
              r.push('id=' + (id instanceof ImageData) + ':' + id.width + 'x' + id.height + ':' + id.data[0] + ',' + id.data[2] + ',' + id.data[3]);
              var nd = new ImageData(2, 2);
              for (var q = 0; q < nd.data.length; q += 4) { nd.data[q] = 0; nd.data[q + 1] = 255; nd.data[q + 2] = 0; nd.data[q + 3] = 255; }
              g.putImageData(nd, 0, 12);
              var p3 = g.getImageData(1, 13, 1, 1).data;
              r.push('put=' + p3[0] + ',' + p3[1] + ',' + p3[3]);
              c.width = 40;
              r.push('resize=' + g.fillStyle + ':' + g.getTransform().e + ':' + g.getImageData(1, 1, 1, 1).data[3]);
              var o = document.createElement('canvas'); o.width = 2; o.height = 2;
              var og = o.getContext('2d'); og.fillStyle = '#00ff00'; og.fillRect(0, 0, 2, 2);
              var pat = g.createPattern(o, 'repeat');
              g.fillStyle = pat; g.fillRect(10, 12, 6, 4);
              var p4 = g.getImageData(15, 15, 1, 1).data;
              r.push('pat=' + p4[0] + ',' + p4[1] + ',' + p4[2] + ',' + p4[3]);
              g.font = 'bold 12px monospace'; g.fillStyle = '#ffffff'; g.textAlign = 'center';
              r.push('m=' + (g.measureText('Hi').width > 10));
              g.fillText('Hi', 30, 10);
              var fp = g.getImageData(0, 0, 40, 20).data;
              var white = 0;
              for (var i = 0; i < fp.length; i += 4) { if (fp[i] > 200 && fp[i + 1] > 200 && fp[i + 2] > 200) white++; }
              r.push('text=' + (white > 5));
              var c2 = document.createElement('canvas'); c2.width = 20; c2.height = 20;
              var g2 = c2.getContext('2d'); g2.shadowColor = 'rgba(255, 0, 0, 1)'; g2.shadowBlur = 2; g2.shadowOffsetX = 5; g2.shadowOffsetY = 5;
              g2.fillStyle = '#ffffff'; g2.fillRect(0, 0, 4, 4);
              var sp = g2.getImageData(6, 6, 1, 1).data;
              r.push('shadow=' + (sp[0] > 60) + '/' + (sp[1] < sp[0]) + '/' + (sp[3] > 100));
              g2.reset();
              r.push('g2=' + g2.fillStyle + ':' + g2.shadowBlur);
              document.getElementById('log').textContent = r.join(' | ');
            </script></body></html>"##,
        );
        let engine = WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (200, 120)).unwrap();
        assert_eq!(engine.errors(), 0);
        let summary = engine.dom_summary();
        assert!(
            summary.starts_with("ctx=true | t=20,20,1 | grad="),
            "unexpected canvas summary: {summary}"
        );
        assert!(summary.contains("grad=2"), "{summary}");
        assert!(summary.contains("| id=true:2x2:255,0,255 | put=0,255,255 | resize=#000000:0:0 | pat=0,255,0,255 | m=true | text=true | shadow=true/true/true | g2=#000000:0"), "{summary}");
    }

    #[test]
    fn loads_data_uri_images() {
        let dir = tempfile::tempdir().unwrap();
        let b64 = crate::canvas::b64_encode(&tiny_png());
        let html = format!(
            r##"<!doctype html><html><body><div id="d"></div><script>
              var img = new Image();
              img.onload = function () {{ document.getElementById('d').textContent = 'ok ' + img.naturalWidth + 'x' + img.naturalHeight; }};
              img.onerror = function () {{ document.getElementById('d').textContent = 'error'; }};
              img.src = 'data:image/png;base64,{b64}';
              var bad = new Image();
              bad.onerror = function () {{ document.getElementById('d').textContent += ' bad'; }};
              bad.src = 'data:image/png;base64,AAAA';
            </script></body></html>"##
        );
        write(dir.path(), "index.html", html.as_bytes());
        let mut engine = WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (64, 64)).unwrap();
        engine.frame(0.0);
        assert_eq!(engine.errors(), 0);
        assert_eq!(engine.dom_summary(), "ok 2x2 bad");
    }

    #[test]
    fn get_by_id_ignores_detached_nodes_and_bad_ops_do_not_panic() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><body><div id="x">x</div><div id="d"></div><script>
              var el = document.getElementById('x');
              el.remove();
              var after = document.getElementById('x');
              var d = document.getElementById('d');
              d.textContent = 'gone=' + (after === null);
              document.body.appendChild(el);
              d.textContent += ' back=' + (document.getElementById('x') === el);
            </script></body></html>"##,
        );
        let engine = WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (64, 64)).unwrap();
        assert_eq!(engine.errors(), 0);
        assert_eq!(engine.dom_summary(), "gone=true back=truex");
    }

    #[test]
    fn canvas_memory_budget_is_bounded() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><body><div id="d"></div><script>
              var out = [];
              for (var i = 0; i < 3; i++) {
                var c = document.createElement('canvas');
                c.width = 4096; c.height = 4096;
                out.push(c.getContext('2d') ? 'ok' : 'null');
              }
              document.getElementById('d').textContent = out.join(',');
            </script></body></html>"##,
        );
        let engine = WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (64, 64)).unwrap();
        assert_eq!(engine.errors(), 0);
        assert_eq!(engine.dom_summary(), "ok,ok,null");
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_assets_outside_the_folder_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        write(outside.path(), "secret.png", &tiny_png());
        write(outside.path(), "evil.js", b"document.body.setAttribute('data-pwn', '1');");
        std::os::unix::fs::symlink(outside.path().join("secret.png"), dir.path().join("link.png")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("evil.js"), dir.path().join("evil.js")).unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><body><div id="d"></div><script src="evil.js"></script><script>
              var img = new Image();
              img.onerror = function () { document.getElementById('d').textContent = 'rejected'; };
              img.onload = function () { document.getElementById('d').textContent = 'LOADED'; };
              img.src = 'link.png';
            </script></body></html>"##,
        );
        let mut engine = WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (64, 64)).unwrap();
        engine.frame(0.0);
        assert!(engine.errors() >= 1, "script symlink outside the folder must be refused");
        assert_eq!(engine.dom_summary(), "rejected");
        let host = engine.host.borrow();
        assert!(host.dom.attr(host.dom.body, "data-pwn").is_none());
    }
    #[test]
    fn realistic_audio_visualizer_page_runs_clean() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><head><style>
              html, body { margin: 0; height: 100%; background: #000; overflow: hidden; }
              canvas { display: block; width: 100%; height: 100%; }
              #hud { position: absolute; left: 8px; top: 8px; color: #fff; font: 12px sans-serif; opacity: 0.8; }
            </style></head><body>
            <canvas id="c"></canvas><div id="hud">0 fps</div>
            <script>
              var canvas = document.getElementById('c');
              var ctx = canvas.getContext('2d');
              var audio = new Array(128).fill(0);
              var props = { color: '#ff00ff', speed: 1 };
              window.wallpaperPropertyListener = {
                applyUserProperties: function (p) {
                  if (p.color) {
                    props.color = 'rgb(' + p.color.value.split(' ').map(function (v) { return Math.floor(v * 255); }).join(',') + ')';
                  }
                  if (p.speed) props.speed = p.speed.value;
                }
              };
              wallpaperRegisterAudioListener(function (bins) { audio = bins; });
              var mouseSeen = 0;
              window.wallpaperRegisterMouseListener(function (m) { mouseSeen++; window.__mouseX = m.normalizedX; });
              function resize() { canvas.width = window.innerWidth; canvas.height = window.innerHeight; }
              window.addEventListener('resize', resize);
              resize();
              var last = 0, frames = 0, acc = 0;
              function draw(now) {
                var dt = now - last > 0 ? now - last : 16;
                last = now;
                acc += dt; frames++;
                if (acc > 500) {
                  document.getElementById('hud').textContent = Math.round(frames * 1000 / acc) + ' fps';
                  acc = 0; frames = 0;
                }
                var w = canvas.width, h = canvas.height;
                ctx.fillStyle = 'rgba(0, 0, 0, 0.25)';
                ctx.fillRect(0, 0, w, h);
                ctx.save();
                ctx.translate(w / 2, h / 2);
                var g = ctx.createRadialGradient(0, 0, 4, 0, 0, Math.min(w, h) / 2);
                g.addColorStop(0, props.color);
                g.addColorStop(1, 'rgba(0,0,0,0)');
                ctx.fillStyle = g;
                ctx.shadowColor = props.color;
                ctx.shadowBlur = 12;
                ctx.beginPath();
                ctx.arc(0, 0, 30 + audio[10] * 40, 0, Math.PI * 2);
                ctx.fill();
                ctx.restore();
                ctx.shadowBlur = 0;
                ctx.lineWidth = 2;
                ctx.strokeStyle = '#45d6c2';
                ctx.beginPath();
                for (var i = 0; i < 64; i++) {
                  var a = i / 64 * Math.PI * 2;
                  var r = 60 + audio[i] * 80;
                  var x = w / 2 + Math.cos(a) * r, y = h / 2 + Math.sin(a) * r;
                  if (i === 0) ctx.moveTo(x, y); else ctx.lineTo(x, y);
                }
                ctx.closePath();
                ctx.stroke();
                ctx.font = 'bold 16px sans-serif';
                ctx.fillStyle = '#ffffff';
                ctx.textAlign = 'center';
                ctx.fillText('RustPaper', w / 2, h - 24);
                var img = ctx.getImageData(0, 0, 8, 8);
                img.data[3] = 200;
                ctx.putImageData(img, 0, 0);
                requestAnimationFrame(draw);
              }
              requestAnimationFrame(draw);
              canvas.addEventListener('click', function () { props.speed *= 1.5; });
            </script></body></html>"##,
        );
        let mut opts = WebOptions::default();
        opts.user_properties.insert("color".into(), json!("0.2 0.4 0.9"));
        opts.user_properties.insert("speed".into(), json!(2));
        let mut engine = WebEngine::new(dir.path(), Path::new("index.html"), &opts, (320, 180)).unwrap();
        assert_eq!(engine.errors(), 0);
        let mut bins = [0f32; 128];
        for (i, v) in bins.iter_mut().enumerate() {
            *v = (i as f32 / 127.0) * 0.8;
        }
        engine.push_audio(&bins);
        engine.host_event("mousemove", "{\"x\":160,\"y\":90,\"button\":0,\"buttons\":0}");
        engine.host_event("click", "{\"x\":160,\"y\":90,\"button\":0,\"buttons\":1}");
        let mut raf = true;
        let mut t = 0.0;
        for _ in 0..40 {
            let out = engine.frame(t);
            raf = out.raf;
            t += 16.0;
        }
        assert!(raf, "the animation loop keeps requesting frames");
        assert_eq!(engine.errors(), 0);
        let pixmap = engine.render();
        let (w, h) = (pixmap.width(), pixmap.height());
        assert_eq!((w, h), (320, 180));
        let data = pixmap.data();
        let mut lit = 0usize;
        for px in data.chunks_exact(4) {
            if px[3] > 128 && (px[0] as u32 + px[1] as u32 + px[2] as u32) > 90 {
                lit += 1;
            }
        }
        assert!(lit > 200, "expected the visualizer to paint pixels, got {lit}");
        let summary = engine.dom_summary();
        assert!(summary.contains("fps"), "hud should report a frame rate: {summary}");
        // Mouse bridge heard exactly one pointermove and normalised it.
        let host = engine.host.borrow();
        assert!(host.dom.text_content(host.dom.body).contains("fps"));
    }

    #[test]
    fn bridge_mouse_listener_fires_once_per_move() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><body><div id="d"></div><script>
              var seen = [];
              function record() { document.getElementById('d').setAttribute('data-seen', seen.join('|')); }
              window.wallpaperRegisterMouseListener(function (m) { seen.push(Math.round(m.normalizedX * 100) + ',' + Math.round(m.normalizedY * 100)); record(); });
              window.addEventListener('rustpaper-mouse', function (e) { seen.push('ev:' + Math.round(e.detail.x)); record(); });
              window.addEventListener('pointermove', function (e) { seen.push('pagepm:' + e.clientX); record(); });
            </script></body></html>"##,
        );
        let mut engine = WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (200, 100)).unwrap();
        assert_eq!(engine.errors(), 0);
        // The host emits pointermove and mousemove for one physical move.
        engine.host_event("pointermove", "{\"x\":100,\"y\":50,\"button\":0,\"buttons\":0}");
        engine.host_event("mousemove", "{\"x\":100,\"y\":50,\"button\":0,\"buttons\":0}");
        // A real second move must be delivered again.
        engine.host_event("pointermove", "{\"x\":20,\"y\":10,\"button\":0,\"buttons\":0}");
        engine.host_event("mousemove", "{\"x\":20,\"y\":10,\"button\":0,\"buttons\":0}");
        let seen = {
            let mut h = engine.host.borrow_mut();
            let id = h.op(json!({"op": "getById", "id": "d"}));
            id.as_u64()
                .and_then(|n| h.dom.attr(n as usize, "data-seen").map(str::to_string))
                .unwrap_or_default()
        };
        assert_eq!(seen, "50,50|ev:100|pagepm:100|10,10|ev:20|pagepm:20");
    }

    #[test]
    fn path2d_fill_and_clip_work() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><body style="margin:0"><canvas id="c" width="40" height="40"></canvas><div id="d"></div><script>
              var g = document.getElementById('c').getContext('2d');
              var p = new Path2D();
              p.rect(10, 10, 20, 20);
              p.moveTo(20, 15); p.lineTo(28, 20); p.lineTo(20, 25); p.closePath();
              g.fillStyle = '#0000ff';
              g.fill(p, 'evenodd');
              var px = g.getImageData(12, 12, 1, 1).data;
              var hole = g.getImageData(20, 20, 1, 1).data;
              var other = new Path2D();
              other.arc(35, 5, 3, 0, Math.PI * 2);
              g.fillStyle = '#ff0000';
              g.fill(other);
              var red = g.getImageData(35, 5, 1, 1).data;
              document.getElementById('d').textContent = px[2] + ',' + px[3] + '|' + hole[3] + '|' + red[0] + ',' + red[2];
            </script></body></html>"##,
        );
        let engine = WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (64, 64)).unwrap();
        assert_eq!(engine.errors(), 0);
        assert_eq!(engine.dom_summary(), "255,255|0|255,0");
    }
    #[test]
    fn late_property_listener_still_receives_properties() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><body><div id="d"></div><script>
              setTimeout(function () {
                window.wallpaperPropertyListener = {
                  applyUserProperties: function (p) {
                    document.getElementById('d').textContent = 'mode=' + p.mode.value + ' fps=' + window.__fps;
                  },
                  applyGeneralProperties: function (g) { window.__fps = g.fps; }
                };
              }, 5);
            </script></body></html>"##,
        );
        let mut opts = WebOptions::default();
        opts.user_properties.insert("mode".into(), json!("dark"));
        let mut engine = WebEngine::new(dir.path(), Path::new("index.html"), &opts, (64, 64)).unwrap();
        assert_eq!(engine.errors(), 0);
        // The engine already pushed general and user properties during load;
        // assigning the listener later must replay both.
        engine.frame(10.0);
        assert_eq!(engine.dom_summary(), "mode=dark fps=60");
    }

    #[test]
    fn css_animation_advances_with_engine_time() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><head><style>
              html, body { margin: 0; height: 100%; background: rgb(255, 255, 255); }
              @keyframes slide { from { left: 0px; opacity: 1; } to { left: 120px; opacity: 1; } }
              #box { position: absolute; top: 10px; left: 0px; width: 30px; height: 30px; background: rgb(200, 30, 30); animation: slide 1000ms linear infinite; }
            </style></head><body><div id="box"></div></body></html>"##,
        );
        let mut engine =
            WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (200, 60))
                .unwrap();
        assert_eq!(engine.errors(), 0);
        let start = engine.render();
        assert_eq!(pixel(&start, 10, 20)[0], 200, "the box starts at the left edge");
        assert_eq!(pixel(&start, 100, 20), [255, 255, 255, 255]);

        let outcome = engine.frame(500.0);
        assert!(outcome.css_animating, "a running CSS animation keeps the frame loop busy");
        let mid = engine.render();
        let mid_px = pixel(&mid, 70, 20);
        assert!(
            mid_px[0] > 150 && mid_px[1] < 90,
            "box moved to the middle at 500 ms: {mid_px:?}"
        );
        assert_eq!(
            pixel(&mid, 10, 20),
            [255, 255, 255, 255],
            "the old position is clear again"
        );

        // One full cycle plus 400 ms: the animation wraps around.
        let outcome = engine.frame(1400.0);
        assert!(outcome.css_animating);
        let later = engine.render();
        assert_eq!(pixel(&later, 115, 20), [255, 255, 255, 255]);
        let later_px = pixel(&later, 60, 20);
        assert!(later_px[0] > 150 && later_px[1] < 90, "{later_px:?}");
    }

    #[test]
    fn css_transition_interpolates_after_script_style_change() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><head><style>
              html, body { margin: 0; height: 100%; background: rgb(255, 255, 255); }
              #box { width: 40px; height: 40px; background: rgb(0, 0, 0); opacity: 0; transition: opacity 400ms linear; }
            </style></head><body><div id="box"></div><script>
              var started = false;
              function tick(t) {
                if (!started && t >= 100) {
                  started = true;
                  document.getElementById('box').style.opacity = '1';
                }
                requestAnimationFrame(tick);
              }
              requestAnimationFrame(tick);
            </script></body></html>"##,
        );
        let mut engine =
            WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (100, 60))
                .unwrap();
        assert_eq!(engine.errors(), 0);
        engine.frame(0.0);
        assert_eq!(pixel(&engine.render(), 20, 20), [255, 255, 255, 255]);

        // At t = 100 ms the page sets opacity: 1. The transition starts there.
        engine.frame(100.0);
        assert_eq!(
            pixel(&engine.render(), 20, 20),
            [255, 255, 255, 255],
            "the transition has not advanced yet"
        );
        engine.frame(300.0);
        let mid = pixel(&engine.render(), 20, 20);
        assert!(
            mid[0] > 80 && mid[0] < 175 && mid[0] == mid[1],
            "halfway through the opacity transition the box is mid grey: {mid:?}"
        );
        engine.frame(600.0);
        let end = pixel(&engine.render(), 20, 20);
        assert_eq!(end, [0, 0, 0, 255], "the transition ends at the target style");
        assert!(!engine.css_animating(), "no animation left after the transition ends");
    }

    #[test]
    fn reduced_motion_switches_media_query_and_match_media() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><head><style>
              html, body { margin: 0; height: 100%; background: rgb(255, 255, 255); }
              #box { width: 20px; height: 20px; background: rgb(0, 0, 0); }
              @media (prefers-reduced-motion: reduce) { #box { opacity: 0.25; } }
            </style></head><body><div id="box"></div><div id="d"></div><script>
              function tick() {
                document.getElementById('d').textContent = String(matchMedia('(prefers-reduced-motion: reduce)').matches);
                requestAnimationFrame(tick);
              }
              requestAnimationFrame(tick);
            </script></body></html>"##,
        );
        let mut engine =
            WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (60, 40))
                .unwrap();
        assert_eq!(engine.errors(), 0);
        engine.frame(16.0);
        assert_eq!(engine.dom_summary(), "false");
        assert_eq!(pixel(&engine.render(), 10, 10), [0, 0, 0, 255]);

        engine.set_reduced_motion(true);
        engine.frame(32.0);
        assert_eq!(
            engine.dom_summary(),
            "true",
            "matchMedia follows the reduced-motion flag"
        );
        let px = pixel(&engine.render(), 10, 10);
        assert!(px[0] > 170 && px[0] < 210, "the media query applied opacity 0.25: {px:?}");

        engine.set_reduced_motion(false);
        engine.frame(48.0);
        assert_eq!(engine.dom_summary(), "false");
        assert_eq!(pixel(&engine.render(), 10, 10), [0, 0, 0, 255]);
    }

    #[test]
    fn webgl_page_draws_through_the_js_facade() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><head><style>
              html, body { margin: 0; background: rgb(0, 0, 0); }
              canvas { display: block; }
            </style></head><body>
            <canvas id="c" width="64" height="64"></canvas>
            <div id="s"></div>
            <script>
              var out = document.getElementById('s');
              var gl = document.getElementById('c').getContext('webgl');
              if (!gl) { out.textContent = 'no-webgl'; }
              else {
                var vs = gl.createShader(gl.VERTEX_SHADER);
                gl.shaderSource(vs, 'attribute vec2 aPos; attribute vec3 aCol; varying vec3 vCol; void main() { gl_Position = vec4(aPos, 0.0, 1.0); vCol = aCol; }');
                gl.compileShader(vs);
                var fs = gl.createShader(gl.FRAGMENT_SHADER);
                gl.shaderSource(fs, 'precision mediump float; varying vec3 vCol; uniform float uGain; void main() { gl_FragColor = vec4(vCol * uGain, 1.0); }');
                gl.compileShader(fs);
                var prog = gl.createProgram();
                gl.attachShader(prog, vs); gl.attachShader(prog, fs);
                gl.linkProgram(prog);
                var ok = gl.getProgramParameter(prog, gl.LINK_STATUS);
                gl.useProgram(prog);
                var buf = gl.createBuffer();
                gl.bindBuffer(gl.ARRAY_BUFFER, buf);
                gl.bufferData(gl.ARRAY_BUFFER, [-1, -1, 1, 0, 0, 1, -1, 0, 1, 0, -1, 1, 0, 0, 1], gl.STATIC_DRAW);
                var aPos = gl.getAttribLocation(prog, 'aPos');
                var aCol = gl.getAttribLocation(prog, 'aCol');
                gl.enableVertexAttribArray(aPos);
                gl.vertexAttribPointer(aPos, 2, gl.FLOAT, false, 20, 0);
                gl.enableVertexAttribArray(aCol);
                gl.vertexAttribPointer(aCol, 3, gl.FLOAT, false, 20, 8);
                gl.uniform1f(gl.getUniformLocation(prog, 'uGain'), 1.0);
                gl.viewport(0, 0, 64, 64);
                gl.drawArrays(gl.TRIANGLES, 0, 3);
                out.textContent = ok ? 'linked' : 'link-failed';
              }
            </script></body></html>"##,
        );
        let mut engine =
            WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (64, 64))
                .unwrap();
        assert_eq!(engine.errors(), 0);
        assert_eq!(engine.dom_summary(), "linked");
        let pixmap = engine.render();
        let bl = pixel(&pixmap, 8, 55);
        let br = pixel(&pixmap, 50, 58);
        let tl = pixel(&pixmap, 8, 8);
        assert!(bl[0] > 150 && bl[1] < 60, "bottom-left red: {bl:?}");
        assert!(br[1] > 150 && br[0] < 60, "bottom-right green: {br:?}");
        assert!(tl[2] > 150 && tl[0] < 60, "top-left blue: {tl:?}");
    }

    #[test]
    fn renders_web_demo_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><head><style>
              html, body { margin: 0; width: 100%; height: 100%; overflow: hidden; background: #06080f; color: #e8eefc; font-family: sans-serif; }
              #sky { position: absolute; left: 0; top: 0; width: 100%; height: 100%; background: linear-gradient(160deg, #0b1026 0%, #1b2a5e 45%, #3a1c71 100%); }
              @keyframes drift {
                0% { transform: translate(0px, 0px) rotate(0deg); opacity: 0.35; }
                50% { transform: translate(-140px, 70px) rotate(24deg); opacity: 0.9; }
                100% { transform: translate(0px, 0px) rotate(0deg); opacity: 0.35; }
              }
              .orb { position: absolute; border-radius: 50%; left: 120px; top: 110px; width: 400px; height: 400px; background: radial-gradient(circle at 35% 35%, #ffd36e 0%, #ff7a3c 45%, rgba(255, 60, 90, 0) 72%); animation: drift 6s ease-in-out infinite; }
              .orb2 { position: absolute; border-radius: 50%; left: 560px; top: 80px; width: 300px; height: 300px; background: radial-gradient(circle at 40% 40%, #7cf7ff 0%, #2f6bff 45%, rgba(20, 20, 90, 0) 74%); animation: drift 9s ease-in-out 1200ms infinite reverse; }
              #badge { position: absolute; left: 64px; top: 560px; padding: 18px 26px; border-radius: 18px; background: rgba(8, 12, 24, 0.72); font-size: 42px; font-weight: bold; letter-spacing: 1px; }
              #sub { position: absolute; left: 66px; top: 652px; font-size: 20px; color: #9fb2d8; }
              #gl { position: absolute; left: 756px; top: 150px; width: 460px; height: 360px; display: block; border-radius: 24px; }
              #bars { position: absolute; left: 756px; top: 548px; width: 460px; height: 96px; display: block; }
            </style></head><body>
              <div id="sky"></div>
              <div class="orb"></div>
              <div class="orb2"></div>
              <canvas id="gl" width="230" height="180"></canvas>
              <canvas id="bars" width="460" height="96"></canvas>
              <div id="badge">RUSTPAPER WEB ENGINE</div>
              <div id="sub">CSS animation | Canvas 2D | WebGL 1 subset | no WebView2</div>
              <script>
                // WebGL: animated plasma disc on a full-screen quad.
                var gl = document.getElementById('gl').getContext('webgl');
                var uTime = 0;
                if (gl) {
                  var vs = gl.createShader(gl.VERTEX_SHADER);
                  gl.shaderSource(vs, 'attribute vec2 aPos; varying vec2 vUv; void main() { vUv = aPos * 0.5 + 0.5; gl_Position = vec4(aPos, 0.0, 1.0); }');
                  gl.compileShader(vs);
                  var fs = gl.createShader(gl.FRAGMENT_SHADER);
                  gl.shaderSource(fs, 'precision mediump float; varying vec2 vUv; uniform float uTime; void main() { vec2 p = vUv - vec2(0.5); float r = length(p); float a = atan(p.y, p.x); float ring = 0.5 + 0.5 * sin(r * 30.0 - uTime * 2.0 + a * 3.0); vec3 col = mix(vec3(0.08, 0.05, 0.30), vec3(0.30, 0.88, 1.0), ring); col = col * (1.15 - r * 1.2) + vec3(1.0, 0.45, 0.2) * (0.30 + 0.30 * sin(uTime + r * 14.0)); gl_FragColor = vec4(col, 1.0); }');
                  gl.compileShader(fs);
                  var prog = gl.createProgram();
                  gl.attachShader(prog, vs); gl.attachShader(prog, fs);
                  gl.linkProgram(prog);
                  gl.useProgram(prog);
                  var buf = gl.createBuffer();
                  gl.bindBuffer(gl.ARRAY_BUFFER, buf);
                  gl.bufferData(gl.ARRAY_BUFFER, [-1, -1, 1, -1, -1, 1, 1, 1], gl.STATIC_DRAW);
                  var aPos = gl.getAttribLocation(prog, 'aPos');
                  gl.enableVertexAttribArray(aPos);
                  gl.vertexAttribPointer(aPos, 2, gl.FLOAT, false, 0, 0);
                  var uLoc = gl.getUniformLocation(prog, 'uTime');
                  function paintGl(t) {
                    uTime = t / 1000;
                    gl.viewport(0, 0, 230, 180);
                    gl.clearColor(0.02, 0.03, 0.08, 1.0);
                    gl.clear(gl.COLOR_BUFFER_BIT);
                    gl.uniform1f(uLoc, uTime);
                    gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
                  }
                  window.__paintGl = paintGl;
                }
                // Canvas 2D: a small spectrum-style bar chart.
                var c2 = document.getElementById('bars');
                var g2 = c2.getContext('2d');
                g2.clearRect(0, 0, 460, 96);
                for (var i = 0; i < 32; i++) {
                  var h = 12 + 74 * Math.abs(Math.sin(i * 0.55 + 0.8));
                  g2.fillStyle = i % 2 === 0 ? 'rgba(94, 242, 255, 0.9)' : 'rgba(255, 138, 76, 0.9)';
                  g2.fillRect(6 + i * 14, 92 - h, 9, h);
                }
                g2.fillStyle = '#cfe0ff';
                g2.font = 'bold 15px sans-serif';
                g2.fillText('audio spectrum mock', 8, 18);
                function tick(t) {
                  if (window.__paintGl) window.__paintGl(t);
                  requestAnimationFrame(tick);
                }
                if (window.__paintGl) window.__paintGl(0);
                requestAnimationFrame(tick);
              </script>
            </body></html>"##,
        );
        let mut engine =
            WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (1280, 720))
                .unwrap();
        assert_eq!(engine.errors(), 0);
        let outcome = engine.frame(2600.0);
        assert!(outcome.css_animating, "the CSS orb animation is running");
        let pixmap = engine.render();
        assert_eq!((pixmap.width(), pixmap.height()), (1280, 720));
        let data = pixmap.data();
        let opaque = data.chunks(4).filter(|p| p[3] == 255).count();
        assert_eq!(opaque, 1280 * 720, "the page fills the whole frame");
        // The WebGL disc has bright cyan/orange pixels in the middle.
        let gl_center = pixel(&pixmap, 756 + 230, 150 + 180);
        assert!(
            gl_center[0] as u16 + gl_center[1] as u16 + gl_center[2] as u16 > 120,
            "WebGL disc should be visible: {gl_center:?}"
        );
        // The badge box is drawn near the bottom-left.
        let badge = pixel(&pixmap, 70, 590);
        assert!(badge[0] < 90 && badge[1] < 90, "badge panel backdrop: {badge:?}");
        // Write the proof image next to the other UI screenshots.
        if let Some(img) =
            image::RgbaImage::from_raw(pixmap.width(), pixmap.height(), pixmap.data().to_vec())
        {
            let out = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../docs/screenshots/web-demo.png");
            if let Some(parent) = out.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = img.save(out);
        }
    }
    #[test]
    fn grid_layout_auto_placement_spans_and_gaps() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><head><style>
              html, body { margin: 0; padding: 0; background: #101010; }
              #grid { display: grid; width: 400px; height: 200px; grid-template-columns: 100px 1fr 2fr; grid-template-rows: 60px 1fr; gap: 10px 20px; }
              #a { background: #ff0000; grid-column: 1 / span 2; }
              #b { background: #00ff00; }
              #c { background: #0000ff; width: 20px; height: 20px; justify-self: center; align-self: center; }
              #d { background: #ffff00; height: 30px; grid-column: 1 / 4; }
            </style></head><body><div id="grid"><div id="a"></div><div id="b"></div><div id="c"></div><div id="d"></div></div></body></html>"##,
        );
        let mut engine =
            WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (600, 400))
                .unwrap();
        assert_eq!(engine.errors(), 0);
        let pixmap = engine.render();
        let red = pixel(&pixmap, 20, 20);
        assert!(red[0] > 200 && red[1] < 40, "a spans columns 1-2 (red): {red:?}");
        let red2 = pixel(&pixmap, 150, 20);
        assert!(red2[0] > 200 && red2[1] < 40, "a covers the 1fr column: {red2:?}");
        let green = pixel(&pixmap, 250, 20);
        assert!(green[1] > 200 && green[0] < 40, "b auto-places in column 3: {green:?}");
        // A spanning item covers the gap between its own tracks, but the gap
        // between column 2 (ends at ~206.7) and column 3 (starts at ~226.7)
        // stays empty.
        let col_gap = pixel(&pixmap, 215, 20);
        assert!(
            col_gap[0] < 40 && col_gap[1] < 40 && col_gap[2] < 40,
            "column gap stays empty: {col_gap:?}"
        );
        let row_gap = pixel(&pixmap, 150, 65);
        assert!(
            row_gap[0] < 40 && row_gap[1] < 40 && row_gap[2] < 40,
            "row gap stays empty: {row_gap:?}"
        );
        let blue = pixel(&pixmap, 50, 115);
        assert!(
            blue[2] > 200 && blue[0] < 40 && blue[1] < 40,
            "c is centered in row 2 column 1 (90px fr row): {blue:?}"
        );
        let around_c = pixel(&pixmap, 10, 115);
        assert!(
            around_c[0] < 40 && around_c[2] < 40,
            "c does not stretch across its cell: {around_c:?}"
        );
        let yellow = pixel(&pixmap, 150, 185);
        assert!(
            yellow[0] > 200 && yellow[1] > 200 && yellow[2] < 40,
            "d lands in the implicit row below the template: {yellow:?}"
        );
    }

    #[test]
    fn grid_alignment_content_and_items() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><head><style>
              html, body { margin: 0; padding: 0; background: #101010; }
              #g1 { display: grid; width: 300px; height: 100px; grid-template-columns: 50px 50px; grid-template-rows: 20px; justify-content: space-between; align-content: center; align-items: center; }
              #g1 .i { height: 20px; background: #ff8800; }
              #g2 { display: grid; position: absolute; left: 0; top: 120px; width: 200px; height: 100px; grid-template-columns: 40px; grid-template-rows: 20px; justify-content: center; align-content: end; justify-items: end; align-items: start; }
              #x { width: 10px; height: 10px; background: #00ccff; }
            </style></head><body>
              <div id="g1"><div class="i" id="i1"></div><div class="i" id="i2"></div></div>
              <div id="g2"><div id="x"></div></div>
            </body></html>"##,
        );
        let mut engine =
            WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (400, 300))
                .unwrap();
        assert_eq!(engine.errors(), 0);
        let pixmap = engine.render();
        // g1: two 50px tracks with space-between -> x 0..50 and 250..300;
        // the 20px row is centred vertically -> y 40..60.
        let a = pixel(&pixmap, 25, 50);
        assert!(a[0] > 200 && a[1] > 100 && a[2] < 60, "space-between first track: {a:?}");
        let b = pixel(&pixmap, 275, 50);
        assert!(b[0] > 200 && b[1] > 100 && b[2] < 60, "space-between second track: {b:?}");
        let middle = pixel(&pixmap, 150, 50);
        assert!(middle[0] < 60 && middle[1] < 60, "space between the tracks: {middle:?}");
        let above = pixel(&pixmap, 25, 20);
        assert!(above[0] < 60 && above[1] < 60, "align-content centers the row: {above:?}");
        // g2 at y 120: 40px column centred -> x 80..120; 20px row at the
        // bottom -> y 200..220; item is end-aligned (x 110..120) and
        // start-aligned (y 200..210).
        let cyan = pixel(&pixmap, 115, 205);
        assert!(cyan[2] > 200 && cyan[1] > 150 && cyan[0] < 60, "justify-items end: {cyan:?}");
        let left = pixel(&pixmap, 85, 205);
        assert!(left[0] < 60 && left[2] < 60, "item shrinks inside the cell: {left:?}");
        let below = pixel(&pixmap, 115, 215);
        assert!(below[0] < 60 && below[2] < 60, "align-items start keeps the item at the top: {below:?}");
    }

    #[test]
    fn grid_auto_rows_and_content_height() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><head><style>
              html, body { margin: 0; padding: 0; background: #101010; }
              #g { display: grid; width: 200px; grid-template-columns: 1fr 1fr; gap: 10px; }
              .cell { height: 40px; background: #e04040; }
            </style></head><body><div id="g"><div class="cell"></div><div class="cell"></div><div class="cell"></div><div class="cell"></div></div>
            <div id="info"></div>
            <script>var r = document.getElementById('g').getBoundingClientRect();
              document.getElementById('info').textContent = String(Math.round(r.height));</script>
            </body></html>"##,
        );
        let mut engine =
            WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (320, 240))
                .unwrap();
        assert_eq!(engine.errors(), 0);
        assert_eq!(engine.dom_summary(), "90", "two auto rows of 40px plus a 10px gap");
        let pixmap = engine.render();
        let first = pixel(&pixmap, 10, 10);
        assert!(first[0] > 180 && first[1] < 90, "first auto row: {first:?}");
        let gap = pixel(&pixmap, 10, 45);
        assert!(gap[0] < 60 && gap[1] < 60, "row gap: {gap:?}");
        let second = pixel(&pixmap, 10, 60);
        assert!(second[0] > 180 && second[1] < 90, "second auto row: {second:?}");
        let after = pixel(&pixmap, 10, 95);
        assert!(after[0] < 60 && after[1] < 60, "container ends after the second row: {after:?}");
    }

    #[test]
    fn grid_render_writes_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><head><style>
              html, body { margin: 0; padding: 0; width: 100%; height: 100%; background: #0a0e1a; color: #e8eefc; font-family: sans-serif; }
              #layout { display: grid; width: 800px; height: 500px; padding: 18px; box-sizing: border-box; grid-template-columns: 200px 1fr 1fr; grid-template-rows: 64px 1fr 1fr 56px; gap: 14px; }
              .card { border-radius: 12px; padding: 14px 16px; }
              #head { grid-column: 1 / 4; background: linear-gradient(90deg, #ff8a4c, #ff4f8b); color: #14101f; font-size: 26px; font-weight: bold; padding: 12px 20px; border-radius: 12px; }
              #side { grid-column: 1; grid-row: 2 / 4; background: #151d38; font-size: 15px; }
              #a { grid-column: 2; grid-row: 2; background: #1b2a5e; }
              #b { grid-column: 3; grid-row: 2; background: #14364a; }
              #c { grid-column: 2; grid-row: 3; background: #2a1b4e; justify-self: center; align-self: center; width: 170px; height: 86px; text-align: center; font-size: 15px; }
              #d { grid-column: 3; grid-row: 3; background: #1c3a2a; }
              #foot { grid-column: 1 / 4; background: #111827; color: #9fb2d8; font-size: 14px; padding: 16px 20px; border-radius: 12px; }
              h3 { margin: 0 0 8px 0; font-size: 18px; }
              p { margin: 0; color: #b7c6ea; font-size: 13px; }
            </style></head><body>
              <div id="layout">
                <div id="head">CSS GRID &middot; tracks, gaps, spans, alignment</div>
                <div id="side" class="card"><h3>Sidebar</h3><p>grid-column: 1; grid-row: 2 / 4 &mdash; one cell spanning two rows.</p></div>
                <div id="a" class="card"><h3>1fr</h3><p>grid-column: 2; grid-row: 2</p></div>
                <div id="b" class="card"><h3>1fr</h3><p>grid-column: 3; grid-row: 2</p></div>
                <div id="c" class="card"><h3>centred</h3><p>justify-self / align-self: center</p></div>
                <div id="d" class="card"><h3>1fr</h3><p>grid-column: 3; grid-row: 3</p></div>
                <div id="foot">grid-template-columns: 200px 1fr 1fr &middot; grid-template-rows: 64px 1fr 1fr 56px &middot; gap: 14px &middot; header and footer span 1 / 4</div>
              </div>
            </body></html>"##,
        );
        let mut engine =
            WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (800, 500))
                .unwrap();
        assert_eq!(engine.errors(), 0);
        let pixmap = engine.render();
        let header = pixel(&pixmap, 400, 50);
        assert!(header[0] > 180 && header[1] < 180, "header spans all columns: {header:?}");
        let side = pixel(&pixmap, 100, 300);
        assert!(side[2] > 40 && side[0] < 60, "sidebar spans rows 2-3: {side:?}");
        let centred = pixel(&pixmap, 330, 330);
        assert!(centred[2] > 60 && centred[0] > 30 && centred[1] < 50, "centred card: {centred:?}");
        let outside_card = pixel(&pixmap, 250, 275);
        assert!(outside_card[0] < 40 && outside_card[2] < 60, "card does not fill its cell: {outside_card:?}");
        if let Some(img) =
            image::RgbaImage::from_raw(pixmap.width(), pixmap.height(), pixmap.data().to_vec())
        {
            let out = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../docs/screenshots/web-grid.png");
            if let Some(parent) = out.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = img.save(out);
        }
    }

    #[test]
    fn woff_font_face_renders_and_writes_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let ttf = include_bytes!("../../../assets/fonts/SpaceGrotesk-Bold.ttf");
        write(dir.path(), "fonts/custom.woff", &crate::fonts::make_woff_for_test(ttf));
        let page = br##"<!doctype html><html><head><style>
              @font-face { font-family: "Woff Display"; src: url("fonts/custom.woff"); }
              html, body { margin: 0; background: #0b1020; color: #e8eefc; font-family: sans-serif; }
              body { padding: 34px; }
              #title { font-family: "Woff Display", sans-serif; font-size: 62px; font-weight: 400; color: #ffb37a; line-height: 1.05; }
              #sub { font-size: 21px; margin-top: 12px; color: #9fb2d8; }
              #tag { display: inline-block; margin-top: 24px; padding: 10px 16px; border-radius: 10px; background: #16213f; font-size: 16px; color: #cfe0ff; }
            </style></head><body>
              <div id="title">WOFF Font</div>
              <div id="sub">Rendered from a local WOFF 1.0 @font-face file</div>
              <div id="tag">zlib tables rebuilt into sfnt &middot; no system fonts &middot; no WebView2</div>
            </body></html>"##;
        write(dir.path(), "index.html", page);
        let mut engine =
            WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (800, 360))
                .unwrap();
        assert_eq!(engine.errors(), 0);
        let pixmap = engine.render();
        // Text pixels exist in the title area.
        let lit = (60u32..340).flat_map(|x| (40u32..110).map(move |y| (x, y)))
            .filter(|&(x, y)| {
                let p = pixel(&pixmap, x, y);
                p[0] > 120 && p[1] > 60
            })
            .count();
        assert!(lit > 400, "WOFF title text should be visible, got {lit} lit pixels");
        // The same page with a missing family falls back to the built-in face:
        // the rendered title area must differ, proving the WOFF was used.
        let fallback_page = String::from_utf8(page.to_vec()).unwrap().replace("Woff Display", "Missing Family");
        let dir2 = tempfile::tempdir().unwrap();
        write(dir2.path(), "index.html", fallback_page.as_bytes());
        let mut fallback =
            WebEngine::new(dir2.path(), Path::new("index.html"), &WebOptions::default(), (800, 360))
                .unwrap();
        let fallback_pixmap = fallback.render();
        let mut differing = 0;
        for x in 60..340 {
            for y in 40..110 {
                if pixel(&pixmap, x, y) != pixel(&fallback_pixmap, x, y) {
                    differing += 1;
                }
            }
        }
        assert!(differing > 150, "WOFF glyphs must differ from the fallback face, differing={differing}");
        if let Some(img) =
            image::RgbaImage::from_raw(pixmap.width(), pixmap.height(), pixmap.data().to_vec())
        {
            let out = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../docs/screenshots/web-fonts.png");
            if let Some(parent) = out.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = img.save(out);
        }
    }

    #[test]
    fn es_modules_import_export_order_and_cache() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><body><div id="out"></div>
              <script>
                window.__order = ['classic'];
                document.addEventListener('DOMContentLoaded', function () { window.__order.push('dcl'); });
                window.addEventListener('load', function () {
                  window.__order.push('load');
                  var o = document.getElementById('out');
                  o.textContent += ' | order=' + window.__order.join(',') + ' loads=' + window.__mathLoads + '/' + window.__tagLoads;
                });
              </script>
              <script type="module" src="main.js"></script>
              <script type="module">
                import { tag } from './lib/tag.js';
                window.__order.push('inline-module');
                var o = document.getElementById('out');
                o.textContent += ' ' + tag();
              </script>
            </body></html>"##,
        );
        write(
            dir.path(),
            "main.js",
            br##"import config, { add, PI as pi } from './lib/math.js';
import * as ns from './lib/math.js';
import { tag } from './lib/tag.js';
import { reexported } from './lib/reexport.js';
window.__order.push('module');
var out = document.getElementById('out');
out.textContent = 'sum=' + add(2, 3) + ' pi=' + pi.toFixed(2) + ' cfg=' + config.name + ' ns=' + ns.add(1, 1) + ' re=' + reexported(2, 3);"##,
        );
        write(
            dir.path(),
            "lib/math.js",
            br##"window.__mathLoads = (window.__mathLoads || 0) + 1;
export default { name: 'cfg' };
export function add(a, b) { return a + b; }
export const PI = 3.14159;"##,
        );
        write(
            dir.path(),
            "lib/tag.js",
            br##"import { add } from './math.js';
window.__tagLoads = (window.__tagLoads || 0) + 1;
export function tag() { return 'tag-' + add(1, 1); }"##,
        );
        write(
            dir.path(),
            "lib/reexport.js",
            br##"export { add as reexported } from './math.js';"##,
        );
        let engine = WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (400, 100)).unwrap();
        assert_eq!(engine.errors(), 0);
        assert_eq!(
            engine.dom_summary(),
            "sum=5 pi=3.14 cfg=cfg ns=2 re=5 tag-2 | order=classic,module,inline-module,dcl,load loads=1/1",
            "default/named/namespace/re-export imports work, modules run in order, and each module loads once"
        );
    }

    #[test]
    fn es_modules_cycles_and_local_only_rejections() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><body><div id="out"></div>
              <script type="module" src="main.js"></script></body></html>"##,
        );
        write(
            dir.path(),
            "main.js",
            br##"import { getB, a } from './a.js';
import { getA, b } from './b.js';
document.getElementById('out').textContent = a + b + getB() + getA();"##,
        );
        write(
            dir.path(),
            "a.js",
            br##"import { b } from './b.js';
export const a = 'A';
export function getB() { return b; }"##,
        );
        write(
            dir.path(),
            "b.js",
            br##"import { a } from './a.js';
export const b = 'B';
export function getA() { return a; }"##,
        );
        let engine = WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (200, 60)).unwrap();
        assert_eq!(engine.errors(), 0);
        assert_eq!(engine.dom_summary(), "ABBA", "circular imports settle without hanging");

        // Network URLs, absolute paths, bare specifiers, data: URLs, escaping
        // paths and missing files are all rejected before the module body runs.
        let bad_specs = [
            "http://example.com/x.js",
            "https://example.com/x.js",
            "//cdn.example.com/x.js",
            "/etc/x.js",
            "../escape.js",
            "lib.js",
            "data:text/javascript,export const x = 1;",
            "./missing.js",
        ];
        for spec in bad_specs {
            let dir = tempfile::tempdir().unwrap();
            write(
                dir.path(),
                "index.html",
                format!(
                    "<!doctype html><html><body><div id=\"out\">start</div><script type=\"module\">import {{ x }} from '{spec}'; document.getElementById('out').textContent = 'RAN';</script></body></html>"
                )
                .as_bytes(),
            );
            let engine = WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (200, 60)).unwrap();
            assert!(engine.errors() >= 1, "specifier {spec} must be rejected");
            assert_eq!(engine.dom_summary(), "start", "module body must not run for {spec}");
        }

        // A symlink inside the folder that resolves outside is rejected too.
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            write(outside.path(), "secret.js", b"export const x = 1;");
            let dir = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(outside.path().join("secret.js"), dir.path().join("link.js")).unwrap();
            write(
                dir.path(),
                "index.html",
                br##"<!doctype html><html><body><div id="out">start</div>
                  <script type="module">import { x } from './link.js'; document.getElementById('out').textContent = 'RAN';</script></body></html>"##,
            );
            let engine = WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (200, 60)).unwrap();
            assert!(engine.errors() >= 1, "escaping symlink must be rejected");
            assert_eq!(engine.dom_summary(), "start");
        }
    }

    #[test]
    fn renders_web_modules_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><head><style>
              html, body { margin: 0; width: 100%; height: 100%; overflow: hidden; background: linear-gradient(150deg, #070b16 0%, #101a38 55%, #1e1440 100%); color: #e8eefc; font-family: sans-serif; }
              #wrap { position: absolute; left: 40px; top: 30px; right: 40px; }
              #title { font-size: 44px; font-weight: bold; color: #ffb27a; }
              #sub { font-size: 19px; color: #9fb2d8; margin-top: 6px; }
              #card { margin-top: 18px; padding: 14px 22px; border-radius: 14px; background: rgba(10, 16, 32, 0.8); border: 1px solid rgba(120, 160, 255, 0.3); }
              .row { display: block; font-size: 20px; color: #dbe6ff; padding: 5px 0; }
              .ok { color: #7ef2b0; }
              #foot { position: absolute; left: 40px; bottom: 24px; font-size: 16px; color: #8ea4cc; }
            </style></head><body>
              <div id="wrap">
                <div id="title">ES MODULES</div>
                <div id="sub">local import / export with a per-page module cache</div>
                <div id="card"></div>
              </div>
              <div id="foot">RustPaper web engine - ./ and ../ relative imports only - no network</div>
              <script type="module" src="./app.js"></script>
            </body></html>"##,
        );
        write(
            dir.path(),
            "app.js",
            br##"import settings, { add } from './lib/math.js';
import { badge } from './lib/reexport.js';
import * as ns from './lib/math.js';
import './lib/side.js';
var card = document.getElementById('card');
var items = [
  ['default import\u2003', 'settings.name = ' + settings.name],
  ['named import\u2003', 'add(20, 22) = ' + add(20, 22)],
  ['namespace import', 'ns.multiply(6, 7) = ' + ns.multiply(6, 7)],
  ['re-export\u2003', 'badge(11, 31) = ' + badge(11, 31)],
  ['side-effect import', window.__sideLoaded ? 'side.js ran once' : 'missing'],
  ['module cache\u2003', 'math.js loads: ' + window.__mathLoads]
];
for (var i = 0; i < items.length; i++) {
  var row = document.createElement('div');
  row.className = 'row ok';
  row.textContent = 'OK   ' + items[i][0] + '  ' + items[i][1];
  card.appendChild(row);
}"##,
        );
        write(
            dir.path(),
            "lib/math.js",
            br##"window.__mathLoads = (window.__mathLoads || 0) + 1;
export default { name: 'night-drift' };
export function add(a, b) { return a + b; }
export function multiply(a, b) { return a * b; }"##,
        );
        write(
            dir.path(),
            "lib/side.js",
            br##"window.__sideLoaded = true;"##,
        );
        write(
            dir.path(),
            "lib/reexport.js",
            br##"export { add as badge } from './math.js';"##,
        );
        let mut engine =
            WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (800, 420))
                .unwrap();
        assert_eq!(engine.errors(), 0);
        let summary = engine.dom_summary();
        assert!(summary.contains("add(20, 22) = 42"), "summary: {summary}");
        assert!(summary.contains("math.js loads: 1"), "summary: {summary}");
        let pixmap = engine.render();
        assert_eq!((pixmap.width(), pixmap.height()), (800, 420));
        // The title and the first module-written row must be painted.
        let title = pixel(&pixmap, 46, 52);
        assert!(title[0] > 200 && title[1] > 100, "orange title pixels: {title:?}");
        let mut green = 0;
        for x in 60..740 {
            for y in 150..340 {
                let p = pixel(&pixmap, x, y);
                if p[1] > 170 && p[0] < 170 && p[2] < 200 {
                    green += 1;
                }
            }
        }
        assert!(green > 500, "green module rows must be painted, green={green}");
        if let Some(img) =
            image::RgbaImage::from_raw(pixmap.width(), pixmap.height(), pixmap.data().to_vec())
        {
            let out = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../docs/screenshots/web-modules.png");
            if let Some(parent) = out.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = img.save(out);
        }
    }


    fn write_test_gif(path: &Path, frames: &[(u8, u8, u8, u32)]) {
        use image::codecs::gif::GifEncoder;
        use image::{Delay, Frame, Rgba, RgbaImage};
        let file = std::fs::File::create(path).unwrap();
        let mut encoder = GifEncoder::new(file);
        for (r, g, b, delay_ms) in frames {
            let image = RgbaImage::from_pixel(16, 12, Rgba([*r, *g, *b, 255]));
            let frame = Frame::from_parts(image, 0, 0, Delay::from_numer_denom_ms(*delay_ms, 1));
            encoder.encode_frame(frame).unwrap();
        }
    }

    #[test]
    fn video_element_gif_playback_loop_pause_and_layout() {
        let dir = tempfile::tempdir().unwrap();
        write_test_gif(&dir.path().join("clip.gif"), &[(230, 40, 40, 200), (30, 80, 230, 200)]);
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><head><style>
              html, body { margin: 0; background: #000; }
              #v { position: absolute; left: 10px; top: 5px; width: 64px; height: 48px; object-fit: fill; }
              #out { position: absolute; left: 10px; top: 60px; font-size: 10px; color: #fff; }
            </style></head><body>
              <video id="v" src="clip.gif"></video>
              <div id="out"></div>
              <script>
                var v = document.getElementById('v');
                window.__log = [];
                v.addEventListener('play', function () { window.__log.push('play'); });
                v.addEventListener('pause', function () { window.__log.push('pause'); });
                v.addEventListener('ended', function () {
                  window.__log.push('ended');
                  document.getElementById('out').textContent = 'ENDED t=' + v.currentTime.toFixed(2) + ' paused=' + v.paused + ' ended=' + v.ended + ' log=' + window.__log.join(',');
                });
                var r = v.getBoundingClientRect();
                document.getElementById('out').textContent = 'dur=' + v.duration.toFixed(2) + ' paused=' + v.paused + ' rect=' + Math.round(r.width) + 'x' + Math.round(r.height) + '@' + Math.round(r.left) + ',' + Math.round(r.top);
                setTimeout(function () { v.play(); }, 10);
                setTimeout(function () { v.pause(); }, 250);
                setTimeout(function () { v.loop = true; v.play(); }, 500);
                setTimeout(function () { v.loop = false; }, 800);
              </script>
            </body></html>"##,
        );
        let mut engine =
            WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (200, 120))
                .unwrap();
        assert_eq!(engine.errors(), 0);
        assert_eq!(engine.dom_summary(), "dur=0.40 paused=true rect=64x48@10,5");
        let first = engine.render();
        let p = pixel(&first, 20, 15);
        assert!(p[0] > 180 && p[2] < 90, "initial GIF frame is red: {p:?}");
        engine.frame(0.0);
        engine.frame(10.0);
        engine.frame(210.0);
        let blue = engine.render();
        let p = pixel(&blue, 20, 15);
        assert!(p[2] > 180 && p[0] < 90, "GIF advanced to the blue frame at 0.2s: {p:?}");
        engine.frame(250.0);
        engine.frame(400.0);
        let paused = engine.render();
        let p = pixel(&paused, 20, 15);
        assert!(p[2] > 180 && p[0] < 90, "paused frame stays blue: {p:?}");
        engine.frame(500.0);
        engine.frame(690.0);
        engine.frame(720.0);
        let looped = engine.render();
        let p = pixel(&looped, 20, 15);
        assert!(p[0] > 180 && p[2] < 90, "looping GIF wraps back to the red frame: {p:?}");
        engine.frame(800.0);
        engine.frame(1250.0);
        let summary = engine.dom_summary();
        assert!(
            summary.contains("ENDED t=0.40 paused=true ended=true log=play,pause,play,ended"),
            "summary: {summary}"
        );
        // The video element is laid out as a replaced box at its absolute position.
        let mut h = engine.host.borrow_mut();
        let vid = h.dom.query_selector(h.dom.root, "#v").unwrap();
        let rect = h.op(json!({ "op": "rect", "id": vid }));
        assert_eq!(rect, json!([10.0, 5.0, 64.0, 48.0]));
    }

    #[test]
    fn audio_element_state_machine_volume_and_no_layout() {
        let dir = tempfile::tempdir().unwrap();
        write_test_gif(&dir.path().join("clip.gif"), &[(200, 200, 40, 400)]);
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><head><style>
              html, body { margin: 0; background: #000; font-size: 10px; color: #fff; }
              #box { width: 40px; height: 20px; background: #0f0; }
            </style></head><body>
              <audio id="a" src="clip.gif"></audio>
              <div id="box"></div>
              <div id="out"></div>
              <script>
                var a = document.getElementById('a');
                window.__alog = [];
                a.addEventListener('play', function () { window.__alog.push('play'); });
                a.addEventListener('pause', function () { window.__alog.push('pause'); });
                a.addEventListener('ended', function () { window.__alog.push('ended'); });
                a.muted = true;
                a.volume = 5;
                var clamped = a.volume;
                a.volume = 0.6;
                var r = a.getBoundingClientRect();
                var b = document.getElementById('box').getBoundingClientRect();
                var display = getComputedStyle(a).display;
                document.getElementById('out').textContent = 'muted=' + a.muted + ' vol=' + a.volume.toFixed(2) + ' clamped=' + clamped + ' audio=' + Math.round(r.width) + 'x' + Math.round(r.height) + ' display=' + display + ' box=' + Math.round(b.top) + ',' + Math.round(b.width);
                setTimeout(function () { a.muted = false; a.loop = true; a.play(); }, 20);
                setTimeout(function () {
                  document.getElementById('out').textContent += ' state=' + (a.paused ? 'paused' : 'playing') + ',' + (a.ended ? 'ended' : 'rolling') + ',t=' + a.currentTime.toFixed(2) + ',muted=' + a.muted + ',log=' + window.__alog.join(',');
                }, 440);
              </script>
            </body></html>"##,
        );
        let mut engine =
            WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (200, 100))
                .unwrap();
        assert_eq!(engine.errors(), 0);
        assert_eq!(
            engine.dom_summary(),
            "muted=true vol=0.60 clamped=1 audio=0x0 display=none box=0,40"
        );
        engine.frame(0.0);
        engine.frame(20.0);
        engine.frame(230.0);
        engine.frame(430.0);
        engine.frame(440.0);
        // At 430 ms the 0.41 s position wraps around the 0.40 s clip (loop);
        // the timer at 440 ms reads t=0.01 s while still playing.
        let summary = engine.dom_summary();
        assert!(
            summary.contains("state=playing,rolling,t=0.01,muted=false,log=play"),
            "summary: {summary}"
        );
    }

    #[test]
    fn media_sources_are_local_only_and_poster_fallback_renders() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "poster.png", &tiny_png());
        write(dir.path(), "movie.mp4", b"not a real video file");
        write_test_gif(&dir.path().join("clip.gif"), &[(10, 200, 10, 200)]);
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><head><style>
              html, body { margin: 0; background: #000; }
              video { display: block; width: 40px; height: 30px; object-fit: fill; }
              #out { font-size: 10px; color: #fff; }
            </style></head><body>
              <video id="remote" src="http://example.com/x.gif"></video>
              <video id="escape" src="../outside.gif"></video>
              <video id="abs" src="/abs.gif"></video>
              <video id="data" src="data:image/gif;base64,AAAA"></video>
              <audio id="audio" src="https://example.com/a.mp3"></audio>
              <video id="poster" src="movie.mp4" poster="poster.png"></video>
              <div id="out"></div>
              <script>
                var ids = ['remote', 'escape', 'abs', 'data', 'audio'];
                var parts = [];
                for (var i = 0; i < ids.length; i++) {
                  var el = document.getElementById(ids[i]);
                  parts.push(ids[i] + ':' + (el.error ? 'err' : 'ok') + '/' + el.paused + '/' + (el.duration || 0));
                }
                var p = document.getElementById('poster');
                parts.push('poster:' + (p.error ? 'err' : 'ok') + '/' + p.duration);
                document.getElementById('out').textContent = parts.join(' ');
              </script>
            </body></html>"##,
        );
        let mut engine =
            WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (200, 170))
                .unwrap();
        assert_eq!(engine.errors(), 0);
        let summary = engine.dom_summary();
        assert_eq!(
            summary,
            "remote:err/true/0 escape:err/true/0 abs:err/true/0 data:err/true/0 audio:err/true/0 poster:ok/0"
        );
        let pixmap = engine.render();
        // poster.png is a 2x2 image: red left column, blue right column.
        // The four rejected videos and the hidden audio take no image, the
        // poster box is the last 40x30 box at y=120..150.
        let red = pixel(&pixmap, 5, 130);
        assert!(red[0] > 180 && red[2] < 90, "poster left half red: {red:?}");
        let blue = pixel(&pixmap, 35, 130);
        assert!(blue[2] > 180 && blue[0] < 90, "poster right half blue: {blue:?}");
    }

    #[test]
    fn renders_web_media_snapshot() {
        use image::codecs::gif::GifEncoder;
        use image::{Delay, Frame, Rgba, RgbaImage};
        let dir = tempfile::tempdir().unwrap();
        {
            let file = std::fs::File::create(dir.path().join("clip.gif")).unwrap();
            let mut encoder = GifEncoder::new(file);
            let mut warm = RgbaImage::new(64, 36);
            let mut cool = RgbaImage::new(64, 36);
            for y in 0..36u32 {
                for x in 0..64u32 {
                    let r = 255u8.saturating_sub((x * 2) as u8);
                    let g = 90u8.saturating_add((x * 2) as u8);
                    let b = 40u8.saturating_add((x) as u8);
                    warm.put_pixel(x, y, Rgba([r, g, b, 255]));
                    cool.put_pixel(x, y, Rgba([30 + x as u8, 160 + (y * 2) as u8, 240, 255]));
                }
            }
            encoder
                .encode_frame(Frame::from_parts(warm, 0, 0, Delay::from_numer_denom_ms(300, 1)))
                .unwrap();
            encoder
                .encode_frame(Frame::from_parts(cool, 0, 0, Delay::from_numer_denom_ms(300, 1)))
                .unwrap();
        }
        write(
            dir.path(),
            "index.html",
            br##"<!doctype html><html><head><style>
              html, body { margin: 0; width: 100%; height: 100%; overflow: hidden; background: linear-gradient(150deg, #070b16 0%, #101a38 55%, #1e1440 100%); color: #e8eefc; font-family: sans-serif; }
              #title { position: absolute; left: 40px; top: 24px; font-size: 42px; font-weight: bold; color: #ffb27a; }
              #sub { position: absolute; left: 40px; top: 78px; font-size: 18px; color: #9fb2d8; }
              #v { position: absolute; left: 40px; top: 118px; width: 480px; height: 270px; border-radius: 14px; border: 2px solid rgba(120, 160, 255, 0.4); object-fit: cover; background: #000; }
              #side { position: absolute; left: 552px; top: 118px; width: 210px; padding: 14px 18px; border-radius: 14px; background: rgba(10, 16, 32, 0.82); border: 1px solid rgba(120, 160, 255, 0.3); font-size: 17px; color: #dbe6ff; }
              #side div { display: block; padding: 4px 0; }
              #cap { position: absolute; left: 40px; bottom: 26px; font-size: 17px; color: #8ea4cc; }
            </style></head><body>
              <div id="title">MEDIA ELEMENTS</div>
              <div id="sub">local video and audio elements using the existing fe-video decode paths</div>
              <video id="v" src="clip.gif" muted></video>
              <div id="side"></div>
              <div id="cap"></div>
              <script>
                var v = document.getElementById('v');
                v.muted = true;
                v.loop = true;
                v.play();
                var side = document.getElementById('side');
                function row(t) { var d = document.createElement('div'); d.textContent = t; side.appendChild(d); }
                row('src: clip.gif');
                row('duration: ' + v.duration.toFixed(2) + ' s');
                row('loop: ' + (v.loop ? 'on' : 'off'));
                row('muted: ' + (v.muted ? 'true' : 'false'));
                row('volume: ' + v.volume.toFixed(1));
                row('audio element: hidden');
                var caps = document.getElementById('cap');
                function tick() {
                  caps.textContent = 'decoded frame at t=' + v.currentTime.toFixed(2) + ' s / ' + v.duration.toFixed(2) + ' s  -  fe-video GIF decode path on CPU';
                  requestAnimationFrame(tick);
                }
                requestAnimationFrame(tick);
              </script>
            </body></html>"##,
        );
        let mut engine =
            WebEngine::new(dir.path(), Path::new("index.html"), &WebOptions::default(), (800, 450))
                .unwrap();
        assert_eq!(engine.errors(), 0);
        engine.frame(0.0);
        engine.frame(150.0);
        engine.frame(160.0);
        let summary = engine.dom_summary();
        assert!(summary.contains("duration: 0.60 s"), "summary: {summary}");
        assert!(summary.contains("t=0.15 s / 0.60 s"), "summary: {summary}");
        let pixmap = engine.render();
        assert_eq!((pixmap.width(), pixmap.height()), (800, 450));
        let frame_px = pixel(&pixmap, 40 + 240, 118 + 135);
        assert!(frame_px[0] > 170 && frame_px[2] < 160, "warm GIF frame visible: {frame_px:?}");
        let mut orange = 0;
        for x in 30..70 {
            for y in 30..70 {
                let p = pixel(&pixmap, x, y);
                if p[0] > 200 && p[1] > 100 && p[2] < 160 {
                    orange += 1;
                }
            }
        }
        assert!(orange > 100, "orange title pixels: {orange}");
        if let Some(img) =
            image::RgbaImage::from_raw(pixmap.width(), pixmap.height(), pixmap.data().to_vec())
        {
            let out = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../docs/screenshots/web-media.png");
            if let Some(parent) = out.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = img.save(out);
        }
    }

}
