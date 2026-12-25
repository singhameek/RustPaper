//! Shared painted widgets and small vector icons.

use eframe::egui::{self, Align2, Color32, Pos2, Rect, Sense, Shape, Stroke, StrokeKind};
use egui::pos2;

use crate::state::{kind_color, UiState};
use crate::theme::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BtnKind {
    Primary,
    Secondary,
    Ghost,
    Soft,
    Disabled,
}

pub fn text_width(p: &egui::Painter, text: &str, font: egui::FontId) -> f32 {
    p.layout_no_wrap(text.to_string(), font, Color32::WHITE).size().x
}

pub fn button(
    ui: &mut egui::Ui,
    p: &egui::Painter,
    rect: Rect,
    label: &str,
    kind: BtnKind,
    id: egui::Id,
) -> egui::Response {
    let resp = ui.interact(rect, id, Sense::click());
    let enabled = kind != BtnKind::Disabled;
    let hovered = enabled && resp.hovered();
    let pressed = enabled && resp.is_pointer_button_down_on();
    let (fill, border, text) = match kind {
        BtnKind::Primary => {
            let fill = if pressed {
                EMBER_PRESSED
            } else if hovered {
                EMBER_HOVER
            } else {
                EMBER
            };
            (fill, None, EMBER_TEXT)
        }
        BtnKind::Secondary => {
            let fill = if pressed {
                Color32::from_rgb(34, 39, 49)
            } else if hovered {
                Color32::from_rgb(38, 43, 55)
            } else {
                RAISED
            };
            (fill, Some(if hovered { BORDER_STRONG } else { BORDER }), TEXT)
        }
        BtnKind::Ghost => {
            let fill = if pressed {
                rgba(255, 255, 255, 18)
            } else if hovered {
                rgba(255, 255, 255, 10)
            } else {
                Color32::TRANSPARENT
            };
            (fill, None, if hovered { TEXT } else { TEXT_2 })
        }
        BtnKind::Soft => {
            let fill = if pressed {
                rgba(255, 107, 61, 54)
            } else if hovered {
                rgba(255, 107, 61, 42)
            } else {
                rgba(255, 107, 61, 26)
            };
            (fill, Some(rgba(255, 107, 61, 92)), Color32::from_rgb(255, 214, 198))
        }
        BtnKind::Disabled => (Color32::from_rgb(25, 28, 35), Some(BORDER), MUTED),
    };
    let radius = if rect.height() <= 38.0 {
        rect.height() * 0.5
    } else {
        10.0
    };
    if fill != Color32::TRANSPARENT {
        p.rect_filled(rect, radius, fill);
    }
    if let Some(border) = border {
        p.rect_stroke(rect, radius, Stroke::new(1.0, border), StrokeKind::Inside);
    }
    p.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        f_semibold(13.0),
        text,
    );
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

