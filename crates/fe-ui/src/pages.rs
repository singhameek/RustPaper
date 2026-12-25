//! Page layout and painting for the RustPaper library window.
//!
//! Everything is laid out from the actual window rectangle (`screen`) so the
//! UI stays usable from the minimum window size (1120x720) up to large
//! displays. The Library grid scrolls inside its own clipped viewport; the
//! Monitors and Settings pages scroll as a whole when their cards are taller
//! than the window.

use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{
    self, Align2, Color32, CursorIcon, Id, Rect, Sense, Stroke, StrokeKind, TextureOptions,
};
use egui::emath::TSTransform;
use egui::{pos2, vec2};

use crate::art;
use crate::state::{
    fps_fraction, fps_from_fraction, kind_color, Action, DesktopToggle, Filter, Page, RuleKind,
    UiState, WallpaperItem, UI_MAX_FPS, UI_MIN_FPS,
};
use crate::theme::*;
use crate::widgets::{self, BtnKind};

/// Height of the page heading area on the scrollable pages. Content scrolls
/// below this line and is never painted over the heading or the sidebar.
pub(crate) const SCROLL_TOP: f32 = 84.0;
/// Gap between the window edge and the bottom of the content.
const BOTTOM_PAD: f32 = 24.0;
/// Gap between library cards.
const GRID_GAP: f32 = 16.0;
/// Number of preview textures loaded or generated per frame.
const PREVIEWS_PER_FRAME: usize = 2;
/// Largest source image (in pixels) decoded for a wallpaper preview.
const MAX_PREVIEW_PIXELS: u64 = 80_000_000;
/// Size of a CPU-rendered scene preview (same 16:10 crop as image previews).
const SCENE_PREVIEW_WIDTH: u32 = 512;
const SCENE_PREVIEW_HEIGHT: u32 = 320;

pub fn sidebar_width(width: f32) -> f32 {
    if width >= 1280.0 {
        220.0
    } else {
        204.0
    }
}

// ---------------------------------------------------------------------------
// Layout helpers (pure, unit-tested)
// ---------------------------------------------------------------------------

/// Number of columns for the library grid at a given grid width.
fn library_columns(grid_w: f32) -> usize {
    if grid_w >= 1160.0 {
        4
    } else if grid_w >= 800.0 {
        3
    } else if grid_w >= 520.0 {
        2
    } else {
        1
    }
}

/// Returns `(plate_height, card_height)` for a card of width `card_w`.
fn card_dimensions(card_w: f32) -> (f32, f32) {
    let plate_w = (card_w - 16.0).max(40.0);
    let plate_h = plate_w * 0.625;
    // 8 top pad + art + 10 gap + title 22.5 + meta 22 + tags 18 + 9 bottom pad.
    (plate_h, plate_h + 90.0)
}

