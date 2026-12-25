//! Bundled fonts, text measurement and software glyph drawing.
//!
//! The built-in web engine rasterizes text with `fontdue` into tiny-skia
//! pixmaps. Fonts are the same OFL files shipped with the desktop UI.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use fontdue::{Font, FontSettings};
use tiny_skia::{Mask, Pixmap, PixmapPaint, Transform};

use crate::css::Color;

const SPACE_GROTESK_REGULAR: &[u8] = include_bytes!("../../../assets/fonts/SpaceGrotesk-Regular.ttf");
const SPACE_GROTESK_MEDIUM: &[u8] = include_bytes!("../../../assets/fonts/SpaceGrotesk-Medium.ttf");
const SPACE_GROTESK_SEMIBOLD: &[u8] = include_bytes!("../../../assets/fonts/SpaceGrotesk-SemiBold.ttf");
const SPACE_GROTESK_BOLD: &[u8] = include_bytes!("../../../assets/fonts/SpaceGrotesk-Bold.ttf");
const JETBRAINS_MONO_REGULAR: &[u8] = include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf");
const JETBRAINS_MONO_MEDIUM: &[u8] = include_bytes!("../../../assets/fonts/JetBrainsMono-Medium.ttf");

pub struct FontSet {
    regular: Font,
    medium: Font,
    semibold: Font,
    bold: Font,
    mono: Font,
    mono_medium: Font,
}

fn load(bytes: &'static [u8]) -> Font {
    Font::from_bytes(bytes, FontSettings::default()).expect("bundled font must parse")
}

pub fn fonts() -> &'static FontSet {
    static SET: OnceLock<FontSet> = OnceLock::new();
    SET.get_or_init(|| FontSet {
        regular: load(SPACE_GROTESK_REGULAR),
        medium: load(SPACE_GROTESK_MEDIUM),
        semibold: load(SPACE_GROTESK_SEMIBOLD),
        bold: load(SPACE_GROTESK_BOLD),
        mono: load(JETBRAINS_MONO_REGULAR),
        mono_medium: load(JETBRAINS_MONO_MEDIUM),
    })
}

/// Custom fonts loaded from `@font-face` rules, keyed by lower-case family.
struct CustomFonts {
    next_id: u8,
    by_family: HashMap<String, (u8, Arc<Font>)>,
}

fn custom_fonts() -> &'static Mutex<CustomFonts> {
    static CUSTOM: OnceLock<Mutex<CustomFonts>> = OnceLock::new();
    CUSTOM.get_or_init(|| {
        Mutex::new(CustomFonts {
            next_id: 6,
            by_family: HashMap::new(),
        })
    })
}

/// Largest local font file accepted from `@font-face`.
const MAX_FONT_BYTES: usize = 32 * 1024 * 1024;
/// Custom families kept before the registry resets.
const MAX_CUSTOM_FONTS: usize = 64;
/// Upper bounds for WOFF table decoding.
const WOFF_MAX_TABLES: usize = 512;
const WOFF_MAX_TABLE_BYTES: usize = 16 * 1024 * 1024;
const WOFF_MAX_TOTAL_BYTES: usize = 64 * 1024 * 1024;

fn be_u16(bytes: &[u8], at: usize) -> Option<u16> {
    let b = bytes.get(at..at + 2)?;
    Some(u16::from_be_bytes([b[0], b[1]]))
}

fn be_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let b = bytes.get(at..at + 4)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// OpenType table checksum: sum of big-endian u32 words, zero padded.
fn sfnt_checksum(data: &[u8]) -> u32 {
    let mut sum = 0u32;
    let mut chunks = data.chunks_exact(4);
    for c in &mut chunks {
        sum = sum.wrapping_add(u32::from_be_bytes([c[0], c[1], c[2], c[3]]));
    }
    let rem = chunks.remainder();
    if !rem.is_empty() {
        let mut word = [0u8; 4];
        word[..rem.len()].copy_from_slice(rem);
        sum = sum.wrapping_add(u32::from_be_bytes(word));
    }
    sum
}

