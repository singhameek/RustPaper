//! Headless PNG snapshots of the real egui UI.
//!
//! The UI is laid out and tessellated by egui with real fonts and the same
//! procedural artwork as the app. A small software rasterizer then draws the
//! resulting triangles, so no GPU or display server is needed.

use std::collections::HashMap;
use std::path::Path;

use eframe::egui::{self, Rect, TextureId};
use egui::epaint::textures::TextureFilter;
use egui::epaint::{ImageData, Primitive};

use crate::pages;
use crate::state::{Page, UiState};
use crate::theme;

pub const SNAPSHOT_WIDTH: u32 = 1440;
pub const SNAPSHOT_HEIGHT: u32 = 900;
const FRAMES_PER_PAGE: usize = 3;

#[derive(Clone)]
struct SoftTexture {
    w: usize,
    h: usize,
    pixels: Vec<[u8; 4]>,
    linear: bool,
}

/// Renders the Library, Monitors and Settings pages to PNG files in `out_dir`.
pub fn run(out_dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(out_dir).map_err(|e| format!("create {}: {e}", out_dir.display()))?;

    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);

    let mut state = UiState::snapshot_demo(Page::Library);
    let viewport = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(SNAPSHOT_WIDTH as f32, SNAPSHOT_HEIGHT as f32));
    let mut textures: HashMap<TextureId, SoftTexture> = HashMap::new();

    let pages = [
        (Page::Library, "library"),
        (Page::Monitors, "monitors"),
        (Page::Settings, "settings"),
        (Page::Playlists, "playlists"),
        (Page::Audio, "audio"),
        (Page::Performance, "performance"),
        (Page::Customise, "customise"),
        (Page::Editor, "editor"),
        (Page::About, "about"),
    ];

    for (page, name) in pages {
        state.page = page;
        state.selected_wallpaper = Some("night-circuit".into());
        state.selected_monitor = Some("DISPLAY-2".into());
        state.snapshot_hover = if page == Page::Library {
            Some("ember-dunes".into())
        } else {
            None
        };
        state.grid_scroll = 0.0;
        state.page_scroll = 0.0;
        state.slider_drag_value = None;
        state.import_open = false;
        state.import_focus_pending = false;
        state.toast = None;
        state.pending_actions.clear();

        let rgba = render_frames(&ctx, &mut state, &mut textures, viewport, FRAMES_PER_PAGE)?;
        let path = out_dir.join(format!("{name}.png"));
        image::save_buffer(&path, &rgba, SNAPSHOT_WIDTH, SNAPSHOT_HEIGHT, image::ColorType::Rgba8)
            .map_err(|e| format!("write {}: {e}", path.display()))?;
        println!("wrote {} ({})", path.display(), name);
    }

    // Extra proof shot: the Editor page scrolled down to the per-wallpaper
    // overrides card and the timeline (both sit below the 900 px fold).
    state.page = Page::Editor;
    state.page_scroll = 438.0;
    state.snapshot_hover = None;
    state.grid_scroll = 0.0;
    state.toast = None;
    state.pending_actions.clear();
    let rgba = render_frames(&ctx, &mut state, &mut textures, viewport, FRAMES_PER_PAGE)?;
    let path = out_dir.join("editor-overrides.png");
    image::save_buffer(&path, &rgba, SNAPSHOT_WIDTH, SNAPSHOT_HEIGHT, image::ColorType::Rgba8)
        .map_err(|e| format!("write {}: {e}", path.display()))?;
    println!("wrote {} (editor-overrides)", path.display());
    Ok(())
}

/// Runs `frames` egui frames of the real UI and software-rasterizes the last
/// one. Shared by the snapshot writer and the rendering tests.
fn render_frames(
    ctx: &egui::Context,
    state: &mut UiState,
    textures: &mut HashMap<TextureId, SoftTexture>,
    viewport: Rect,
    frames: usize,
) -> Result<Vec<u8>, String> {
    let mut last: Option<egui::FullOutput> = None;
    for frame in 0..frames {
        let raw = egui::RawInput {
            screen_rect: Some(viewport),
            time: Some(0.016 * (frame as f64 + 1.0)),
            predicted_dt: 1.0 / 60.0,
            focused: true,
            ..Default::default()
        };
        let mut full = ctx.run(raw, |ctx| pages::render(ctx, state));
        apply_textures(textures, &full.textures_delta);
        full.textures_delta = Default::default();
        last = Some(full);
    }
    let full = last.ok_or_else(|| "egui produced no frame".to_string())?;
    let primitives = ctx.tessellate(full.shapes, 1.0);
    let width = viewport.width().round().max(1.0) as usize;
    let height = viewport.height().round().max(1.0) as usize;
    Ok(rasterize(&primitives, textures, width, height))
}

