//! Page layout and painting for the RustPaper library window.

use std::time::Duration;

use eframe::egui::{
    self, Align2, Color32, CursorIcon, Id, Rect, Sense, Stroke, StrokeKind, TextureOptions,
};
use egui::{pos2, vec2};

use crate::art;
use crate::state::{kind_color, Action, Filter, Page, RuleKind, UiState, WallpaperItem};
use crate::theme::*;
use crate::widgets::{self, BtnKind};

pub fn sidebar_width(width: f32) -> f32 {
    if width >= 1280.0 { 220.0 } else { 204.0 }
}

/// Loads or generates preview textures for every wallpaper that lacks one.
pub fn ensure_previews(ctx: &egui::Context, state: &mut UiState) {
    let jobs: Vec<(String, Option<std::path::PathBuf>, usize)> = state
        .wallpapers
        .iter()
        .filter(|w| !state.previews.contains_key(&w.id))
        .map(|w| (w.id.clone(), w.preview.clone(), w.art_seed))
        .collect();
    for (id, preview, seed) in jobs {
        let loaded = preview.and_then(|path| load_preview_image(&path));
        let (rgba, w, h) = loaded.unwrap_or_else(|| {
            (
                art::generate(seed, art::ART_WIDTH, art::ART_HEIGHT),
                art::ART_WIDTH,
                art::ART_HEIGHT,
            )
        });
        let image = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
        let handle = ctx.load_texture(format!("rp-preview-{id}"), image, TextureOptions::LINEAR);
        state.previews.insert(id, crate::state::PreviewTexture { handle, aspect: 1.6 });
    }
}