/// Decodes a WOFF 1.0 font into a plain sfnt (TrueType/OpenType) byte stream
/// that `fontdue` can parse. WOFF2 is intentionally not handled here: it needs
/// Brotli and the glyph-table transform, and no WOFF2 crate is available
/// offline, so callers reject `wOF2` with a warning.
pub fn decode_woff(bytes: &[u8]) -> Result<Vec<u8>, String> {
    if bytes.len() < 44 {
        return Err("WOFF file is shorter than the 44-byte header".to_string());
    }
    if &bytes[0..4] != b"wOFF" {
        return Err("missing wOFF signature".to_string());
    }
    let flavor = be_u32(bytes, 4).ok_or("missing WOFF flavor")?;
    // 0x00010000 = TrueType, 'OTTO' = CFF OpenType, 'true' = Apple TrueType.
    if !matches!(flavor, 0x0001_0000 | 0x4F54_544F | 0x7472_7565) {
        return Err(format!("unsupported WOFF flavor 0x{flavor:08X}"));
    }
    let declared_len = be_u32(bytes, 8).ok_or("missing WOFF length")? as usize;
    if declared_len < 44 || declared_len > bytes.len() {
        return Err("WOFF length field is out of range".to_string());
    }
    let num_tables = be_u16(bytes, 12).ok_or("missing WOFF table count")? as usize;
    if num_tables == 0 || num_tables > WOFF_MAX_TABLES {
        return Err(format!("WOFF table count {num_tables} is out of range"));
    }
    let dir_end = 44 + num_tables * 20;
    if dir_end > declared_len {
        return Err("WOFF table directory is truncated".to_string());
    }
    struct Entry {
        tag: [u8; 4],
        checksum: u32,
        data: Vec<u8>,
    }
    let mut entries: Vec<Entry> = Vec::with_capacity(num_tables);
    let mut total_orig = 0usize;
    for i in 0..num_tables {
        let rec = 44 + i * 20;
        let tag = [bytes[rec], bytes[rec + 1], bytes[rec + 2], bytes[rec + 3]];
        let offset = be_u32(bytes, rec + 4).ok_or("truncated WOFF directory")? as usize;
        let comp_len = be_u32(bytes, rec + 8).ok_or("truncated WOFF directory")? as usize;
        let orig_len = be_u32(bytes, rec + 12).ok_or("truncated WOFF directory")? as usize;
        let _orig_checksum = be_u32(bytes, rec + 16).ok_or("truncated WOFF directory")?;
        if orig_len == 0 || orig_len > WOFF_MAX_TABLE_BYTES {
            return Err(format!("WOFF table size {orig_len} is out of range"));
        }
        // Per the WOFF spec an uncompressed table stores compLength == origLength;
        // a compressed table must be strictly smaller.
        if comp_len == 0 || comp_len > orig_len {
            return Err("WOFF table length is invalid".to_string());
        }
        let end = offset.checked_add(comp_len).ok_or("WOFF table offset overflow")?;
        if end > declared_len {
            return Err("WOFF table data is truncated".to_string());
        }
        total_orig = total_orig.checked_add(orig_len).ok_or("WOFF size overflow")?;
        if total_orig > WOFF_MAX_TOTAL_BYTES {
            return Err("WOFF tables exceed the size limit".to_string());
        }
        let raw = &bytes[offset..end];
        let data = if comp_len < orig_len {
            use std::io::Read;
            let mut out = Vec::with_capacity(orig_len.min(1 << 20));
            flate2::read::ZlibDecoder::new(raw)
                .take(orig_len as u64 + 1)
                .read_to_end(&mut out)
                .map_err(|e| format!("WOFF zlib error: {e}"))?;
            if out.len() != orig_len {
                return Err(format!(
                    "WOFF table decompressed to {} bytes, expected {orig_len}",
                    out.len()
                ));
            }
            out
        } else {
            raw.to_vec()
        };
        entries.push(Entry { tag, checksum: 0, data });
    }
    entries.sort_by_key(|e| e.tag);
    if entries.windows(2).any(|w| w[0].tag == w[1].tag) {
        return Err("WOFF contains duplicate table tags".to_string());
    }
    // Compute table checksums; the `head` table checksum is defined over a
    // zeroed checkSumAdjustment field.
    let dir_size = 12 + 16 * entries.len();
    let mut cursor = dir_size;
    let mut offsets = Vec::with_capacity(entries.len());
    for e in entries.iter_mut() {
        offsets.push(cursor);
        let padded = (e.data.len() + 3) & !3;
        cursor += padded;
    }
    let mut head_patch: Option<usize> = None;
    for (i, e) in entries.iter_mut().enumerate() {
        if &e.tag == b"head" && e.data.len() >= 12 {
            e.data[8..12].fill(0);
            head_patch = Some(offsets[i] + 8);
        }
        e.checksum = sfnt_checksum(&e.data);
    }
    let sfnt_len = cursor;
    let mut out = vec![0u8; sfnt_len];
    out[0..4].copy_from_slice(&flavor.to_be_bytes());
    out[4..6].copy_from_slice(&(entries.len() as u16).to_be_bytes());
    // searchRange, entrySelector and rangeShift describe the binary search
    // over the table records.
    let n = entries.len() as u16;
    let mut pow2 = 1u16;
    let mut selector = 0u16;
    while pow2.saturating_mul(2) <= n {
        pow2 = pow2.saturating_mul(2);
        selector += 1;
    }
    out[6..8].copy_from_slice(&(pow2 * 16).to_be_bytes());
    out[8..10].copy_from_slice(&selector.to_be_bytes());
    out[10..12].copy_from_slice(&(n.saturating_mul(16).saturating_sub(pow2 * 16)).to_be_bytes());
    for (i, e) in entries.iter().enumerate() {
        let rec = 12 + i * 16;
        out[rec..rec + 4].copy_from_slice(&e.tag);
        out[rec + 4..rec + 8].copy_from_slice(&e.checksum.to_be_bytes());
        out[rec + 8..rec + 12].copy_from_slice(&(offsets[i] as u32).to_be_bytes());
        out[rec + 12..rec + 16].copy_from_slice(&(e.data.len() as u32).to_be_bytes());
        let start = offsets[i];
        out[start..start + e.data.len()].copy_from_slice(&e.data);
    }
    // Whole-font checkSumAdjustment for the head table.
    if let Some(at) = head_patch {
        let whole = sfnt_checksum(&out);
        let adj = 0xB1B0_AFBAu32.wrapping_sub(whole);
        out[at..at + 4].copy_from_slice(&adj.to_be_bytes());
    }
    Ok(out)
}

