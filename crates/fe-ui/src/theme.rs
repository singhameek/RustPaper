//! Visual identity for RustPaper: obsidian surfaces, ember accent, mint detail.

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, FontId};
use std::collections::BTreeMap;
use std::sync::Arc;

pub const BG: Color32 = Color32::from_rgb(12, 13, 16);
pub const SIDEBAR: Color32 = Color32::from_rgb(16, 18, 22);
pub const CARD: Color32 = Color32::from_rgb(22, 25, 32);
pub const CARD_HOVER: Color32 = Color32::from_rgb(28, 32, 41);
pub const RAISED: Color32 = Color32::from_rgb(29, 33, 42);
pub const INPUT: Color32 = Color32::from_rgb(18, 20, 26);
pub const BORDER: Color32 = Color32::from_rgb(39, 44, 54);
pub const BORDER_STRONG: Color32 = Color32::from_rgb(58, 65, 80);
pub const TEXT: Color32 = Color32::from_rgb(244, 241, 234);
pub const TEXT_2: Color32 = Color32::from_rgb(160, 168, 183);
pub const MUTED: Color32 = Color32::from_rgb(112, 120, 136);
pub const EMBER: Color32 = Color32::from_rgb(255, 107, 61);
pub const EMBER_HOVER: Color32 = Color32::from_rgb(255, 135, 100);
pub const EMBER_PRESSED: Color32 = Color32::from_rgb(224, 86, 46);
pub const EMBER_TEXT: Color32 = Color32::from_rgb(34, 14, 8);
pub const TEAL: Color32 = Color32::from_rgb(69, 214, 194);
pub const GREEN: Color32 = Color32::from_rgb(87, 214, 138);
pub const AMBER: Color32 = Color32::from_rgb(245, 185, 74);
pub const RED: Color32 = Color32::from_rgb(240, 106, 106);
pub const SKY: Color32 = Color32::from_rgb(124, 196, 255);

/// Accent colours offered by the Customise page.
pub const ACCENT_PRESETS: [(&str, &str); 6] = [
    ("Ember", "#ff6b3d"),
    ("Mint", "#45d6c2"),
    ("Gold", "#f5b94a"),
    ("Sky", "#7cc4ff"),
    ("Rose", "#ff7aa8"),
    ("Violet", "#a78bfa"),
];

/// Parses `#rrggbb` into a colour; anything else falls back to [`EMBER`].
pub fn accent_from_hex(hex: &str) -> Color32 {
    let hex = hex.trim();
    let bytes = hex.as_bytes();
    if bytes.len() == 7 && bytes[0] == b'#' {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&hex[1..3], 16),
            u8::from_str_radix(&hex[3..5], 16),
            u8::from_str_radix(&hex[5..7], 16),
        ) {
            return Color32::from_rgb(r, g, b);
        }
    }
    EMBER
}

/// Accent colour from a config (falls back to ember).
pub fn accent_for(config: &fe_core::Config) -> Color32 {
    accent_from_hex(&config.theme.accent)
}

/// Readable text colour on top of `accent`.
pub fn accent_text_color(accent: Color32) -> Color32 {
    let [r, g, b, _] = accent.to_srgba_unmultiplied();
    let luma = 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32;
    if luma > 150.0 {
        Color32::from_rgb(20, 18, 22)
    } else {
        Color32::from_rgb(255, 247, 240)
    }
}

pub const DISPLAY: &str = "rp-display";
pub const SEMIBOLD: &str = "rp-semibold";
pub const MEDIUM: &str = "rp-medium";
pub const MONO: &str = "rp-mono";

pub fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

pub fn with_alpha(c: Color32, a: u8) -> Color32 {
    let [r, g, b, _] = c.to_srgba_unmultiplied();
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

pub fn mix_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let a = a.to_array();
    let b = b.to_array();
    Color32::from_rgba_premultiplied(
        (a[0] as f32 + (b[0] as f32 - a[0] as f32) * t) as u8,
        (a[1] as f32 + (b[1] as f32 - a[1] as f32) * t) as u8,
        (a[2] as f32 + (b[2] as f32 - a[2] as f32) * t) as u8,
        (a[3] as f32 + (b[3] as f32 - a[3] as f32) * t) as u8,
    )
}

/// Installs Space Grotesk and JetBrains Mono as the UI fonts.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let old_prop = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let old_mono = fonts
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    let add = |name: &str, bytes: &'static [u8], fonts: &mut FontDefinitions| {
        fonts
            .font_data
            .insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
    };
    add("sg-reg", include_bytes!("../../../assets/fonts/SpaceGrotesk-Regular.ttf"), &mut fonts);
    add("sg-med", include_bytes!("../../../assets/fonts/SpaceGrotesk-Medium.ttf"), &mut fonts);
    add("sg-semi", include_bytes!("../../../assets/fonts/SpaceGrotesk-SemiBold.ttf"), &mut fonts);
    add("sg-bold", include_bytes!("../../../assets/fonts/SpaceGrotesk-Bold.ttf"), &mut fonts);
    add("jb-reg", include_bytes!("../../../assets/fonts/JetBrainsMono-Regular.ttf"), &mut fonts);
    add("jb-med", include_bytes!("../../../assets/fonts/JetBrainsMono-Medium.ttf"), &mut fonts);

    let mut fallback = old_prop.clone();
    for extra in ["NotoEmoji-Regular", "emoji-icon-font"] {
        if fonts.font_data.contains_key(extra) && !fallback.iter().any(|f| f == extra) {
            fallback.push(extra.to_string());
        }
    }

    let chain = |primary: &[&str], fallback: &[String]| -> Vec<String> {
        let mut v: Vec<String> = primary.iter().map(|s| s.to_string()).collect();
        v.extend(fallback.iter().cloned());
        v
    };

    let mut families: BTreeMap<FontFamily, Vec<String>> = BTreeMap::new();
    families.insert(FontFamily::Proportional, chain(&["sg-reg", "sg-med"], &fallback));
    families.insert(FontFamily::Monospace, chain(&["jb-med", "jb-reg"], &old_mono));
    families.insert(FontFamily::Name(DISPLAY.into()), chain(&["sg-bold", "sg-semi", "sg-med"], &fallback));
    families.insert(FontFamily::Name(SEMIBOLD.into()), chain(&["sg-semi", "sg-med", "sg-reg"], &fallback));
    families.insert(FontFamily::Name(MEDIUM.into()), chain(&["sg-med", "sg-reg"], &fallback));
    families.insert(FontFamily::Name(MONO.into()), chain(&["jb-med", "jb-reg"], &old_mono));
    fonts.families = families;
    ctx.set_fonts(fonts);
}

pub fn f_display(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(DISPLAY.into()))
}

pub fn f_semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

pub fn f_medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(MEDIUM.into()))
}

pub fn f_body(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn f_mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(MONO.into()))
}
