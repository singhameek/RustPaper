//! Built-in 5x7 bitmap font and text rasteriser for scene text layers.
//!
//! Every printable character has a 5x7 pixel glyph. Lowercase letters use the
//! uppercase glyph shape; characters without a glyph (accented letters, CJK,
//! emoji) are drawn as `?`. Text is rasterised to a white RGBA image whose
//! alpha carries the glyph shape, so the normal layer tint, alpha, rotation
//! and effects apply to text exactly as they do to image layers.

use image::RgbaImage;

/// Glyph width in font pixels.
pub const GLYPH_W: usize = 5;
/// Glyph height in font pixels.
pub const GLYPH_H: usize = 7;
/// Horizontal advance per character in font pixels (glyph + 1 px gap).
pub const GLYPH_ADVANCE: usize = 6;
/// Vertical advance per line in font pixels (height + 1 px gap).
pub const LINE_ADVANCE: usize = 8;
/// Longest text string rendered for one layer.
pub const MAX_TEXT_CHARS: usize = 256;
/// Largest generated text texture side in pixels.
pub const MAX_TEXT_TEXTURE_SIDE: u32 = 4096;

/// The 5x7 glyph bitmap for a character, one byte per row (bit 4 = leftmost).
pub fn glyph(ch: char) -> [u8; GLYPH_H] {
    let upper = ch.to_ascii_uppercase();
    match upper {
        ' ' => [0, 0, 0, 0, 0, 0, 0],
        '!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100],
        '"' => [0b01010, 0b01010, 0b01010, 0, 0, 0, 0],
        '#' => [0b01010, 0b01010, 0b11111, 0b01010, 0b11111, 0b01010, 0b01010],
        '$' => [0b00100, 0b01111, 0b10100, 0b01110, 0b00101, 0b11110, 0b00100],
        '%' => [0b11000, 0b11001, 0b00010, 0b00100, 0b01000, 0b10011, 0b00011],
        '&' => [0b01100, 0b10010, 0b10100, 0b01000, 0b10101, 0b10010, 0b01101],
        '\'' => [0b00100, 0b00100, 0b01000, 0, 0, 0, 0],
        '(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
        ')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
        '*' => [0, 0b00100, 0b10101, 0b01110, 0b10101, 0b00100, 0],
        '+' => [0, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0],
        ',' => [0, 0, 0, 0, 0b00100, 0b00100, 0b01000],
        '-' => [0, 0, 0, 0b11111, 0, 0, 0],
        '.' => [0, 0, 0, 0, 0, 0b01100, 0b01100],
        '/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111],
        '3' => [0b11111, 0b00010, 0b00100, 0b00010, 0b00001, 0b10001, 0b01110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        ':' => [0, 0b01100, 0b01100, 0, 0b01100, 0b01100, 0],
        ';' => [0, 0b01100, 0b01100, 0, 0b01100, 0b00100, 0b01000],
        '<' => [0b00010, 0b00100, 0b01000, 0b10000, 0b01000, 0b00100, 0b00010],
        '=' => [0, 0, 0b11111, 0, 0b11111, 0, 0],
        '>' => [0b01000, 0b00100, 0b00010, 0b00001, 0b00010, 0b00100, 0b01000],
        '?' => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0, 0b00100],
        '@' => [0b01110, 0b10001, 0b00001, 0b01101, 0b10101, 0b10101, 0b01110],
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100],
        'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100],
        'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b10101, 0b01010],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        '[' => [0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110],
        '\\' => [0b10000, 0b01000, 0b01000, 0b00100, 0b00010, 0b00010, 0b00001],
        ']' => [0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110],
        '^' => [0b00100, 0b01010, 0b10001, 0, 0, 0, 0],
        '_' => [0, 0, 0, 0, 0, 0, 0b11111],
        '`' => [0b01000, 0b00100, 0b00010, 0, 0, 0, 0],
        '{' => [0b00010, 0b00100, 0b00100, 0b01000, 0b00100, 0b00100, 0b00010],
        '|' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        '}' => [0b01000, 0b00100, 0b00100, 0b00010, 0b00100, 0b00100, 0b01000],
        '~' => [0, 0, 0b01000, 0b10101, 0b00010, 0, 0],
        _ => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0, 0b00100],
    }
}