fn apply_textures(textures: &mut HashMap<TextureId, SoftTexture>, delta: &egui::TexturesDelta) {
    for (id, d) in &delta.set {
        let (w, h, pixels): (usize, usize, Vec<[u8; 4]>) = match &d.image {
            ImageData::Color(img) => (
                img.size[0],
                img.size[1],
                img.pixels.iter().map(|c| c.to_array()).collect(),
            ),
            ImageData::Font(f) => {
                (
                    f.width(),
                    f.height(),
                    f.srgba_pixels(None).map(|c| c.to_array()).collect(),
                )
            }
        };
        let linear = d.options.magnification == TextureFilter::Linear
            || d.options.minification == TextureFilter::Linear;
        if let Some(pos) = d.pos {
            if let Some(tex) = textures.get_mut(id) {
                for row in 0..h {
                    for col in 0..w {
                        let dx = pos[0] + col;
                        let dy = pos[1] + row;
                        if dx < tex.w && dy < tex.h {
                            tex.pixels[dy * tex.w + dx] = pixels[row * w + col];
                        }
                    }
                }
            }
        } else {
            textures.insert(
                *id,
                SoftTexture {
                    w,
                    h,
                    pixels,
                    linear,
                },
            );
        }
    }
    for id in &delta.free {
        textures.remove(id);
    }
}

fn sample(tex: &SoftTexture, u: f32, v: f32) -> [f32; 4] {
    if tex.w == 0 || tex.h == 0 {
        return [1.0; 4];
    }
    let u = u.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let fetch = |x: i32, y: i32| -> [f32; 4] {
        let xi = x.clamp(0, tex.w as i32 - 1) as usize;
        let yi = y.clamp(0, tex.h as i32 - 1) as usize;
        let p = tex.pixels[yi * tex.w + xi];
        [
            p[0] as f32 / 255.0,
            p[1] as f32 / 255.0,
            p[2] as f32 / 255.0,
            p[3] as f32 / 255.0,
        ]
    };
    if !tex.linear {
        let xi = (u * tex.w as f32) as i32;
        let yi = (v * tex.h as f32) as i32;
        return fetch(xi, yi);
    }
    let fx = u * tex.w as f32 - 0.5;
    let fy = v * tex.h as f32 - 0.5;
    let x0 = fx.floor() as i32;
    let y0 = fy.floor() as i32;
    let tx = fx - x0 as f32;
    let ty = fy - y0 as f32;
    let a = fetch(x0, y0);
    let b = fetch(x0 + 1, y0);
    let c = fetch(x0, y0 + 1);
    let d = fetch(x0 + 1, y0 + 1);
    let mut out = [0.0f32; 4];
    for i in 0..4 {
        let top = a[i] + (b[i] - a[i]) * tx;
        let bot = c[i] + (d[i] - c[i]) * tx;
        out[i] = top + (bot - top) * ty;
    }
    out
}