pub fn toggle(ui: &mut egui::Ui, p: &egui::Painter, rect: Rect, on: bool, id: egui::Id) -> egui::Response {
    // Interactive area is a little larger than the painted pill.
    let hit = Rect::from_center_size(rect.center(), rect.size() + egui::vec2(8.0, 10.0));
    let resp = ui.interact(hit, id, Sense::click());
    let hovered = resp.hovered();
    let bg = if on {
        if hovered { EMBER_HOVER } else { EMBER }
    } else if hovered {
        Color32::from_rgb(48, 55, 69)
    } else {
        Color32::from_rgb(36, 41, 52)
    };
    p.rect_filled(rect, rect.height() * 0.5, bg);
    let r = rect.height() * 0.5 - 3.0;
    let cx = if on { rect.right() - rect.height() * 0.5 } else { rect.left() + rect.height() * 0.5 };
    p.circle_filled(pos2(cx, rect.center().y), r, if on { Color32::from_rgb(255, 247, 240) } else { Color32::from_rgb(160, 168, 183) });
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn chip(
    p: &egui::Painter,
    rect: Rect,
    text: &str,
    font: egui::FontId,
    fill: Color32,
    text_color: Color32,
    border: Option<Color32>,
) {
    let radius = (rect.height() * 0.5).min(8.0);
    if fill != Color32::TRANSPARENT {
        p.rect_filled(rect, radius, fill);
    }
    if let Some(border) = border {
        p.rect_stroke(rect, radius, Stroke::new(1.0, border), StrokeKind::Inside);
    }
    p.text(rect.center(), Align2::CENTER_CENTER, text, font, text_color);
}

/// Paints a pill starting at `top_left`. Returns its width.
pub fn badge(
    p: &egui::Painter,
    top_left: Pos2,
    text: &str,
    font: egui::FontId,
    dot: Option<Color32>,
    fill: Color32,
    text_color: Color32,
) -> f32 {
    let tw = text_width(p, text, font.clone());
    let dot_w = if dot.is_some() { 11.0 } else { 0.0 };
    let w = tw + 20.0 + dot_w;
    let h = 22.0;
    let rect = Rect::from_min_size(top_left, egui::vec2(w, h));
    p.rect_filled(rect, h * 0.5, fill);
    p.rect_stroke(rect, h * 0.5, Stroke::new(1.0, rgba(255, 255, 255, 14)), StrokeKind::Inside);
    if let Some(dot) = dot {
        p.circle_filled(pos2(rect.left() + 12.0, rect.center().y), 3.0, dot);
    }
    p.text(
        pos2(rect.left() + 10.0 + dot_w, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        font,
        text_color,
    );
    w
}

/// Vertical transparent-to-dark scrim (used under hover controls and live badges).
pub fn scrim(p: &egui::Painter, rect: Rect, rgb: (u8, u8, u8), a_top: u8, a_bottom: u8, steps: usize) {
    let steps = steps.max(1);
    for i in 0..steps {
        let t0 = i as f32 / steps as f32;
        let t1 = (i + 1) as f32 / steps as f32;
        let a = (a_top as f32 + (a_bottom as f32 - a_top as f32) * (t0 + t1) * 0.5) as u8;
        let y0 = rect.top() + rect.height() * t0;
        let y1 = rect.top() + rect.height() * t1;
        p.rect_filled(
            Rect::from_min_max(pos2(rect.left(), y0), pos2(rect.right(), y1 + 0.5)),
            0.0,
            rgba(rgb.0, rgb.1, rgb.2, a),
        );
    }
}

/// Soft radial glow built from concentric translucent circles.
pub fn glow(p: &egui::Painter, center: Pos2, radius: f32, rgb: (u8, u8, u8), alpha: u8, steps: usize) {
    let steps = steps.max(1);
    for i in 0..steps {
        let t = i as f32 / steps as f32;
        let r = radius * (1.0 - t * 0.72);
        let a = ((alpha as f32) * (0.18 + 0.45 * t) * (1.0 - t * 0.35)) as u8;
        p.circle_filled(center, r, rgba(rgb.0, rgb.1, rgb.2, a));
    }
}

/// Draws a wallpaper preview plate (generated art or loaded image) and returns
/// the painted rectangle. Plates are deliberately rectangular with a hairline.
pub fn plate(p: &egui::Painter, state: &UiState, id: &str, seed: usize, rect: Rect) {
    p.rect_filled(rect, 2.0, Color32::from_rgb(10, 11, 15));
    if let Some(tex) = state.previews.get(id) {
        p.image(
            tex.handle.id(),
            rect,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    } else {
        // Textures load on the first frame; draw a calm placeholder until then.
        let fallback = match seed % 6 {
            0 => Color32::from_rgb(12, 34, 48),
            1 => Color32::from_rgb(90, 34, 26),
            2 => Color32::from_rgb(12, 48, 64),
            3 => Color32::from_rgb(34, 20, 62),
            4 => Color32::from_rgb(48, 30, 58),
            _ => Color32::from_rgb(52, 18, 46),
        };
        p.rect_filled(rect, 0.0, fallback);
    }
    p.rect_stroke(
        rect,
        2.0,
        Stroke::new(1.0, rgba(255, 255, 255, 16)),
        StrokeKind::Inside,
    );
}

/// Empty-state placeholder plate with a dashed cross.
pub fn empty_plate(p: &egui::Painter, rect: Rect) {
    p.rect_filled(rect, 2.0, Color32::from_rgb(13, 15, 20));
    let stroke = Stroke::new(1.0, rgba(255, 255, 255, 22));
    let c = rect.center();
    p.line_segment([pos2(c.x - 9.0, c.y), pos2(c.x + 9.0, c.y)], stroke);
    p.line_segment([pos2(c.x, c.y - 9.0), pos2(c.x, c.y + 9.0)], stroke);
    p.rect_stroke(rect, 2.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
}

fn poly(p: &egui::Painter, pts: &[Pos2], color: Color32) {
    p.add(Shape::convex_polygon(pts.to_vec(), color, Stroke::NONE));
}

/// Notice dot colored by wallpaper type.
pub fn kind_dot(p: &egui::Painter, center: Pos2, kind: &fe_core::WallpaperType) {
    p.circle_filled(center, 3.0, kind_color(kind));
}

pub fn icon_library(p: &egui::Painter, center: Pos2, color: Color32) {
    let s = 6.0;
    for (dx, dy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
        let r = Rect::from_center_size(
            pos2(center.x + dx * (s * 0.5 + 1.0), center.y + dy * (s * 0.5 + 1.0)),
            egui::vec2(s, s),
        );
        p.rect_stroke(r, 2.0, Stroke::new(1.6, color), StrokeKind::Inside);
    }
}

pub fn icon_monitors(p: &egui::Painter, center: Pos2, color: Color32) {
    let r = Rect::from_center_size(pos2(center.x, center.y - 1.5), egui::vec2(17.0, 11.0));
    p.rect_stroke(r, 2.5, Stroke::new(1.6, color), StrokeKind::Inside);
    p.line_segment([pos2(center.x, center.y + 4.0), pos2(center.x, center.y + 7.0)], Stroke::new(1.6, color));
    p.line_segment([pos2(center.x - 4.5, center.y + 7.0), pos2(center.x + 4.5, center.y + 7.0)], Stroke::new(1.6, color));
}

pub fn icon_settings(p: &egui::Painter, center: Pos2, color: Color32) {
    for (i, (knob_x, y)) in [(-3.0f32, -5.0f32), (3.0, 0.0), (-2.0, 5.0)].into_iter().enumerate() {
        let _ = i;
        let y = center.y + y;
        p.line_segment([pos2(center.x - 8.0, y), pos2(center.x + 8.0, y)], Stroke::new(1.5, color));
        p.circle_filled(pos2(center.x + knob_x, y), 2.6, BG);
        p.circle_filled(pos2(center.x + knob_x, y), 2.0, color);
    }
}

pub fn icon_playlists(p: &egui::Painter, center: Pos2, color: Color32) {
    for (i, dy) in [-5.0f32, 0.0, 5.0].into_iter().enumerate() {
        let y = center.y + dy;
        p.circle_filled(pos2(center.x - 7.5, y), 1.5, color);
        let w = if i == 1 { 8.0 } else { 11.0 };
        p.line_segment(
            [pos2(center.x - 3.5, y), pos2(center.x - 3.5 + w, y)],
            Stroke::new(1.7, color),
        );
    }
}

pub fn icon_audio(p: &egui::Painter, center: Pos2, color: Color32) {
    for (i, h) in [6.0f32, 14.0, 10.0, 16.0, 7.0].into_iter().enumerate() {
        let x = center.x - 8.0 + i as f32 * 4.0;
        p.line_segment(
            [pos2(x, center.y - h * 0.5), pos2(x, center.y + h * 0.5)],
            Stroke::new(2.0, color),
        );
    }
}

pub fn icon_performance(p: &egui::Painter, center: Pos2, color: Color32) {
    let pts = [
        pos2(center.x + 1.0, center.y - 8.0),
        pos2(center.x - 6.0, center.y + 1.0),
        pos2(center.x - 1.0, center.y + 1.0),
        pos2(center.x - 2.0, center.y + 8.0),
        pos2(center.x + 6.0, center.y - 2.0),
        pos2(center.x + 1.0, center.y - 2.0),
    ];
    poly(p, &pts, color);
}

pub fn icon_customise(p: &egui::Painter, center: Pos2, color: Color32) {
    // Paint palette: a rounded outline with three colour wells.
    p.circle_stroke(center, 8.0, Stroke::new(1.6, color));
    p.circle_filled(pos2(center.x - 3.5, center.y - 2.5), 1.9, color);
    p.circle_filled(pos2(center.x + 3.0, center.y - 3.5), 1.9, color);
    p.circle_filled(pos2(center.x + 1.0, center.y + 3.0), 1.9, color);
}

pub fn icon_editor(p: &egui::Painter, center: Pos2, color: Color32) {
    let a = Rect::from_center_size(pos2(center.x - 2.0, center.y - 2.5), egui::vec2(11.0, 9.0));
    let b = Rect::from_center_size(pos2(center.x + 2.0, center.y + 2.5), egui::vec2(11.0, 9.0));
    p.rect_stroke(a, 2.0, Stroke::new(1.5, color), StrokeKind::Inside);
    p.rect_stroke(b, 2.0, Stroke::new(1.5, color), StrokeKind::Inside);
}

pub fn icon_about(p: &egui::Painter, center: Pos2, color: Color32) {
    p.circle_stroke(center, 8.0, Stroke::new(1.6, color));
    p.line_segment(
        [pos2(center.x, center.y - 1.0), pos2(center.x, center.y + 4.5)],
        Stroke::new(1.7, color),
    );
    p.circle_filled(pos2(center.x, center.y - 4.6), 1.2, color);
}

/// Draws the sidebar icon for a navigation key.
pub fn nav_icon(p: &egui::Painter, center: Pos2, icon: &str, color: Color32) {
    match icon {
        "library" => icon_library(p, center, color),
        "monitors" => icon_monitors(p, center, color),
        "playlists" => icon_playlists(p, center, color),
        "audio" => icon_audio(p, center, color),
        "performance" => icon_performance(p, center, color),
        "customise" => icon_customise(p, center, color),
        "editor" => icon_editor(p, center, color),
        "about" => icon_about(p, center, color),
        _ => icon_settings(p, center, color),
    }
}

pub fn icon_search(p: &egui::Painter, center: Pos2, color: Color32) {
    let c = pos2(center.x - 1.5, center.y - 1.5);
    p.circle_stroke(c, 5.2, Stroke::new(1.6, color));
    p.line_segment([pos2(c.x + 3.9, c.y + 3.9), pos2(c.x + 8.0, c.y + 8.0)], Stroke::new(1.8, color));
}

pub fn icon_plus(p: &egui::Painter, center: Pos2, color: Color32, w: f32) {
    let s = 5.0;
    p.line_segment([pos2(center.x - s, center.y), pos2(center.x + s, center.y)], Stroke::new(w, color));
    p.line_segment([pos2(center.x, center.y - s), pos2(center.x, center.y + s)], Stroke::new(w, color));
}

pub fn icon_check(p: &egui::Painter, center: Pos2, color: Color32, w: f32) {
    p.line_segment([pos2(center.x - 4.5, center.y + 0.2), pos2(center.x - 1.2, center.y + 3.6)], Stroke::new(w, color));
    p.line_segment([pos2(center.x - 1.2, center.y + 3.6), pos2(center.x + 5.0, center.y - 3.2)], Stroke::new(w, color));
}

pub fn icon_play(p: &egui::Painter, center: Pos2, color: Color32, size: f32) {
    let h = size * 0.5;
    let pts = [
        pos2(center.x - h * 0.62, center.y - h),
        pos2(center.x + h * 0.85, center.y),
        pos2(center.x - h * 0.62, center.y + h),
    ];
    poly(p, &pts, color);
}

pub fn icon_folder(p: &egui::Painter, center: Pos2, color: Color32) {
    let body = Rect::from_min_max(pos2(center.x - 9.0, center.y - 2.5), pos2(center.x + 9.0, center.y + 6.5));
    p.rect_filled(body, 2.0, color);
    let tab = Rect::from_min_max(pos2(center.x - 9.0, center.y - 5.5), pos2(center.x - 1.5, center.y - 1.5));
    p.rect_filled(tab, 1.8, color);
}

/// RustPaper mark: a folded paper plane in a rounded obsidian tile.
pub fn logo(p: &egui::Painter, rect: Rect) {
    let radius = rect.width() * 0.28;
    p.rect_filled(rect, radius, Color32::from_rgb(27, 30, 39));
    p.rect_stroke(rect, radius, Stroke::new(1.0, rgba(255, 107, 61, 105)), StrokeKind::Inside);
    // subtle warm glow in the upper-left corner
    p.circle_filled(pos2(rect.left() + rect.width() * 0.3, rect.top() + rect.height() * 0.25), rect.width() * 0.28, rgba(255, 107, 61, 22));
    let (x, y, w, h) = (rect.left(), rect.top(), rect.width(), rect.height());
    let a = pos2(x + w * 0.19, y + h * 0.53);
    let b = pos2(x + w * 0.83, y + h * 0.24);
    let c = pos2(x + w * 0.83, y + h * 0.78);
    let m = pos2(x + w * 0.61, y + h * 0.53);
    poly(p, &[a, b, m], Color32::from_rgb(255, 176, 128));
    poly(p, &[a, m, c], EMBER);
    poly(p, &[m, b, c], Color32::from_rgb(196, 70, 32));
    // mint wave under the plane
    p.circle_stroke(pos2(x + w * 0.52, y + h * 0.86), w * 0.30, Stroke::new(2.2, rgba(69, 214, 194, 170)));
}

/// Paints the "RustPaper" wordmark at `left`/`baseline_top` and returns its width.
pub fn brand_wordmark(p: &egui::Painter, left: f32, top: f32, size: f32) -> f32 {
    let font = f_display(size);
    let w1 = p
        .text(pos2(left, top), Align2::LEFT_TOP, "Rust", font.clone(), TEXT)
        .width();
    let w2 = p
        .text(pos2(left + w1, top), Align2::LEFT_TOP, "Paper", font, EMBER)
        .width();
    w1 + w2
}