/// Registers a local font file for `family` (`@font-face`). Accepts TrueType,
/// OpenType and WOFF 1.0 (decoded to sfnt first). Returns false when the data
/// is not a usable font; WOFF2 is rejected with a warning.
pub fn register_custom_font(family: &str, bytes: Vec<u8>) -> bool {
    let family = family
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim()
        .to_ascii_lowercase();
    if family.is_empty() || family.len() > 128 || bytes.is_empty() || bytes.len() > MAX_FONT_BYTES {
        return false;
    }
    let bytes = if bytes.starts_with(b"wOFF") {
        match decode_woff(&bytes) {
            Ok(sfnt) => sfnt,
            Err(e) => {
                log::warn!("fe-web: invalid WOFF font for '{family}': {e}");
                return false;
            }
        }
    } else if bytes.starts_with(b"wOF2") {
        // WOFF2 needs Brotli decompression plus the glyf/loca table
        // transform. No WOFF2/Brotli decoder is available offline here, so
        // the file is skipped with a clear warning instead of being misread.
        log::warn!(
            "fe-web: WOFF2 font for '{family}' is not supported (WOFF2 needs a Brotli decoder); convert it to WOFF or TTF"
        );
        return false;
    } else {
        bytes
    };
    let Ok(font) = Font::from_bytes(bytes, FontSettings::default()) else {
        return false;
    };
    let mut reg = custom_fonts().lock().unwrap_or_else(|e| e.into_inner());
    let id = reg.next_id.max(6);
    reg.next_id = if id >= 250 { 6 } else { id + 1 };
    reg.by_family.insert(family, (id, Arc::new(font)));
    if reg.by_family.len() > MAX_CUSTOM_FONTS {
        // Reset the registry and the glyph cache together so stale ids can
        // never return glyphs rasterized from a different font.
        reg.by_family.clear();
        reg.next_id = 6;
        if let Ok(mut cache) = glyph_cache().lock() {
            cache.clear();
        }
    }
    true
}

/// Removes every custom font (used by tests).
#[allow(dead_code)]
pub fn clear_custom_fonts() {
    if let Ok(mut reg) = custom_fonts().lock() {
        reg.by_family.clear();
        reg.next_id = 6;
    }
    if let Ok(mut cache) = glyph_cache().lock() {
        cache.clear();
    }
}