fn rasterize(
    primitives: &[egui::ClippedPrimitive],
    textures: &HashMap<TextureId, SoftTexture>,
    width: usize,
    height: usize,
) -> Vec<u8> {
    // Destination is premultiplied linear-ish RGBA in f32, opaque background.
    let mut target = vec![[0.0f32, 0.0, 0.0, 1.0]; width * height];
    let w_i = width as i64;
    let h_i = height as i64;

    for cp in primitives {
        let Primitive::Mesh(mesh) = &cp.primitive else {
            continue;
        };
        let tex = textures.get(&mesh.texture_id);
        let cx0 = (cp.clip_rect.min.x.floor() as i64).clamp(0, w_i) as usize;
        let cy0 = (cp.clip_rect.min.y.floor() as i64).clamp(0, h_i) as usize;
        let cx1 = (cp.clip_rect.max.x.ceil() as i64).clamp(0, w_i) as usize;
        let cy1 = (cp.clip_rect.max.y.ceil() as i64).clamp(0, h_i) as usize;
        if cx1 <= cx0 || cy1 <= cy0 {
            continue;
        }

        for tri in mesh.indices.chunks_exact(3) {
            let (Some(v0), Some(v1), Some(v2)) = (
                mesh.vertices.get(tri[0] as usize),
                mesh.vertices.get(tri[1] as usize),
                mesh.vertices.get(tri[2] as usize),
            ) else {
                continue;
            };
            let (x0, y0) = (v0.pos.x, v0.pos.y);
            let (x1, y1) = (v1.pos.x, v1.pos.y);
            let (x2, y2) = (v2.pos.x, v2.pos.y);
            let area = (x1 - x0) * (y2 - y0) - (y1 - y0) * (x2 - x0);
            if area.abs() < 1e-7 {
                continue;
            }
            let min_x = (x0.min(x1).min(x2).floor() as i64).max(cx0 as i64);
            let max_x = (x0.max(x1).max(x2).ceil() as i64).min(cx1 as i64 - 1);
            let min_y = (y0.min(y1).min(y2).floor() as i64).max(cy0 as i64);
            let max_y = (y0.max(y1).max(y2).ceil() as i64).min(cy1 as i64 - 1);
            if max_x < min_x || max_y < min_y {
                continue;
            }

            let c0 = v0.color.to_array();
            let c1 = v1.color.to_array();
            let c2 = v2.color.to_array();
            let (u0, vv0) = (v0.uv.x, v0.uv.y);
            let (u1, vv1) = (v1.uv.x, v1.uv.y);
            let (u2, vv2) = (v2.uv.x, v2.uv.y);
            let inv_area = 1.0 / area;

            for py in min_y..=max_y {
                let fy = py as f32 + 0.5;
                for px in min_x..=max_x {
                    let fx = px as f32 + 0.5;
                    let w0 = ((x1 - fx) * (y2 - fy) - (x2 - fx) * (y1 - fy)) * inv_area;
                    let w1 = ((x2 - fx) * (y0 - fy) - (x0 - fx) * (y2 - fy)) * inv_area;
                    let w2 = 1.0 - w0 - w1;
                    if w0 < -1e-4 || w1 < -1e-4 || w2 < -1e-4 {
                        continue;
                    }
                    let w0 = w0.max(0.0);
                    let w1 = w1.max(0.0);
                    let w2 = w2.max(0.0);
                    let a = w0 * c0[3] as f32 + w1 * c1[3] as f32 + w2 * c2[3] as f32;
                    if a <= 0.0 {
                        continue;
                    }
                    // Interpolate premultiplied vertex colors.
                    let mut sr = (w0 * c0[0] as f32 + w1 * c1[0] as f32 + w2 * c2[0] as f32) / 255.0;
                    let mut sg = (w0 * c0[1] as f32 + w1 * c1[1] as f32 + w2 * c2[1] as f32) / 255.0;
                    let mut sb = (w0 * c0[2] as f32 + w1 * c1[2] as f32 + w2 * c2[2] as f32) / 255.0;
                    let mut sa = a / 255.0;
                    if let Some(tex) = tex {
                        let u = w0 * u0 + w1 * u1 + w2 * u2;
                        let v = w0 * vv0 + w1 * vv1 + w2 * vv2;
                        let t = sample(tex, u, v);
                        sr *= t[0];
                        sg *= t[1];
                        sb *= t[2];
                        sa *= t[3];
                    }
                    if sa <= 0.0 {
                        continue;
                    }
                    let dst = &mut target[py as usize * width + px as usize];
                    let inv = 1.0 - sa;
                    dst[0] = sr + dst[0] * inv;
                    dst[1] = sg + dst[1] * inv;
                    dst[2] = sb + dst[2] * inv;
                    dst[3] = sa + dst[3] * inv;
                }
            }
        }
    }

    let mut out = Vec::with_capacity(width * height * 4);
    for px in &target {
        out.push((px[0].clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
        out.push((px[1].clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
        out.push((px[2].clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
        out.push((px[3].clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_desktop_card_renders_when_scrolled_into_view() {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let mut state = UiState::snapshot_demo(Page::Settings);
        state.toast = None;
        state.page_scroll = 600.0;
        let mut textures = HashMap::new();
        let viewport = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(SNAPSHOT_WIDTH as f32, SNAPSHOT_HEIGHT as f32));
        let rgba = render_frames(&ctx, &mut state, &mut textures, viewport, 3).unwrap();
        assert!(count_non_uniform(&rgba) > 50_000, "scrolled settings page looks blank");
        let path = std::env::temp_dir().join("rp-ui-settings-desktop.png");
        let _ = image::save_buffer(&path, &rgba, SNAPSHOT_WIDTH, SNAPSHOT_HEIGHT, image::ColorType::Rgba8);
    }

    #[test]
    fn every_page_renders_non_blank_at_the_reference_size() {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let mut textures = HashMap::new();
        let viewport = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(SNAPSHOT_WIDTH as f32, SNAPSHOT_HEIGHT as f32));
        for (page, _, _) in Page::NAV {
            let mut state = UiState::snapshot_demo(page);
            state.toast = None;
            let rgba = render_frames(&ctx, &mut state, &mut textures, viewport, 2)
                .unwrap_or_else(|e| panic!("{page:?}: {e}"));
            assert_eq!(rgba.len(), (SNAPSHOT_WIDTH * SNAPSHOT_HEIGHT * 4) as usize);
            let varied = count_non_uniform(&rgba);
            assert!(varied > 20_000, "{page:?} page looks blank ({varied} varied pixels)");
            // Nothing on the page may push a pending action into an invalid state.
            state.apply_pending();
        }
    }

    #[test]
    fn editor_page_paints_the_selected_layer_and_timeline() {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let mut state = UiState::snapshot_demo(Page::Editor);
        state.toast = None;
        state.editor.playing = false;
        let mut textures = HashMap::new();
        let viewport = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(SNAPSHOT_WIDTH as f32, SNAPSHOT_HEIGHT as f32));
        let rgba = render_frames(&ctx, &mut state, &mut textures, viewport, 3).unwrap();
        assert!(count_non_uniform(&rgba) > 50_000, "editor page looks blank");
        // The accent marker uses the configured accent colour.
        let accent_seen = rgba.chunks_exact(4).any(|px| {
            px[0] > 200 && (60..120).contains(&px[1]) && px[2] < 110
        });
        assert!(accent_seen, "ember accent was not painted on the editor page");
    }

    #[test]
    fn bilinear_sampler_clamps_and_blends() {
        let tex = SoftTexture {
            w: 2,
            h: 2,
            pixels: vec![[0, 0, 0, 255], [255, 255, 255, 255], [255, 255, 255, 255], [255, 255, 255, 255]],
            linear: true,
        };
        // Center of the texture should average all four texels.
        let mid = sample(&tex, 0.5, 0.5);
        assert!((mid[0] - 0.75).abs() < 0.05, "mid = {mid:?}");
        // Outside the range clamps to the edge texel.
        let edge = sample(&tex, 2.0, 2.0);
        assert_eq!(edge, [1.0, 1.0, 1.0, 1.0]);
    }

    #[test]
    fn nearest_sampler_picks_texel() {
        let tex = SoftTexture {
            w: 2,
            h: 1,
            pixels: vec![[10, 20, 30, 255], [200, 100, 50, 255]],
            linear: false,
        };
        let left = sample(&tex, 0.1, 0.5);
        let right = sample(&tex, 0.9, 0.5);
        assert!(left[0] < 0.1);
        assert!(right[0] > 0.7);
    }

    fn count_non_uniform(rgba: &[u8]) -> usize {
        let first = &rgba[0..4];
        rgba.chunks_exact(4).filter(|px| *px != first).count()
    }

    #[test]
    fn import_modal_with_error_and_toast_renders() {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let mut state = UiState::demo();
        state.import_open = true;
        state.import_path = "C:\\Users\\you\\Wallpapers\\aurora drift".into();
        state.import_error = Some("No project.json found in that folder.".into());
        state.notify(true, "Imported Aurora Drift");
        let mut textures = HashMap::new();
        let viewport = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(SNAPSHOT_WIDTH as f32, SNAPSHOT_HEIGHT as f32));
        let rgba = render_frames(&ctx, &mut state, &mut textures, viewport, 3).unwrap();
        assert_eq!(rgba.len(), (SNAPSHOT_WIDTH * SNAPSHOT_HEIGHT * 4) as usize);
        assert!(count_non_uniform(&rgba) > 50_000, "modal frame looks blank");
        let path = std::env::temp_dir().join("rp-ui-modal-preview.png");
        let _ = image::save_buffer(&path, &rgba, SNAPSHOT_WIDTH, SNAPSHOT_HEIGHT, image::ColorType::Rgba8);
    }

    #[test]
    fn scrolled_monitors_page_renders_at_minimum_size() {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let mut state = UiState::snapshot_demo(Page::Monitors);
        state.toast = None;
        state.selected_wallpaper = Some("night-circuit".into());
        state.page_scroll = 80.0;
        let mut textures = HashMap::new();
        let viewport = Rect::from_min_size(egui::Pos2::new(0.0, 0.0), egui::vec2(1120.0, 720.0));
        let rgba = render_frames(&ctx, &mut state, &mut textures, viewport, 3).unwrap();
        assert_eq!(rgba.len(), 1120 * 720 * 4);
        assert!(count_non_uniform(&rgba) > 50_000, "page looks blank");
        let path = std::env::temp_dir().join("rp-ui-small-monitors.png");
        let _ = image::save_buffer(&path, &rgba, 1120, 720, image::ColorType::Rgba8);
    }

    fn run_with_events(
        ctx: &egui::Context,
        state: &mut UiState,
        textures: &mut HashMap<TextureId, SoftTexture>,
        viewport: Rect,
        events: Vec<egui::Event>,
    ) {
        let raw = egui::RawInput {
            screen_rect: Some(viewport),
            time: Some(0.016),
            predicted_dt: 1.0 / 60.0,
            focused: true,
            events,
            ..Default::default()
        };
        let full = ctx.run(raw, |ctx| pages::render(ctx, state));
        apply_textures(textures, &full.textures_delta);
    }

    #[test]
    fn hover_controls_stay_clickable_when_the_pointer_moves_onto_them() {
        // Regression test: the card hover overlay used `Response::hovered()`,
        // which turns false as soon as the pointer is over the "Set on ..."
        // button, so the button vanished before it could be clicked.
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let mut state = UiState::demo();
        state.selected_monitor = Some("DISPLAY-2".into());
        state.selected_wallpaper = Some("aurora-drift".into());
        let mut textures = HashMap::new();
        let viewport = Rect::from_min_size(egui::Pos2::new(0.0, 0.0), egui::vec2(1440.0, 900.0));
        for _ in 0..3 {
            run_with_events(&ctx, &mut state, &mut textures, viewport, vec![]);
        }
        // Second card ("Ember Dunes") in the 1440x900 three-column grid.
        let card_left = 248.0 + 276.0 + 16.0;
        let card_top = 152.0;
        let card_center = egui::pos2(card_left + 138.0, card_top + 80.0);
        run_with_events(&ctx, &mut state, &mut textures, viewport, vec![egui::Event::PointerMoved(card_center)]);
        run_with_events(&ctx, &mut state, &mut textures, viewport, vec![]);
        let plate_bottom = card_top + 8.0 + (276.0 - 16.0) * 0.625;
        let button = egui::pos2(card_left + 8.0 + 10.0 + 60.0, plate_bottom - 25.0);
        run_with_events(&ctx, &mut state, &mut textures, viewport, vec![egui::Event::PointerMoved(button)]);
        run_with_events(&ctx, &mut state, &mut textures, viewport, vec![]);
        run_with_events(
            &ctx,
            &mut state,
            &mut textures,
            viewport,
            vec![egui::Event::PointerButton {
                pos: button,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        run_with_events(
            &ctx,
            &mut state,
            &mut textures,
            viewport,
            vec![egui::Event::PointerButton {
                pos: button,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        run_with_events(&ctx, &mut state, &mut textures, viewport, vec![]);
        assert_eq!(
            state.live_on("DISPLAY-2"),
            Some("ember-dunes"),
            "clicking the hover 'Set on DISPLAY 2' button must assign the wallpaper"
        );
    }

    #[test]
    fn scrolled_settings_toggles_are_clickable_at_their_visible_position() {
        // The Monitors/Settings pages scroll through a translated egui layer;
        // this checks that hit-testing follows the visual position.
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let mut state = UiState::demo();
        state.page = Page::Settings;
        state.page_scroll = 100.0;
        assert!(state.config.pause.on_fullscreen);
        let mut textures = HashMap::new();
        let viewport = Rect::from_min_size(egui::Pos2::new(0.0, 0.0), egui::vec2(1120.0, 720.0));
        for _ in 0..3 {
            run_with_events(&ctx, &mut state, &mut textures, viewport, vec![]);
        }
        assert_eq!(state.page_scroll, 100.0, "scroll offset is clamped to the content");
        // Settings layout at 1120 wide: left card x 232..694, first pause-rule
        // toggle x 640..676, y 325..345 in page coordinates -> 225..245 on screen.
        let toggle = egui::pos2(658.0, 235.0);
        run_with_events(&ctx, &mut state, &mut textures, viewport, vec![egui::Event::PointerMoved(toggle)]);
        run_with_events(
            &ctx,
            &mut state,
            &mut textures,
            viewport,
            vec![egui::Event::PointerButton {
                pos: toggle,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        run_with_events(
            &ctx,
            &mut state,
            &mut textures,
            viewport,
            vec![egui::Event::PointerButton {
                pos: toggle,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        run_with_events(&ctx, &mut state, &mut textures, viewport, vec![]);
        assert!(
            !state.config.pause.on_fullscreen,
            "clicking the scrolled fullscreen rule toggle must flip it"
        );
    }

    #[test]
    fn toast_stays_visible_above_scrolled_page_content() {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let mut state = UiState::demo();
        state.page = Page::Settings;
        state.page_scroll = 160.0;
        state.notify(true, "Wallpapers paused");
        let mut textures = HashMap::new();
        let viewport = Rect::from_min_size(egui::Pos2::new(0.0, 0.0), egui::vec2(1120.0, 720.0));
        let rgba = render_frames(&ctx, &mut state, &mut textures, viewport, 3).unwrap();
        let px = |x: usize, y: usize| -> [u8; 3] {
            let i = (y * 1120 + x) * 4;
            [rgba[i], rgba[i + 1], rgba[i + 2]]
        };
        // The toast pill sits at the bottom center (y = 720 - 38 = 682) with a
        // green status dot near its left edge. It must be painted above the
        // scrolled settings cards.
        let green = (300..800).any(|x| {
            let [r, g, b] = px(x, 682);
            g > 150 && g > r.saturating_add(40) && g > b.saturating_add(20)
        });
        assert!(green, "toast status dot is hidden behind the scrolled page");
        let path = std::env::temp_dir().join("rp-ui-toast-settings.png");
        let _ = image::save_buffer(&path, &rgba, 1120, 720, image::ColorType::Rgba8);
    }

    #[test]
    fn rasterizes_a_textured_triangle() {
        use eframe::egui::Pos2;
        let mut textures = HashMap::new();
        let id = TextureId::Managed(99);
        textures.insert(
            id,
            SoftTexture {
                w: 1,
                h: 1,
                pixels: vec![[255, 0, 0, 255]],
                linear: false,
            },
        );
        let mut mesh = egui::Mesh::with_texture(id);
        for (pos, uv) in [
            (Pos2::new(0.0, 0.0), Pos2::new(0.0, 0.0)),
            (Pos2::new(4.0, 0.0), Pos2::new(1.0, 0.0)),
            (Pos2::new(0.0, 4.0), Pos2::new(0.0, 1.0)),
        ] {
            mesh.vertices.push(egui::epaint::Vertex {
                pos,
                uv,
                color: egui::Color32::WHITE,
            });
        }
        mesh.indices = vec![0, 1, 2];
        let prim = egui::ClippedPrimitive {
            clip_rect: Rect::from_min_size(Pos2::ZERO, egui::vec2(4.0, 4.0)),
            primitive: Primitive::Mesh(mesh),
        };
        let out = rasterize(&[prim], &textures, 4, 4);
        // Inside the triangle (pixel 0,0 center) is red; outside (3,3) stays black.
        assert!(out[0] > 240 && out[1] < 10 && out[2] < 10);
        let outside = (3 * 4 + 3) * 4;
        assert_eq!(out[outside], 0);
    }
}