/// Crops a user preview to 16:10 and scales it to 512×320 for display.
fn load_preview_image(path: &std::path::Path) -> Option<(Vec<u8>, u32, u32)> {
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
        if state.live {
            state.import_path = path.display().to_string();
            state.apply(Action::DoImport);
        } else {
            state.notify(false, "Drag-and-drop import works in the Windows app. This demo uses sample wallpapers.");
        }
    }
}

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
                Page::Settings => settings_page(ui, &p, full, state),
            }
            toast(ui, &p, full, state);
        });
    if state.import_open {
        import_modal(ctx, state);
    }
    if state.toast.is_some() {
        ctx.request_repaint_after(Duration::from_millis(200));
    }
    if !state.pending_actions.is_empty() {
        state.apply_pending();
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
    let nav = [
        (Page::Library, "Library", "library"),
        (Page::Monitors, "Monitors", "monitors"),
        (Page::Settings, "Settings", "settings"),
    ];
    let mut y = 96.0;
    for (page, label, icon) in nav {
        let active = state.page == page;
        let rect = Rect::from_min_size(pos2(14.0, y), vec2(w - 28.0, 40.0));
        let resp = ui
            .interact(rect, Id::new(("nav", icon)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let hovered = resp.hovered();
        if active {
            p.rect_filled(rect, 10.0, Color32::from_rgb(28, 32, 41));
            p.rect_stroke(rect, 10.0, Stroke::new(1.0, rgba(255, 107, 61, 62)), StrokeKind::Inside);
            // ember marker on the left edge
            p.rect_filled(
                Rect::from_center_size(pos2(rect.left() + 1.0, rect.center().y), vec2(3.0, 18.0)),
                1.5,
                EMBER,
            );
        } else if hovered {
            p.rect_filled(rect, 10.0, rgba(255, 255, 255, 7));
        }
        let icon_color = if active {
            EMBER
        } else if hovered {
            TEXT
        } else {
            TEXT_2
        };
        let center = pos2(rect.left() + 25.0, rect.center().y);
        match icon {
            "library" => widgets::icon_library(p, center, icon_color),
            "monitors" => widgets::icon_monitors(p, center, icon_color),
            _ => widgets::icon_settings(p, center, icon_color),
        }
        p.text(
            pos2(rect.left() + 47.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            f_semibold(14.0),
            if active { TEXT } else if hovered { TEXT } else { TEXT_2 },
        );
        if page == Page::Library {
            p.text(
                pos2(rect.right() - 14.0, rect.center().y),
                Align2::RIGHT_CENTER,
                state.wallpapers.len().to_string(),
                f_mono(10.5),
                MUTED,
            );
        } else if page == Page::Monitors {
            p.text(
                pos2(rect.right() - 14.0, rect.center().y),
                Align2::RIGHT_CENTER,
                state.monitors.len().to_string(),
                f_mono(10.5),
                MUTED,
            );
        }
        if resp.clicked() {
            state.pending_actions.push(Action::Navigate(page));
        }
        y += 44.0;
    }

    // Host status card
    let card_w = w - 28.0;
    let card_rect = Rect::from_min_size(pos2(14.0, screen.bottom() - 214.0), vec2(card_w, 122.0));
    p.rect_filled(card_rect, 14.0, Color32::from_rgb(20, 23, 29));
    p.rect_stroke(card_rect, 14.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    let cx = card_rect.left() + 14.0;
    p.text(pos2(cx, card_rect.top() + 13.0), Align2::LEFT_TOP, "HOST", f_mono(9.0), MUTED);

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
        p.circle_filled(dot_pos, 6.0, rgba(87, 214, 138, 40));
    }
    p.circle_filled(dot_pos, 3.5, dot);
    p.text(pos2(cx + 15.0, card_rect.top() + 33.0), Align2::LEFT_TOP, title, f_semibold(13.5), TEXT);
    p.text(pos2(cx, card_rect.top() + 55.0), Align2::LEFT_TOP, sub, f_body(11.5), TEXT_2);
    p.line_segment(
        [pos2(cx, card_rect.top() + 80.0), pos2(card_rect.right() - 14.0, card_rect.top() + 80.0)],
        Stroke::new(1.0, BORDER),
    );
    p.text(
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
    p.text(pos2(fx, by - 26.0), Align2::LEFT_TOP, "v0.1.0 · MIT License", f_mono(9.0), MUTED);
}

// ---------------------------------------------------------------------------
// Library
// ---------------------------------------------------------------------------

fn library_page(ui: &mut egui::Ui, p: &egui::Painter, screen: Rect, state: &mut UiState) {
    let w = screen.width();
    let sb_w = sidebar_width(w);
    let right_pad = 28.0;
    let content_x = sb_w + 28.0;
    let right = w - right_pad;

    // Header
    p.text(pos2(content_x, 24.0), Align2::LEFT_TOP, "Library", f_display(29.0), TEXT);
    let sub = format!(
        "{} wallpapers · {}",
        state.wallpapers.len(),
        state.assigned_summary()
    );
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
    for filter in Filter::ALL {
        let count = state.count_for(filter);
        let label = format!("{}  {}", filter.label(), count);
        let width = widgets::text_width(p, &label, f_medium(12.5)) + 26.0;
        let rect = Rect::from_min_size(pos2(chip_x, chip_y), vec2(width, 30.0));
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

    // Geometry
    let inspector_w = if w >= 1280.0 { 280.0 } else { 252.0 };
    let inspector_x = right - inspector_w;
    let grid_x = content_x;
    let grid_right = inspector_x - 24.0;
    let grid_w = grid_right - grid_x;
    let cols: usize = if grid_w >= 800.0 {
        3
    } else if grid_w >= 520.0 {
        2
    } else {
        1
    };
    let gap = 16.0;
    let card_w = (grid_w - gap * (cols as f32 - 1.0)) / cols as f32;
    let card_h = 250.0;
    let grid_top = 152.0;
    let grid_bottom = 806.0;

    let visible: Vec<WallpaperItem> = state.filtered_wallpapers().into_iter().cloned().collect();
    let rows = if visible.is_empty() { 0 } else { (visible.len() + cols - 1) / cols };
    let total_h = if rows == 0 { 0.0 } else { rows as f32 * (card_h + gap) - gap };
    let max_scroll = (total_h - (grid_bottom - grid_top)).max(0.0);
    let hover_pos = ui.input(|i| i.pointer.hover_pos());
    let scroll_delta = ui.input(|i| i.smooth_scroll_delta.y);
    if let Some(hp) = hover_pos {
        if hp.x >= grid_x && hp.x <= grid_right && hp.y >= grid_top && hp.y <= grid_bottom && scroll_delta.abs() > 0.0 {
            state.grid_scroll = (state.grid_scroll + scroll_delta).clamp(-max_scroll, 0.0);
        }
    }
    state.grid_scroll = state.grid_scroll.clamp(-max_scroll, 0.0);

    let clip = Rect::from_min_max(pos2(grid_x - 4.0, grid_top - 2.0), pos2(grid_right + 4.0, grid_bottom));
    let cp = p.with_clip_rect(clip);

    if visible.is_empty() {
        let any = !state.wallpapers.is_empty();
        let rect = Rect::from_min_size(pos2(grid_x, grid_top), vec2(grid_w, 264.0));
        p.rect_filled(rect, 16.0, CARD);
        p.rect_stroke(rect, 16.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
        let c = pos2(rect.center().x, rect.top() + 86.0);
        p.circle_filled(c, 28.0, RAISED);
        if any {
            widgets::icon_search(p, c, TEXT_2);
            p.text(pos2(c.x, c.y + 52.0), Align2::CENTER_CENTER, "No wallpapers match your search", f_semibold(16.0), TEXT);
            p.text(
                pos2(c.x, c.y + 76.0),
                Align2::CENTER_CENTER,
                "Try another title, type or tag, or clear the filters.",
                f_body(12.5),
                TEXT_2,
            );
            let btn = Rect::from_min_size(pos2(c.x - 62.0, c.y + 104.0), vec2(124.0, 34.0));
            if widgets::button(ui, p, btn, "Clear filters", BtnKind::Secondary, Id::new("clear-filters")).clicked() {
                state.pending_actions.push(Action::ClearFilters);
            }
        } else {
            widgets::icon_plus(p, c, EMBER, 2.4);
            p.text(pos2(c.x, c.y + 52.0), Align2::CENTER_CENTER, "Your desktop is waiting", f_semibold(17.0), TEXT);
            p.text(
                pos2(c.x, c.y + 76.0),
                Align2::CENTER_CENTER,
                "Import a wallpaper folder, video or image to fill your library.",
                f_body(12.5),
                TEXT_2,
            );
            let b1 = Rect::from_min_size(pos2(c.x - 146.0, c.y + 104.0), vec2(138.0, 36.0));
            if widgets::button(ui, p, b1, "Import wallpaper", BtnKind::Primary, Id::new("empty-import")).clicked() {
                state.pending_actions.push(Action::OpenImport);
            }
            let b2 = Rect::from_min_size(pos2(c.x + 4.0, c.y + 104.0), vec2(132.0, 36.0));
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
        if card.bottom() < grid_top - 4.0 || card.top() > grid_bottom + 4.0 {
            continue;
        }
        let card_resp = ui
            .interact(card, Id::new(("card", &item.id)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let hovered = state.snapshot_hover.as_deref() == Some(item.id.as_str()) || card_resp.hovered();
        let selected = state.selected_wallpaper.as_deref() == Some(item.id.as_str());

        if selected {
            p.rect_filled(card.expand(3.0), 17.0, rgba(255, 107, 61, 22));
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
        let plate_rect = Rect::from_min_size(pos2(card.left() + 8.0, card.top() + 8.0), vec2(plate_w, plate_w * 0.625));
        widgets::plate(&cp, state, &item.id, item.art_seed, plate_rect);

        // type badge (top-left of plate)
        widgets::badge(
            &cp,
            pos2(plate_rect.left() + 9.0, plate_rect.top() + 9.0),
            &item.kind_label(),
            f_mono(9.5),
            Some(kind_color(&item.kind)),
            rgba(9, 10, 14, 216),
            TEXT,
        );

        // live badge or resolution badge (top-right of plate)
        let live_names: Vec<String> = state.live_monitors(&item.id).iter().map(|m| m.name.clone()).collect();
        if let Some(first) = live_names.first() {
            let text = if live_names.len() > 1 {
                format!("LIVE · {} +{}", first, live_names.len() - 1)
            } else {
                format!("LIVE · {first}")
            };
            let font = f_mono(9.5);
            let bw = widgets::text_width(&cp, &text, font.clone()) + 30.0;
            let br = Rect::from_min_size(pos2(plate_rect.right() - 9.0 - bw, plate_rect.top() + 9.0), vec2(bw, 22.0));
            cp.rect_filled(br, 11.0, rgba(9, 10, 14, 224));
            cp.rect_stroke(br, 11.0, Stroke::new(1.0, rgba(255, 107, 61, 90)), StrokeKind::Inside);
            cp.circle_filled(pos2(br.left() + 12.0, br.center().y), 3.2, EMBER);
            cp.text(
                pos2(br.left() + 20.0, br.center().y),
                Align2::LEFT_CENTER,
                text,
                font,
                Color32::from_rgb(255, 214, 198),
            );
        } else if let Some((_, res)) = item.meta.split_once("· ") {
            let font = f_mono(9.5);
            let bw = widgets::text_width(&cp, res, font.clone()) + 18.0;
            let br = Rect::from_min_size(pos2(plate_rect.right() - 9.0 - bw, plate_rect.top() + 9.0), vec2(bw, 22.0));
            cp.rect_filled(br, 11.0, rgba(9, 10, 14, 200));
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
            let bw = (widgets::text_width(&cp, &label, f_semibold(12.5)) + 26.0).max(110.0);
            let set_rect = Rect::from_min_size(pos2(plate_rect.left() + 10.0, plate_rect.bottom() - 40.0), vec2(bw, 30.0));
            let set_resp = widgets::button(ui, &cp, set_rect, &label, kind, Id::new(("set", &item.id)));
            if set_resp.clicked() && kind == BtnKind::Primary {
                assign_clicked = true;
            }

            let play_rect = Rect::from_min_size(pos2(plate_rect.right() - 40.0, plate_rect.bottom() - 40.0), vec2(30.0, 30.0));
            let play_resp = widgets::button(ui, &cp, play_rect, "", BtnKind::Secondary, Id::new(("preview", &item.id)))
                .on_hover_text("Show in the inspector");
            widgets::icon_play(&cp, pos2(play_rect.center().x + 1.0, play_rect.center().y), TEXT, 10.0);
            if play_resp.clicked() {
                preview_clicked = true;
            }
        }

        if assign_clicked {
            if let (Some(wid), Some(mid)) = (state.selected_wallpaper.clone(), state.selected_monitor.clone()) {
                let _ = wid;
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
        cp.text(pos2(tx, title_y), Align2::LEFT_TOP, &item.title, f_semibold(15.5), TEXT);
        let meta_y = title_y + 22.5;
        cp.text(pos2(tx, meta_y), Align2::LEFT_TOP, &item.meta, f_body(12.0), TEXT_2);
        let meta_w = widgets::text_width(&cp, &item.meta, f_body(12.0));
        let author_w = widgets::text_width(&cp, &item.author, f_body(12.0));
        if meta_w + author_w + 10.0 < card.width() - 28.0 {
            cp.text(
                pos2(card.right() - 14.0, meta_y),
                Align2::RIGHT_TOP,
                &item.author,
                f_body(12.0),
                MUTED,
            );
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

    // "Bring your own" strip below the grid
    let strip_y = 690.0;
    if screen.height() >= 760.0 {
        let strip = Rect::from_min_size(pos2(grid_x, strip_y), vec2(grid_w, 112.0));
        p.rect_filled(strip, 14.0, CARD);
        p.rect_stroke(strip, 14.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
        // left accent
        p.rect_filled(Rect::from_center_size(pos2(strip.left() + 1.0, strip.center().y), vec2(3.0, 52.0)), 1.5, EMBER);
        let icon_rect = Rect::from_min_size(pos2(strip.left() + 20.0, strip.center().y - 23.0), vec2(46.0, 46.0));
        p.rect_filled(icon_rect, 12.0, rgba(255, 107, 61, 20));
        p.rect_stroke(icon_rect, 12.0, Stroke::new(1.0, rgba(255, 107, 61, 72)), StrokeKind::Inside);
        widgets::icon_plus(p, icon_rect.center(), EMBER, 2.0);
        let text_x = icon_rect.right() + 16.0;
        p.text(pos2(text_x, strip.top() + 24.0), Align2::LEFT_TOP, "Bring your own wallpaper", f_semibold(16.0), TEXT);
        let btn = Rect::from_min_size(pos2(strip.right() - 18.0 - 124.0, strip.center().y - 19.0), vec2(124.0, 38.0));
        let text_max = (btn.left() - 14.0 - text_x).max(120.0);
        let body = "Add a folder with project.json, a video or an image. It stays local and is decoded on this PC.";
        let body = fit_text(p, body, f_body(12.0), text_max);
        p.text(pos2(text_x, strip.top() + 50.0), Align2::LEFT_TOP, body, f_body(12.0), TEXT_2);
        let sub = "No converter, no account, no cloud.";
        p.text(pos2(text_x, strip.top() + 70.0), Align2::LEFT_TOP, sub, f_body(12.0), MUTED);
        if widgets::button(ui, p, btn, "Import files", BtnKind::Secondary, Id::new("import-strip")).clicked() {
            state.pending_actions.push(Action::OpenImport);
        }
    }

    // Footer line under the grid
    if screen.height() >= 820.0 {
        let fy = 824.0;
        p.line_segment([pos2(grid_x, fy), pos2(grid_right, fy)], Stroke::new(1.0, rgba(255, 255, 255, 8)));
        p.text(pos2(grid_x, fy + 12.0), Align2::LEFT_TOP, "LOCAL LIBRARY  ·  NOTHING LEAVES THIS PC", f_mono(9.0), MUTED);
        p.text(pos2(grid_right, fy + 12.0), Align2::RIGHT_TOP, format!("{} SHOWN", visible.len()), f_mono(9.0), MUTED);
    }

    // Inspector
    let inspector = Rect::from_min_size(pos2(inspector_x, 104.0), vec2(inspector_w, screen.height() - 104.0 - 28.0));
    inspector_panel(ui, p, state, inspector);
}

fn inspector_panel(ui: &mut egui::Ui, p: &egui::Painter, state: &mut UiState, rect: Rect) {
    p.rect_filled(rect, 16.0, CARD);
    p.rect_stroke(rect, 16.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    let pad = 16.0;
    let x = rect.left() + pad;
    let right = rect.right() - pad;
    let inner_w = rect.width() - pad * 2.0;
    let mut y = rect.top() + 16.0;

    let mon_label = state.selected_monitor_info().map(|m| m.name.clone());
    p.text(pos2(x, y), Align2::LEFT_TOP, "NOW PLAYING", f_mono(9.5), MUTED);
    if let Some(name) = &mon_label {
        p.text(pos2(right, y), Align2::RIGHT_TOP, name, f_mono(9.5), TEXT_2);
    }
    y += 20.0;

    let live_item: Option<WallpaperItem> = state
        .selected_monitor
        .as_deref()
        .and_then(|m| state.live_on(m))
        .and_then(|w| state.wallpaper(w))
        .cloned();
    let plate_rect = Rect::from_min_size(pos2(x, y), vec2(inner_w, (inner_w * 0.625).min(160.0)));
    if let Some(item) = &live_item {
        widgets::plate(p, state, &item.id, item.art_seed, plate_rect);
        widgets::scrim(
            p,
            Rect::from_min_size(pos2(plate_rect.left(), plate_rect.bottom() - 48.0), vec2(plate_rect.width(), 48.0)),
            (6, 7, 10),
            0,
            150,
            8,
        );
        widgets::badge(
            p,
            pos2(plate_rect.left() + 8.0, plate_rect.top() + 8.0),
            &item.kind_label(),
            f_mono(9.0),
            Some(kind_color(&item.kind)),
            rgba(9, 10, 14, 216),
            TEXT,
        );
    } else {
        widgets::empty_plate(p, plate_rect);
        p.text(plate_rect.center(), Align2::CENTER_CENTER, "No wallpaper assigned", f_medium(12.0), MUTED);
    }
    y = plate_rect.bottom() + 11.0;

    if let Some(item) = &live_item {
        p.text(pos2(x, y), Align2::LEFT_TOP, &item.title, f_semibold(18.0), TEXT);
        y += 24.0;
        let meta = format!("{} · {}", item.author, item.meta);
        p.text(pos2(x, y), Align2::LEFT_TOP, meta, f_body(11.8), TEXT_2);
        y += 19.0;
        let galley = p.layout(item.description.clone(), f_body(11.6), TEXT_2, inner_w);
        let text_h = galley.size().y.min(48.0);
        p.galley(pos2(x, y), galley, TEXT_2);
        y += text_h + 9.0;
    } else {
        p.text(pos2(x, y), Align2::LEFT_TOP, "Nothing here yet", f_semibold(16.0), TEXT);
        y += 23.0;
        p.text(
            pos2(x, y),
            Align2::LEFT_TOP,
            "Pick a wallpaper below and assign it to this display.",
            f_body(11.8),
            TEXT_2,
        );
        y += 25.0;
    }

    p.line_segment([pos2(x, y), pos2(right, y)], Stroke::new(1.0, BORDER));
    y += 13.0;

    // Monitors in the inspector
    p.text(pos2(x, y), Align2::LEFT_TOP, "MONITORS", f_mono(9.5), MUTED);
    p.text(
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
    for row in &rows {
        if y + mon_h > rect.bottom() - 140.0 {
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
        p.rect_filled(r, 10.0, fill);
        p.rect_stroke(
            r,
            10.0,
            Stroke::new(
                if selected { 1.5 } else { 1.0 },
                if selected { rgba(255, 107, 61, 190) } else { BORDER },
            ),
            StrokeKind::Inside,
        );
        let tr = Rect::from_min_size(pos2(r.left() + 10.0, r.top() + 12.0), vec2(92.0, 57.5));
        if let Some(id) = &row.live_id {
            widgets::plate(p, state, id, row.art_seed, tr);
        } else {
            widgets::empty_plate(p, tr);
        }
        let tx = tr.right() + 11.0;
        let name_w = p
            .text(pos2(tx, r.top() + 12.0), Align2::LEFT_TOP, &row.name, f_semibold(13.5), TEXT)
            .width();
        if row.primary {
            let chip = Rect::from_min_size(pos2(tx + name_w + 7.0, r.top() + 14.0), vec2(52.0, 17.0));
            widgets::chip(p, chip, "PRIMARY", f_mono(8.0), rgba(255, 255, 255, 8), TEXT_2, Some(rgba(255, 255, 255, 14)));
        }
        p.text(
            pos2(tx, r.top() + 32.0),
            Align2::LEFT_TOP,
            &row.res,
            f_body(11.3),
            TEXT_2,
        );
        let dot = pos2(tx + 3.0, r.top() + 59.0);
        if let Some(title) = &row.live_title {
            p.circle_filled(dot, 3.0, EMBER);
            p.text(pos2(tx + 11.0, r.top() + 51.5), Align2::LEFT_TOP, title, f_medium(11.5), TEXT);
        } else {
            p.circle_stroke(dot, 2.6, Stroke::new(1.2, MUTED));
            p.text(pos2(tx + 11.0, r.top() + 51.5), Align2::LEFT_TOP, "Empty", f_body(11.5), MUTED);
        }
        if selected {
            let cc = pos2(r.right() - 16.0, r.top() + 16.0);
            p.circle_filled(cc, 8.0, EMBER);
            widgets::icon_check(p, cc, EMBER_TEXT, 1.7);
        }
        if mr.clicked() {
            state.pending_actions.push(Action::SelectMonitor(row.id.clone()));
        }
        y += mon_h + mon_gap;
    }

    // Assign button for the selected wallpaper + monitor
    y += 3.0;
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
    if widgets::text_width(p, &label, f_semibold(13.0)) > inner_w - 24.0 {
        if let Some(m) = &sel_m {
            label = format!("Set on {m}");
        }
    }
    let assign_rect = Rect::from_min_size(pos2(x, y), vec2(inner_w, 40.0));
    let resp = widgets::button(ui, p, assign_rect, &label, kind, Id::new("insp-assign"));
    if resp.clicked() && kind == BtnKind::Primary {
        state.pending_actions.push(Action::AssignSelected);
    }
    y += 40.0 + 13.0;

    // Pause rule summary anchored above the bottom FPS row.
    p.line_segment([pos2(x, y), pos2(right, y)], Stroke::new(1.0, BORDER));
    y += 13.0;
    let fps_line_y = rect.bottom() - 42.0;
    p.text(pos2(x, y), Align2::LEFT_TOP, "PAUSE RULES", f_mono(9.5), MUTED);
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
        p.text(
            pos2(x, y),
            Align2::LEFT_TOP,
            label,
            f_medium(12.2),
            if on { TEXT } else { MUTED },
        );
        p.text(
            pos2(right, y + 1.0),
            Align2::RIGHT_TOP,
            if on { "ON" } else { "OFF" },
            f_mono(9.0),
            if on { rgba(87, 214, 138, 220) } else { MUTED },
        );
        y += 22.0;
    }
    p.line_segment([pos2(x, fps_line_y), pos2(right, fps_line_y)], Stroke::new(1.0, BORDER));
    p.text(
        pos2(x, fps_line_y + 13.0),
        Align2::LEFT_TOP,
        "Frame rate cap",
        f_medium(12.0),
        TEXT_2,
    );
    p.text(
        pos2(right, fps_line_y + 13.0),
        Align2::RIGHT_TOP,
        format!("{} FPS", state.config.effective_fps_cap()),
        f_mono(10.5),
        TEXT,
    );
}

// ---------------------------------------------------------------------------
// Monitors
// ---------------------------------------------------------------------------

fn page_heading(p: &egui::Painter, x: f32, title: &str, subtitle: &str) {
    p.text(pos2(x, 24.0), Align2::LEFT_TOP, title, f_display(29.0), TEXT);
    p.text(pos2(x, 64.0), Align2::LEFT_TOP, subtitle, f_body(13.0), TEXT_2);
}

fn monitors_page(ui: &mut egui::Ui, p: &egui::Painter, screen: Rect, state: &mut UiState) {
    let w = screen.width();
    let content_x = sidebar_width(w) + 28.0;
    let right = w - 28.0;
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
    );
    // Status pill top-right
    let live_n = state.live_on_count();
    let pill_text = format!("{} live on desktop", live_n);
    let pw = widgets::text_width(p, &pill_text, f_mono(10.0)) + 34.0;
    let pill = Rect::from_min_size(pos2(right - pw, 34.0), vec2(pw, 28.0));
    p.rect_filled(pill, 14.0, Color32::from_rgb(20, 23, 29));
    p.rect_stroke(pill, 14.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    p.circle_filled(pos2(pill.left() + 14.0, pill.center().y), 3.0, if live_n > 0 { GREEN } else { MUTED });
    p.text(pos2(pill.left() + 23.0, pill.center().y), Align2::LEFT_CENTER, pill_text, f_mono(10.0), TEXT_2);

    let total_w = right - content_x;
    let gap = 20.0;
    let left_w = ((total_w - gap) * 0.55).floor();
    let right_x = content_x + left_w + gap;
    let right_w = right - right_x;

    // ---- Arrangement card ----
    let arr = Rect::from_min_size(pos2(content_x, 104.0), vec2(left_w, 356.0));
    p.rect_filled(arr, 16.0, CARD);
    p.rect_stroke(arr, 16.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    p.text(pos2(arr.left() + 18.0, arr.top() + 16.0), Align2::LEFT_TOP, "Virtual desktop", f_semibold(16.0), TEXT);
    p.text(
        pos2(arr.left() + 18.0, arr.top() + 40.0),
        Align2::LEFT_TOP,
        "Click a display to target it, then assign a wallpaper from your library.",
        f_body(12.0),
        TEXT_2,
    );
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
        let max_x = state.monitors.iter().map(|m| m.x + m.width as i32).max().unwrap_or(1);
        let max_y = state.monitors.iter().map(|m| m.y + m.height as i32).max().unwrap_or(1);
        let bw = (max_x - min_x).max(1) as f32;
        let bh = (max_y - min_y).max(1) as f32;
        let scale = ((canvas.width() - 44.0) / bw).min((canvas.height() - 40.0) / bh);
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
            let lr = Rect::from_min_size(pos2(inner.left() + 6.0, inner.bottom() - 26.0), vec2(lw.min(inner.width() - 12.0), 20.0));
            p.rect_filled(lr, 6.0, rgba(8, 9, 12, 215));
            p.text(lr.center(), Align2::CENTER_CENTER, label, font, TEXT);
            if m.is_primary {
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
    p.text(pos2(canvas.left(), canvas.bottom() + 12.0), Align2::LEFT_TOP, target, f_medium(12.0), TEXT_2);
    p.text(
        pos2(canvas.right(), canvas.bottom() + 12.5),
        Align2::RIGHT_TOP,
        "Arrangement is managed by Windows",
        f_body(11.3),
        MUTED,
    );

    // ---- Pause rules card ----
    let rules_card = Rect::from_min_size(pos2(content_x, 480.0), vec2(left_w, 232.0));
    p.rect_filled(rules_card, 16.0, CARD);
    p.rect_stroke(rules_card, 16.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    p.text(pos2(rules_card.left() + 18.0, rules_card.top() + 16.0), Align2::LEFT_TOP, "Pause rules", f_semibold(16.0), TEXT);
    p.text(
        pos2(rules_card.left() + 18.0, rules_card.top() + 40.0),
        Align2::LEFT_TOP,
        "Wallpapers rest automatically when you need the GPU.",
        f_body(12.0),
        TEXT_2,
    );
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
        p.text(pos2(rules_card.left() + 18.0, ry), Align2::LEFT_TOP, label, f_medium(13.2), TEXT);
        p.text(pos2(rules_card.left() + 18.0, ry + 19.0), Align2::LEFT_TOP, desc, f_body(11.4), TEXT_2);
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
    let fps = state.config.effective_fps_cap();
    p.text(pos2(perf_card.left() + 18.0, perf_card.top() + 49.0), Align2::LEFT_TOP, "Frame rate cap", f_medium(12.6), TEXT_2);
    let value_text = format!("{fps} FPS");
    let vw = widgets::text_width(p, &value_text, f_mono(10.5)) + 22.0;
    let vrect = Rect::from_min_size(pos2(perf_card.right() - 18.0 - vw, perf_card.top() + 42.0), vec2(vw, 26.0));
    widgets::chip(p, vrect, &value_text, f_mono(10.5), rgba(255, 107, 61, 26), Color32::from_rgb(255, 214, 198), Some(rgba(255, 107, 61, 80)));
    let track = Rect::from_min_size(pos2(perf_card.left() + 18.0, perf_card.top() + 92.0), vec2(left_w - 36.0, 6.0));
    if let Some(new_fps) = fps_slider(ui, p, track, fps, Id::new("fps-mon")) {
        state.pending_actions.push(Action::SetFps(new_fps));
    }

    // ---- Right column: per-monitor assignment cards ----
    let selected_id = state.selected_wallpaper.clone();
    let selected_title = state.selected_wallpaper_item().map(|w| w.title.clone());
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
        let name_w = p.text(pos2(tx, card.top() + 14.0), Align2::LEFT_TOP, &m.name, f_semibold(15.5), TEXT).width();
        if m.is_primary {
            let chip = Rect::from_min_size(pos2(tx + name_w + 8.0, card.top() + 16.0), vec2(58.0, 18.0));
            widgets::chip(p, chip, "PRIMARY", f_mono(8.0), rgba(255, 255, 255, 8), TEXT_2, Some(rgba(255, 255, 255, 14)));
        }
        if is_selected_mon {
            let cc = pos2(card.right() - 18.0, card.top() + 23.0);
            p.circle_filled(cc, 8.0, EMBER);
            widgets::icon_check(p, cc, EMBER_TEXT, 1.7);
        }
        p.text(
            pos2(tx, card.top() + 37.0),
            Align2::LEFT_TOP,
            format!("{}×{} · {}", m.width, m.height, if m.is_primary { "Primary display" } else { "Extended display" }),
            f_body(11.6),
            TEXT_2,
        );
        p.text(pos2(tx, card.top() + 64.0), Align2::LEFT_TOP, "NOW PLAYING", f_mono(8.5), MUTED);
        match &live_title {
            Some(title) => {
                p.text(pos2(tx, card.top() + 78.0), Align2::LEFT_TOP, title, f_medium(12.8), TEXT);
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
        let a_rect = Rect::from_min_size(pos2(tx, card.top() + 116.0), vec2(132.0, 32.0));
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

    // Selected wallpaper card
    let sel_card = Rect::from_min_size(pos2(right_x, 480.0), vec2(right_w, 176.0));
    p.rect_filled(sel_card, 14.0, CARD);
    p.rect_stroke(sel_card, 14.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    p.text(pos2(sel_card.left() + 16.0, sel_card.top() + 14.0), Align2::LEFT_TOP, "SELECTED WALLPAPER", f_mono(9.0), MUTED);
    let sel_item = state.selected_wallpaper_item().cloned();
    if let Some(item) = &sel_item {
        let pr = Rect::from_min_size(pos2(sel_card.left() + 16.0, sel_card.top() + 40.0), vec2(176.0, 110.0));
        widgets::plate(p, state, &item.id, item.art_seed, pr);
        let tx = pr.right() + 14.0;
        let avail = sel_card.right() - 14.0 - tx;
        p.text(pos2(tx, sel_card.top() + 38.0), Align2::LEFT_TOP, &item.title, f_semibold(17.0), TEXT);
        p.text(
            pos2(tx, sel_card.top() + 62.0),
            Align2::LEFT_TOP,
            format!("{} · {}", item.author, item.meta),
            f_body(11.6),
            TEXT_2,
        );
        let galley = p.layout(item.description.clone(), f_body(11.5), TEXT_2, avail);
        p.galley(pos2(tx, sel_card.top() + 84.0), galley, TEXT_2);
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
            "Open the Library and click any wallpaper card to pick it.",
            f_body(12.0),
            TEXT_2,
        );
        let b = Rect::from_min_size(pos2(sel_card.left() + 16.0, sel_card.top() + 106.0), vec2(132.0, 34.0));
        if widgets::button(ui, p, b, "Open Library", BtnKind::Secondary, Id::new("goto-lib")).clicked() {
            state.pending_actions.push(Action::Navigate(Page::Library));
        }
    }

    // Good to know card
    let tips = Rect::from_min_size(pos2(right_x, 672.0), vec2(right_w, 200.0));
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
        p.text(pos2(tips.left() + 32.0, ty), Align2::LEFT_TOP, head, f_medium(12.6), TEXT);
        p.text(pos2(tips.left() + 32.0, ty + 18.0), Align2::LEFT_TOP, desc, f_body(11.3), TEXT_2);
        ty += 47.0;
    }
    let _ = selected_title;
}

fn fps_slider(ui: &mut egui::Ui, p: &egui::Painter, track: Rect, current: u32, id: Id) -> Option<u32> {
    let hit = Rect::from_min_max(pos2(track.left() - 10.0, track.top() - 14.0), pos2(track.right() + 10.0, track.bottom() + 14.0));
    let resp = ui.interact(hit, id, Sense::click_and_drag());
    let mut shown = current as f32;
    let mut changed = None;
    if resp.clicked() || resp.dragged() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let t = ((pos.x - track.left()) / track.width().max(1.0)).clamp(0.0, 1.0);
            let fps = (fe_core::MIN_FPS_CAP as f32 + t * (fe_core::MAX_FPS_CAP - fe_core::MIN_FPS_CAP) as f32).round() as u32;
            shown = fps as f32;
            if fps != current {
                changed = Some(fps);
            }
        }
    }
    let t = ((shown - fe_core::MIN_FPS_CAP as f32) / (fe_core::MAX_FPS_CAP - fe_core::MIN_FPS_CAP) as f32).clamp(0.0, 1.0);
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
    // Tick labels
    let label_y = track.bottom() + 14.0;
    p.text(pos2(track.left(), label_y), Align2::LEFT_CENTER, "10", f_mono(9.0), MUTED);
    let mid_x = track.left() + track.width() * ((60.0 - 10.0) / 110.0);
    p.text(pos2(mid_x, label_y), Align2::CENTER_CENTER, "60", f_mono(9.0), MUTED);
    p.text(pos2(track.right(), label_y), Align2::RIGHT_CENTER, "120", f_mono(9.0), MUTED);
    resp.on_hover_cursor(CursorIcon::PointingHand);
    changed
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

fn settings_page(ui: &mut egui::Ui, p: &egui::Painter, screen: Rect, state: &mut UiState) {
    let w = screen.width();
    let content_x = sidebar_width(w) + 28.0;
    let right = w - 28.0;
    page_heading(p, content_x, "Settings", "Playback, library and app preferences");
    let total_w = right - content_x;
    let gap = 20.0;
    let left_w = ((total_w - gap) * 0.55).floor();
    let right_x = content_x + left_w + gap;
    let right_w = right - right_x;

    // ---- Playback card ----
    let play = Rect::from_min_size(pos2(content_x, 104.0), vec2(left_w, 452.0));
    p.rect_filled(play, 16.0, CARD);
    p.rect_stroke(play, 16.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    p.text(pos2(play.left() + 18.0, play.top() + 16.0), Align2::LEFT_TOP, "Playback", f_semibold(16.0), TEXT);
    p.text(
        pos2(play.left() + 18.0, play.top() + 40.0),
        Align2::LEFT_TOP,
        "How wallpapers behave while you work and play.",
        f_body(12.0),
        TEXT_2,
    );
    p.text(pos2(play.left() + 18.0, play.top() + 72.0), Align2::LEFT_TOP, "FRAME RATE CAP", f_mono(9.0), MUTED);
    let fps = state.config.effective_fps_cap();
    p.text(pos2(play.left() + 18.0, play.top() + 95.0), Align2::LEFT_TOP, "Target frame rate", f_medium(13.2), TEXT);
    let value_text = format!("{fps} FPS");
    let vw = widgets::text_width(p, &value_text, f_mono(10.5)) + 22.0;
    let vrect = Rect::from_min_size(pos2(play.right() - 18.0 - vw, play.top() + 90.0), vec2(vw, 26.0));
    widgets::chip(p, vrect, &value_text, f_mono(10.5), rgba(255, 107, 61, 26), Color32::from_rgb(255, 214, 198), Some(rgba(255, 107, 61, 80)));
    let track = Rect::from_min_size(pos2(play.left() + 18.0, play.top() + 130.0), vec2(left_w - 36.0, 6.0));
    if let Some(new_fps) = fps_slider(ui, p, track, fps, Id::new("fps-settings")) {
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
        p.text(pos2(play.left() + 18.0, ry), Align2::LEFT_TOP, label, f_medium(13.2), TEXT);
        p.text(pos2(play.left() + 18.0, ry + 19.0), Align2::LEFT_TOP, desc, f_body(11.5), TEXT_2);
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
        "Freeze live wallpapers until you turn this off.",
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
        "A local folder of wallpaper packages. Nothing is uploaded.",
        f_body(12.0),
        TEXT_2,
    );
    let path_rect = Rect::from_min_size(pos2(lib.left() + 18.0, lib.top() + 70.0), vec2(left_w - 36.0, 40.0));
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
    let galley = p.layout(note.to_string(), f_body(11.5), MUTED, left_w - 36.0);
    p.galley(pos2(lib.left() + 18.0, lib.top() + 204.0), galley, MUTED);
    p.text(
        pos2(lib.left() + 18.0, lib.bottom() - 28.0),
        Align2::LEFT_TOP,
        "Set RUSTPAPER_HOME to relocate the whole data folder.",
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
    let ver = "v0.1.0";
    let vw = widgets::text_width(p, ver, f_mono(10.0)) + 20.0;
    let vr = Rect::from_min_size(pos2(about.right() - 18.0 - vw, about.top() + 20.0), vec2(vw, 24.0));
    widgets::chip(p, vr, ver, f_mono(10.0), rgba(255, 255, 255, 8), TEXT_2, Some(BORDER));
    let blurb = "RustPaper is a free live wallpaper host for Windows 10/11, built in Rust. Video, web and scene wallpapers run on a WorkerW layer behind your desktop icons, with one engine per monitor.";
    let galley = p.layout(blurb.to_string(), f_body(12.3), TEXT_2, right_w - 36.0);
    p.galley(pos2(about.left() + 18.0, about.top() + 82.0), galley, TEXT_2);
    let facts = [
        ("Engines", "Video · Web · Scene · Image"),
        ("Account", "Not required"),
        ("Telemetry", "None"),
        ("Application wallpapers", "Not supported by design"),
    ];
    let mut fy = about.top() + 164.0;
    for (i, (k, v)) in facts.iter().enumerate() {
        if i > 0 {
            p.line_segment([pos2(about.left() + 18.0, fy - 8.0), pos2(about.right() - 18.0, fy - 8.0)], Stroke::new(1.0, rgba(255, 255, 255, 7)));
        }
        p.text(pos2(about.left() + 18.0, fy), Align2::LEFT_TOP, *k, f_medium(12.3), TEXT_2);
        p.text(pos2(about.right() - 18.0, fy), Align2::RIGHT_TOP, *v, f_medium(12.3), TEXT);
        fy += 42.0;
    }

    // ---- Community card ----
    let community = Rect::from_min_size(pos2(right_x, 472.0), vec2(right_w, 190.0));
    p.rect_filled(community, 16.0, CARD);
    p.rect_stroke(community, 16.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    p.text(pos2(community.left() + 18.0, community.top() + 16.0), Align2::LEFT_TOP, "Found a bug or want to contribute?", f_semibold(15.5), TEXT);
    let note = "Issues and pull requests are welcome on GitHub. RustPaper is built in public under the MIT License.";
    let galley = p.layout(note.to_string(), f_body(12.0), TEXT_2, right_w - 36.0);
    p.galley(pos2(community.left() + 18.0, community.top() + 46.0), galley, TEXT_2);
    let url = "github.com/singhameek/RustPaper";
    let uw = widgets::text_width(p, url, f_mono(10.8)) + 28.0;
    let ur = Rect::from_min_size(pos2(community.left() + 18.0, community.top() + 104.0), vec2(uw, 32.0));
    widgets::chip(p, ur, url, f_mono(10.8), rgba(255, 107, 61, 20), Color32::from_rgb(255, 214, 198), Some(rgba(255, 107, 61, 72)));
    p.text(
        pos2(community.left() + 18.0, community.top() + 152.0),
        Align2::LEFT_TOP,
        "Built with Rust, egui, wgpu, Media Foundation and a built-in web engine.",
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
        ("1 / 2 / 3", "Switch pages"),
        ("Space", "Pause or resume wallpapers"),
    ];
    let mut sy = keys.top() + 48.0;
    for (combo, action) in shortcuts {
        let cw = widgets::text_width(p, combo, f_mono(9.8)) + 18.0;
        let kr = Rect::from_min_size(pos2(keys.left() + 18.0, sy), vec2(cw.max(74.0), 22.0));
        widgets::chip(p, kr, combo, f_mono(9.8), INPUT, TEXT, Some(BORDER));
        p.text(pos2(kr.right() + 12.0, sy + 11.0), Align2::LEFT_CENTER, action, f_body(12.0), TEXT_2);
        sy += 31.0;
    }
}

fn fit_text(p: &egui::Painter, text: &str, font: egui::FontId, max_w: f32) -> String {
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

// ---------------------------------------------------------------------------
// Import modal and toast
// ---------------------------------------------------------------------------

fn import_modal(ctx: &egui::Context, state: &mut UiState) {
    let screen = ctx.input(|i| i.screen_rect());
    egui::Area::new(Id::new("import-modal"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let p = ui.painter().clone();
            // Full-screen click blocker and dimmer.
            let _block = ui.interact(screen, Id::new("modal-block"), Sense::click());
            p.rect_filled(screen, 0.0, rgba(4, 5, 8, 196));

            let w = 560.0f32.min(screen.width() - 32.0);
            let h = 300.0f32;
            let card = Rect::from_center_size(screen.center(), vec2(w, h));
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
            let desc = "Paste a folder with project.json, or a single video, image or .pkg file. RustPaper copies it into your local library without touching the original.";
            let galley = p.layout(desc.to_string(), f_body(12.3), TEXT_2, right - x);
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
                p.text(
                    pos2(x, hint_y),
                    Align2::LEFT_TOP,
                    "Original files stay untouched. Existing folders are never overwritten.",
                    f_body(11.5),
                    MUTED,
                );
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

            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                state.pending_actions.push(Action::CloseImport);
            }
            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                state.pending_actions.push(Action::DoImport);
            }
        });
}

fn toast(ui: &mut egui::Ui, p: &egui::Painter, screen: Rect, state: &mut UiState) {
    let Some((text, ok)) = state.toast_visible() else {
        return;
    };
    let text = text.to_string();
    let _ = ui;
    let font = f_medium(12.5);
    let tw = widgets::text_width(p, &text, font.clone());
    let w = (tw + 56.0).min(screen.width() - 40.0);
    let rect = Rect::from_center_size(pos2(screen.center().x, screen.bottom() - 38.0), vec2(w, 38.0));
    p.rect_filled(rect.translate(vec2(0.0, 4.0)), 19.0, rgba(0, 0, 0, 110));
    p.rect_filled(rect, 19.0, Color32::from_rgb(28, 32, 41));
    p.rect_stroke(rect, 19.0, Stroke::new(1.0, BORDER_STRONG), StrokeKind::Inside);
    let dot = if ok { GREEN } else { AMBER };
    p.circle_filled(pos2(rect.left() + 20.0, rect.center().y), 3.5, dot);
    let shown = fit_text(p, &text, font.clone(), w - 56.0);
    p.text(pos2(rect.left() + 32.0, rect.center().y), Align2::LEFT_CENTER, shown, font, TEXT);
}