/// A picked font: either one of the bundled static faces or a custom
/// `@font-face` font.
enum FontRef {
    Builtin(&'static Font),
    Custom(Arc<Font>),
}

impl FontRef {
    fn get(&self) -> &Font {
        match self {
            FontRef::Builtin(f) => f,
            FontRef::Custom(f) => f,
        }
    }
}

fn pick(weight: u16, mono: bool, family: Option<&str>) -> (FontRef, u8) {
    if let Some(family) = family {
        let key = family.trim().to_ascii_lowercase();
        if !key.is_empty() {
            if let Ok(reg) = custom_fonts().lock() {
                if let Some((id, font)) = reg.by_family.get(&key) {
                    return (FontRef::Custom(font.clone()), *id);
                }
            }
        }
    }
    let set = fonts();
    let (font, id) = if mono {
        if weight >= 600 {
            (&set.mono_medium, 5)
        } else {
            (&set.mono, 4)
        }
    } else if weight >= 700 {
        (&set.bold, 3)
    } else if weight >= 600 {
        (&set.semibold, 2)
    } else if weight >= 500 {
        (&set.medium, 1)
    } else {
        (&set.regular, 0)
    };
    (FontRef::Builtin(font), id)
}

/// Text metrics for a run of text.
#[derive(Clone, Debug)]
pub struct TextSpec {
    pub size: f32,
    pub weight: u16,
    pub mono: bool,
    /// Optional custom family name (see [`register_custom_font`]).
    pub family: Option<String>,
    pub letter_spacing: f32,
}

impl Default for TextSpec {
    fn default() -> Self {
        Self { size: 16.0, weight: 400, mono: false, family: None, letter_spacing: 0.0 }
    }
}

/// Width of `text` in pixels at its final size.
pub fn measure(text: &str, spec: &TextSpec) -> f32 {
    let (font_ref, _) = pick(spec.weight, spec.mono, spec.family.as_deref());
    let font = font_ref.get();
    let size = spec.size.max(0.1);
    let mut width = 0.0f32;
    let mut prev: Option<char> = None;
    for ch in text.chars() {
        if let Some(p) = prev {
            if let Some(k) = font.horizontal_kern(p, ch, size) {
                width += k;
            }
        }
        width += font.metrics(ch, size).advance_width + spec.letter_spacing;
        prev = Some(ch);
    }
    width.max(0.0)
}

/// `(ascent, descent, line_height)` in pixels. Descent is positive.
pub fn line_metrics(spec: &TextSpec) -> (f32, f32, f32) {
    let (font_ref, _) = pick(spec.weight, spec.mono, spec.family.as_deref());
    let font = font_ref.get();
    let size = spec.size.max(0.1);
    match font.horizontal_line_metrics(size) {
        Some(m) => {
            let ascent = m.ascent.max(size * 0.6);
            let descent = (-m.descent).max(size * 0.1);
            let line = (ascent + descent).max(size);
            (ascent, descent, line)
        }
        None => (size * 0.8, size * 0.2, size * 1.2),
    }
}

type Glyph = Arc<(fontdue::Metrics, Vec<u8>)>;
type GlyphKey = (u8, char, u32);

fn glyph_cache() -> &'static Mutex<HashMap<GlyphKey, Glyph>> {
    static CACHE: OnceLock<Mutex<HashMap<GlyphKey, Glyph>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn glyph(font: &Font, font_id: u8, ch: char, size: f32) -> Glyph {
    let cache = glyph_cache();
    // Cap the raster size (1024 px) and quantise to 1/4 px. Huge CSS font
    // sizes therefore cannot allocate gigabyte glyph bitmaps.
    let size_q = ((size * 4.0).round().clamp(4.0, 4096.0)) as u32;
    let key = (font_id, ch, size_q);
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(g) = guard.get(&key) {
        return g.clone();
    }
    let (metrics, bitmap) = font.rasterize(ch, size_q as f32 / 4.0);
    // Bound the cache: clear it when it has too many entries or holds more
    // than ~24 MiB of glyph bitmaps.
    if guard.len() > 2048 || guard.values().map(|g| g.1.len()).sum::<usize>() > 24 * 1024 * 1024 {
        guard.clear();
    }
    let glyph: Glyph = Arc::new((metrics, bitmap));
    guard.insert(key, glyph.clone());
    glyph
}

#[inline]
fn blend_pixel(data: &mut [u8], idx: usize, r: f32, g: f32, b: f32, alpha: f32) {
    // Source-over with premultiplied source and destination.
    if alpha <= 0.0 {
        return;
    }
    let inv = 1.0 - alpha;
    let dr = data[idx] as f32;
    let dg = data[idx + 1] as f32;
    let db = data[idx + 2] as f32;
    let da = data[idx + 3] as f32;
    data[idx] = (r * alpha + dr * inv).round().clamp(0.0, 255.0) as u8;
    data[idx + 1] = (g * alpha + dg * inv).round().clamp(0.0, 255.0) as u8;
    data[idx + 2] = (b * alpha + db * inv).round().clamp(0.0, 255.0) as u8;
    data[idx + 3] = (255.0 * alpha + da * inv).round().clamp(0.0, 255.0) as u8;
}

#[allow(clippy::too_many_arguments)]
fn draw_direct(
    pixmap: &mut Pixmap,
    text: &str,
    pen_x: f32,
    baseline: f32,
    color: Color,
    alpha: f32,
    spec: &TextSpec,
    mask: Option<&Mask>,
) {
    let (font_ref, font_id) = pick(spec.weight, spec.mono, spec.family.as_deref());
    let font = font_ref.get();
    let size = spec.size.max(0.1);
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let sr = color.r * 255.0;
    let sg = color.g * 255.0;
    let sb = color.b * 255.0;
    let base_alpha = (color.a * alpha).clamp(0.0, 1.0);
    let mask_dims = mask.map(|m| (m.width() as i32, m.height() as i32));
    let mask_data = mask.map(|m| m.data());
    let data = pixmap.data_mut();
    let mut x = pen_x;
    let mut prev: Option<char> = None;
    for ch in text.chars() {
        if ch == '\n' || ch == '\r' {
            continue;
        }
        if let Some(p) = prev {
            if let Some(k) = font.horizontal_kern(p, ch, size) {
                x += k;
            }
        }
        let adv = font.metrics(ch, size).advance_width;
        if !ch.is_whitespace() {
            let glyph = glyph(font, font_id, ch, size);
            let (metrics, bitmap) = glyph.as_ref();
            // Saturating arithmetic: text positioned at extreme coordinates
            // must not overflow i32 (which panics in debug builds).
            let gx = (x.round() as i32).saturating_add(metrics.xmin);
            let gy = (baseline.round() as i32)
                .saturating_sub(metrics.ymin)
                .saturating_sub(metrics.height as i32);
            let on_screen = gx < pw
                && gy < ph
                && gx.saturating_add(metrics.width as i32) > 0
                && gy.saturating_add(metrics.height as i32) > 0;
            if metrics.width > 0 && metrics.height > 0 && on_screen {
                for row in 0..metrics.height {
                    let py = gy.saturating_add(row as i32);
                    if py < 0 || py >= ph {
                        continue;
                    }
                    let row_start = row * metrics.width;
                    for col in 0..metrics.width {
                        let px = gx.saturating_add(col as i32);
                        if px < 0 || px >= pw {
                            continue;
                        }
                        let cov = bitmap[row_start + col] as f32 / 255.0;
                        if cov <= 0.0 {
                            continue;
                        }
                        let mut a = cov * base_alpha;
                        if let (Some(md), Some((mw, mh))) = (mask_data, mask_dims) {
                            if px < mw && py < mh {
                                a *= md[(py * mw + px) as usize] as f32 / 255.0;
                            } else {
                                a = 0.0;
                            }
                        }
                        if a > 0.0 {
                            let idx = ((py * pw + px) * 4) as usize;
                            blend_pixel(data, idx, sr, sg, sb, a);
                        }
                    }
                }
            }
        }
        x += adv + spec.letter_spacing;
        prev = Some(ch);
    }
}

fn render_layer(text: &str, spec: &TextSpec, color: Color, alpha: f32) -> Option<(Pixmap, f32, f32)> {
    // Bound the off-screen layer: transformed text is laid out into a pixmap
    // first, so a long string at a huge font size would otherwise allocate
    // hundreds of megabytes.
    const MAX_LAYER_W: u32 = 4096;
    const MAX_LAYER_H: u32 = 1024;
    let spec = &TextSpec { size: spec.size.clamp(0.1, 1024.0), ..spec.clone() };
    let (font_ref, font_id) = pick(spec.weight, spec.mono, spec.family.as_deref());
    let font = font_ref.get();
    let size = spec.size;
    let width = measure(text, spec).ceil() + spec.size.ceil() + 4.0;
    let (ascent, descent, _) = line_metrics(spec);
    let height = (ascent + descent).ceil() + 4.0;
    let w = width.clamp(1.0, MAX_LAYER_W as f32) as u32;
    let h = height.clamp(1.0, MAX_LAYER_H as f32) as u32;
    let mut layer = Pixmap::new(w, h)?;
    let baseline = ascent + 2.0;
    let sr = color.r * 255.0;
    let sg = color.g * 255.0;
    let sb = color.b * 255.0;
    let base_alpha = (color.a * alpha).clamp(0.0, 1.0);
    let data = layer.data_mut();
    let pw = w as i32;
    let ph = h as i32;
    let mut x = 2.0f32;
    let mut prev: Option<char> = None;
    for ch in text.chars() {
        if let Some(p) = prev {
            if let Some(k) = font.horizontal_kern(p, ch, size) {
                x += k;
            }
        }
        let adv = font.metrics(ch, size).advance_width;
        if !ch.is_whitespace() {
            let glyph = glyph(font, font_id, ch, size);
            let (metrics, bitmap) = glyph.as_ref();
            let gx = (x.round() as i32).saturating_add(metrics.xmin);
            let gy = (baseline.round() as i32)
                .saturating_sub(metrics.ymin)
                .saturating_sub(metrics.height as i32);
            let on_screen = gx < pw
                && gy < ph
                && gx.saturating_add(metrics.width as i32) > 0
                && gy.saturating_add(metrics.height as i32) > 0;
            if !on_screen {
                x += adv + spec.letter_spacing;
                prev = Some(ch);
                continue;
            }
            for row in 0..metrics.height {
                let py = gy.saturating_add(row as i32);
                if py < 0 || py >= ph {
                    continue;
                }
                for col in 0..metrics.width {
                    let px = gx.saturating_add(col as i32);
                    if px < 0 || px >= pw {
                        continue;
                    }
                    let cov = bitmap[row * metrics.width + col] as f32 / 255.0;
                    let a = cov * base_alpha;
                    if a > 0.0 {
                        let idx = ((py * pw + px) * 4) as usize;
                        blend_pixel(data, idx, sr, sg, sb, a);
                    }
                }
            }
        }
        x += adv + spec.letter_spacing;
        prev = Some(ch);
    }
    Some((layer, -2.0, -baseline))
}

/// Draws `text` with its left edge at `pen_x` and its baseline at `baseline`.
/// `transform` is applied to the text as a whole (rotation/scale/translation).
#[allow(clippy::too_many_arguments)]
pub fn draw_text(
    pixmap: &mut Pixmap,
    text: &str,
    pen_x: f32,
    baseline: f32,
    color: Color,
    alpha: f32,
    spec: &TextSpec,
    transform: Transform,
    mask: Option<&Mask>,
) {
    if text.is_empty() || alpha <= 0.001 || color.a <= 0.001 || spec.size <= 0.0 {
        return;
    }
    if transform.is_identity() {
        draw_direct(pixmap, text, pen_x, baseline, color, alpha, spec, mask);
        return;
    }
    if let Some((layer, ox, oy)) = render_layer(text, spec, color, alpha) {
        let paint = PixmapPaint {
            opacity: 1.0,
            blend_mode: tiny_skia::BlendMode::SourceOver,
            quality: tiny_skia::FilterQuality::Bilinear,
        };
        pixmap.draw_pixmap(
            (pen_x + ox).round() as i32,
            (baseline + oy).round() as i32,
            layer.as_ref(),
            &paint,
            transform,
            mask,
        );
    }
}

#[cfg(test)]
/// Builds a WOFF 1.0 file from a plain TTF: tables are zlib-compressed when
/// that makes them smaller, otherwise stored raw, exactly as the spec says.
pub(crate) fn make_woff_for_test(ttf: &[u8]) -> Vec<u8> {
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;
    assert!(ttf.len() > 12);
    let flavor = &ttf[0..4];
    let num = u16::from_be_bytes([ttf[4], ttf[5]]) as usize;
    struct T {
        tag: [u8; 4],
        orig: Vec<u8>,
        comp: Vec<u8>,
        checksum: u32,
    }
    let mut tables = Vec::new();
    let mut total_sfnt = 12 + 16 * num;
    for i in 0..num {
        let rec = 12 + i * 16;
        let tag = [ttf[rec], ttf[rec + 1], ttf[rec + 2], ttf[rec + 3]];
        let checksum = u32::from_be_bytes([ttf[rec + 4], ttf[rec + 5], ttf[rec + 6], ttf[rec + 7]]);
        let off = u32::from_be_bytes([ttf[rec + 8], ttf[rec + 9], ttf[rec + 10], ttf[rec + 11]]) as usize;
        let len = u32::from_be_bytes([ttf[rec + 12], ttf[rec + 13], ttf[rec + 14], ttf[rec + 15]]) as usize;
        let orig = ttf[off..off + len].to_vec();
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&orig).unwrap();
        let mut comp = enc.finish().unwrap();
        if comp.len() >= orig.len() {
            comp = orig.clone();
        }
        total_sfnt += (len + 3) & !3;
        tables.push(T { tag, orig, comp, checksum });
    }
    tables.sort_by_key(|t| t.tag);
    let dir_end = 44 + 20 * num;
    let mut data_off = dir_end;
    let mut offsets = Vec::new();
    for t in &tables {
        offsets.push(data_off);
        data_off += (t.comp.len() + 3) & !3;
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"wOFF");
    out.extend_from_slice(flavor);
    out.extend_from_slice(&(data_off as u32).to_be_bytes());
    out.extend_from_slice(&(num as u16).to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&(total_sfnt as u32).to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    for _ in 0..5 {
        out.extend_from_slice(&0u32.to_be_bytes());
    }
    for (i, t) in tables.iter().enumerate() {
        out.extend_from_slice(&t.tag);
        out.extend_from_slice(&(offsets[i] as u32).to_be_bytes());
        out.extend_from_slice(&(t.comp.len() as u32).to_be_bytes());
        out.extend_from_slice(&(t.orig.len() as u32).to_be_bytes());
        out.extend_from_slice(&t.checksum.to_be_bytes());
    }
    for (i, t) in tables.iter().enumerate() {
        out.extend_from_slice(&t.comp);
        while out.len() < offsets[i] + ((t.comp.len() + 3) & !3) {
            out.push(0);
        }
    }
    out
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_text_and_line_metrics() {
        let spec = TextSpec { size: 32.0, weight: 400, mono: false, family: None, letter_spacing: 0.0 };
        assert!(measure("Hello", &spec) > 40.0);
        assert!(measure("", &spec) == 0.0);
        assert!(measure("Hello", &spec) > measure("Hi", &spec));
        let (ascent, descent, line) = line_metrics(&spec);
        assert!(ascent > 10.0 && descent > 0.0 && line >= ascent + descent - 0.01);
        let mono = TextSpec { mono: true, ..spec.clone() };
        assert!((measure("ii", &mono) - measure("WW", &mono)).abs() < 2.0);
    }

    #[test]
    fn draws_visible_glyphs_into_pixmap() {
        let mut pixmap = Pixmap::new(120, 48).unwrap();
        let spec = TextSpec { size: 32.0, weight: 700, mono: false, family: None, letter_spacing: 0.0 };
        draw_text(&mut pixmap, "Hi", 4.0, 36.0, Color::WHITE, 1.0, &spec, Transform::identity(), None);
        let opaque = pixmap.data().chunks(4).filter(|p| p[3] > 128).count();
        assert!(opaque > 100, "expected glyph pixels, got {opaque}");
        // Empty text and transparent colors leave the pixmap untouched.
        let mut blank = Pixmap::new(32, 32).unwrap();
        draw_text(&mut blank, "", 0.0, 20.0, Color::WHITE, 1.0, &spec, Transform::identity(), None);
        draw_text(&mut blank, "x", 0.0, 20.0, Color::TRANSPARENT, 1.0, &spec, Transform::identity(), None);
        assert!(blank.data().iter().all(|&b| b == 0));
    }

    #[test]
    fn extreme_coordinates_and_huge_sizes_do_not_panic() {
        let mut pixmap = Pixmap::new(64, 32).unwrap();
        let spec = TextSpec { size: 16.0, weight: 400, mono: false, family: None, letter_spacing: 0.0 };
        draw_text(&mut pixmap, "Hi", 1.0e30, 1.0e30, Color::WHITE, 1.0, &spec, Transform::identity(), None);
        draw_text(&mut pixmap, "Hi", -1.0e30, -1.0e30, Color::WHITE, 1.0, &spec, Transform::identity(), None);
        assert!(pixmap.data().iter().all(|&b| b == 0));
        // Huge font sizes are clamped when rasterising and when building the
        // transformed layer, so they never allocate giant buffers.
        let huge = TextSpec { size: 100_000.0, weight: 700, mono: false, family: None, letter_spacing: 0.0 };
        draw_text(&mut pixmap, "M", 2.0, 30.0, Color::WHITE, 1.0, &huge, Transform::identity(), None);
        let rotated = Transform::from_rotate_at(20.0, 10.0, 10.0);
        draw_text(&mut pixmap, "MMMMMMMM", 0.0, 10.0, Color::WHITE, 1.0, &huge, rotated, None);
        assert!(measure("wide", &huge).is_finite());
        let nan = TextSpec { size: f32::NAN, weight: 400, mono: false, family: None, letter_spacing: 0.0 };
        draw_text(&mut pixmap, "ok", 0.0, 10.0, Color::WHITE, 1.0, &nan, Transform::identity(), None);
        assert!(measure("ok", &nan).is_finite());
    }

    #[test]
    fn transformed_text_draws_somewhere() {
        let mut pixmap = Pixmap::new(160, 160).unwrap();
        let spec = TextSpec { size: 24.0, weight: 500, mono: false, family: None, letter_spacing: 1.0 };
        let transform = Transform::from_rotate_at(30.0, 80.0, 80.0).pre_concat(Transform::from_translate(20.0, 25.0));
        draw_text(&mut pixmap, "Rotate", 0.0, 10.0, Color::WHITE, 0.8, &spec, transform, None);
        let opaque = pixmap.data().chunks(4).filter(|p| p[3] > 40).count();
        assert!(opaque > 50, "expected rotated glyph pixels, got {opaque}");
    }

    #[test]
    fn woff_decodes_to_usable_sfnt_and_renders() {
        let woff = make_woff_for_test(SPACE_GROTESK_BOLD);
        assert_eq!(&woff[0..4], b"wOFF");
        let sfnt = decode_woff(&woff).expect("WOFF should decode");
        assert_eq!(sfnt.len(), woff_total_sfnt_for_test(&woff));
        assert!(Font::from_bytes(sfnt.clone(), FontSettings::default()).is_ok());
        // Registered under a custom family, the WOFF font measures and draws
        // real glyphs through the normal @font-face path.
        clear_custom_fonts();
        assert!(register_custom_font("Woff Display", woff.clone()));
        let spec = TextSpec {
            size: 30.0,
            weight: 400,
            mono: false,
            family: Some("woff display".into()),
            letter_spacing: 0.0,
        };
        let width = measure("Woff", &spec);
        assert!(width > 30.0, "WOFF font should measure text: {width}");
        let mut pixmap = Pixmap::new(180, 64).unwrap();
        draw_text(&mut pixmap, "Woff", 4.0, 42.0, Color::WHITE, 1.0, &spec, Transform::identity(), None);
        let opaque = pixmap.data().chunks(4).filter(|p| p[3] > 128).count();
        assert!(opaque > 100, "expected glyph pixels from the WOFF font, got {opaque}");
        clear_custom_fonts();
    }

    fn woff_total_sfnt_for_test(woff: &[u8]) -> usize {
        u32::from_be_bytes([woff[16], woff[17], woff[18], woff[19]]) as usize
    }

    #[test]
    fn woff_rejects_bad_and_woff2_fonts_safely() {
        let woff = make_woff_for_test(SPACE_GROTESK_BOLD);
        // Truncated files and bad signatures are clean errors, never panics.
        for cut in [0usize, 4, 20, 44, 60, woff.len() / 2, woff.len() - 1] {
            assert!(decode_woff(&woff[..cut]).is_err(), "truncated at {cut} must fail");
        }
        let mut bad = woff.clone();
        bad[0] = b'X';
        assert!(decode_woff(&bad).is_err());
        // A corrupt zlib stream fails to decompress.
        let mut corrupt = woff.clone();
        let num = u16::from_be_bytes([woff[12], woff[13]]) as usize;
        let mut flipped = false;
        for i in 0..num {
            let rec = 44 + i * 20;
            let off = u32::from_be_bytes([woff[rec + 4], woff[rec + 5], woff[rec + 6], woff[rec + 7]]) as usize;
            let comp = u32::from_be_bytes([woff[rec + 8], woff[rec + 9], woff[rec + 10], woff[rec + 11]]) as usize;
            let orig = u32::from_be_bytes([woff[rec + 12], woff[rec + 13], woff[rec + 14], woff[rec + 15]]) as usize;
            if comp < orig {
                corrupt[off + comp / 2] ^= 0xFF;
                flipped = true;
                break;
            }
        }
        assert!(flipped, "the test font must have at least one compressed table");
        assert!(decode_woff(&corrupt).is_err());
        // WOFF2 magic is rejected with a warning and a false result.
        clear_custom_fonts();
        let mut woff2 = woff.clone();
        woff2[3] = b'2';
        assert_eq!(&woff2[0..4], b"wOF2");
        assert!(!register_custom_font("Woff Two", woff2));
        // A WOFF with an absurd table count is rejected before allocating.
        let mut many = woff.clone();
        many[12..14].copy_from_slice(&0xFFFFu16.to_be_bytes());
        assert!(decode_woff(&many).is_err());
    }

    #[test]
    fn custom_font_family_is_used_for_measure_and_draw() {
        clear_custom_fonts();
        // Register the bundled font under a new family name (same glyph data).
        assert!(register_custom_font("  Test Display  ", SPACE_GROTESK_BOLD.to_vec()));
        assert!(!register_custom_font("", SPACE_GROTESK_BOLD.to_vec()));
        assert!(!register_custom_font("Broken", vec![0, 1, 2, 3]));
        let spec = TextSpec {
            size: 28.0,
            weight: 400,
            mono: false,
            family: Some("test display".into()),
            letter_spacing: 0.0,
        };
        let width = measure("Hello", &spec);
        assert!(width > 20.0);
        let mut pixmap = Pixmap::new(160, 64).unwrap();
        draw_text(&mut pixmap, "Hello", 4.0, 40.0, Color::WHITE, 1.0, &spec, Transform::identity(), None);
        let opaque = pixmap.data().chunks(4).filter(|p| p[3] > 128).count();
        assert!(opaque > 100, "expected custom font glyphs, got {opaque}");
        // An unknown family falls back to the built-in faces.
        let unknown = TextSpec { family: Some("not installed".into()), ..spec.clone() };
        assert!(measure("Hello", &unknown) > 20.0);
        clear_custom_fonts();
    }
}