/// Total height of `rows` card rows separated by `gap`.
fn grid_content_height(rows: usize, card_h: f32, gap: f32) -> f32 {
    if rows == 0 {
        0.0
    } else {
        rows as f32 * card_h + (rows as f32 - 1.0) * gap
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct LibraryLayout {
    content_x: f32,
    right: f32,
    inspector_x: f32,
    inspector_w: f32,
    inspector_h: f32,
    grid_x: f32,
    grid_right: f32,
    grid_w: f32,
    cols: usize,
    card_w: f32,
    card_h: f32,
    grid_top: f32,
    grid_bottom: f32,
    strip: Option<Rect>,
    footer: bool,
}

/// Computes the Library page geometry for a window of `w` x `h` points.
fn library_layout(w: f32, h: f32) -> LibraryLayout {
    let sb_w = sidebar_width(w);
    let content_x = sb_w + 28.0;
    let right = (w - 28.0).max(content_x + 120.0);
    let wanted_inspector: f32 = if w >= 1600.0 {
        320.0
    } else if w >= 1280.0 {
        280.0
    } else {
        252.0
    };
    let inspector_w = wanted_inspector.min((right - content_x - 240.0).max(180.0));
    let inspector_x = right - inspector_w;
    let grid_x = content_x;
    let grid_right = inspector_x - 24.0;
    let grid_w = (grid_right - grid_x).max(160.0);
    let cols = library_columns(grid_w);
    let gap = GRID_GAP;
    let card_w = ((grid_w - gap * (cols as f32 - 1.0)) / cols as f32).max(120.0);
    let (_, card_h) = card_dimensions(card_w);

    let grid_top = 152.0;
    let footer_h = if h >= 820.0 { 36.0 } else { 0.0 };
    let content_bottom = (h - BOTTOM_PAD - footer_h).max(grid_top + 120.0);
    let strip_h = 112.0;
    let strip = if h >= 680.0 {
        let top = content_bottom - strip_h;
        if top - 16.0 - grid_top >= 140.0 {
            Some(Rect::from_min_size(pos2(grid_x, top), vec2(grid_w, strip_h)))
        } else {
            None
        }
    } else {
        None
    };
    let grid_bottom = strip.map(|r| r.top() - 16.0).unwrap_or(content_bottom);
    LibraryLayout {
        content_x,
        right,
        inspector_x,
        inspector_w,
        inspector_h: (h - 104.0 - BOTTOM_PAD).max(120.0),
        grid_x,
        grid_right,
        grid_w,
        cols,
        card_w,
        card_h,
        grid_top,
        grid_bottom,
        strip,
        footer: footer_h > 0.0,
    }
}

/// Bottom edge of the natural (unscrolled) content of the Monitors page.
fn monitors_content_bottom(monitor_count: usize) -> f32 {
    let n = monitor_count as f32;
    let cards_bottom = if monitor_count == 0 {
        88.0
    } else {
        104.0 + n * 172.0 + (n - 1.0) * 12.0
    };
    let right_bottom = cards_bottom + 20.0 + 176.0 + 16.0 + 200.0;
    right_bottom.max(872.0)
}

/// Natural bottom edge of the Settings page content.
const SETTINGS_CONTENT_BOTTOM: f32 = 1436.0;

/// Maximum page scroll offset for a scrollable page.
fn page_max_scroll(content_bottom: f32, screen_height: f32) -> f32 {
    (content_bottom + 8.0 - screen_height).max(0.0)
}

// ---------------------------------------------------------------------------
// Previews
// ---------------------------------------------------------------------------

/// Loads or generates preview textures for wallpapers that lack one. At most
/// [`PREVIEWS_PER_FRAME`] are produced per frame so a large preview image
/// cannot stall the window.
pub fn ensure_previews(ctx: &egui::Context, state: &mut UiState) {
    let jobs: Vec<(String, Option<std::path::PathBuf>, Option<std::path::PathBuf>, usize)> = state
        .wallpapers
        .iter()
        .filter(|w| !state.previews.contains_key(&w.id))
        .take(PREVIEWS_PER_FRAME)
        .map(|w| {
            (
                w.id.clone(),
                w.preview.clone(),
                w.scene_content.clone(),
                w.art_seed,
            )
        })
        .collect();
    let more = state
        .wallpapers
        .iter()
        .filter(|w| !state.previews.contains_key(&w.id))
        .count()
        > jobs.len();
    for (id, preview, scene_content, seed) in jobs {
        // 1. A real preview image file. 2. For scene wallpapers without one,
        //    a CPU render of the scene itself. 3. Procedural fallback art.
        let loaded = preview
            .as_deref()
            .and_then(load_preview_image)
            .or_else(|| {
                scene_content.as_deref().and_then(|content| {
                    scene_preview_rgba(content, SCENE_PREVIEW_WIDTH, SCENE_PREVIEW_HEIGHT)
                })
            });
        if preview.is_some() && loaded.is_none() {
            // Remember the failure so a manual rescan retries the image.
            state.preview_misses.insert(id.clone());
        }
        let (rgba, w, h) = loaded.unwrap_or_else(|| {
            (
                art::generate(seed, art::ART_WIDTH, art::ART_HEIGHT),
                art::ART_WIDTH,
                art::ART_HEIGHT,
            )
        });
        let image = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
        let handle = ctx.load_texture(format!("rp-preview-{id}"), image, TextureOptions::LINEAR);
        state.previews.insert(
            id,
            crate::state::PreviewTexture {
                handle,
                aspect: w as f32 / h.max(1) as f32,
            },
        );
    }
    if more {
        ctx.request_repaint();
    }
}

/// Renders a CPU preview of a scene wallpaper (a `.pkg`, `scene.json` or a
/// folder holding one) at `width` × `height` from time 0. Returns raw RGBA
/// pixels, or `None` when the scene cannot be read or rendered so the caller
/// falls back to procedural artwork.
pub fn scene_preview_rgba(
    content: &std::path::Path,
    width: u32,
    height: u32,
) -> Option<(Vec<u8>, u32, u32)> {
    if width == 0 || height == 0 {
        return None;
    }
    if (width as u64).saturating_mul(height as u64) > MAX_PREVIEW_PIXELS {
        return None;
    }
    match fe_scene::render_scene_preview(content, width, height, 0.0) {
        Ok(image) => {
            let (w, h) = image.dimensions();
            if w == 0 || h == 0 {
                None
            } else {
                Some((image.into_raw(), w, h))
            }
        }
        Err(_) => None,
    }
}

/// Crops a user preview to 16:10 and scales it to 512×320 for display.
/// Oversized or unreadable files return `None` and the caller falls back to
/// procedural artwork.
fn load_preview_image(path: &std::path::Path) -> Option<(Vec<u8>, u32, u32)> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > 160 * 1024 * 1024 {
        return None;
    }
    if let Ok((w0, h0)) = image::image_dimensions(path) {
        if w0 == 0 || h0 == 0 || (w0 as u64).saturating_mul(h0 as u64) > MAX_PREVIEW_PIXELS {
            return None;
        }
    }
    let img = image::open(path).ok()?;
    let rgb = img.to_rgba8();
    let (w, h) = rgb.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    let target_aspect = 16.0 / 10.0;
    let src_aspect = w as f32 / h as f32;
    let (cx, cy, cw, ch) = if src_aspect > target_aspect {
        let cw = ((h as f32 * target_aspect).round() as u32).clamp(1, w);
        ((w - cw) / 2, 0, cw, h)
    } else {
        let ch = ((w as f32 / target_aspect).round() as u32).clamp(1, h);
        (0, (h - ch) / 2, w, ch)
    };
    let cropped = image::imageops::crop_imm(&rgb, cx, cy, cw, ch).to_image();
    let resized = image::imageops::resize(&cropped, 512, 320, image::imageops::FilterType::Triangle);
    Some((resized.into_raw(), 512, 320))
}

fn handle_dropped_files(ctx: &egui::Context, state: &mut UiState) {
    let dropped: Vec<std::path::PathBuf> = ctx.input(|i| {
        i.raw
            .dropped_files
            .iter()
            .filter_map(|f| f.path.clone())
            .collect()
    });
    for path in dropped {
        state.begin_drop_import(&path);
    }
}

// ---------------------------------------------------------------------------
// Root
// ---------------------------------------------------------------------------

pub fn render(ctx: &egui::Context, state: &mut UiState) {
    handle_dropped_files(ctx, state);
    ensure_previews(ctx, state);
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(BG))
        .show(ctx, |ui| {
            let full = ui.max_rect();
            let p = ui.painter().clone();
            p.rect_filled(full, 0.0, BG);
            sidebar(ui, &p, full, state);
            match state.page {
                Page::Library => library_page(ui, &p, full, state),
                Page::Monitors => monitors_page(ui, &p, full, state),
                Page::Playlists => crate::pages_more::playlists_page(ui, &p, full, state),
                Page::Audio => crate::pages_more::audio_page(ui, &p, full, state),
                Page::Performance => crate::pages_more::performance_page(ui, &p, full, state),
                Page::Customise => crate::pages_more::customise_page(ui, &p, full, state),
                Page::Editor => crate::pages_more::editor_page(ui, &p, full, state),
                Page::Settings => settings_page(ui, &p, full, state),
                Page::About => crate::pages_more::about_page(ui, &p, full, state),
            }
        });
    paint_toast(ctx, state);
    if state.import_open {
        import_modal(ctx, state);
    }

    // Expire toasts on time and keep repainting while one is visible.
    if state.toast_expired() {
        state.toast = None;
        ctx.request_repaint();
    } else if state.toast.is_some() {
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    // Actions collected while painting are applied after the frame; the
    // follow-up repaint shows their result immediately.
    if !state.pending_actions.is_empty() {
        state.apply_pending();
        ctx.request_repaint();
    }
    if state.import_focus_pending {
        if state.import_open {
            state.import_focus_pending = false;
            ctx.memory_mut(|m| m.request_focus(Id::new("import-path")));
        } else {
            state.import_focus_pending = false;
        }
        ctx.request_repaint();
    }
}

// ---------------------------------------------------------------------------
// Sidebar
// ---------------------------------------------------------------------------

fn sidebar(ui: &mut egui::Ui, p: &egui::Painter, screen: Rect, state: &mut UiState) {
    let w = sidebar_width(screen.width());
    let sb = Rect::from_min_size(screen.min, vec2(w, screen.height()));
    p.rect_filled(sb, 0.0, SIDEBAR);
    p.line_segment([pos2(w, 0.0), pos2(w, screen.height())], Stroke::new(1.0, BORDER));

    // Brand
    widgets::logo(p, Rect::from_min_size(pos2(20.0, 22.0), vec2(32.0, 32.0)));
    widgets::brand_wordmark(p, 62.0, 25.5, 20.5);

    // Navigation
    let accent = accent_for(&state.config);
    let mut y = 90.0;
    for (page, label, icon) in Page::NAV {
        let active = state.page == page;
        let rect = Rect::from_min_size(pos2(14.0, y), vec2(w - 28.0, 36.0));
        let resp = ui
            .interact(rect, Id::new(("nav", icon)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let hovered = resp.hovered();
        if active {
            p.rect_filled(rect, 10.0, Color32::from_rgb(28, 32, 41));
            p.rect_stroke(rect, 10.0, Stroke::new(1.0, with_alpha(accent, 72)), StrokeKind::Inside);
            // accent marker on the left edge
            p.rect_filled(
                Rect::from_center_size(pos2(rect.left() + 1.0, rect.center().y), vec2(3.0, 16.0)),
                1.5,
                accent,
            );
        } else if hovered {
            p.rect_filled(rect, 10.0, rgba(255, 255, 255, 7));
        }
        let icon_color = if active {
            accent
        } else if hovered {
            TEXT
        } else {
            TEXT_2
        };
        let center = pos2(rect.left() + 25.0, rect.center().y);
        widgets::nav_icon(p, center, icon, icon_color);
        p.text(
            pos2(rect.left() + 45.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            f_semibold(13.2),
            if active || hovered { TEXT } else { TEXT_2 },
        );
        let badge = match page {
            Page::Library => Some(state.wallpapers.len().to_string()),
            Page::Monitors => Some(state.monitors.len().to_string()),
            Page::Playlists => Some(state.config.playlists.len().to_string()),
            _ => None,
        };
        if let Some(badge) = badge {
            p.text(
                pos2(rect.right() - 14.0, rect.center().y),
                Align2::RIGHT_CENTER,
                badge,
                f_mono(10.5),
                MUTED,
            );
        }
        if resp.clicked() {
            state.pending_actions.push(Action::Navigate(page));
        }
        y += 39.0;
    }

    // Host status card
    let card_w = w - 28.0;
    let card_rect = Rect::from_min_size(pos2(14.0, screen.bottom() - 214.0), vec2(card_w, 122.0));
    let cp = p.with_clip_rect(card_rect.expand(1.0));
    cp.rect_filled(card_rect, 14.0, Color32::from_rgb(20, 23, 29));
    cp.rect_stroke(card_rect, 14.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    let cx = card_rect.left() + 14.0;
    cp.text(pos2(cx, card_rect.top() + 13.0), Align2::LEFT_TOP, "HOST", f_mono(9.0), MUTED);

    let paused = state.config.manual_pause;
    let host_missing = state.live && !state.host_running;
    let (dot, title, sub) = if paused {
        (AMBER, "Host paused".to_string(), "Wallpapers are still".to_string())
    } else if host_missing {
        (RED, "Host not running".to_string(), "Use --daemon to go live".to_string())
    } else {
        (
            GREEN,
            "Host active".to_string(),
            format!("{} monitors · {} FPS", state.monitors.len(), state.config.effective_fps_cap()),
        )
    };
    let dot_pos = pos2(cx + 4.0, card_rect.top() + 42.0);
    if !paused && !host_missing {
        cp.circle_filled(dot_pos, 6.0, rgba(87, 214, 138, 40));
    }
    cp.circle_filled(dot_pos, 3.5, dot);
    cp.text(pos2(cx + 15.0, card_rect.top() + 33.0), Align2::LEFT_TOP, title, f_semibold(13.5), TEXT);
    let sub = fit_text(&cp, &sub, f_body(11.5), card_w - 28.0);
    cp.text(pos2(cx, card_rect.top() + 55.0), Align2::LEFT_TOP, sub, f_body(11.5), TEXT_2);
    cp.line_segment(
        [pos2(cx, card_rect.top() + 80.0), pos2(card_rect.right() - 14.0, card_rect.top() + 80.0)],
        Stroke::new(1.0, BORDER),
    );
    cp.text(
        pos2(cx, card_rect.top() + 93.0),
        Align2::LEFT_TOP,
        "Pause wallpapers",
        f_medium(12.2),
        if paused { TEXT } else { TEXT_2 },
    );
    let toggle_rect = Rect::from_min_size(pos2(card_rect.right() - 14.0 - 34.0, card_rect.top() + 90.0), vec2(34.0, 20.0));
    let toggle_resp = widgets::toggle(ui, p, toggle_rect, paused, Id::new("sidebar-pause"));
    if toggle_resp.clicked() {
        state.pending_actions.push(Action::TogglePause);
    }

    // Footer
    let fx = 22.0;
    let by = screen.bottom();
    p.line_segment([pos2(fx, by - 78.0), pos2(w - 22.0, by - 78.0)], Stroke::new(1.0, rgba(255, 255, 255, 8)));
    p.text(pos2(fx, by - 66.0), Align2::LEFT_TOP, "LOCAL ONLY", f_mono(9.0), MUTED);
    p.text(pos2(fx, by - 48.0), Align2::LEFT_TOP, "No account. No telemetry.", f_body(11.5), TEXT_2);
    p.text(pos2(fx, by - 26.0), Align2::LEFT_TOP, "v1.0.0 · MIT License", f_mono(9.0), MUTED);
}

// ---------------------------------------------------------------------------
// Library
// ---------------------------------------------------------------------------

fn library_page(ui: &mut egui::Ui, p: &egui::Painter, screen: Rect, state: &mut UiState) {
    let w = screen.width();
    let h = screen.height();
    let sb_w = sidebar_width(w);
    let l = library_layout(w, h);
    let content_x = l.content_x;
    let right = l.right;

    // Header
    p.text(pos2(content_x, 24.0), Align2::LEFT_TOP, "Library", f_display(29.0), TEXT);
    let sub = format!(
        "{} wallpapers · {}",
        state.wallpapers.len(),
        state.assigned_summary()
    );
    let sub = fit_text(p, &sub, f_body(13.0), (right - content_x - 400.0).max(160.0));
    p.text(pos2(content_x, 64.0), Align2::LEFT_TOP, sub, f_body(13.0), TEXT_2);

    // Import button (primary)
    let import_rect = Rect::from_min_size(pos2(right - 124.0, 27.0), vec2(124.0, 38.0));
    let import_resp = widgets::button(ui, p, import_rect, "Import", BtnKind::Primary, Id::new("import-top"))
        .on_hover_text("Import a wallpaper folder, video or image");
    widgets::icon_plus(
        p,
        pos2(import_rect.left() + 23.0, import_rect.center().y),
        EMBER_TEXT,
        1.9,
    );
    if import_resp.clicked() {
        state.pending_actions.push(Action::OpenImport);
    }

    // Search field
    let search_rect = Rect::from_min_size(pos2(import_rect.left() - 12.0 - 226.0, 27.0), vec2(226.0, 38.0));
    p.rect_filled(search_rect, 10.0, INPUT);
    p.rect_stroke(search_rect, 10.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    widgets::icon_search(p, pos2(search_rect.left() + 20.0, search_rect.center().y), MUTED);
    let edit_rect = Rect::from_min_max(
        pos2(search_rect.left() + 38.0, search_rect.top() + 4.0),
        pos2(search_rect.right() - 10.0, search_rect.bottom() - 4.0),
    );
    ui.put(
        edit_rect,
        egui::TextEdit::singleline(&mut state.search)
            .id(Id::new("search-edit"))
            .frame(false)
            .font(f_body(13.5))
            .text_color(TEXT)
            .hint_text(egui::RichText::new("Search wallpapers").color(MUTED).font(f_body(13.5)))
            .margin(egui::Margin::ZERO)
            .vertical_align(egui::Align::Center)
            .desired_width(f32::INFINITY),
    );

    // Filter chips
    let mut chip_x = content_x;
    let chip_y = 100.0;
    let chip_limit = l.inspector_x - 12.0;
    for filter in Filter::ALL {
        let count = state.count_for(filter);
        let label = format!("{}  {}", filter.label(), count);
        let width = widgets::text_width(p, &label, f_medium(12.5)) + 26.0;
        if chip_x + width > chip_limit && chip_x > content_x {
            break;
        }
        let rect = Rect::from_min_size(pos2(chip_x, chip_y), vec2(width.min((chip_limit - chip_x).max(40.0)), 30.0));
        let resp = ui
            .interact(rect, Id::new(("filter", filter.label())), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let active = state.filter == filter;
        let (fill, border, text) = if active {
            (
                rgba(255, 107, 61, 30),
                Some(rgba(255, 107, 61, 120)),
                Color32::from_rgb(255, 214, 198),
            )
        } else if resp.hovered() {
            (Color32::from_rgb(24, 27, 35), Some(BORDER_STRONG), TEXT)
        } else {
            (Color32::TRANSPARENT, Some(BORDER), TEXT_2)
        };
        widgets::chip(p, rect, &label, f_medium(12.5), fill, text, border);
        if resp.clicked() && !active {
            state.pending_actions.push(Action::SelectFilter(filter));
        }
        chip_x += width + 8.0;
    }

    // Tag filter: one chip that cycles All -> each tag -> All.
    {
        let tags = state.available_tags();
        let current = state.tag_filter.clone();
        let label = match &current {
            Some(tag) => format!("Tag: {}", fit_text(p, tag, f_medium(12.5), 90.0)),
            None => "Tag: All".to_string(),
        };
        let width = (widgets::text_width(p, &label, f_medium(12.5)) + 26.0).min((chip_limit - chip_x).max(0.0));
        if width >= 70.0 {
            let rect = Rect::from_min_size(pos2(chip_x, chip_y), vec2(width, 30.0));
            let active = current.is_some();
            let resp = ui
                .interact(rect, Id::new("filter-tag"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text("Filter by tag");
            let (fill, border, text) = if active {
                (
                    rgba(69, 214, 194, 26),
                    Some(rgba(69, 214, 194, 120)),
                    Color32::from_rgb(196, 244, 236),
                )
            } else if resp.hovered() {
                (Color32::from_rgb(24, 27, 35), Some(BORDER_STRONG), TEXT)
            } else {
                (Color32::TRANSPARENT, Some(BORDER), TEXT_2)
            };
            widgets::chip(p, rect, &label, f_medium(12.5), fill, text, border);
            if resp.clicked() {
                let next = match &current {
                    None => tags.first().cloned(),
                    Some(cur) => {
                        let pos = tags.iter().position(|t| t.eq_ignore_ascii_case(cur));
                        match pos {
                            Some(i) if i + 1 < tags.len() => Some(tags[i + 1].clone()),
                            _ => None,
                        }
                    }
                };
                state.pending_actions.push(Action::SelectTag(next));
            }
        }
    }

    // Grid geometry
    let grid_x = l.grid_x;
    let grid_right = l.grid_right;
    let cols = l.cols;
    let gap = GRID_GAP;
    let card_w = l.card_w;
    let (plate_h, card_h) = card_dimensions(card_w);
    let grid_top = l.grid_top;
    let grid_bottom = l.grid_bottom;

    // The grid's own viewport: everything between the filter row and the
    // bottom strip (or footer). Cards are clipped to it and only hit-test
    // inside it.
    let clip_rect = Rect::from_min_max(
        pos2(sb_w, grid_top - 4.0),
        pos2((l.inspector_x - 6.0).max(grid_right), grid_bottom),
    );
    let scroll_zone = Rect::from_min_max(pos2(grid_x, grid_top), pos2(grid_right, grid_bottom.max(grid_top + 40.0)));

    let visible: Vec<WallpaperItem> = state.filtered_wallpapers().into_iter().cloned().collect();
    let rows = if visible.is_empty() {
        0
    } else {
        visible.len().div_ceil(cols)
    };
    let total_h = grid_content_height(rows, card_h, gap);
    let max_scroll = (total_h - scroll_zone.height()).max(0.0);
    let hover_pos = ui.input(|i| i.pointer.hover_pos());
    let scroll_delta = ui.input(|i| i.smooth_scroll_delta.y);
    if max_scroll > 0.0 {
        if let Some(hp) = hover_pos {
            if scroll_zone.contains(hp) && scroll_delta.abs() > 0.0 {
                state.grid_scroll = (state.grid_scroll + scroll_delta).clamp(-max_scroll, 0.0);
            }
        }
    }
    state.grid_scroll = state.grid_scroll.clamp(-max_scroll, 0.0);

    // Child Ui + painter clipped to the grid viewport so hover buttons that
    // scroll out of view cannot intercept clicks meant for the strip.
    let mut grid_ui = ui.new_child(egui::UiBuilder::new().max_rect(clip_rect));
    grid_ui.set_clip_rect(clip_rect);
    let cp = grid_ui.painter().with_clip_rect(clip_rect);

    if visible.is_empty() {
        let any = !state.wallpapers.is_empty();
        let rect = Rect::from_min_size(pos2(grid_x, grid_top), vec2(l.grid_w.min(640.0), 264.0));
        let ep = p.with_clip_rect(clip_rect);
        ep.rect_filled(rect, 16.0, CARD);
        ep.rect_stroke(rect, 16.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
        let c = pos2(rect.center().x, rect.top() + 86.0);
        ep.circle_filled(c, 28.0, RAISED);
        if any {
            widgets::icon_search(&ep, c, TEXT_2);
            ep.text(pos2(c.x, c.y + 52.0), Align2::CENTER_CENTER, "No wallpapers match your search", f_semibold(16.0), TEXT);
            ep.text(
                pos2(c.x, c.y + 74.0),
                Align2::CENTER_CENTER,
                fit_text(&ep, "Try another title, type or tag, or clear the filters.", f_body(12.5), rect.width() - 40.0),
                f_body(12.5),
                TEXT_2,
            );
            let btn = Rect::from_min_size(pos2(c.x - 62.0, c.y + 100.0), vec2(124.0, 34.0));
            if widgets::button(ui, p, btn, "Clear filters", BtnKind::Secondary, Id::new("clear-filters")).clicked() {
                state.pending_actions.push(Action::ClearFilters);
            }
        } else {
            widgets::icon_plus(&ep, c, EMBER, 2.4);
            ep.text(pos2(c.x, c.y + 52.0), Align2::CENTER_CENTER, "Your desktop is waiting", f_semibold(17.0), TEXT);
            ep.text(
                pos2(c.x, c.y + 74.0),
                Align2::CENTER_CENTER,
                fit_text(&ep, "Import a wallpaper folder, video or image to fill your library.", f_body(12.5), rect.width() - 40.0),
                f_body(12.5),
                TEXT_2,
            );
            let b1 = Rect::from_min_size(pos2(c.x - 146.0, c.y + 100.0), vec2(138.0, 36.0));
            if widgets::button(ui, p, b1, "Import wallpaper", BtnKind::Primary, Id::new("empty-import")).clicked() {
                state.pending_actions.push(Action::OpenImport);
            }
            let b2 = Rect::from_min_size(pos2(c.x + 4.0, c.y + 100.0), vec2(132.0, 36.0));
            if widgets::button(ui, p, b2, "Rescan folder", BtnKind::Secondary, Id::new("empty-rescan")).clicked() {
                state.pending_actions.push(Action::Rescan);
            }
        }
    }

    for (i, item) in visible.iter().enumerate() {
        let col = i % cols;
        let row = i / cols;
        let x = grid_x + col as f32 * (card_w + gap);
        let y = grid_top + row as f32 * (card_h + gap) + state.grid_scroll;
        let card = Rect::from_min_size(pos2(x, y), vec2(card_w, card_h));
        if card.bottom() < scroll_zone.top() - 4.0 || card.top() > scroll_zone.bottom() + 4.0 {
            continue;
        }
        let card_resp = grid_ui
            .interact(card, Id::new(("card", &item.id)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        // `contains_pointer` (not `hovered`) keeps the hover controls stable
        // while the pointer moves from the card onto one of those controls,
        // and turns false when a modal layer covers the card.
        let hovered = state.snapshot_hover.as_deref() == Some(item.id.as_str())
            || card_resp.contains_pointer()
            || card_resp.hovered();
        let selected = state.selected_wallpaper.as_deref() == Some(item.id.as_str());

        if selected {
            cp.rect_filled(card.expand(3.0), 17.0, rgba(255, 107, 61, 22));
        }
        let fill = if hovered {
            CARD_HOVER
        } else if selected {
            Color32::from_rgb(25, 28, 36)
        } else {
            CARD
        };
        cp.rect_filled(card, 14.0, fill);
        cp.rect_stroke(
            card,
            14.0,
            Stroke::new(
                if selected { 2.0 } else { 1.0 },
                if selected {
                    EMBER
                } else if hovered {
                    BORDER_STRONG
                } else {
                    BORDER
                },
            ),
            StrokeKind::Inside,
        );

        // artwork plate
        let plate_w = card.width() - 16.0;
        let plate_rect = Rect::from_min_size(pos2(card.left() + 8.0, card.top() + 8.0), vec2(plate_w, plate_h));
        widgets::plate(&cp, state, &item.id, item.art_seed, plate_rect);

        // type badge (top-left of plate)
        let kind_text = fit_text(&cp, &item.kind_label(), f_mono(9.5), (plate_rect.width() - 60.0).max(30.0));
        widgets::badge(
            &cp,
            pos2(plate_rect.left() + 9.0, plate_rect.top() + 9.0),
            &kind_text,
            f_mono(9.5),
            Some(kind_color(&item.kind)),
            rgba(9, 10, 14, 216),
            TEXT,
        );

        // live badge or resolution badge (top-right of plate)
        let live_names: Vec<String> = state.live_monitors(&item.id).iter().map(|m| m.name.clone()).collect();
        let max_badge_w = (plate_rect.width() - 18.0).max(40.0);
        if let Some(first) = live_names.first() {
            let text = if live_names.len() > 1 {
                format!("LIVE · {} +{}", first, live_names.len() - 1)
            } else {
                format!("LIVE · {first}")
            };
            let font = f_mono(9.5);
            let bw = (widgets::text_width(&cp, &text, font.clone()) + 30.0).min(max_badge_w);
            let br = Rect::from_min_size(pos2(plate_rect.right() - 9.0 - bw, plate_rect.top() + 9.0), vec2(bw, 22.0));
            cp.rect_filled(br, 11.0, rgba(9, 10, 14, 224));
            cp.rect_stroke(br, 11.0, Stroke::new(1.0, rgba(255, 107, 61, 90)), StrokeKind::Inside);
            cp.circle_filled(pos2(br.left() + 12.0, br.center().y), 3.2, EMBER);
            let text = fit_text(&cp, &text, font.clone(), (bw - 30.0).max(20.0));
            cp.text(
                pos2(br.left() + 20.0, br.center().y),
                Align2::LEFT_CENTER,
                text,
                font,
                Color32::from_rgb(255, 214, 198),
            );
        } else if let Some((_, res)) = item.meta.split_once("· ") {
            let font = f_mono(9.5);
            let bw = (widgets::text_width(&cp, res, font.clone()) + 18.0).min(max_badge_w);
            let br = Rect::from_min_size(pos2(plate_rect.right() - 9.0 - bw, plate_rect.top() + 9.0), vec2(bw, 22.0));
            cp.rect_filled(br, 11.0, rgba(9, 10, 14, 200));
            let res = fit_text(&cp, res, font.clone(), (bw - 14.0).max(20.0));
            cp.text(br.center(), Align2::CENTER_CENTER, res, font, Color32::from_rgb(225, 228, 235));
        }

        // hover controls
        let mut assign_clicked = false;
        let mut preview_clicked = false;
        if hovered {
            let scrim_rect = Rect::from_min_size(pos2(plate_rect.left(), plate_rect.bottom() - 72.0), vec2(plate_rect.width(), 72.0));
            widgets::scrim(&cp, scrim_rect, (6, 7, 10), 0, 205, 12);

            let sel_mon = state.selected_monitor_info().map(|m| m.name.clone());
            let already_here = match (state.selected_monitor.as_deref(), sel_mon.as_deref()) {
                (Some(mid), Some(_)) => state.live_on(mid) == Some(item.id.as_str()),
                _ => false,
            };
            let (label, kind) = match sel_mon {
                None => ("No display".to_string(), BtnKind::Disabled),
                Some(name) if already_here => (format!("Live on {name}"), BtnKind::Soft),
                Some(name) => (format!("Set on {name}"), BtnKind::Primary),
            };
            let bw = (widgets::text_width(&cp, &label, f_semibold(12.5)) + 26.0)
                .max(110.0)
                .min((plate_rect.width() - 60.0).max(80.0));
            let set_rect = Rect::from_min_size(pos2(plate_rect.left() + 10.0, plate_rect.bottom() - 40.0), vec2(bw, 30.0));
            let set_resp = widgets::button(&mut grid_ui, &cp, set_rect, &label, kind, Id::new(("set", &item.id)));
            if set_resp.clicked() && kind == BtnKind::Primary {
                assign_clicked = true;
            }

            let play_rect = Rect::from_min_size(pos2(plate_rect.right() - 40.0, plate_rect.bottom() - 40.0), vec2(30.0, 30.0));
            let play_resp = widgets::button(&mut grid_ui, &cp, play_rect, "", BtnKind::Secondary, Id::new(("preview", &item.id)))
                .on_hover_text("Show in the inspector");
            widgets::icon_play(&cp, pos2(play_rect.center().x + 1.0, play_rect.center().y), TEXT, 10.0);
            if play_resp.clicked() {
                preview_clicked = true;
            }
        }

        if assign_clicked {
            if let Some(mid) = state.selected_monitor.clone() {
                state.pending_actions.push(Action::Assign {
                    wallpaper: item.id.clone(),
                    monitor: mid,
                });
            }
        } else if preview_clicked || card_resp.clicked() {
            state.pending_actions.push(Action::SelectWallpaper(item.id.clone()));
        }

        // info
        let tx = card.left() + 14.0;
        let title_y = plate_rect.bottom() + 10.0;
        let title = fit_text(&cp, &item.title, f_semibold(15.5), card.width() - 28.0);
        cp.text(pos2(tx, title_y), Align2::LEFT_TOP, title, f_semibold(15.5), TEXT);
        let meta_y = title_y + 22.5;
        let meta_w = widgets::text_width(&cp, &item.meta, f_body(12.0));
        let author_w = widgets::text_width(&cp, &item.author, f_body(12.0));
        if meta_w + author_w + 10.0 < card.width() - 28.0 {
            cp.text(pos2(tx, meta_y), Align2::LEFT_TOP, &item.meta, f_body(12.0), TEXT_2);
            cp.text(
                pos2(card.right() - 14.0, meta_y),
                Align2::RIGHT_TOP,
                &item.author,
                f_body(12.0),
                MUTED,
            );
        } else {
            let meta = fit_text(&cp, &item.meta, f_body(12.0), card.width() - 28.0);
            cp.text(pos2(tx, meta_y), Align2::LEFT_TOP, meta, f_body(12.0), TEXT_2);
        }
        let mut tag_x = tx;
        let tag_y = meta_y + 22.0;
        for tag in item.tags.iter().take(2) {
            let tw = widgets::text_width(&cp, tag, f_medium(10.5));
            let chip_w = tw + 16.0;
            if tag_x + chip_w > card.right() - 12.0 {
                break;
            }
            let r = Rect::from_min_size(pos2(tag_x, tag_y), vec2(chip_w, 18.0));
            cp.rect_filled(r, 5.0, rgba(255, 255, 255, 8));
            cp.text(r.center(), Align2::CENTER_CENTER, tag, f_medium(10.5), TEXT_2);
            tag_x += chip_w + 6.0;
        }
    }

    // Grid scrollbar (only when the cards are taller than the viewport).
    if max_scroll > 0.0 && total_h > 0.0 {
        let view_h = scroll_zone.height();
        let track = Rect::from_min_size(pos2(grid_right + 10.0, grid_top), vec2(4.0, view_h));
        let thumb_h = (view_h * (view_h / total_h)).clamp(28.0, view_h);
        let t = (-state.grid_scroll / max_scroll).clamp(0.0, 1.0);
        let thumb = Rect::from_min_size(pos2(track.left(), track.top() + (view_h - thumb_h) * t), vec2(track.width(), thumb_h));
        p.rect_filled(track, 2.0, rgba(255, 255, 255, 12));
        p.rect_filled(thumb, 2.0, rgba(255, 255, 255, 70));
        let hit = Rect::from_min_max(pos2(track.left() - 6.0, track.top()), pos2(track.right() + 6.0, track.bottom()));
        let sb = ui
            .interact(hit, Id::new("grid-scrollbar"), Sense::click_and_drag())
            .on_hover_cursor(CursorIcon::PointingHand);
        if (sb.dragged() || sb.clicked()) && view_h > thumb_h {
            if let Some(pos) = sb.interact_pointer_pos() {
                let t = ((pos.y - track.top() - thumb_h * 0.5) / (view_h - thumb_h)).clamp(0.0, 1.0);
                state.grid_scroll = -t * max_scroll;
            }
        }
    }

    // "Bring your own" strip below the grid (never over the cards).
    if let Some(strip) = l.strip {
        let sp = p.with_clip_rect(strip.expand(1.0));
        sp.rect_filled(strip, 14.0, CARD);
        sp.rect_stroke(strip, 14.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
        // left accent
        sp.rect_filled(Rect::from_center_size(pos2(strip.left() + 1.0, strip.center().y), vec2(3.0, 52.0)), 1.5, EMBER);
        let icon_rect = Rect::from_min_size(pos2(strip.left() + 20.0, strip.center().y - 23.0), vec2(46.0, 46.0));
        sp.rect_filled(icon_rect, 12.0, rgba(255, 107, 61, 20));
        sp.rect_stroke(icon_rect, 12.0, Stroke::new(1.0, rgba(255, 107, 61, 72)), StrokeKind::Inside);
        widgets::icon_plus(&sp, icon_rect.center(), EMBER, 2.0);
        let text_x = icon_rect.right() + 16.0;
        let btn = Rect::from_min_size(pos2(strip.right() - 18.0 - 124.0, strip.center().y - 19.0), vec2(124.0, 38.0));
        let text_max = (btn.left() - 14.0 - text_x).max(120.0);
        let title = fit_text(&sp, "Bring your own wallpaper", f_semibold(16.0), text_max);
        sp.text(pos2(text_x, strip.top() + 22.0), Align2::LEFT_TOP, title, f_semibold(16.0), TEXT);
        let body = "Add a folder with project.json, a video or an image. It stays local and is decoded on this PC.";
        let body = fit_text(&sp, body, f_body(12.0), text_max);
        sp.text(pos2(text_x, strip.top() + 48.0), Align2::LEFT_TOP, body, f_body(12.0), TEXT_2);
        let sub = fit_text(&sp, "No converter, no account, no cloud.", f_body(12.0), text_max);
        sp.text(pos2(text_x, strip.top() + 68.0), Align2::LEFT_TOP, sub, f_body(12.0), MUTED);
        if widgets::button(ui, p, btn, "Import files", BtnKind::Secondary, Id::new("import-strip")).clicked() {
            state.pending_actions.push(Action::OpenImport);
        }
    }

    // Footer line under the grid.
    if l.footer {
        let fy = h - BOTTOM_PAD - 36.0 + 2.0;
        p.line_segment([pos2(grid_x, fy), pos2(grid_right, fy)], Stroke::new(1.0, rgba(255, 255, 255, 8)));
        p.text(pos2(grid_x, fy + 12.0), Align2::LEFT_TOP, "LOCAL LIBRARY  ·  NOTHING LEAVES THIS PC", f_mono(9.0), MUTED);
        p.text(pos2(grid_right, fy + 12.0), Align2::RIGHT_TOP, format!("{} SHOWN", visible.len()), f_mono(9.0), MUTED);
    }

    // Inspector
    let inspector = Rect::from_min_size(pos2(l.inspector_x, 104.0), vec2(l.inspector_w, l.inspector_h));
    inspector_panel(ui, p, state, inspector);
}

fn inspector_panel(ui: &mut egui::Ui, p: &egui::Painter, state: &mut UiState, rect: Rect) {
    p.rect_filled(rect, 16.0, CARD);
    p.rect_stroke(rect, 16.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    // Everything inside the inspector is clipped to the panel so long text
    // can never bleed over the cards or off the window.
    let ip = p.with_clip_rect(rect);
    let pad = 16.0;
    let x = rect.left() + pad;
    let right = rect.right() - pad;
    let inner_w = (rect.width() - pad * 2.0).max(80.0);
    let mut y = rect.top() + 14.0;

    let mon_label = state.selected_monitor_info().map(|m| m.name.clone());
    ip.text(pos2(x, y), Align2::LEFT_TOP, "NOW PLAYING", f_mono(9.5), MUTED);
    if let Some(name) = &mon_label {
        let name = fit_text(&ip, name, f_mono(9.5), inner_w * 0.5);
        ip.text(pos2(right, y), Align2::RIGHT_TOP, name, f_mono(9.5), TEXT_2);
    }
    y += 20.0;

    let live_item: Option<WallpaperItem> = state
        .selected_monitor
        .as_deref()
        .and_then(|m| state.live_on(m))
        .and_then(|w| state.wallpaper(w))
        .cloned();
    let plate_h = (inner_w * 0.625).clamp(80.0, 160.0);
    let plate_rect = Rect::from_min_size(pos2(x, y), vec2(inner_w, plate_h));
    if let Some(item) = &live_item {
        widgets::plate(&ip, state, &item.id, item.art_seed, plate_rect);
        widgets::scrim(
            &ip,
            Rect::from_min_size(pos2(plate_rect.left(), plate_rect.bottom() - 48.0), vec2(plate_rect.width(), 48.0)),
            (6, 7, 10),
            0,
            150,
            8,
        );
        let kind_text = fit_text(&ip, &item.kind_label(), f_mono(9.0), (plate_rect.width() - 50.0).max(30.0));
        widgets::badge(
            &ip,
            pos2(plate_rect.left() + 8.0, plate_rect.top() + 8.0),
            &kind_text,
            f_mono(9.0),
            Some(kind_color(&item.kind)),
            rgba(9, 10, 14, 216),
            TEXT,
        );
    } else {
        widgets::empty_plate(&ip, plate_rect);
        ip.text(plate_rect.center(), Align2::CENTER_CENTER, "No wallpaper assigned", f_medium(12.0), MUTED);
    }
    y = plate_rect.bottom() + 11.0;

    if let Some(item) = &live_item {
        let title = fit_text(&ip, &item.title, f_semibold(18.0), inner_w);
        ip.text(pos2(x, y), Align2::LEFT_TOP, title, f_semibold(18.0), TEXT);
        y += 24.0;
        let meta = fit_text(&ip, &format!("{} · {}", item.author, item.meta), f_body(11.8), inner_w);
        ip.text(pos2(x, y), Align2::LEFT_TOP, meta, f_body(11.8), TEXT_2);
        y += 19.0;
        let galley = fit_lines(&ip, &item.description, f_body(11.6), TEXT_2, inner_w, 44.0);
        let text_h = galley.size().y;
        ip.galley(pos2(x, y), galley, TEXT_2);
        y += text_h + 9.0;
    } else {
        ip.text(pos2(x, y), Align2::LEFT_TOP, "Nothing here yet", f_semibold(16.0), TEXT);
        y += 23.0;
        let empty = fit_lines(&ip, "Pick a wallpaper below and assign it to this display.", f_body(11.8), TEXT_2, inner_w, 38.0);
        ip.galley(pos2(x, y), empty, TEXT_2);
        y += 25.0;
    }

    ip.line_segment([pos2(x, y), pos2(right, y)], Stroke::new(1.0, BORDER));
    y += 13.0;

    // Monitors in the inspector
    ip.text(pos2(x, y), Align2::LEFT_TOP, "MONITORS", f_mono(9.5), MUTED);
    ip.text(
        pos2(right, y),
        Align2::RIGHT_TOP,
        format!("{} connected", state.monitors.len()),
        f_mono(9.5),
        MUTED,
    );
    y += 21.0;

    struct MonRow {
        id: String,
        name: String,
        res: String,
        primary: bool,
        live_title: Option<String>,
        live_id: Option<String>,
        art_seed: usize,
    }
    let rows: Vec<MonRow> = state
        .monitors
        .iter()
        .map(|m| {
            let live_id = state.live_on(&m.id).map(str::to_string);
            let live_title = live_id.as_deref().and_then(|id| state.wallpaper(id)).map(|w| w.title.clone());
            let art_seed = live_id.as_deref().and_then(|id| state.wallpaper(id)).map(|w| w.art_seed).unwrap_or(0);
            MonRow {
                id: m.id.clone(),
                name: m.name.clone(),
                res: format!("{}×{}", m.width, m.height),
                primary: m.is_primary,
                live_title,
                live_id,
                art_seed,
            }
        })
        .collect();

    let mon_h = 84.0;
    let mon_gap = 8.0;
    let thumb_w = if inner_w < 230.0 { 78.0 } else { 92.0 };
    // Room kept below the list for the assign button, pause summary and FPS.
    let mon_reserved = 160.0;
    for row in &rows {
        if y + mon_h > rect.bottom() - mon_reserved {
            break;
        }
        let r = Rect::from_min_size(pos2(x, y), vec2(inner_w, mon_h));
        let selected = state.selected_monitor.as_deref() == Some(row.id.as_str());
        let mr = ui
            .interact(r, Id::new(("insp-mon", &row.id)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let hovered = mr.hovered();
        let fill = if selected {
            Color32::from_rgb(27, 31, 40)
        } else if hovered {
            Color32::from_rgb(25, 28, 36)
        } else {
            Color32::from_rgb(17, 20, 26)
        };
        ip.rect_filled(r, 10.0, fill);
        ip.rect_stroke(
            r,
            10.0,
            Stroke::new(
                if selected { 1.5 } else { 1.0 },
                if selected { rgba(255, 107, 61, 190) } else { BORDER },
            ),
            StrokeKind::Inside,
        );
        let tr = Rect::from_min_size(pos2(r.left() + 10.0, r.top() + 12.0), vec2(thumb_w, thumb_w * 0.625));
        if let Some(id) = &row.live_id {
            widgets::plate(&ip, state, id, row.art_seed, tr);
        } else {
            widgets::empty_plate(&ip, tr);
        }
        let tx = tr.right() + 11.0;
        let text_right = r.right() - if selected { 26.0 } else { 8.0 };
        let avail = (text_right - tx).max(20.0);
        let name = fit_text(&ip, &row.name, f_semibold(13.5), avail);
        ip.text(pos2(tx, r.top() + 12.0), Align2::LEFT_TOP, name, f_semibold(13.5), TEXT);
        let res_line = if row.primary {
            format!("{} · Primary", row.res)
        } else {
            row.res.clone()
        };
        let res_line = fit_text(&ip, &res_line, f_body(11.3), avail);
        ip.text(pos2(tx, r.top() + 31.0), Align2::LEFT_TOP, res_line, f_body(11.3), TEXT_2);
        let dot = pos2(tx + 3.0, r.top() + 59.0);
        if let Some(title) = &row.live_title {
            ip.circle_filled(dot, 3.0, EMBER);
            let title = fit_text(&ip, title, f_medium(11.5), (avail - 11.0).max(20.0));
            ip.text(pos2(tx + 11.0, r.top() + 51.5), Align2::LEFT_TOP, title, f_medium(11.5), TEXT);
        } else {
            ip.circle_stroke(dot, 2.6, Stroke::new(1.2, MUTED));
            ip.text(pos2(tx + 11.0, r.top() + 51.5), Align2::LEFT_TOP, "Empty", f_body(11.5), MUTED);
        }
        if selected {
            let cc = pos2(r.right() - 16.0, r.top() + 16.0);
            ip.circle_filled(cc, 8.0, EMBER);
            widgets::icon_check(&ip, cc, EMBER_TEXT, 1.7);
        }
        if mr.clicked() {
            state.pending_actions.push(Action::SelectMonitor(row.id.clone()));
        }
        y += mon_h + mon_gap;
    }

    // Assign button for the selected wallpaper + monitor
    y += 3.0;
    let fps_line_y = rect.bottom() - 40.0;
    let sel_w = state.selected_wallpaper_item().map(|w| w.title.clone());
    let sel_id = state.selected_wallpaper.clone();
    let sel_m = state.selected_monitor_info().map(|m| m.name.clone());
    let live_here = match (sel_id.as_deref(), state.selected_monitor.as_deref()) {
        (Some(wid), Some(mid)) => state.live_on(mid) == Some(wid),
        _ => false,
    };
    let (mut label, kind) = match (&sel_w, &sel_m) {
        (Some(w), Some(m)) if live_here => (format!("Live on {m}"), BtnKind::Soft),
        (Some(w), Some(m)) => {
            let _ = w;
            (format!("Set {} on {m}", w), BtnKind::Primary)
        }
        _ => ("Select a wallpaper".to_string(), BtnKind::Disabled),
    };
    if widgets::text_width(&ip, &label, f_semibold(13.0)) > inner_w - 24.0 {
        if let Some(m) = &sel_m {
            label = format!("Set on {m}");
        }
    }
    let label = fit_text(&ip, &label, f_semibold(13.0), inner_w - 24.0);
    let assign_y = y.min(fps_line_y - 52.0).max(rect.top() + 40.0);
    let assign_rect = Rect::from_min_size(pos2(x, assign_y), vec2(inner_w, 40.0));
    let resp = widgets::button(ui, &ip, assign_rect, &label, kind, Id::new("insp-assign"));
    if resp.clicked() && kind == BtnKind::Primary {
        state.pending_actions.push(Action::AssignSelected);
    }
    y = assign_y + 40.0 + 13.0;

    // Pause rule summary anchored above the bottom FPS row.
    if y + 20.0 <= fps_line_y - 8.0 {
        ip.line_segment([pos2(x, y), pos2(right, y)], Stroke::new(1.0, BORDER));
        y += 13.0;
        ip.text(pos2(x, y), Align2::LEFT_TOP, "PAUSE RULES", f_mono(9.5), MUTED);
        y += 20.0;
        let rules = [
            ("Fullscreen apps", state.config.pause.on_fullscreen),
            ("Lock screen", state.config.pause.on_lock),
            ("On battery", state.config.pause.on_battery),
        ];
        for (label, on) in rules {
            if y + 20.0 > fps_line_y - 8.0 {
                break;
            }
            ip.text(
                pos2(x, y),
                Align2::LEFT_TOP,
                label,
                f_medium(12.2),
                if on { TEXT } else { MUTED },
            );
            ip.text(
                pos2(right, y + 1.0),
                Align2::RIGHT_TOP,
                if on { "ON" } else { "OFF" },
                f_mono(9.0),
                if on { rgba(87, 214, 138, 220) } else { MUTED },
            );
            y += 22.0;
        }
    }
    ip.line_segment([pos2(x, fps_line_y), pos2(right, fps_line_y)], Stroke::new(1.0, BORDER));
    ip.text(
        pos2(x, fps_line_y + 13.0),
        Align2::LEFT_TOP,
        "Frame rate cap",
        f_medium(12.0),
        TEXT_2,
    );
    ip.text(
        pos2(right, fps_line_y + 13.0),
        Align2::RIGHT_TOP,
        format!("{} FPS", state.config.effective_fps_cap()),
        f_mono(10.5),
        TEXT,
    );
}

// ---------------------------------------------------------------------------
// Scrollable pages
// ---------------------------------------------------------------------------

/// Paints a page whose natural height may exceed the window. The content is
/// drawn through a translated child layer (so painting and hit-testing share
/// one coordinate system), clipped to `viewport`, and the mouse wheel or the
/// slim scrollbar on the right edge scrolls it.
pub(crate) fn scroll_page(
    ui: &mut egui::Ui,
    p: &egui::Painter,
    screen: Rect,
    viewport: Rect,
    max_scroll: f32,
    state: &mut UiState,
    content: fn(&mut egui::Ui, &egui::Painter, Rect, &mut UiState),
) {
    if max_scroll > 0.0 {
        let delta = ui.input(|i| i.smooth_scroll_delta.y);
        let hover = ui.input(|i| i.pointer.hover_pos());
        if let Some(pos) = hover {
            if viewport.contains(pos) && delta != 0.0 {
                state.page_scroll = (state.page_scroll + delta).clamp(0.0, max_scroll);
            }
        }
    }
    state.page_scroll = state.page_scroll.clamp(0.0, max_scroll.max(0.0));
    let scroll = state.page_scroll;

    // `Order::Middle` puts the scrolled page above the central panel (so its
    // widgets are never treated as hidden behind the panel) and below the
    // foreground toast/modal layers.
    let layer = egui::LayerId::new(egui::Order::Middle, Id::new("rp-page-scroll"));
    let transform = if scroll > 0.0 {
        TSTransform::from_translation(vec2(0.0, -scroll))
    } else {
        TSTransform::IDENTITY
    };
    ui.ctx().set_transform_layer(layer, transform);

    // In page coordinates the visible window is shifted down by `scroll`.
    let local_clip = viewport.translate(vec2(0.0, scroll));
    let mut child = ui.new_child(egui::UiBuilder::new().layer_id(layer).max_rect(viewport));
    child.set_clip_rect(local_clip);
    let cp = child.painter().with_clip_rect(local_clip);
    content(&mut child, &cp, screen, state);

    if max_scroll > 0.0 {
        let track_h = (viewport.height() - 16.0).max(20.0);
        let track = Rect::from_min_max(
            pos2(screen.right() - 10.0, viewport.top() + 8.0),
            pos2(screen.right() - 5.0, viewport.top() + 8.0 + track_h),
        );
        let thumb_h = (track_h * (viewport.height() / (viewport.height() + max_scroll))).clamp(28.0, track_h);
        let t = (scroll / max_scroll).clamp(0.0, 1.0);
        let thumb = Rect::from_min_size(
            pos2(track.left(), track.top() + (track_h - thumb_h) * t),
            vec2(track.width(), thumb_h),
        );
        p.rect_filled(track, 2.5, rgba(255, 255, 255, 14));
        p.rect_filled(thumb, 2.5, rgba(255, 255, 255, 80));
        let hit = Rect::from_min_max(
            pos2(track.left() - 5.0, track.top()),
            pos2(track.right() + 5.0, track.bottom()),
        );
        let resp = ui
            .interact(hit, Id::new("page-scrollbar"), Sense::click_and_drag())
            .on_hover_cursor(CursorIcon::PointingHand);
        if (resp.dragged() || resp.clicked()) && track_h > thumb_h {
            if let Some(pos) = resp.interact_pointer_pos() {
                let t = ((pos.y - track.top() - thumb_h * 0.5) / (track_h - thumb_h)).clamp(0.0, 1.0);
                state.page_scroll = t * max_scroll;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Monitors
// ---------------------------------------------------------------------------

pub(crate) fn page_heading(p: &egui::Painter, x: f32, title: &str, subtitle: &str, max_w: f32) {
    p.text(pos2(x, 24.0), Align2::LEFT_TOP, title, f_display(29.0), TEXT);
    let subtitle = fit_text(p, subtitle, f_body(13.0), max_w.max(120.0));
    p.text(pos2(x, 64.0), Align2::LEFT_TOP, subtitle, f_body(13.0), TEXT_2);
}

fn monitors_page(ui: &mut egui::Ui, p: &egui::Painter, screen: Rect, state: &mut UiState) {
    let w = screen.width();
    let sb_w = sidebar_width(w);
    let content_x = sb_w + 28.0;
    let right = w - 28.0;
    // Status pill top-right
    let live_n = state.live_on_count();
    let pill_text = format!("{live_n} live on desktop");
    let pw = widgets::text_width(p, &pill_text, f_mono(10.0)) + 34.0;
    let pill = Rect::from_min_size(pos2(right - pw, 34.0), vec2(pw, 28.0));
    page_heading(
        p,
        content_x,
        "Monitors",
        &format!(
            "{} connected · {} · {} FPS cap",
            state.monitors.len(),
            state.assigned_summary(),
            state.config.effective_fps_cap()
        ),
        (pill.left() - 16.0 - content_x).max(160.0),
    );
    p.rect_filled(pill, 14.0, Color32::from_rgb(20, 23, 29));
    p.rect_stroke(pill, 14.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    p.circle_filled(pos2(pill.left() + 14.0, pill.center().y), 3.0, if live_n > 0 { GREEN } else { MUTED });
    p.text(pos2(pill.left() + 23.0, pill.center().y), Align2::LEFT_CENTER, pill_text, f_mono(10.0), TEXT_2);

    let viewport = Rect::from_min_max(pos2(sb_w, SCROLL_TOP), screen.max);
    let max_scroll = page_max_scroll(monitors_content_bottom(state.monitors.len()), screen.height());
    scroll_page(ui, p, screen, viewport, max_scroll, state, monitors_content);
}

fn monitors_content(ui: &mut egui::Ui, p: &egui::Painter, screen: Rect, state: &mut UiState) {
    let w = screen.width();
    let content_x = sidebar_width(w) + 28.0;
    let right = w - 28.0;

    let total_w = (right - content_x).max(200.0);
    let gap = 20.0;
    let left_w = ((total_w - gap) * 0.55).floor().max(120.0);
    let right_x = content_x + left_w + gap;
    let right_w = (right - right_x).max(120.0);

    // ---- Arrangement card ----
    let arr = Rect::from_min_size(pos2(content_x, 104.0), vec2(left_w, 356.0));
    p.rect_filled(arr, 16.0, CARD);
    p.rect_stroke(arr, 16.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    p.text(pos2(arr.left() + 18.0, arr.top() + 16.0), Align2::LEFT_TOP, "Virtual desktop", f_semibold(16.0), TEXT);
    let arr_sub = fit_text(p, "Click a display to target it, then assign a wallpaper from your library.", f_body(12.0), left_w - 36.0);
    p.text(pos2(arr.left() + 18.0, arr.top() + 40.0), Align2::LEFT_TOP, arr_sub, f_body(12.0), TEXT_2);
    let canvas = Rect::from_min_max(pos2(arr.left() + 18.0, arr.top() + 68.0), pos2(arr.right() - 18.0, arr.bottom() - 40.0));
    p.rect_filled(canvas, 12.0, Color32::from_rgb(10, 12, 16));
    p.rect_stroke(canvas, 12.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    // dot grid
    let mut gx = canvas.left() + 16.0;
    while gx < canvas.right() - 6.0 {
        let mut gy = canvas.top() + 16.0;
        while gy < canvas.bottom() - 6.0 {
            p.circle_filled(pos2(gx, gy), 0.9, rgba(255, 255, 255, 12));
            gy += 22.0;
        }
        gx += 22.0;
    }

    if state.monitors.is_empty() {
        p.text(canvas.center(), Align2::CENTER_CENTER, "No displays detected", f_medium(13.0), MUTED);
    } else {
        let min_x = state.monitors.iter().map(|m| m.x).min().unwrap_or(0);
        let min_y = state.monitors.iter().map(|m| m.y).min().unwrap_or(0);
        let max_x = state.monitors.iter().map(|m| m.x.saturating_add(m.width as i32)).max().unwrap_or(1);
        let max_y = state.monitors.iter().map(|m| m.y.saturating_add(m.height as i32)).max().unwrap_or(1);
        let bw = (max_x as i64 - min_x as i64).max(1) as f32;
        let bh = (max_y as i64 - min_y as i64).max(1) as f32;
        let scale = ((canvas.width() - 44.0) / bw).min((canvas.height() - 40.0) / bh).max(0.01);
        let ox = canvas.center().x - bw * scale * 0.5;
        let oy = canvas.center().y - bh * scale * 0.5;
        let monitors: Vec<_> = state.monitors.clone();
        for m in &monitors {
            let r = Rect::from_min_size(
                pos2(
                    ox + (m.x - min_x) as f32 * scale,
                    oy + (m.y - min_y) as f32 * scale,
                ),
                vec2(m.width as f32 * scale, m.height as f32 * scale),
            );
            let selected = state.selected_monitor.as_deref() == Some(m.id.as_str());
            let resp = ui
                .interact(r.expand(4.0), Id::new(("arr-mon", &m.id)), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(format!("{} · {}×{}", m.name, m.width, m.height));
            let hovered = resp.hovered();

            p.rect_filled(r.translate(vec2(0.0, 5.0)).expand(3.0), 12.0, rgba(0, 0, 0, 120));
            p.rect_filled(r, 9.0, Color32::from_rgb(6, 7, 10));
            p.rect_stroke(
                r,
                9.0,
                Stroke::new(
                    if selected { 2.0 } else { 1.2 },
                    if selected {
                        EMBER
                    } else if hovered {
                        Color32::from_rgb(132, 142, 160)
                    } else {
                        BORDER_STRONG
                    },
                ),
                StrokeKind::Inside,
            );
            let inner = r.shrink(3.0);
            if let Some(wid) = state.live_on(&m.id) {
                let seed = state.wallpaper(wid).map(|w| w.art_seed).unwrap_or(0);
                widgets::plate(p, state, wid, seed, inner);
                widgets::scrim(
                    p,
                    Rect::from_min_size(pos2(inner.left(), inner.bottom() - 34.0), vec2(inner.width(), 34.0)),
                    (6, 7, 10),
                    0,
                    170,
                    6,
                );
            } else {
                p.rect_filled(inner, 0.0, Color32::from_rgb(17, 20, 27));
                p.text(inner.center(), Align2::CENTER_CENTER, "Empty", f_medium(11.0), MUTED);
            }
            // Name chip
            let label = format!("{} · {}×{}", m.name, m.width, m.height);
            let font = f_mono(9.0);
            let lw = widgets::text_width(p, &label, font.clone()) + 18.0;
            let lr = Rect::from_min_size(
                pos2(inner.left() + 6.0, inner.bottom() - 26.0),
                vec2(lw.min((inner.width() - 12.0).max(24.0)), 20.0),
            );
            p.rect_filled(lr, 6.0, rgba(8, 9, 12, 215));
            let label = fit_text(p, &label, font.clone(), (lr.width() - 10.0).max(16.0));
            p.text(lr.center(), Align2::CENTER_CENTER, label, font, TEXT);
            if m.is_primary && inner.width() > 80.0 {
                let pr = Rect::from_min_size(pos2(inner.left() + 6.0, inner.top() + 6.0), vec2(54.0, 18.0));
                p.rect_filled(pr, 5.0, rgba(8, 9, 12, 205));
                p.text(pr.center(), Align2::CENTER_CENTER, "PRIMARY", f_mono(8.0), Color32::from_rgb(255, 214, 198));
            }
            if selected {
                let cc = pos2(inner.right() - 15.0, inner.top() + 15.0);
                p.circle_filled(cc, 9.0, EMBER);
                widgets::icon_check(p, cc, EMBER_TEXT, 1.8);
            }
            if resp.clicked() {
                state.pending_actions.push(Action::SelectMonitor(m.id.clone()));
            }
        }
    }
    let target = match state.selected_monitor_info() {
        Some(m) => format!("Target: {} · {}×{}", m.name, m.width, m.height),
        None => "Target: none".to_string(),
    };
    let right_note = "Arrangement is managed by Windows";
    let right_note_w = widgets::text_width(p, right_note, f_body(11.3));
    let target_max = if canvas.width() > right_note_w + 180.0 {
        canvas.width() - right_note_w - 12.0
    } else {
        canvas.width()
    };
    let target = fit_text(p, &target, f_medium(12.0), target_max);
    p.text(pos2(canvas.left(), canvas.bottom() + 12.0), Align2::LEFT_TOP, target, f_medium(12.0), TEXT_2);
    if canvas.width() > right_note_w + 180.0 {
        p.text(
            pos2(canvas.right(), canvas.bottom() + 12.5),
            Align2::RIGHT_TOP,
            right_note,
            f_body(11.3),
            MUTED,
        );
    }

    // ---- Pause rules card ----
    let rules_card = Rect::from_min_size(pos2(content_x, 480.0), vec2(left_w, 232.0));
    p.rect_filled(rules_card, 16.0, CARD);
    p.rect_stroke(rules_card, 16.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    p.text(pos2(rules_card.left() + 18.0, rules_card.top() + 16.0), Align2::LEFT_TOP, "Pause rules", f_semibold(16.0), TEXT);
    let rules_sub = fit_text(p, "Wallpapers rest automatically when you need the GPU.", f_body(12.0), left_w - 36.0);
    p.text(pos2(rules_card.left() + 18.0, rules_card.top() + 40.0), Align2::LEFT_TOP, rules_sub, f_body(12.0), TEXT_2);
    let rule_rows = [
        (
            "Pause for fullscreen apps",
            "A game, video or presentation covers the whole display.",
            state.config.pause.on_fullscreen,
            RuleKind::Fullscreen,
        ),
        (
            "Pause when the session is locked",
            "Your screen is locked or switched away.",
            state.config.pause.on_lock,
            RuleKind::Lock,
        ),
        (
            "Pause on battery power",
            "Save energy on laptops by stopping playback.",
            state.config.pause.on_battery,
            RuleKind::Battery,
        ),
    ];
    let mut ry = rules_card.top() + 72.0;
    for (label, desc, on, rule) in rule_rows {
        let max_w = left_w - 36.0 - 50.0;
        p.text(pos2(rules_card.left() + 18.0, ry), Align2::LEFT_TOP, fit_text(p, label, f_medium(13.2), max_w), f_medium(13.2), TEXT);
        p.text(pos2(rules_card.left() + 18.0, ry + 19.0), Align2::LEFT_TOP, fit_text(p, desc, f_body(11.4), max_w), f_body(11.4), TEXT_2);
        let tr = Rect::from_min_size(pos2(rules_card.right() - 18.0 - 36.0, ry + 5.0), vec2(36.0, 20.0));
        let resp = widgets::toggle(ui, p, tr, on, Id::new(("rule-mon", label)));
        if resp.clicked() {
            state.pending_actions.push(Action::ToggleRule(rule));
        }
        ry += 48.0;
    }

    // ---- Performance card ----
    let perf_card = Rect::from_min_size(pos2(content_x, 732.0), vec2(left_w, 140.0));
    p.rect_filled(perf_card, 16.0, CARD);
    p.rect_stroke(perf_card, 16.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    p.text(pos2(perf_card.left() + 18.0, perf_card.top() + 15.0), Align2::LEFT_TOP, "Performance", f_semibold(16.0), TEXT);
    let fps_effective = state.config.effective_fps_cap();
    let fps_shown = state.slider_drag_value.unwrap_or(fps_effective);
    p.text(pos2(perf_card.left() + 18.0, perf_card.top() + 49.0), Align2::LEFT_TOP, "Frame rate cap", f_medium(12.6), TEXT_2);
    let value_text = format!("{fps_shown} FPS");
    let vw = widgets::text_width(p, &value_text, f_mono(10.5)) + 22.0;
    let vrect = Rect::from_min_size(pos2(perf_card.right() - 18.0 - vw, perf_card.top() + 42.0), vec2(vw, 26.0));
    widgets::chip(p, vrect, &value_text, f_mono(10.5), rgba(255, 107, 61, 26), Color32::from_rgb(255, 214, 198), Some(rgba(255, 107, 61, 80)));
    let track = Rect::from_min_size(pos2(perf_card.left() + 18.0, perf_card.top() + 92.0), vec2((left_w - 36.0).max(80.0), 6.0));
    if let Some(new_fps) = fps_slider(ui, p, track, fps_effective, Id::new("fps-mon"), &mut state.slider_drag_value) {
        state.pending_actions.push(Action::SetFps(new_fps));
    }

    // ---- Right column: per-monitor assignment cards ----
    let selected_id = state.selected_wallpaper.clone();
    let mon_list = state.monitors.clone();
    let mut top = 104.0;
    let card_h = 172.0;
    for m in &mon_list {
        let card = Rect::from_min_size(pos2(right_x, top), vec2(right_w, card_h));
        p.rect_filled(card, 14.0, CARD);
        p.rect_stroke(card, 14.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
        let live_id = state.live_on(&m.id).map(str::to_string);
        let live_title = live_id.as_deref().and_then(|id| state.wallpaper(id)).map(|w| w.title.clone());
        let seed = live_id.as_deref().and_then(|id| state.wallpaper(id)).map(|w| w.art_seed).unwrap_or(0);
        let is_selected_mon = state.selected_monitor.as_deref() == Some(m.id.as_str());
        let pr = Rect::from_min_size(pos2(card.left() + 14.0, card.top() + 14.0), vec2(142.0, 88.75));
        if let Some(id) = &live_id {
            widgets::plate(p, state, id, seed, pr);
        } else {
            widgets::empty_plate(p, pr);
        }
        let tx = pr.right() + 14.0;
        let check_w = if is_selected_mon { 26.0 } else { 0.0 };
        let name_line_w = (card.right() - 12.0 - tx - check_w).max(30.0);
        let line_w = (card.right() - 12.0 - tx).max(30.0);
        let name_font = f_semibold(15.5);
        if m.is_primary {
            let chip_w = 58.0;
            let name = fit_text(p, &m.name, name_font.clone(), (name_line_w - chip_w - 8.0).max(30.0));
            let name_w = p.text(pos2(tx, card.top() + 14.0), Align2::LEFT_TOP, name, name_font.clone(), TEXT).width();
            let chip = Rect::from_min_size(pos2(tx + name_w + 8.0, card.top() + 16.0), vec2(chip_w, 18.0));
            widgets::chip(p, chip, "PRIMARY", f_mono(8.0), rgba(255, 255, 255, 8), TEXT_2, Some(rgba(255, 255, 255, 14)));
        } else {
            let name = fit_text(p, &m.name, name_font.clone(), name_line_w);
            p.text(pos2(tx, card.top() + 14.0), Align2::LEFT_TOP, name, name_font, TEXT);
        }
        if is_selected_mon {
            let cc = pos2(card.right() - 18.0, card.top() + 23.0);
            p.circle_filled(cc, 8.0, EMBER);
            widgets::icon_check(p, cc, EMBER_TEXT, 1.7);
        }
        let res_line = format!(
            "{}×{} · {}",
            m.width,
            m.height,
            if m.is_primary { "Primary display" } else { "Extended display" }
        );
        p.text(
            pos2(tx, card.top() + 37.0),
            Align2::LEFT_TOP,
            fit_text(p, &res_line, f_body(11.6), line_w),
            f_body(11.6),
            TEXT_2,
        );
        p.text(pos2(tx, card.top() + 64.0), Align2::LEFT_TOP, "NOW PLAYING", f_mono(8.5), MUTED);
        match &live_title {
            Some(title) => {
                p.text(pos2(tx, card.top() + 78.0), Align2::LEFT_TOP, fit_text(p, title, f_medium(12.8), line_w), f_medium(12.8), TEXT);
            }
            None => {
                p.text(pos2(tx, card.top() + 78.0), Align2::LEFT_TOP, "Nothing assigned", f_body(12.0), MUTED);
            }
        }
        // Buttons
        let already = selected_id.is_some() && live_id == selected_id;
        let (a_label, a_kind) = if selected_id.is_none() {
            ("Pick a wallpaper", BtnKind::Disabled)
        } else if already {
            ("Live here", BtnKind::Soft)
        } else if is_selected_mon {
            ("Assign selected", BtnKind::Primary)
        } else {
            ("Assign selected", BtnKind::Secondary)
        };
        let a_w = (card.right() - 12.0 - tx - 6.0 - 62.0).clamp(90.0, 132.0);
        let a_rect = Rect::from_min_size(pos2(tx, card.top() + 116.0), vec2(a_w, 32.0));
        let a_resp = widgets::button(ui, p, a_rect, a_label, a_kind, Id::new(("assign-mon", &m.id)));
        if a_resp.clicked() && !matches!(a_kind, BtnKind::Disabled | BtnKind::Soft) {
            if let Some(wid) = &selected_id {
                state.pending_actions.push(Action::Assign {
                    wallpaper: wid.clone(),
                    monitor: m.id.clone(),
                });
            }
        }
        let c_rect = Rect::from_min_size(pos2(a_rect.right() + 6.0, card.top() + 116.0), vec2(62.0, 32.0));
        let c_kind = if live_id.is_some() { BtnKind::Ghost } else { BtnKind::Disabled };
        let c_resp = widgets::button(ui, p, c_rect, "Clear", c_kind, Id::new(("clear-mon", &m.id)));
        if c_resp.clicked() && live_id.is_some() {
            state.pending_actions.push(Action::ClearMonitor(m.id.clone()));
        }
        let hint_x = a_rect.right() + 6.0 + 62.0 + 10.0;
        if hint_x + 40.0 < card.right() - 12.0 {
            p.text(
                pos2(hint_x, a_rect.center().y),
                Align2::LEFT_CENTER,
                if is_selected_mon { "Target" } else { "" },
                f_mono(8.5),
                if is_selected_mon { EMBER } else { MUTED },
            );
        }
        top += card_h + 12.0;
    }

    let cards_bottom = if mon_list.is_empty() { 88.0 } else { top - 12.0 };
    let sel_y = cards_bottom + 20.0;

    // Selected wallpaper card
    let sel_card = Rect::from_min_size(pos2(right_x, sel_y), vec2(right_w, 176.0));
    p.rect_filled(sel_card, 14.0, CARD);
    p.rect_stroke(sel_card, 14.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    p.text(pos2(sel_card.left() + 16.0, sel_card.top() + 14.0), Align2::LEFT_TOP, "SELECTED WALLPAPER", f_mono(9.0), MUTED);
    let sel_item = state.selected_wallpaper_item().cloned();
    if let Some(item) = &sel_item {
        let pr = Rect::from_min_size(pos2(sel_card.left() + 16.0, sel_card.top() + 40.0), vec2(176.0, 110.0));
        widgets::plate(p, state, &item.id, item.art_seed, pr);
        let tx = pr.right() + 14.0;
        let avail = (sel_card.right() - 14.0 - tx).max(40.0);
        p.text(pos2(tx, sel_card.top() + 38.0), Align2::LEFT_TOP, fit_text(p, &item.title, f_semibold(17.0), avail), f_semibold(17.0), TEXT);
        let meta = format!("{} · {}", item.author, item.meta);
        p.text(pos2(tx, sel_card.top() + 62.0), Align2::LEFT_TOP, fit_text(p, &meta, f_body(11.6), avail), f_body(11.6), TEXT_2);
        let galley = fit_lines(p, &item.description, f_body(11.5), TEXT_2, avail, 32.0);
        p.galley(pos2(tx, sel_card.top() + 82.0), galley, TEXT_2);
        let b = Rect::from_min_size(pos2(tx, sel_card.top() + 126.0), vec2(130.0, 32.0));
        if widgets::button(ui, p, b, "Open in Library", BtnKind::Secondary, Id::new("sel-open-lib")).clicked() {
            state.pending_actions.push(Action::SelectWallpaper(item.id.clone()));
            state.pending_actions.push(Action::Navigate(Page::Library));
        }
    } else {
        p.text(pos2(sel_card.left() + 16.0, sel_card.top() + 48.0), Align2::LEFT_TOP, "No wallpaper selected", f_medium(14.0), TEXT_2);
        p.text(
            pos2(sel_card.left() + 16.0, sel_card.top() + 72.0),
            Align2::LEFT_TOP,
            fit_text(p, "Open the Library and click any wallpaper card to pick it.", f_body(12.0), right_w - 32.0),
            f_body(12.0),
            TEXT_2,
        );
        let b = Rect::from_min_size(pos2(sel_card.left() + 16.0, sel_card.top() + 106.0), vec2(132.0, 34.0));
        if widgets::button(ui, p, b, "Open Library", BtnKind::Secondary, Id::new("goto-lib")).clicked() {
            state.pending_actions.push(Action::Navigate(Page::Library));
        }
    }

    // Good to know card
    let tips_y = sel_y + 176.0 + 16.0;
    let tips = Rect::from_min_size(pos2(right_x, tips_y), vec2(right_w, 200.0));
    p.rect_filled(tips, 14.0, CARD);
    p.rect_stroke(tips, 14.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    p.text(pos2(tips.left() + 16.0, tips.top() + 14.0), Align2::LEFT_TOP, "Good to know", f_semibold(15.5), TEXT);
    let tip_rows = [
        ("One wallpaper per display", "Each monitor keeps its own assignment and FPS-aware engine."),
        ("Wildcard fallback", "Assign to every unassigned screen with one entry in config.json."),
        ("Host applies changes fast", "When the host is running, changes land within half a second."),
    ];
    let mut ty = tips.top() + 48.0;
    for (head, desc) in tip_rows {
        p.circle_filled(pos2(tips.left() + 21.0, ty + 8.0), 3.0, EMBER);
        p.text(pos2(tips.left() + 32.0, ty), Align2::LEFT_TOP, fit_text(p, head, f_medium(12.6), right_w - 48.0), f_medium(12.6), TEXT);
        p.text(pos2(tips.left() + 32.0, ty + 18.0), Align2::LEFT_TOP, fit_text(p, desc, f_body(11.3), right_w - 48.0), f_body(11.3), TEXT_2);
        ty += 47.0;
    }
}

// ---------------------------------------------------------------------------
// FPS slider
// ---------------------------------------------------------------------------

/// Draws the FPS slider (10..=120, the documented UI range). While the user
/// drags, the preview value is stored in `drag_value`; the returned value is
/// the one to commit once the click/drag finishes, so the config is written
/// only once per interaction.
fn fps_slider(
    ui: &mut egui::Ui,
    p: &egui::Painter,
    track: Rect,
    current: u32,
    id: Id,
    drag_value: &mut Option<u32>,
) -> Option<u32> {
    let hit = Rect::from_min_max(
        pos2(track.left() - 10.0, track.top() - 14.0),
        pos2(track.right() + 10.0, track.bottom() + 14.0),
    );
    let resp = ui.interact(hit, id, Sense::click_and_drag());
    let current = current.clamp(UI_MIN_FPS, UI_MAX_FPS);
    let mut shown = drag_value.unwrap_or(current).clamp(UI_MIN_FPS, UI_MAX_FPS);
    let mut commit = None;
    if resp.clicked() || resp.dragged() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let t = ((pos.x - track.left()) / track.width().max(1.0)).clamp(0.0, 1.0);
            shown = fps_from_fraction(t);
            if resp.dragged() {
                *drag_value = Some(shown);
            } else if shown != current || drag_value.is_some() {
                commit = Some(shown);
                *drag_value = None;
            }
        }
    }
    if resp.drag_stopped() {
        if let Some(v) = drag_value.take() {
            if v != current {
                commit = Some(v);
            }
        }
    }
    let t = fps_fraction(shown);
    let hovered = resp.hovered() || resp.dragged();
    p.rect_filled(track, track.height() * 0.5, Color32::from_rgb(40, 46, 58));
    let fill_w = (track.width() * t).max(track.height());
    let fill = Rect::from_min_size(track.min, vec2(fill_w, track.height()));
    p.rect_filled(fill, track.height() * 0.5, EMBER);
    let kx = track.left() + track.width() * t;
    let ky = track.center().y;
    if hovered {
        p.circle_filled(pos2(kx, ky), 11.0, rgba(255, 107, 61, 48));
    }
    p.circle_filled(pos2(kx, ky), 7.5, Color32::from_rgb(255, 247, 240));
    p.circle_stroke(pos2(kx, ky), 7.5, Stroke::new(2.0, EMBER));
    // Tick labels (10 at the left, 60 at its real position, 120 at the right).
    let label_y = track.bottom() + 14.0;
    p.text(pos2(track.left(), label_y), Align2::LEFT_CENTER, UI_MIN_FPS.to_string(), f_mono(9.0), MUTED);
    let mid_x = track.left() + track.width() * fps_fraction(60);
    p.text(pos2(mid_x, label_y), Align2::CENTER_CENTER, "60", f_mono(9.0), MUTED);
    p.text(pos2(track.right(), label_y), Align2::RIGHT_CENTER, UI_MAX_FPS.to_string(), f_mono(9.0), MUTED);
    resp.on_hover_cursor(CursorIcon::PointingHand);
    commit
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

fn settings_page(ui: &mut egui::Ui, p: &egui::Painter, screen: Rect, state: &mut UiState) {
    let w = screen.width();
    let sb_w = sidebar_width(w);
    let content_x = sb_w + 28.0;
    let right = w - 28.0;
    page_heading(
        p,
        content_x,
        "Settings",
        "Playback, library and app preferences",
        right - content_x,
    );
    let viewport = Rect::from_min_max(pos2(sb_w, SCROLL_TOP), screen.max);
    let max_scroll = page_max_scroll(SETTINGS_CONTENT_BOTTOM, screen.height());
    scroll_page(ui, p, screen, viewport, max_scroll, state, settings_content);
}

fn settings_content(ui: &mut egui::Ui, p: &egui::Painter, screen: Rect, state: &mut UiState) {
    let w = screen.width();
    let content_x = sidebar_width(w) + 28.0;
    let right = w - 28.0;
    let total_w = (right - content_x).max(200.0);
    let gap = 20.0;
    let left_w = ((total_w - gap) * 0.55).floor().max(120.0);
    let right_x = content_x + left_w + gap;
    let right_w = (right - right_x).max(120.0);

    // ---- Playback card ----
    let play = Rect::from_min_size(pos2(content_x, 104.0), vec2(left_w, 452.0));
    p.rect_filled(play, 16.0, CARD);
    p.rect_stroke(play, 16.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    p.text(pos2(play.left() + 18.0, play.top() + 16.0), Align2::LEFT_TOP, "Playback", f_semibold(16.0), TEXT);
    p.text(
        pos2(play.left() + 18.0, play.top() + 40.0),
        Align2::LEFT_TOP,
        fit_text(p, "How wallpapers behave while you work and play.", f_body(12.0), left_w - 36.0),
        f_body(12.0),
        TEXT_2,
    );
    p.text(pos2(play.left() + 18.0, play.top() + 72.0), Align2::LEFT_TOP, "FRAME RATE CAP", f_mono(9.0), MUTED);
    let fps_effective = state.config.effective_fps_cap();
    let fps_shown = state.slider_drag_value.unwrap_or(fps_effective);
    p.text(pos2(play.left() + 18.0, play.top() + 95.0), Align2::LEFT_TOP, "Target frame rate", f_medium(13.2), TEXT);
    let value_text = format!("{fps_shown} FPS");
    let vw = widgets::text_width(p, &value_text, f_mono(10.5)) + 22.0;
    let vrect = Rect::from_min_size(pos2(play.right() - 18.0 - vw, play.top() + 90.0), vec2(vw, 26.0));
    widgets::chip(p, vrect, &value_text, f_mono(10.5), rgba(255, 107, 61, 26), Color32::from_rgb(255, 214, 198), Some(rgba(255, 107, 61, 80)));
    let track = Rect::from_min_size(pos2(play.left() + 18.0, play.top() + 130.0), vec2((left_w - 36.0).max(80.0), 6.0));
    if let Some(new_fps) = fps_slider(ui, p, track, fps_effective, Id::new("fps-settings"), &mut state.slider_drag_value) {
        state.pending_actions.push(Action::SetFps(new_fps));
    }
    p.line_segment([pos2(play.left() + 18.0, play.top() + 176.0), pos2(play.right() - 18.0, play.top() + 176.0)], Stroke::new(1.0, BORDER));
    p.text(pos2(play.left() + 18.0, play.top() + 190.0), Align2::LEFT_TOP, "PAUSE RULES", f_mono(9.0), MUTED);
    let rule_rows = [
        (
            "Pause for fullscreen apps",
            "A game, video or presentation covers the whole display.",
            state.config.pause.on_fullscreen,
            RuleKind::Fullscreen,
        ),
        (
            "Pause when the session is locked",
            "Your screen is locked or switched away.",
            state.config.pause.on_lock,
            RuleKind::Lock,
        ),
        (
            "Pause on battery power",
            "Save energy on laptops by stopping playback.",
            state.config.pause.on_battery,
            RuleKind::Battery,
        ),
    ];
    let mut ry = play.top() + 216.0;
    for (label, desc, on, rule) in rule_rows {
        let max_w = left_w - 36.0 - 50.0;
        p.text(pos2(play.left() + 18.0, ry), Align2::LEFT_TOP, fit_text(p, label, f_medium(13.2), max_w), f_medium(13.2), TEXT);
        p.text(pos2(play.left() + 18.0, ry + 19.0), Align2::LEFT_TOP, fit_text(p, desc, f_body(11.5), max_w), f_body(11.5), TEXT_2);
        let tr = Rect::from_min_size(pos2(play.right() - 18.0 - 36.0, ry + 5.0), vec2(36.0, 20.0));
        let resp = widgets::toggle(ui, p, tr, on, Id::new(("rule-set", label)));
        if resp.clicked() {
            state.pending_actions.push(Action::ToggleRule(rule));
        }
        ry += 50.0;
    }
    p.line_segment([pos2(play.left() + 18.0, play.top() + 372.0), pos2(play.right() - 18.0, play.top() + 372.0)], Stroke::new(1.0, BORDER));
    let paused = state.config.manual_pause;
    p.text(pos2(play.left() + 18.0, play.top() + 388.0), Align2::LEFT_TOP, "Pause everything now", f_medium(13.2), TEXT);
    p.text(
        pos2(play.left() + 18.0, play.top() + 407.0),
        Align2::LEFT_TOP,
        fit_text(p, "Freeze live wallpapers until you turn this off.", f_body(11.5), left_w - 36.0 - 50.0),
        f_body(11.5),
        TEXT_2,
    );
    let tr = Rect::from_min_size(pos2(play.right() - 18.0 - 36.0, play.top() + 393.0), vec2(36.0, 20.0));
    if widgets::toggle(ui, p, tr, paused, Id::new("pause-settings")).clicked() {
        state.pending_actions.push(Action::TogglePause);
    }

    // ---- Library card ----
    let lib = Rect::from_min_size(pos2(content_x, 576.0), vec2(left_w, 296.0));
    p.rect_filled(lib, 16.0, CARD);
    p.rect_stroke(lib, 16.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    p.text(pos2(lib.left() + 18.0, lib.top() + 16.0), Align2::LEFT_TOP, "Wallpaper library", f_semibold(16.0), TEXT);
    p.text(
        pos2(lib.left() + 18.0, lib.top() + 40.0),
        Align2::LEFT_TOP,
        fit_text(p, "A local folder of wallpaper packages. Nothing is uploaded.", f_body(12.0), left_w - 36.0),
        f_body(12.0),
        TEXT_2,
    );
    let path_rect = Rect::from_min_size(pos2(lib.left() + 18.0, lib.top() + 70.0), vec2((left_w - 36.0).max(80.0), 40.0));
    p.rect_filled(path_rect, 9.0, INPUT);
    p.rect_stroke(path_rect, 9.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    widgets::icon_folder(p, pos2(path_rect.left() + 20.0, path_rect.center().y), MUTED);
    let path_text = if state.live {
        state
            .config_path
            .as_ref()
            .and_then(|p| p.parent())
            .map(|p| p.join("library").display().to_string())
            .unwrap_or_else(|| "%APPDATA%\\RustPaper\\library".into())
    } else {
        "%APPDATA%\\RustPaper\\library".to_string()
    };
    let path_fit = fit_text(p, &path_text, f_mono(10.5), path_rect.width() - 56.0);
    p.text(
        pos2(path_rect.left() + 36.0, path_rect.center().y),
        Align2::LEFT_CENTER,
        path_fit,
        f_mono(10.5),
        TEXT_2,
    );
    p.text(
        pos2(lib.left() + 18.0, lib.top() + 124.0),
        Align2::LEFT_TOP,
        format!(
            "{} wallpapers scanned · {} display(s) assigned",
            state.wallpapers.len(),
            state.live_on_count()
        ),
        f_body(12.2),
        TEXT_2,
    );
    let b1 = Rect::from_min_size(pos2(lib.left() + 18.0, lib.top() + 152.0), vec2(150.0, 36.0));
    if widgets::button(ui, p, b1, "Import wallpaper", BtnKind::Primary, Id::new("settings-import")).clicked() {
        state.pending_actions.push(Action::OpenImport);
    }
    let b2 = Rect::from_min_size(pos2(b1.right() + 8.0, lib.top() + 152.0), vec2(126.0, 36.0));
    if widgets::button(ui, p, b2, "Rescan folder", BtnKind::Secondary, Id::new("settings-rescan")).clicked() {
        state.pending_actions.push(Action::Rescan);
    }
    let note = "Folders need a project.json. You can also import a single video or image file. Extra scan folders live in config.json under library_folders, or import from the CLI with rustpaper import.";
    let galley = fit_lines(p, note, f_body(11.5), MUTED, left_w - 36.0, 46.0);
    p.galley(pos2(lib.left() + 18.0, lib.top() + 204.0), galley, MUTED);
    p.text(
        pos2(lib.left() + 18.0, lib.bottom() - 28.0),
        Align2::LEFT_TOP,
        fit_text(p, "Set RUSTPAPER_HOME to relocate the whole data folder.", f_mono(9.0), left_w - 36.0),
        f_mono(9.0),
        MUTED,
    );

    // ---- About card ----
    let about = Rect::from_min_size(pos2(right_x, 104.0), vec2(right_w, 348.0));
    p.rect_filled(about, 16.0, CARD);
    p.rect_stroke(about, 16.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    widgets::logo(p, Rect::from_min_size(pos2(about.left() + 18.0, about.top() + 18.0), vec2(44.0, 44.0)));
    widgets::brand_wordmark(p, about.left() + 74.0, about.top() + 20.0, 22.0);
    p.text(
        pos2(about.left() + 74.0, about.top() + 48.0),
        Align2::LEFT_TOP,
        "Open source · MIT License",
        f_body(11.6),
        TEXT_2,
    );
    let ver = format!("v{}", crate::VERSION);
    let vw = widgets::text_width(p, &ver, f_mono(10.0)) + 20.0;
    let vr = Rect::from_min_size(pos2(about.right() - 18.0 - vw, about.top() + 20.0), vec2(vw, 24.0));
    widgets::chip(p, vr, &ver, f_mono(10.0), rgba(255, 255, 255, 8), TEXT_2, Some(BORDER));
    let blurb = "RustPaper is a free live wallpaper host for Windows 10/11, built in Rust. Video, web and scene wallpapers run on a WorkerW layer behind your desktop icons, with one engine per monitor.";
    let galley = fit_lines(p, blurb, f_body(12.3), TEXT_2, right_w - 36.0, 70.0);
    p.galley(pos2(about.left() + 18.0, about.top() + 82.0), galley, TEXT_2);
    let facts = [
        ("Engines", "Video · Web · Scene · Image · App"),
        ("Account", "Not required"),
        ("Telemetry", "None"),
        ("Application wallpapers", "Live window capture"),
    ];
    let mut fy = about.top() + 164.0;
    for (i, (k, v)) in facts.iter().enumerate() {
        if i > 0 {
            p.line_segment([pos2(about.left() + 18.0, fy - 8.0), pos2(about.right() - 18.0, fy - 8.0)], Stroke::new(1.0, rgba(255, 255, 255, 7)));
        }
        p.text(pos2(about.left() + 18.0, fy), Align2::LEFT_TOP, fit_text(p, k, f_medium(12.3), (right_w - 36.0) * 0.45), f_medium(12.3), TEXT_2);
        p.text(pos2(about.right() - 18.0, fy), Align2::RIGHT_TOP, fit_text(p, v, f_medium(12.3), (right_w - 36.0) * 0.55), f_medium(12.3), TEXT);
        fy += 42.0;
    }

    // ---- Community card ----
    let community = Rect::from_min_size(pos2(right_x, 472.0), vec2(right_w, 190.0));
    p.rect_filled(community, 16.0, CARD);
    p.rect_stroke(community, 16.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    p.text(pos2(community.left() + 18.0, community.top() + 16.0), Align2::LEFT_TOP, fit_text(p, "Found a bug or want to contribute?", f_semibold(15.5), right_w - 36.0), f_semibold(15.5), TEXT);
    let note = "Issues and pull requests are welcome on GitHub. RustPaper is built in public under the MIT License.";
    let galley = fit_lines(p, note, f_body(12.0), TEXT_2, right_w - 36.0, 48.0);
    p.galley(pos2(community.left() + 18.0, community.top() + 46.0), galley, TEXT_2);
    let url = "github.com/singhameek/RustPaper";
    let uw = widgets::text_width(p, url, f_mono(10.8)) + 28.0;
    let ur = Rect::from_min_size(pos2(community.left() + 18.0, community.top() + 104.0), vec2(uw.min(right_w - 36.0), 32.0));
    widgets::chip(p, ur, url, f_mono(10.8), rgba(255, 107, 61, 20), Color32::from_rgb(255, 214, 198), Some(rgba(255, 107, 61, 72)));
    p.text(
        pos2(community.left() + 18.0, community.top() + 152.0),
        Align2::LEFT_TOP,
        fit_text(p, "Built with Rust, egui, wgpu, Media Foundation and a built-in web engine.", f_body(11.3), right_w - 36.0),
        f_body(11.3),
        MUTED,
    );

    // ---- Shortcuts card ----
    let keys = Rect::from_min_size(pos2(right_x, 682.0), vec2(right_w, 190.0));
    p.rect_filled(keys, 16.0, CARD);
    p.rect_stroke(keys, 16.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    p.text(pos2(keys.left() + 18.0, keys.top() + 14.0), Align2::LEFT_TOP, "Keyboard shortcuts", f_semibold(15.5), TEXT);
    let shortcuts = [
        ("Ctrl + F", "Search wallpapers"),
        ("Ctrl + I", "Import a wallpaper"),
        ("1 / 2 / 3", "Library · Monitors · Settings"),
        ("Space", "Pause or resume wallpapers"),
    ];
    let mut sy = keys.top() + 48.0;
    for (combo, action) in shortcuts {
        let cw = widgets::text_width(p, combo, f_mono(9.8)) + 18.0;
        let kr = Rect::from_min_size(pos2(keys.left() + 18.0, sy), vec2(cw.max(74.0), 22.0));
        widgets::chip(p, kr, combo, f_mono(9.8), INPUT, TEXT, Some(BORDER));
        p.text(
            pos2(kr.right() + 12.0, sy + 11.0),
            Align2::LEFT_CENTER,
            fit_text(p, action, f_body(12.0), (keys.right() - 16.0 - kr.right() - 12.0).max(40.0)),
            f_body(12.0),
            TEXT_2,
        );
        sy += 31.0;
    }

    // ---- Desktop & profiles card ----
    let desktop = Rect::from_min_size(pos2(content_x, 892.0), vec2(left_w, 520.0));
    p.rect_filled(desktop, 16.0, CARD);
    p.rect_stroke(desktop, 16.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    p.text(pos2(desktop.left() + 18.0, desktop.top() + 16.0), Align2::LEFT_TOP, "Desktop & profiles", f_semibold(16.0), TEXT);
    p.text(
        pos2(desktop.left() + 18.0, desktop.top() + 40.0),
        Align2::LEFT_TOP,
        fit_text(p, "Tray icon, autostart, global hotkeys and portable settings.", f_body(12.0), left_w - 36.0),
        f_body(12.0),
        TEXT_2,
    );
    let desktop_rows = [
        ("Tray icon", "Show an icon in the notification area with Open, Pause and Quit.", state.config.desktop.tray, DesktopToggle::Tray),
        ("Close to tray", "Closing the window keeps the host running in the tray.", state.config.desktop.close_to_tray, DesktopToggle::CloseToTray),
        ("Start with Windows", "Add RustPaper to your user Run key.", state.config.desktop.autostart, DesktopToggle::Autostart),
        ("Global hotkeys", "Pause, next wallpaper and quit from anywhere.", state.config.desktop.hotkeys, DesktopToggle::Hotkeys),
    ];
    let mut dy = desktop.top() + 72.0;
    for (label, desc, on, toggle) in desktop_rows {
        let max_w = left_w - 36.0 - 50.0;
        p.text(pos2(desktop.left() + 18.0, dy), Align2::LEFT_TOP, fit_text(p, label, f_medium(13.2), max_w), f_medium(13.2), TEXT);
        p.text(pos2(desktop.left() + 18.0, dy + 19.0), Align2::LEFT_TOP, fit_text(p, desc, f_body(11.5), max_w), f_body(11.5), TEXT_2);
        let tr = Rect::from_min_size(pos2(desktop.right() - 18.0 - 36.0, dy + 5.0), vec2(36.0, 20.0));
        if widgets::toggle(ui, p, tr, on, Id::new(("desktop-toggle", label))).clicked() {
            state.pending_actions.push(Action::SetDesktopToggle(toggle));
        }
        dy += 49.0;
    }
    p.line_segment([pos2(desktop.left() + 18.0, desktop.top() + 270.0), pos2(desktop.right() - 18.0, desktop.top() + 270.0)], Stroke::new(1.0, BORDER));

    // Profiles (saved assignment presets)
    p.text(pos2(desktop.left() + 18.0, desktop.top() + 284.0), Align2::LEFT_TOP, "PROFILES", f_mono(9.0), MUTED);
    let prof_w = (left_w - 36.0 - 104.0).max(60.0);
    let prof_rect = Rect::from_min_size(pos2(desktop.left() + 18.0, desktop.top() + 306.0), vec2(prof_w, 34.0));
    p.rect_filled(prof_rect, 9.0, INPUT);
    p.rect_stroke(prof_rect, 9.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    ui.put(
        Rect::from_min_max(pos2(prof_rect.left() + 12.0, prof_rect.top() + 4.0), pos2(prof_rect.right() - 8.0, prof_rect.bottom() - 4.0)),
        egui::TextEdit::singleline(&mut state.new_preset_name)
            .id(Id::new("profile-name"))
            .frame(false)
            .font(f_body(12.5))
            .text_color(TEXT)
            .hint_text(egui::RichText::new("Work, Gaming, Night...").color(MUTED).font(f_body(12.5)))
            .margin(egui::Margin::ZERO)
            .vertical_align(egui::Align::Center)
            .desired_width(f32::INFINITY),
    );
    let prof_btn = Rect::from_min_size(pos2(prof_rect.right() + 8.0, desktop.top() + 306.0), vec2(96.0, 34.0));
    if widgets::button(ui, p, prof_btn, "Save profile", BtnKind::Soft, Id::new("profile-save")).clicked() {
        state.pending_actions.push(Action::SavePreset(state.new_preset_name.clone()));
    }
    let preset_names: Vec<String> = state.config.presets.keys().take(2).cloned().collect();
    if preset_names.is_empty() {
        p.text(
            pos2(desktop.left() + 18.0, desktop.top() + 352.0),
            Align2::LEFT_TOP,
            "No profiles yet. A profile saves the current monitor assignments.",
            f_body(11.5),
            MUTED,
        );
    }
    let mut py = desktop.top() + 352.0;
    for name in &preset_names {
        p.text(
            pos2(desktop.left() + 18.0, py + 12.0),
            Align2::LEFT_CENTER,
            fit_text(p, name, f_medium(12.5), (left_w - 36.0 - 140.0).max(40.0)),
            f_medium(12.5),
            TEXT,
        );
        let apply_rect = Rect::from_min_size(pos2(desktop.right() - 18.0 - 124.0, py), vec2(68.0, 26.0));
        if widgets::button(ui, p, apply_rect, "Apply", BtnKind::Secondary, Id::new(("profile-apply", name))).clicked() {
            state.pending_actions.push(Action::ApplyPreset(name.clone()));
        }
        let del_rect = Rect::from_min_size(pos2(desktop.right() - 18.0 - 48.0, py), vec2(48.0, 26.0));
        if widgets::button(ui, p, del_rect, "Del", BtnKind::Ghost, Id::new(("profile-del", name))).clicked() {
            state.pending_actions.push(Action::DeletePreset(name.clone()));
        }
        py += 34.0;
    }
    p.line_segment([pos2(desktop.left() + 18.0, desktop.top() + 426.0), pos2(desktop.right() - 18.0, desktop.top() + 426.0)], Stroke::new(1.0, BORDER));

    // Portable settings export / import
    p.text(pos2(desktop.left() + 18.0, desktop.top() + 440.0), Align2::LEFT_TOP, "SETTINGS FILE", f_mono(9.0), MUTED);
    let io_w = (left_w - 36.0 - 8.0 - 136.0).max(60.0);
    let io_rect = Rect::from_min_size(pos2(desktop.left() + 18.0, desktop.top() + 464.0), vec2(io_w, 34.0));
    p.rect_filled(io_rect, 9.0, INPUT);
    p.rect_stroke(io_rect, 9.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    ui.put(
        Rect::from_min_max(pos2(io_rect.left() + 12.0, io_rect.top() + 4.0), pos2(io_rect.right() - 8.0, io_rect.bottom() - 4.0)),
        egui::TextEdit::singleline(&mut state.settings_io_path)
            .id(Id::new("settings-io-path"))
            .frame(false)
            .font(f_mono(10.5))
            .text_color(TEXT)
            .margin(egui::Margin::ZERO)
            .vertical_align(egui::Align::Center)
            .desired_width(f32::INFINITY),
    );
    let exp_rect = Rect::from_min_size(pos2(io_rect.right() + 8.0, desktop.top() + 464.0), vec2(64.0, 34.0));
    if widgets::button(ui, p, exp_rect, "Export", BtnKind::Secondary, Id::new("settings-export")).clicked() {
        state.pending_actions.push(Action::ExportSettings(state.settings_io_path.clone()));
    }
    let imp_rect = Rect::from_min_size(pos2(exp_rect.right() + 6.0, desktop.top() + 464.0), vec2(64.0, 34.0));
    if widgets::button(ui, p, imp_rect, "Import", BtnKind::Secondary, Id::new("settings-import-file")).clicked() {
        state.pending_actions.push(Action::ImportSettings(state.settings_io_path.clone()));
    }
}

// ---------------------------------------------------------------------------
// Text fitting
// ---------------------------------------------------------------------------

/// Shortens `text` with a trailing ellipsis until it fits `max_w` points.
pub(crate) fn fit_text(p: &egui::Painter, text: &str, font: egui::FontId, max_w: f32) -> String {
    if widgets::text_width(p, text, font.clone()) <= max_w {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut cut = chars.len();
    while cut > 4 {
        let candidate: String = chars[..cut].iter().collect::<String>() + "…";
        if widgets::text_width(p, &candidate, font.clone()) <= max_w {
            return candidate;
        }
        cut -= 1;
    }
    "…".to_string()
}

/// Lays out `text` wrapped to `max_w`; if the result is taller than `max_h`
/// points it is shortened with an ellipsis so it never spills out of its card.
pub(crate) fn fit_lines(
    p: &egui::Painter,
    text: &str,
    font: egui::FontId,
    color: Color32,
    max_w: f32,
    max_h: f32,
) -> Arc<egui::Galley> {
    let max_w = max_w.max(20.0);
    let full = p.layout(text.to_string(), font.clone(), color, max_w);
    if full.size().y <= max_h + 0.5 {
        return full;
    }
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    let mut best: Option<Arc<egui::Galley>> = None;
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let mut candidate: String = chars[..mid].iter().collect();
        let trimmed = candidate.trim_end().len();
        candidate.truncate(trimmed);
        candidate.push('…');
        let galley = p.layout(candidate, font.clone(), color, max_w);
        if galley.size().y <= max_h + 0.5 {
            best = Some(galley);
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    best.unwrap_or_else(|| p.layout("…".to_string(), font, color, max_w))
}

// ---------------------------------------------------------------------------
// Import modal and toast
// ---------------------------------------------------------------------------

fn import_modal(ctx: &egui::Context, state: &mut UiState) {
    let screen = ctx.input(|i| i.screen_rect());
    let w = 560.0f32.min((screen.width() - 32.0).max(280.0));
    let h = 300.0f32.min((screen.height() - 32.0).max(200.0));
    let card = Rect::from_center_size(screen.center(), vec2(w, h));
    egui::Area::new(Id::new("import-modal"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            ui.set_min_size(screen.size());
            let p = ui.painter().clone();
            // Full-screen click blocker and dimmer. Widgets inside the card
            // are added later, so they take priority over this background.
            let block = ui.interact(screen, Id::new("modal-block"), Sense::click());
            p.rect_filled(screen, 0.0, rgba(4, 5, 8, 196));

            p.rect_filled(card.translate(vec2(0.0, 10.0)), 20.0, rgba(0, 0, 0, 120));
            p.rect_filled(card, 18.0, Color32::from_rgb(20, 23, 29));
            p.rect_stroke(card, 18.0, Stroke::new(1.0, BORDER_STRONG), StrokeKind::Inside);

            let x = card.left() + 26.0;
            let right = card.right() - 26.0;
            let mut y = card.top() + 24.0;
            p.text(pos2(x, y), Align2::LEFT_TOP, "Import a wallpaper", f_display(22.0), TEXT);
            // close X
            let close_rect = Rect::from_center_size(pos2(right - 8.0, y + 14.0), vec2(28.0, 28.0));
            let close_resp = ui
                .interact(close_rect, Id::new("modal-x"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            if close_resp.hovered() {
                p.circle_filled(close_rect.center(), 14.0, rgba(255, 255, 255, 12));
            }
            let cc = close_rect.center();
            let xs = 5.0;
            p.line_segment([pos2(cc.x - xs, cc.y - xs), pos2(cc.x + xs, cc.y + xs)], Stroke::new(1.6, if close_resp.hovered() { TEXT } else { TEXT_2 }));
            p.line_segment([pos2(cc.x - xs, cc.y + xs), pos2(cc.x + xs, cc.y - xs)], Stroke::new(1.6, if close_resp.hovered() { TEXT } else { TEXT_2 }));
            if close_resp.clicked() {
                state.pending_actions.push(Action::CloseImport);
            }
            y += 36.0;
            let desc = "Paste a folder with project.json, or a single video or image file. For a .pkg, run `rustpaper pkg extract` first. RustPaper copies it into your local library without touching the original.";
            let galley = fit_lines(&p, desc, f_body(12.3), TEXT_2, right - x, 56.0);
            let desc_h = galley.size().y;
            p.galley(pos2(x, y), galley, TEXT_2);
            y += desc_h + 14.0;

            let field = Rect::from_min_size(pos2(x, y), vec2(right - x, 42.0));
            let has_err = state.import_error.is_some();
            p.rect_filled(field, 10.0, INPUT);
            p.rect_stroke(
                field,
                10.0,
                Stroke::new(1.0, if has_err { rgba(240, 106, 106, 150) } else { BORDER_STRONG }),
                StrokeKind::Inside,
            );
            widgets::icon_folder(&p, pos2(field.left() + 20.0, field.center().y), MUTED);
            ui.put(
                Rect::from_min_max(pos2(field.left() + 38.0, field.top() + 5.0), pos2(field.right() - 10.0, field.bottom() - 5.0)),
                egui::TextEdit::singleline(&mut state.import_path)
                    .id(Id::new("import-path"))
                    .frame(false)
                    .font(f_mono(11.5))
                    .text_color(TEXT)
                    .hint_text(
                        egui::RichText::new("C:\\Users\\you\\Wallpapers\\aurora-drift")
                            .color(MUTED)
                            .font(f_mono(11.5)),
                    )
                    .margin(egui::Margin::ZERO)
                    .vertical_align(egui::Align::Center)
                    .desired_width(f32::INFINITY),
            );
            let hint_y = field.bottom() + 10.0;
            if let Some(err) = &state.import_error {
                let msg = fit_text(&p, err, f_body(11.5), right - x);
                p.text(pos2(x, hint_y), Align2::LEFT_TOP, msg, f_body(11.5), RED);
            } else {
                let hint = fit_text(
                    &p,
                    "Original files stay untouched. Existing folders are never overwritten.",
                    f_body(11.5),
                    right - x,
                );
                p.text(pos2(x, hint_y), Align2::LEFT_TOP, hint, f_body(11.5), MUTED);
            }

            let btn_y = card.bottom() - 26.0 - 38.0;
            let imp_rect = Rect::from_min_size(pos2(right - 118.0, btn_y), vec2(118.0, 38.0));
            if widgets::button(ui, &p, imp_rect, "Import", BtnKind::Primary, Id::new("modal-import")).clicked() {
                state.pending_actions.push(Action::DoImport);
            }
            let can_rect = Rect::from_min_size(pos2(imp_rect.left() - 10.0 - 88.0, btn_y), vec2(88.0, 38.0));
            if widgets::button(ui, &p, can_rect, "Cancel", BtnKind::Secondary, Id::new("modal-cancel")).clicked() {
                state.pending_actions.push(Action::CloseImport);
            }

            // Clicking the dimmed area outside the card closes the modal.
            if block.clicked() {
                let outside = ui
                    .input(|i| i.pointer.interact_pos())
                    .map(|pos| !card.contains(pos))
                    .unwrap_or(false);
                if outside {
                    state.pending_actions.push(Action::CloseImport);
                }
            }
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                state.pending_actions.push(Action::CloseImport);
            }
            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                state.pending_actions.push(Action::DoImport);
            }
        });
}

/// Paints the transient toast on its own layer above the scrollable pages and
/// below the import modal.
fn paint_toast(ctx: &egui::Context, state: &UiState) {
    let Some((text, ok)) = state.toast_visible() else {
        return;
    };
    let text = text.to_string();
    let screen = ctx.input(|i| i.screen_rect());
    let font = f_medium(12.5);
    egui::Area::new(Id::new("rp-toast"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .interactable(false)
        .show(ctx, |ui| {
            let p = ui.painter().clone();
            let tw = widgets::text_width(&p, &text, font.clone());
            let w = (tw + 56.0).min((screen.width() - 40.0).max(140.0));
            let rect = Rect::from_center_size(pos2(screen.center().x, screen.bottom() - 38.0), vec2(w, 38.0));
            p.rect_filled(rect.translate(vec2(0.0, 4.0)), 19.0, rgba(0, 0, 0, 110));
            p.rect_filled(rect, 19.0, Color32::from_rgb(28, 32, 41));
            p.rect_stroke(rect, 19.0, Stroke::new(1.0, BORDER_STRONG), StrokeKind::Inside);
            let dot = if ok { GREEN } else { AMBER };
            p.circle_filled(pos2(rect.left() + 20.0, rect.center().y), 3.5, dot);
            let shown = fit_text(&p, &text, font.clone(), w - 56.0);
            p.text(pos2(rect.left() + 32.0, rect.center().y), Align2::LEFT_CENTER, shown, font, TEXT);
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_layout_stays_inside_supported_windows() {
        let sizes = [
            (1120.0f32, 720.0f32),
            (1120.0, 900.0),
            (1280.0, 720.0),
            (1360.0, 880.0),
            (1440.0, 900.0),
            (1600.0, 900.0),
            (1920.0, 1080.0),
            (2560.0, 1440.0),
            (1440.0, 1200.0),
        ];
        for (w, h) in sizes {
            let l = library_layout(w, h);
            assert!((1..=4).contains(&l.cols), "{w}x{h}: cols {}", l.cols);
            assert!(l.card_w >= 120.0, "{w}x{h}: card_w {}", l.card_w);
            assert!(l.grid_right <= l.inspector_x - 20.0, "{w}x{h}");
            let strip = l.strip.unwrap_or_else(|| panic!("{w}x{h}: strip should be visible"));
            assert!(strip.top() >= l.grid_bottom + 15.99, "{w}x{h}: strip overlaps grid");
            assert!(strip.bottom() <= h - BOTTOM_PAD + 0.01, "{w}x{h}: strip leaves the window");
            assert!(strip.bottom() <= h, "{w}x{h}");
            assert!(l.inspector_x + l.inspector_w <= l.right + 0.01, "{w}x{h}");
            assert!(l.inspector_h >= 120.0);
            // With a single row of cards the grid never scrolls at all.
            let one_row = grid_content_height(1, l.card_h, GRID_GAP);
            assert!(
                one_row <= l.grid_bottom - l.grid_top,
                "{w}x{h}: one row {one_row} > viewport {}",
                l.grid_bottom - l.grid_top
            );
            // Cards fit horizontally inside the grid.
            let used = l.cols as f32 * l.card_w + (l.cols as f32 - 1.0) * GRID_GAP;
            assert!(used <= l.grid_w + 0.01, "{w}x{h}: {used} > {}", l.grid_w);
        }
    }

    #[test]
    fn snapshot_geometry_matches_the_1440x900_design() {
        let l = library_layout(1440.0, 900.0);
        assert_eq!(l.cols, 3);
        assert!((l.card_w - 276.0).abs() < 0.01);
        assert!((l.inspector_x - 1132.0).abs() < 0.01);
        assert!((l.inspector_w - 280.0).abs() < 0.01);
        // Two rows of six cards fit without scrolling.
        let two_rows = grid_content_height(2, l.card_h, GRID_GAP);
        assert!(two_rows <= l.grid_bottom - l.grid_top);
        assert!(l.footer);
        // The Settings page grew a Desktop & profiles card below the old cards.
        assert_eq!(
            page_max_scroll(SETTINGS_CONTENT_BOTTOM, SETTINGS_CONTENT_BOTTOM + 8.0),
            0.0
        );
        assert!(page_max_scroll(SETTINGS_CONTENT_BOTTOM, 720.0) > 100.0);
        assert_eq!(page_max_scroll(monitors_content_bottom(2), 900.0), 0.0);
        assert!(page_max_scroll(monitors_content_bottom(3), 900.0) > 100.0);
    }

    #[test]
    fn grid_columns_and_card_height_are_sane() {
        assert_eq!(library_columns(400.0), 1);
        assert_eq!(library_columns(600.0), 2);
        assert_eq!(library_columns(860.0), 3);
        assert_eq!(library_columns(1340.0), 4);
        let (plate, card) = card_dimensions(276.0);
        assert!((plate - 162.5).abs() < 0.01);
        assert!((card - 252.5).abs() < 0.01);
        assert_eq!(grid_content_height(0, 100.0, 16.0), 0.0);
        assert_eq!(grid_content_height(3, 100.0, 16.0), 332.0);
    }

    #[test]
    fn monitor_page_lays_out_right_column_below_the_cards() {
        let two = monitors_content_bottom(2);
        assert!((two - 872.0).abs() < 0.01);
        let three = monitors_content_bottom(3);
        assert!(three > two + 170.0, "a third monitor pushes the page taller");
        // With no monitors the left column (872) still sets the page height.
        assert_eq!(monitors_content_bottom(0), 872.0);
        assert_eq!(monitors_content_bottom(1), 872.0);
    }

    #[test]
    fn scene_preview_renders_clear_color_and_rejects_bad_input() {
        let dir = tempfile::tempdir().unwrap();
        let scene = dir.path().join("scene.json");
        std::fs::write(
            &scene,
            r#"{"general":{"orthogonalprojection":{"width":16,"height":16},"clearcolor":"0.2 0.4 0.8 1"},"objects":[]}"#,
        )
        .unwrap();

        // A folder that holds scene.json renders through the CPU compositor.
        let (rgba, w, h) = scene_preview_rgba(dir.path(), 64, 40).expect("scene folder preview");
        assert_eq!((w, h), (64, 40));
        assert_eq!(rgba.len(), 64 * 40 * 4);
        let px = [rgba[0] as i32, rgba[1] as i32, rgba[2] as i32, rgba[3] as i32];
        assert!((px[0] - 51).abs() <= 2, "red channel {px:?}");
        assert!((px[1] - 102).abs() <= 2, "green channel {px:?}");
        assert!((px[2] - 204).abs() <= 2, "blue channel {px:?}");
        assert_eq!(px[3], 255);
        // Every pixel of an empty scene is the clear colour (not a blank frame).
        assert!(rgba.chunks_exact(4).all(|c| c[3] == 255));

        // A direct scene.json path works as well.
        let (_, w2, h2) = scene_preview_rgba(&scene, 32, 20).expect("scene.json preview");
        assert_eq!((w2, h2), (32, 20));

        // Missing, broken or zero-sized inputs return None for the procedural fallback.
        assert!(scene_preview_rgba(&dir.path().join("missing.pkg"), 32, 20).is_none());
        let broken = dir.path().join("broken.json");
        std::fs::write(&broken, "{not a scene").unwrap();
        assert!(scene_preview_rgba(&broken, 32, 20).is_none());
        assert!(scene_preview_rgba(dir.path(), 0, 20).is_none());
        assert!(scene_preview_rgba(dir.path(), 20, 0).is_none());
    }
}