/// Number of characters drawn per line (truncated to [`MAX_TEXT_CHARS`] total
/// and with tabs expanded to four spaces).
pub fn normalized_lines(text: &str) -> Vec<String> {
    let mut budget = MAX_TEXT_CHARS;
    let mut lines = Vec::new();
    for raw in text.split('\n') {
        let mut line = String::new();
        for ch in raw.chars() {
            if budget == 0 {
                break;
            }
            if ch == '\r' {
                continue;
            }
            if ch == '\t' {
                for _ in 0..4 {
                    if budget == 0 {
                        break;
                    }
                    line.push(' ');
                    budget -= 1;
                }
                continue;
            }
            if ch.is_control() {
                continue;
            }
            line.push(ch);
            budget -= 1;
        }
        if budget == 0 {
            lines.push(line);
            break;
        }
        lines.push(line);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// Font pixel size of a text block: `(width, height, max_line_chars)`.
pub fn text_font_pixels(text: &str) -> (usize, usize, usize) {
    let lines = normalized_lines(text);
    let max_chars = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0);
    let width = if max_chars == 0 {
        0
    } else {
        max_chars * GLYPH_ADVANCE - 1
    };
    let height = lines.len() * LINE_ADVANCE - 1;
    (width, height, max_chars)
}

/// Picks the integer glyph scale for a font size in scene pixels, bounded so
/// the generated texture stays within [`MAX_TEXT_TEXTURE_SIDE`].
pub fn glyph_scale(text: &str, font_size: f32) -> u32 {
    let size = if font_size.is_finite() {
        font_size.clamp(8.0, 512.0)
    } else {
        48.0
    };
    let (fw, fh, _) = text_font_pixels(text);
    let mut scale = (size / GLYPH_H as f32).round().max(1.0) as u32;
    let by_width = if fw > 0 {
        MAX_TEXT_TEXTURE_SIDE / fw as u32
    } else {
        scale
    };
    let by_height = MAX_TEXT_TEXTURE_SIDE / fh.max(1) as u32;
    scale = scale.min(by_width.max(1)).min(by_height.max(1)).max(1);
    scale
}

/// Rasterises text to a white RGBA image (alpha = glyph coverage). The image
/// size is in scene pixels: natural font pixels scaled by [`glyph_scale`].
/// Returns `None` for empty text.
pub fn rasterize_text(text: &str, font_size: f32) -> Option<RgbaImage> {
    if text.trim().is_empty() {
        return None;
    }
    let lines = normalized_lines(text);
    let (fw, fh, _) = text_font_pixels(&lines.join("\n"));
    if fw == 0 || fh == 0 {
        return None;
    }
    let scale = glyph_scale(text, font_size);
    let width = (fw as u32).saturating_mul(scale);
    let height = (fh as u32).saturating_mul(scale);
    if width == 0 || height == 0 {
        return None;
    }
    let mut img = RgbaImage::new(width, height);
    for (line_index, line) in lines.iter().enumerate() {
        let line_top = line_index * LINE_ADVANCE;
        for (char_index, ch) in line.chars().enumerate() {
            let rows = glyph(ch);
            let left = char_index * GLYPH_ADVANCE;
            for (row, bits) in rows.iter().enumerate() {
                for col in 0..GLYPH_W {
                    if bits & (1 << (GLYPH_W - 1 - col)) == 0 {
                        continue;
                    }
                    let x0 = (left + col) as u32 * scale;
                    let y0 = (line_top + row) as u32 * scale;
                    for dy in 0..scale {
                        for dx in 0..scale {
                            let x = x0 + dx;
                            let y = y0 + dy;
                            if x < width && y < height {
                                img.put_pixel(x, y, image::Rgba([255, 255, 255, 255]));
                            }
                        }
                    }
                }
            }
        }
    }
    Some(img)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opaque_pixels(img: &RgbaImage) -> usize {
        img.pixels().filter(|p| p.0[3] > 0).count()
    }

    #[test]
    fn glyphs_are_5x7_and_cover_ascii() {
        for ch in ' '..='~' {
            let rows = glyph(ch);
            for bits in rows {
                assert!(bits < 32, "glyph {ch:?} row {bits:#b} uses more than 5 bits");
            }
        }
        assert_eq!(glyph(' '), [0; 7]);
        assert!(glyph('A').iter().any(|b| *b != 0));
        assert_ne!(glyph('A'), glyph('B'));
        // Lowercase uses the uppercase glyph shape.
        assert_eq!(glyph('a'), glyph('A'));
        // Unknown characters fall back to '?'.
        assert_eq!(glyph('é'), glyph('?'));
        assert_eq!(glyph('雪'), glyph('?'));
    }

    #[test]
    fn rasterizes_text_at_integer_scale() {
        // "AB": two glyphs -> 2*6-1 = 11 font px wide, 7 tall. font_size 14 -> scale 2 -> 22x14.
        let img = rasterize_text("AB", 14.0).unwrap();
        assert_eq!(img.dimensions(), (22, 14));
        assert!(opaque_pixels(&img) > 20);
        assert!(img.pixels().all(|p| p.0 == [255, 255, 255, 255] || p.0[3] == 0));
        assert_eq!(rasterize_text("   ", 14.0), None);
        assert_eq!(rasterize_text("", 14.0), None);
        // NaN / huge font sizes fall back to a sane scale.
        let big = rasterize_text("A", f32::NAN).unwrap();
        assert!(big.width() <= MAX_TEXT_TEXTURE_SIDE && big.height() <= MAX_TEXT_TEXTURE_SIDE);
        let wide = rasterize_text(&"W".repeat(200), 512.0).unwrap();
        assert!(wide.width() <= MAX_TEXT_TEXTURE_SIDE);
        assert!(wide.height() <= MAX_TEXT_TEXTURE_SIDE);
    }

    #[test]
    fn multiline_and_long_text_are_bounded() {
        let img = rasterize_text("HI\nTOP", 7.0).unwrap();
        // 3 chars wide -> 3*6-1 = 17, 2 lines -> 2*8-1 = 15
        assert_eq!(img.dimensions(), (17, 15));
        let long = "A".repeat(MAX_TEXT_CHARS + 50);
        let img = rasterize_text(&long, 7.0).unwrap();
        assert_eq!(img.width(), ((MAX_TEXT_CHARS * GLYPH_ADVANCE - 1) as u32));
        let (fw, fh, chars) = text_font_pixels("A\tB");
        assert_eq!(chars, 6); // tab expands to 4 spaces
        assert_eq!((fw, fh), (6 * 6 - 1, 7));
    }

    #[test]
    fn scale_grows_with_font_size() {
        assert_eq!(glyph_scale("A", 7.0), 1);
        assert_eq!(glyph_scale("A", 14.0), 2);
        assert_eq!(glyph_scale("A", 70.0), 10);
        assert_eq!(glyph_scale("A", -5.0), 1, "tiny sizes clamp to scale 1");
    }
}
