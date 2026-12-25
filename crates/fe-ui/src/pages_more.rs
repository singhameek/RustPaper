//! Pages added for the v2 feature set: Playlists, Audio, Performance,
//! Customise, Editor and About. They share the layout helpers in `pages.rs`
//! and follow the same custom-painted style and scrolling behaviour.

use std::path::Path;

use eframe::egui::{self, Align2, Color32, CursorIcon, Id, Rect, Sense, Stroke, StrokeKind};
use egui::{pos2, vec2};

use crate::editor::{EditorLayerKind, EditorState, TimelineProperty, EFFECT_NAMES};
use crate::pages::{fit_lines, fit_text, page_heading, scroll_page, sidebar_width, SCROLL_TOP};
use crate::state::{Action, UiState, PLAYLIST_TYPES};
use crate::theme::*;
use crate::widgets::{self, BtnKind};

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// Runs a scrollable page body with the standard heading area.
fn page_frame(
    ui: &mut egui::Ui,
    p: &egui::Painter,
    screen: Rect,
    state: &mut UiState,
    bottom: f32,
    content: fn(&mut egui::Ui, &egui::Painter, Rect, &mut UiState),
) {
    let sb_w = sidebar_width(screen.width());
    let viewport = Rect::from_min_max(pos2(sb_w, SCROLL_TOP), screen.max);
    let max_scroll = (bottom + 8.0 - screen.height()).max(0.0);
    scroll_page(ui, p, screen, viewport, max_scroll, state, content);
}

/// Splits the content width into a left and a right card column.
fn columns(screen: Rect, left_fraction: f32) -> (f32, f32, f32, f32, f32) {
    let w = screen.width();
    let content_x = sidebar_width(w) + 28.0;
    let right = w - 28.0;
    let total_w = (right - content_x).max(200.0);
    let gap = 20.0;
    let left_w = ((total_w - gap) * left_fraction).floor().max(200.0);
    let right_x = content_x + left_w + gap;
    let right_w = (right - right_x).max(200.0);
    (content_x, left_w, right_x, right_w, total_w)
}

fn card(p: &egui::Painter, rect: Rect, title: &str, subtitle: &str) {
    p.rect_filled(rect, 16.0, CARD);
    p.rect_stroke(rect, 16.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    p.text(
        pos2(rect.left() + 18.0, rect.top() + 16.0),
        Align2::LEFT_TOP,
        title,
        f_semibold(16.0),
        TEXT,
    );
    if !subtitle.is_empty() {
        let sub = fit_text(p, subtitle, f_body(12.0), rect.width() - 36.0);
        p.text(
            pos2(rect.left() + 18.0, rect.top() + 40.0),
            Align2::LEFT_TOP,
            sub,
            f_body(12.0),
            TEXT_2,
        );
    }
}

fn section(p: &egui::Painter, card_rect: Rect, y: f32, label: &str) {
    p.text(
        pos2(card_rect.left() + 18.0, card_rect.top() + y),
        Align2::LEFT_TOP,
        label,
        f_mono(9.0),
        MUTED,
    );
}

/// A single-line text field painted inside `rect`, bound to `value`.
fn text_field(
    ui: &mut egui::Ui,
    p: &egui::Painter,
    rect: Rect,
    value: &mut String,
    id: Id,
    hint: &str,
    mono: bool,
) {
    if rect.width() < 24.0 || rect.height() < 12.0 {
        return;
    }
    p.rect_filled(rect, 9.0, INPUT);
    p.rect_stroke(rect, 9.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    let font = if mono { f_mono(11.0) } else { f_body(12.5) };
    let edit_rect = Rect::from_min_max(
        pos2(rect.left() + 10.0, rect.top() + 4.0),
        pos2(rect.right() - 8.0, rect.bottom() - 4.0),
    );
    ui.put(
        edit_rect,
        egui::TextEdit::singleline(value)
            .id(id)
            .frame(false)
            .font(font.clone())
            .text_color(TEXT)
            .hint_text(egui::RichText::new(hint).color(MUTED).font(font))
            .margin(egui::Margin::ZERO)
            .vertical_align(egui::Align::Center)
            .desired_width(f32::INFINITY),
    );
}

/// Paints a chip button; returns true when clicked.
fn chip_button(
    ui: &mut egui::Ui,
    p: &egui::Painter,
    rect: Rect,
    label: &str,
    active: bool,
    accent: Color32,
    id: Id,
) -> bool {
    let resp = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let (fill, border, text) = if active {
        (with_alpha(accent, 36), Some(with_alpha(accent, 145)), TEXT)
    } else if resp.hovered() {
        (Color32::from_rgb(24, 27, 35), Some(BORDER_STRONG), TEXT)
    } else {
        (Color32::TRANSPARENT, Some(BORDER), TEXT_2)
    };
    widgets::chip(p, rect, label, f_medium(12.0), fill, text, border);
    resp.clicked()
}

/// Paints an accent-aware button; returns true when clicked.
fn accent_button(
    ui: &mut egui::Ui,
    p: &egui::Painter,
    rect: Rect,
    label: &str,
    accent: Color32,
    id: Id,
    primary: bool,
) -> bool {
    let resp = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let hovered = resp.hovered();
    if primary {
        let fill = if resp.is_pointer_button_down_on() {
            with_alpha(accent, 220)
        } else if hovered {
            mix_color(accent, Color32::WHITE, 0.14)
        } else {
            accent
        };
        p.rect_filled(rect, rect.height() * 0.5, fill);
        p.text(
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            f_semibold(12.5),
            accent_text_color(accent),
        );
    } else {
        let fill = if hovered {
            Color32::from_rgb(38, 43, 55)
        } else {
            RAISED
        };
        p.rect_filled(rect, rect.height() * 0.5, fill);
        p.rect_stroke(
            rect,
            rect.height() * 0.5,
            Stroke::new(1.0, if hovered { BORDER_STRONG } else { BORDER }),
            StrokeKind::Inside,
        );
        p.text(
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            f_semibold(12.5),
            TEXT,
        );
    }
    resp.clicked()
}

/// Toggle styled with the accent colour; returns true when clicked.
fn accent_toggle(
    ui: &mut egui::Ui,
    p: &egui::Painter,
    rect: Rect,
    on: bool,
    accent: Color32,
    id: Id,
) -> bool {
    let hit = Rect::from_center_size(rect.center(), rect.size() + vec2(8.0, 10.0));
    let resp = ui
        .interact(hit, id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let hovered = resp.hovered();
    let bg = if on {
        if hovered {
            mix_color(accent, Color32::WHITE, 0.14)
        } else {
            accent
        }
    } else if hovered {
        Color32::from_rgb(48, 55, 69)
    } else {
        Color32::from_rgb(36, 41, 52)
    };
    p.rect_filled(rect, rect.height() * 0.5, bg);
    let r = rect.height() * 0.5 - 3.0;
    let cx = if on {
        rect.right() - rect.height() * 0.5
    } else {
        rect.left() + rect.height() * 0.5
    };
    p.circle_filled(
        pos2(cx, rect.center().y),
        r,
        if on {
            accent_text_color(accent)
        } else {
            Color32::from_rgb(160, 168, 183)
        },
    );
    resp.clicked()
}

/// One settings row with a label, description and toggle. Returns true when
/// the toggle was clicked.
#[allow(clippy::too_many_arguments)]
fn toggle_row(
    ui: &mut egui::Ui,
    p: &egui::Painter,
    card_rect: Rect,
    y: f32,
    label: &str,
    desc: &str,
    on: bool,
    accent: Color32,
    id: Id,
) -> bool {
    let x = card_rect.left() + 18.0;
    let w = card_rect.width() - 36.0;
    let max_w = (w - 54.0).max(60.0);
    p.text(
        pos2(x, card_rect.top() + y),
        Align2::LEFT_TOP,
        fit_text(p, label, f_medium(13.2), max_w),
        f_medium(13.2),
        TEXT,
    );
    if !desc.is_empty() {
        p.text(
            pos2(x, card_rect.top() + y + 19.0),
            Align2::LEFT_TOP,
            fit_text(p, desc, f_body(11.5), max_w),
            f_body(11.5),
            TEXT_2,
        );
    }
    let tr = Rect::from_min_size(
        pos2(card_rect.right() - 18.0 - 36.0, card_rect.top() + y + 4.0),
        vec2(36.0, 20.0),
    );
    accent_toggle(ui, p, tr, on, accent, id)
}

/// Horizontal slider returning the new 0..1 fraction on click or when a drag
/// finishes. The dragged preview is kept in egui temporary memory so the
/// config is only written once per interaction.
fn fraction_slider(
    ui: &mut egui::Ui,
    p: &egui::Painter,
    track: Rect,
    value: f32,
    accent: Color32,
    id: Id,
) -> Option<f32> {
    let value = if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let hit = Rect::from_min_max(
        pos2(track.left() - 10.0, track.top() - 14.0),
        pos2(track.right() + 10.0, track.bottom() + 14.0),
    );
    let resp = ui
        .interact(hit, id, Sense::click_and_drag())
        .on_hover_cursor(CursorIcon::PointingHand);
    let preview_id = id.with("preview");
    let mut shown = ui.data(|d| d.get_temp::<f32>(preview_id)).unwrap_or(value);
    let mut commit = None;
    if resp.clicked() || resp.dragged() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let t = ((pos.x - track.left()) / track.width().max(1.0)).clamp(0.0, 1.0);
            shown = t;
            ui.data_mut(|d| d.insert_temp(preview_id, t));
            if resp.clicked() && !resp.dragged() {
                commit = Some(t);
                ui.data_mut(|d| d.remove_temp::<f32>(preview_id));
            }
        }
    } else if resp.drag_stopped() {
        let t = ui
            .data_mut(|d| d.remove_temp::<f32>(preview_id))
            .unwrap_or(shown);
        shown = t;
        commit = Some(t);
    } else if ui
        .data(|d| d.get_temp::<f32>(preview_id))
        .is_some()
        && !resp.is_pointer_button_down_on()
    {
        ui.data_mut(|d| d.remove_temp::<f32>(preview_id));
    }
    p.rect_filled(track, track.height() * 0.5, Color32::from_rgb(40, 46, 58));
    let fill_w = (track.width() * shown).max(track.height());
    p.rect_filled(
        Rect::from_min_size(track.min, vec2(fill_w, track.height())),
        track.height() * 0.5,
        accent,
    );
    let kx = track.left() + track.width() * shown;
    let ky = track.center().y;
    if resp.hovered() || resp.dragged() {
        p.circle_filled(pos2(kx, ky), 11.0, with_alpha(accent, 48));
    }
    p.circle_filled(pos2(kx, ky), 7.0, Color32::from_rgb(255, 247, 240));
    p.circle_stroke(pos2(kx, ky), 7.0, Stroke::new(2.0, accent));
    commit
}

/// Draws a labelled slider row inside a card. Returns the committed 0..1
/// fraction on click or drag release.
#[allow(clippy::too_many_arguments)]
fn labelled_slider(
    ui: &mut egui::Ui,
    p: &egui::Painter,
    card_rect: Rect,
    y: f32,
    label: &str,
    value_text: &str,
    fraction: f32,
    accent: Color32,
    id: Id,
) -> Option<f32> {
    let x = card_rect.left() + 18.0;
    let w = card_rect.width() - 36.0;
    p.text(
        pos2(x, card_rect.top() + y),
        Align2::LEFT_TOP,
        fit_text(p, label, f_medium(12.8), w - 90.0),
        f_medium(12.8),
        TEXT,
    );
    p.text(
        pos2(card_rect.right() - 18.0, card_rect.top() + y),
        Align2::RIGHT_TOP,
        value_text,
        f_mono(10.5),
        TEXT_2,
    );
    let track = Rect::from_min_size(
        pos2(x, card_rect.top() + y + 28.0),
        vec2(w.max(80.0), 6.0),
    );
    fraction_slider(ui, p, track, fraction, accent, id)
}

/// Flowing row of chips that wraps at `right`.
struct ChipFlow {
    x: f32,
    y: f32,
    left: f32,
    right: f32,
}

impl ChipFlow {
    fn new(left: f32, top: f32, right: f32) -> Self {
        Self {
            x: left,
            y: top,
            left,
            right,
        }
    }

    fn chip(
        &mut self,
        ui: &mut egui::Ui,
        p: &egui::Painter,
        text: &str,
        active: bool,
        accent: Color32,
        id: Id,
    ) -> bool {
        let width = (widgets::text_width(p, text, f_medium(12.0)) + 24.0)
            .min((self.right - self.left).max(40.0));
        if self.x + width > self.right && self.x > self.left {
            self.x = self.left;
            self.y += 32.0;
        }
        let rect = Rect::from_min_size(pos2(self.x, self.y), vec2(width, 26.0));
        let clicked = chip_button(ui, p, rect, text, active, accent, id);
        self.x += width + 6.0;
        clicked
    }

    fn end_y(&self) -> f32 {
        self.y + 26.0
    }
}

fn hhmm(minute: u16) -> String {
    let m = minute.min(1440);
    format!("{:02}:{:02}", m / 60, m % 60)
}

fn days_label(days: &[u8]) -> String {
    if days.is_empty() {
        return "Every day".into();
    }
    let names = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let set: Vec<String> = days
        .iter()
        .filter(|d| **d < 7)
        .map(|d| names[*d as usize].to_string())
        .collect();
    if set == ["Mon", "Tue", "Wed", "Thu", "Fri"] {
        return "Weekdays".into();
    }
    if set == ["Sat", "Sun"] {
        return "Weekends".into();
    }
    if set.len() == 7 {
        return "Every day".into();
    }
    set.join(" ")
}

fn action_label(action: &fe_core::AppAction) -> String {
    match action {
        fe_core::AppAction::Pause => "Pause".into(),
        fe_core::AppAction::Play => "Play".into(),
        fe_core::AppAction::Throttle(fps) => format!(
            "Throttle {} FPS",
            (*fps).clamp(fe_core::MIN_THROTTLE_FPS, fe_core::MAX_THROTTLE_FPS)
        ),
    }
}

fn type_label(kind: &str) -> &str {
    match kind {
        "video" => "Video",
        "web" => "Web",
        "scene" => "Scene",
        "image" => "Image",
        "application" => "App",
        other => other,
    }
}

// ---------------------------------------------------------------------------
// Playlists
// ---------------------------------------------------------------------------

pub fn playlists_page(ui: &mut egui::Ui, p: &egui::Painter, screen: Rect, state: &mut UiState) {
    let (content_x, _, right_x, right_w, _) = columns(screen, 0.40);
    let all_monitors = state.monitors.len();
    page_heading(
        p,
        content_x,
        "Playlists",
        &format!(
            "{} playlists · timed rotation with shuffle, per-monitor assignment, tags and filters",
            state.config.playlists.len()
        ),
        right_x + right_w - content_x,
    );
    let _ = all_monitors;
    page_frame(ui, p, screen, state, 800.0, playlists_content);
}

fn playlists_content(ui: &mut egui::Ui, p: &egui::Painter, screen: Rect, state: &mut UiState) {
    let (content_x, left_w, right_x, right_w, _) = columns(screen, 0.40);
    let accent = accent_for(&state.config);

    // ---- Playlist list card ----
    let list = Rect::from_min_size(pos2(content_x, 104.0), vec2(left_w, 520.0));
    card(p, list, "Your playlists", "Each playlist rotates its wallpapers on a timer.");
    section(p, list, 74.0, "PLAYLISTS");
    let names: Vec<String> = state.config.playlists.keys().cloned().collect();
    let mut y = list.top() + 98.0;
    if names.is_empty() {
        p.text(
            pos2(list.left() + 18.0, y),
            Align2::LEFT_TOP,
            "No playlists yet. Create one below from your selected wallpaper.",
            f_body(12.0),
            MUTED,
        );
    }
    for name in &names {
        if y + 44.0 > list.bottom() - 56.0 {
            break;
        }
        let Some(pl) = state.config.playlists.get(name) else { continue };
        let selected = state.selected_playlist.as_deref() == Some(name.as_str());
        let row = Rect::from_min_size(pos2(list.left() + 12.0, y), vec2(left_w - 24.0, 42.0));
        let resp = ui
            .interact(row, Id::new(("playlist-row", name)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        if selected {
            p.rect_filled(row, 10.0, Color32::from_rgb(28, 32, 41));
            p.rect_stroke(row, 10.0, Stroke::new(1.0, with_alpha(accent, 90)), StrokeKind::Inside);
        } else if resp.hovered() {
            p.rect_filled(row, 10.0, Color32::from_rgb(25, 28, 36));
        }
        p.text(
            pos2(row.left() + 12.0, row.top() + 6.0),
            Align2::LEFT_TOP,
            fit_text(p, name, f_semibold(13.5), row.width() - 60.0),
            f_semibold(13.5),
            TEXT,
        );
        let sub = format!(
            "{} items · every {}s · shuffle {}",
            pl.items.len(),
            pl.interval_secs,
            if pl.shuffle { "on" } else { "off" }
        );
        p.text(
            pos2(row.left() + 12.0, row.top() + 24.0),
            Align2::LEFT_TOP,
            fit_text(p, &sub, f_body(11.0), row.width() - 60.0),
            f_body(11.0),
            TEXT_2,
        );
        // Remove button (painted x)
        let xr = Rect::from_min_size(pos2(row.right() - 32.0, row.top() + 9.0), vec2(24.0, 24.0));
        let xresp = ui
            .interact(xr, Id::new(("playlist-del", name)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let xc = if xresp.hovered() { RED } else { MUTED };
        p.line_segment([pos2(xr.center().x - 4.5, xr.center().y - 4.5), pos2(xr.center().x + 4.5, xr.center().y + 4.5)], Stroke::new(1.6, xc));
        p.line_segment([pos2(xr.center().x + 4.5, xr.center().y - 4.5), pos2(xr.center().x - 4.5, xr.center().y + 4.5)], Stroke::new(1.6, xc));
        if xresp.clicked() {
            state.pending_actions.push(Action::RemovePlaylist(name.clone()));
        } else if resp.clicked() {
            state.pending_actions.push(Action::SelectPlaylist(name.clone()));
        }
        y += 48.0;
    }
    // New playlist row
    let new_rect = Rect::from_min_size(pos2(list.left() + 18.0, list.bottom() - 46.0), vec2((left_w - 36.0 - 88.0).max(60.0), 34.0));
    text_field(ui, p, new_rect, &mut state.new_playlist_name, Id::new("new-playlist-name"), "New playlist name", false);
    let create_rect = Rect::from_min_size(pos2(new_rect.right() + 8.0, list.bottom() - 46.0), vec2(80.0, 34.0));
    if accent_button(ui, p, create_rect, "Create", accent, Id::new("new-playlist-create"), true) {
        state.pending_actions.push(Action::AddPlaylist(state.new_playlist_name.clone()));
    }

    // ---- Playlist editor card ----
    let editor = Rect::from_min_size(pos2(right_x, 104.0), vec2(right_w, 672.0));
    let Some(pl_name) = state.selected_playlist.clone() else {
        card(p, editor, "Playlist editor", "Select or create a playlist to edit it.");
        return;
    };
    let Some(pl) = state.config.playlists.get(&pl_name).cloned() else {
        card(p, editor, "Playlist editor", "Select or create a playlist to edit it.");
        return;
    };
    let title = format!("Playlist · {pl_name}");
    card(p, editor, &title, "Add wallpapers, set the timer, filter by tag or type and assign it to a monitor.");
    let x = editor.left() + 18.0;
    let inner_w = editor.width() - 36.0;

    // Assign to monitor
    section(p, editor, 76.0, "ASSIGN TO MONITOR");
    let mut flow = ChipFlow::new(x, editor.top() + 96.0, editor.right() - 18.0);
    let assigned_value = format!("playlist:{pl_name}");
    for m in state.monitors.clone() {
        let active = state.config.assignments.get(&m.id).map(String::as_str) == Some(assigned_value.as_str());
        let label = format!("Set on {}", m.name);
        if flow.chip(ui, p, &label, active, accent, Id::new(("pl-assign", &m.id))) {
            state.pending_actions.push(Action::AssignPlaylist {
                playlist: pl_name.clone(),
                monitor: m.id.clone(),
            });
        }
    }
    let mut cursor = flow.end_y() + 14.0;

    // Items
    section(p, editor, cursor - editor.top(), &format!("ITEMS  ·  {} LISTED", pl.items.len()));
    cursor += 22.0;
    let item_ids: Vec<String> = pl.items.iter().take(5).cloned().collect();
    for (index, id) in item_ids.iter().enumerate() {
        let row_y = cursor;
        let title = state
            .wallpaper(id)
            .map(|w| w.title.clone())
            .unwrap_or_else(|| format!("{id} (not in library)"));
        p.circle_filled(pos2(x + 5.0, row_y + 12.0), 2.5, accent);
        p.text(
            pos2(x + 16.0, row_y + 12.0),
            Align2::LEFT_CENTER,
            fit_text(p, &title, f_medium(12.5), inner_w - 110.0),
            f_medium(12.5),
            TEXT,
        );
        p.text(
            pos2(x + inner_w - 86.0, row_y + 12.0),
            Align2::RIGHT_CENTER,
            format!("{}", index + 1),
            f_mono(9.5),
            MUTED,
        );
        let rm = Rect::from_min_size(pos2(x + inner_w - 76.0, row_y), vec2(76.0, 24.0));
        if accent_button(ui, p, rm, "Remove", accent, Id::new(("pl-rm-item", index, &pl_name)), false) {
            state.pending_actions.push(Action::PlaylistRemoveItem {
                playlist: pl_name.clone(),
                index,
            });
        }
        cursor += 28.0;
    }
    if pl.items.len() > 5 {
        p.text(
            pos2(x, cursor + 2.0),
            Align2::LEFT_TOP,
            format!("+ {} more", pl.items.len() - 5),
            f_body(11.0),
            MUTED,
        );
        cursor += 20.0;
    }

    // Add wallpapers not yet in the playlist
    cursor += 10.0;
    section(p, editor, cursor - editor.top(), "ADD WALLPAPER");
    cursor += 20.0;
    let mut flow = ChipFlow::new(x, cursor, editor.right() - 18.0);
    for w in state.wallpapers.clone() {
        if pl.items.contains(&w.id) {
            continue;
        }
        let label = format!("+ {}", w.title);
        if flow.chip(ui, p, &label, false, accent, Id::new(("pl-add-item", &pl_name, &w.id))) {
            state.pending_actions.push(Action::PlaylistAddItem {
                playlist: pl_name.clone(),
                item: w.id.clone(),
            });
        }
    }
    cursor = flow.end_y() + 12.0;

    // Timing
    section(p, editor, cursor - editor.top(), &format!("TIMING  ·  EVERY {}s", pl.interval_secs));
    cursor += 20.0;
    let mut flow = ChipFlow::new(x, cursor, editor.right() - 18.0);
    for (label, secs) in [("30s", 30u64), ("1m", 60), ("5m", 300), ("15m", 900), ("1h", 3600)] {
        if flow.chip(ui, p, label, pl.interval_secs == secs, accent, Id::new(("pl-interval", label))) {
            state.pending_actions.push(Action::PlaylistSetInterval {
                playlist: pl_name.clone(),
                secs,
            });
        }
    }
    cursor = flow.end_y() + 6.0;
    if toggle_row(
        ui,
        p,
        editor,
        cursor - editor.top() + 2.0,
        "Shuffle order",
        "Deterministic shuffle so every restart visits the same order.",
        pl.shuffle,
        accent,
        Id::new("pl-shuffle"),
    ) {
        state.pending_actions.push(Action::PlaylistToggleShuffle {
            playlist: pl_name.clone(),
        });
    }
    cursor += 58.0;

    // Filters
    section(p, editor, cursor - editor.top(), "TAG FILTER  ·  ONLY WALLPAPERS WITH ANY SELECTED TAG");
    cursor += 20.0;
    let mut flow = ChipFlow::new(x, cursor, editor.right() - 18.0);
    let tags = state.available_tags();
    for tag in &tags {
        let key = tag.to_ascii_lowercase();
        let active = pl.tags.iter().any(|t| t == &key);
        if flow.chip(ui, p, tag, active, accent, Id::new(("pl-tag", &pl_name, &key))) {
            state.pending_actions.push(Action::PlaylistToggleTag {
                playlist: pl_name.clone(),
                tag: tag.clone(),
            });
        }
    }
    cursor = flow.end_y() + 12.0;

    section(p, editor, cursor - editor.top(), "TYPE FILTER  ·  ONLY SELECTED WALLPAPER TYPES");
    cursor += 20.0;
    let mut flow = ChipFlow::new(x, cursor, editor.right() - 18.0);
    for kind in PLAYLIST_TYPES {
        let active = pl.types.iter().any(|t| t == kind);
        if flow.chip(ui, p, type_label(kind), active, accent, Id::new(("pl-type", &pl_name, kind))) {
            state.pending_actions.push(Action::PlaylistToggleType {
                playlist: pl_name.clone(),
                kind: kind.to_string(),
            });
        }
    }
    cursor = flow.end_y() + 10.0;

    // Summary line
    let matching = pl
        .items
        .iter()
        .filter(|id| {
            state
                .wallpaper(id)
                .map(|w| {
                    let tags_ok = pl.tags.is_empty()
                        || pl.tags.iter().any(|t| w.tags.iter().any(|wt| wt.eq_ignore_ascii_case(t)));
                    let types_ok = pl.types.is_empty() || pl.types.iter().any(|t| t == w.kind.as_str());
                    tags_ok && types_ok
                })
                .unwrap_or(false)
        })
        .count();
    let summary = format!(
        "{matching} of {} listed wallpapers match the filters and will play.",
        pl.items.len()
    );
    p.text(
        pos2(x, cursor + 6.0),
        Align2::LEFT_TOP,
        fit_text(p, &summary, f_body(11.5), inner_w),
        f_body(11.5),
        MUTED,
    );
    let _ = list.bottom();
}

// ---------------------------------------------------------------------------
// Audio
// ---------------------------------------------------------------------------

pub fn audio_page(ui: &mut egui::Ui, p: &egui::Painter, screen: Rect, state: &mut UiState) {
    let (content_x, _, _, _, total_w) = columns(screen, 0.52);
    page_heading(
        p,
        content_x,
        "Audio",
        "System loopback and microphone levels (WASAPI on Windows) drive web and scene wallpapers",
        total_w,
    );
    page_frame(ui, p, screen, state, 900.0, audio_content);
}

fn audio_content(ui: &mut egui::Ui, p: &egui::Painter, screen: Rect, state: &mut UiState) {
    let (content_x, left_w, right_x, right_w, total_w) = columns(screen, 0.52);
    let accent = accent_for(&state.config);
    let gain = state.config.audio.gain;

    // ---- Capture card ----
    let capture = Rect::from_min_size(pos2(content_x, 104.0), vec2(left_w, 560.0));
    card(p, capture, "Capture sources", "Capture is local: levels stay on this PC and feed the 128-bin spectrum.");
    if toggle_row(ui, p, capture, 76.0, "System audio (loopback)", "Hear what is playing: music, games and calls.", state.config.audio.loopback, accent, Id::new("audio-loopback")) {
        state.pending_actions.push(Action::SetAudioLoopback(!state.config.audio.loopback));
    }
    if toggle_row(ui, p, capture, 134.0, "Microphone", "Use the default or named capture device as the audio source.", state.config.audio.microphone, accent, Id::new("audio-mic")) {
        state.pending_actions.push(Action::SetAudioMicrophone(!state.config.audio.microphone));
    }
    section(p, capture, 200.0, "INPUT GAIN");
    if let Some(t) = labelled_slider(ui, p, capture, 220.0, "Gain", &format!("{gain:.2}×"), gain / 4.0, accent, Id::new("audio-gain")) {
        state.pending_actions.push(Action::SetAudioGain(t * 4.0));
    }
    section(p, capture, 292.0, "PLAYBACK DEVICE (OPTIONAL)");
    let dev_rect = Rect::from_min_size(pos2(capture.left() + 18.0, capture.top() + 314.0), vec2((left_w - 36.0 - 76.0).max(60.0), 34.0));
    text_field(ui, p, dev_rect, &mut state.audio_device_input, Id::new("audio-device"), "Default render device", true);
    let apply_rect = Rect::from_min_size(pos2(dev_rect.right() + 8.0, capture.top() + 314.0), vec2(68.0, 34.0));
    if accent_button(ui, p, apply_rect, "Apply", accent, Id::new("audio-device-apply"), false) {
        state.pending_actions.push(Action::SetAudioDevice(state.audio_device_input.clone()));
    }
    section(p, capture, 372.0, "MICROPHONE DEVICE (OPTIONAL)");
    let mic_rect = Rect::from_min_size(pos2(capture.left() + 18.0, capture.top() + 394.0), vec2((left_w - 36.0 - 76.0).max(60.0), 34.0));
    text_field(ui, p, mic_rect, &mut state.mic_device_input, Id::new("audio-mic-device"), "Default capture device", true);
    let mic_apply = Rect::from_min_size(pos2(mic_rect.right() + 8.0, capture.top() + 394.0), vec2(68.0, 34.0));
    if accent_button(ui, p, mic_apply, "Apply", accent, Id::new("audio-mic-apply"), false) {
        state.pending_actions.push(Action::SetMicrophoneDevice(state.mic_device_input.clone()));
    }
    let note = "Leave a device empty to use the Windows default. Device ids or friendly names are matched case-insensitively; a stale id falls back to the default.";
    let galley = fit_lines(p, note, f_body(11.5), MUTED, left_w - 36.0, 46.0);
    p.galley(pos2(capture.left() + 18.0, capture.top() + 452.0), galley, MUTED);
    p.text(
        pos2(capture.left() + 18.0, capture.bottom() - 30.0),
        Align2::LEFT_TOP,
        fit_text(p, "WASAPI loopback and microphone capture are Windows-only.", f_mono(9.0), left_w - 36.0),
        f_mono(9.0),
        MUTED,
    );

    // ---- Spectrum preview card ----
    let spectrum = Rect::from_min_size(pos2(right_x, 104.0), vec2(right_w, 560.0));
    card(p, spectrum, "Live spectrum", "Preview of the shared 128-bin spectrum that wallpapers listen to.");
    let area = Rect::from_min_size(pos2(spectrum.left() + 18.0, spectrum.top() + 76.0), vec2(right_w - 36.0, 220.0));
    p.rect_filled(area, 12.0, INPUT);
    p.rect_stroke(area, 12.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    let time = ui.input(|i| i.time) as f32;
    let bars = 56usize;
    let gap = 2.0;
    let bar_w = ((area.width() - 24.0) / bars as f32 - gap).max(1.5);
    for i in 0..bars {
        let t = i as f32 / bars as f32;
        let wobble = ((t * 11.0 + time * 1.7).sin() * 0.5 + 0.5) * (1.0 - t * 0.5);
        let pulse = ((time * 4.0 + i as f32 * 0.6).sin().abs()) * 0.25;
        let level = (0.08 + 0.62 * wobble + pulse * (1.0 - t)).clamp(0.04, 1.0);
        let h = (area.height() - 28.0) * level;
        let x = area.left() + 12.0 + i as f32 * (bar_w + gap);
        let bar = Rect::from_min_max(
            pos2(x, area.bottom() - 14.0 - h),
            pos2(x + bar_w, area.bottom() - 14.0),
        );
        let color = mix_color(accent, TEAL, t);
        p.rect_filled(bar, 1.5, with_alpha(color, 210));
    }
    p.line_segment(
        [pos2(area.left() + 12.0, area.bottom() - 12.0), pos2(area.right() - 12.0, area.bottom() - 12.0)],
        Stroke::new(1.0, with_alpha(accent, 70)),
    );
    let facts = [
        ("Bins", "128 log-spaced · 30 Hz – 18 kHz"),
        ("Analysis", "Hann-windowed FFT with attack/release smoothing"),
        ("Sources", "Loopback + microphone mixed on Windows"),
        ("Consumers", "Web audio bridge · scene particles and pulse effects"),
    ];
    let mut fy = spectrum.top() + 322.0;
    for (k, v) in facts {
        p.text(pos2(spectrum.left() + 18.0, fy), Align2::LEFT_TOP, k, f_mono(9.0), MUTED);
        p.text(
            pos2(spectrum.left() + 18.0, fy + 15.0),
            Align2::LEFT_TOP,
            fit_text(p, v, f_body(12.3), right_w - 36.0),
            f_body(12.3),
            TEXT,
        );
        fy += 48.0;
    }

    // ---- How it works card ----
    let how = Rect::from_min_size(pos2(content_x, 684.0), vec2(total_w, 180.0));
    card(p, how, "How audio reactivity works", "");
    let lines = [
        "1. RustPaper captures the Windows audio mix (and/or the microphone) and measures it with a Hann-windowed FFT.",
        "2. The 128 log-spaced bins are shared through one AudioBus with every wallpaper engine, capped at 0..1.",
        "3. Web wallpapers receive the bins through wallpaperRegisterAudioListener; scene layers map bass, mid and treble bands to pulse, particles and brightness.",
    ];
    let mut ly = how.top() + 62.0;
    for line in lines {
        let galley = fit_lines(p, line, f_body(12.2), TEXT_2, total_w - 36.0, 22.0);
        p.galley(pos2(how.left() + 18.0, ly), galley, TEXT_2);
        ly += 36.0;
    }
}

// ---------------------------------------------------------------------------
// Performance
// ---------------------------------------------------------------------------

pub fn performance_page(ui: &mut egui::Ui, p: &egui::Painter, screen: Rect, state: &mut UiState) {
    let (content_x, _, _, _, total_w) = columns(screen, 0.46);
    page_heading(
        p,
        content_x,
        "Performance",
        &format!(
            "{} FPS cap · GPU preference, reduced motion, pause on covered monitor and per-app rules",
            state.config.effective_fps_cap()
        ),
        total_w,
    );
    page_frame(ui, p, screen, state, 900.0, performance_content);
}

fn performance_content(ui: &mut egui::Ui, p: &egui::Painter, screen: Rect, state: &mut UiState) {
    let (content_x, left_w, right_x, right_w, total_w) = columns(screen, 0.46);
    let accent = accent_for(&state.config);

    // ---- Rendering card ----
    let render = Rect::from_min_size(pos2(content_x, 104.0), vec2(left_w, 560.0));
    card(p, render, "Rendering", "Adapter choice, motion and frame pacing for every wallpaper engine.");
    section(p, render, 76.0, "GPU PREFERENCE");
    let mut flow = ChipFlow::new(render.left() + 18.0, render.top() + 96.0, render.right() - 18.0);
    let gpu_options = [
        ("Auto", fe_core::GpuPreference::Auto),
        ("High performance", fe_core::GpuPreference::HighPerformance),
        ("Low power", fe_core::GpuPreference::LowPower),
        ("Software", fe_core::GpuPreference::Software),
    ];
    for (label, gpu) in gpu_options {
        let active = state.config.performance.gpu == gpu;
        if flow.chip(ui, p, label, active, accent, Id::new(("gpu", label))) {
            state.pending_actions.push(Action::SetGpu(gpu));
        }
    }
    let mut y = flow.end_y() - render.top() + 16.0;
    if toggle_row(ui, p, render, y, "Reduced motion", "Calms particle motion and disables extra animation.", state.config.performance.reduced_motion, accent, Id::new("perf-reduced-motion")) {
        state.pending_actions.push(Action::SetReducedMotion(!state.config.performance.reduced_motion));
    }
    y += 58.0;
    if toggle_row(ui, p, render, y, "Pause when covered by a window", "Pause when a normal or maximized window hides the monitor.", state.config.performance.pause_on_covered, accent, Id::new("perf-covered")) {
        state.pending_actions.push(Action::SetPauseOnCovered(!state.config.performance.pause_on_covered));
    }
    y += 66.0;
    section(p, render, y, "IDLE FRAME RATE");
    let idle = state.config.performance.idle_fps;
    if let Some(t) = labelled_slider(ui, p, render, y + 20.0, "Frames per second while idle (1–60)", &format!("{idle} FPS"), (idle.saturating_sub(1)) as f32 / 59.0, accent, Id::new("perf-idle-fps")) {
        state.pending_actions.push(Action::SetIdleFps((1.0 + t * 59.0).round() as u32));
    }
    y += 86.0;
    let note = "Fullscreen, lock screen and battery pause rules live on the Settings page. The frame-rate cap slider is there too.";
    let galley = fit_lines(p, note, f_body(11.5), MUTED, left_w - 36.0, 46.0);
    p.galley(pos2(render.left() + 18.0, render.top() + y), galley, MUTED);

    // ---- App rules card ----
    let right_h = 560.0;
    let rules = Rect::from_min_size(pos2(right_x, 104.0), vec2(right_w, right_h));
    card(p, rules, "Per-app rules", "Pause, play or throttle while an app is in front. First matching rule wins.");
    section(p, rules, 76.0, &format!("RULES  ·  {}", state.config.rules.apps.len()));
    let apps: Vec<fe_core::AppRule> = state.config.rules.apps.iter().take(5).cloned().collect();
    let mut ry = rules.top() + 100.0;
    if apps.is_empty() {
        p.text(pos2(rules.left() + 18.0, ry), Align2::LEFT_TOP, "No app rules yet. Add one below.", f_body(12.0), MUTED);
    }
    for (index, rule) in apps.iter().enumerate() {
        let row = Rect::from_min_size(pos2(rules.left() + 12.0, ry), vec2(right_w - 24.0, 44.0));
        p.rect_filled(row, 10.0, Color32::from_rgb(19, 22, 28));
        let name = if rule.process.is_empty() { format!("\"{}\" in title", rule.title_contains) } else if rule.title_contains.is_empty() { rule.process.clone() } else { format!("{} · {}", rule.process, rule.title_contains) };
        p.text(pos2(row.left() + 10.0, row.top() + 6.0), Align2::LEFT_TOP, fit_text(p, &name, f_medium(12.5), row.width() - 190.0), f_medium(12.5), TEXT);
        let detail = match &rule.action {
            fe_core::AppAction::Throttle(fps) => format!("Throttle to {} FPS", (*fps).min(240)),
            other => action_label(other),
        };
        p.text(pos2(row.left() + 10.0, row.top() + 24.0), Align2::LEFT_TOP, detail, f_body(11.0), TEXT_2);
        let act = Rect::from_min_size(pos2(row.right() - 168.0, row.top() + 9.0), vec2(108.0, 26.0));
        if accent_button(ui, p, act, &action_label(&rule.action), accent, Id::new(("app-rule-cycle", index)), false) {
            state.pending_actions.push(Action::CycleAppRuleAction(index));
        }
        let rm = Rect::from_min_size(pos2(row.right() - 52.0, row.top() + 9.0), vec2(44.0, 26.0));
        if accent_button(ui, p, rm, "Del", accent, Id::new(("app-rule-del", index)), false) {
            state.pending_actions.push(Action::RemoveAppRule(index));
        }
        ry += 50.0;
    }
    let add_y = rules.bottom() - 174.0;
    section(p, rules, add_y - rules.top(), "ADD RULE");
    let field_w = ((right_w - 36.0 - 8.0) / 2.0).max(60.0);
    let proc_rect = Rect::from_min_size(pos2(rules.left() + 18.0, add_y + 22.0), vec2(field_w, 34.0));
    text_field(ui, p, proc_rect, &mut state.new_app_process, Id::new("app-rule-process"), "Process, e.g. game.exe", false);
    let title_rect = Rect::from_min_size(pos2(proc_rect.right() + 8.0, add_y + 22.0), vec2(field_w, 34.0));
    text_field(ui, p, title_rect, &mut state.new_app_title, Id::new("app-rule-title"), "Window title contains", false);
    let action_names = ["Pause", "Play", "Throttle"];
    let action_btn = Rect::from_min_size(pos2(rules.left() + 18.0, add_y + 66.0), vec2(110.0, 34.0));
    let action_text = match state.new_app_action {
        0 => "Action: Pause".to_string(),
        1 => "Action: Play".to_string(),
        _ => format!("Action: {} FPS", state.new_app_fps),
    };
    let _ = action_names;
    if accent_button(ui, p, action_btn, &action_text, accent, Id::new("app-rule-action"), false) {
        state.new_app_action = (state.new_app_action + 1) % 3;
    }
    let add_btn = Rect::from_min_size(pos2(action_btn.right() + 8.0, add_y + 66.0), vec2(88.0, 34.0));
    if accent_button(ui, p, add_btn, "Add rule", accent, Id::new("app-rule-add"), true) {
        let action = match state.new_app_action {
            0 => fe_core::AppAction::Pause,
            1 => fe_core::AppAction::Play,
            _ => fe_core::AppAction::throttle(state.new_app_fps),
        };
        state.pending_actions.push(Action::AddAppRule {
            process: state.new_app_process.clone(),
            title_contains: state.new_app_title.clone(),
            action,
        });
    }
    p.text(
        pos2(rules.left() + 18.0, rules.bottom() - 46.0),
        Align2::LEFT_TOP,
        fit_text(p, "Click an action to cycle Pause → Play → Throttle 30 FPS.", f_body(11.3), right_w - 36.0),
        f_body(11.3),
        MUTED,
    );

    // ---- Notes card ----
    let notes = Rect::from_min_size(pos2(content_x, 684.0), vec2(total_w, 170.0));
    card(p, notes, "Low CPU and RAM habits", "");
    let lines = [
        "• One engine per monitor; engines pause on fullscreen apps, lock, battery (optional) and when covered.",
        "• Failed wallpapers retry with exponential backoff (500 ms → 30 s) instead of spinning.",
        "• Web wallpapers cap the DOM node arena; canvas, image and glyph caches are bounded.",
    ];
    let mut ly = notes.top() + 60.0;
    for line in lines {
        let galley = fit_lines(p, line, f_body(12.2), TEXT_2, total_w - 36.0, 22.0);
        p.galley(pos2(notes.left() + 18.0, ly), galley, TEXT_2);
        ly += 32.0;
    }
}

// ---------------------------------------------------------------------------
// Customise
// ---------------------------------------------------------------------------

pub fn customise_page(ui: &mut egui::Ui, p: &egui::Painter, screen: Rect, state: &mut UiState) {
    let (content_x, _, _, _, total_w) = columns(screen, 0.46);
    page_heading(
        p,
        content_x,
        "Customise",
        "Fit, alignment, brightness, colour, multi-monitor layout, time schedules and the opt-in weather rule",
        total_w,
    );
    page_frame(ui, p, screen, state, 940.0, customise_content);
}

fn customise_content(ui: &mut egui::Ui, p: &egui::Painter, screen: Rect, state: &mut UiState) {
    let (content_x, left_w, right_x, right_w, _) = columns(screen, 0.46);
    let accent = accent_for(&state.config);
    let display = state.config.display.clone();

    // ---- Display & colour card ----
    let disp = Rect::from_min_size(pos2(content_x, 104.0), vec2(left_w, 608.0));
    card(p, disp, "Display & colour", "Applied to every wallpaper through the shared playback control.");
    section(p, disp, 76.0, "FIT MODE");
    let mut flow = ChipFlow::new(disp.left() + 18.0, disp.top() + 96.0, disp.right() - 18.0);
    for (label, fit) in [("Cover", fe_core::Fit::Cover), ("Contain", fe_core::Fit::Contain), ("Fill", fe_core::Fit::Fill), ("Tile", fe_core::Fit::Tile)] {
        let active = display.fit == fit;
        if flow.chip(ui, p, label, active, accent, Id::new(("fit", label))) {
            state.pending_actions.push(Action::SetFit(fit));
        }
    }
    let mut y = flow.end_y() - disp.top() + 14.0;
    if let Some(t) = labelled_slider(ui, p, disp, y, "Horizontal alignment", &format!("{:+.2}", display.align_x), (display.align_x + 1.0) * 0.5, accent, Id::new("align-x")) {
        state.pending_actions.push(Action::SetAlignX(t * 2.0 - 1.0));
    }
    y += 62.0;
    if let Some(t) = labelled_slider(ui, p, disp, y, "Vertical alignment", &format!("{:+.2}", display.align_y), (display.align_y + 1.0) * 0.5, accent, Id::new("align-y")) {
        state.pending_actions.push(Action::SetAlignY(t * 2.0 - 1.0));
    }
    y += 62.0;
    if let Some(t) = labelled_slider(ui, p, disp, y, "Brightness", &format!("{:.2}×", display.brightness), (display.brightness - 0.1) / 1.4, accent, Id::new("brightness")) {
        state.pending_actions.push(Action::SetBrightness(0.1 + t * 1.4));
    }
    y += 62.0;
    if let Some(t) = labelled_slider(ui, p, disp, y, "Saturation", &format!("{:.2}×", display.saturation), display.saturation / 2.0, accent, Id::new("saturation")) {
        state.pending_actions.push(Action::SetSaturation(t * 2.0));
    }
    y += 62.0;
    if let Some(t) = labelled_slider(ui, p, disp, y, "Contrast", &format!("{:.2}×", display.contrast), display.contrast / 2.0, accent, Id::new("contrast")) {
        state.pending_actions.push(Action::SetContrast(t * 2.0));
    }
    y += 66.0;
    if toggle_row(ui, p, disp, y, "HDR output (where supported)", "Ask the presenter for HDR and colour-managed output.", display.hdr, accent, Id::new("hdr")) {
        state.pending_actions.push(Action::SetHdr(!display.hdr));
    }
    y += 54.0;
    section(p, disp, y, "MULTI-MONITOR");
    let mut flow = ChipFlow::new(disp.left() + 18.0, disp.top() + y + 20.0, disp.right() - 18.0);
    for (label, mode) in [("Independent", fe_core::MultiMonitorMode::Independent), ("Clone", fe_core::MultiMonitorMode::Clone), ("Span", fe_core::MultiMonitorMode::Span)] {
        let active = display.multi_monitor == mode;
        if flow.chip(ui, p, label, active, accent, Id::new(("multi-monitor", label))) {
            state.pending_actions.push(Action::SetMultiMonitor(mode));
        }
    }
    let hint_y = flow.end_y() - disp.top() + 10.0;
    let hint = match display.multi_monitor {
        fe_core::MultiMonitorMode::Independent => "Each monitor shows its own assignment.",
        fe_core::MultiMonitorMode::Clone => "Every monitor mirrors the primary monitor's wallpaper.",
        fe_core::MultiMonitorMode::Span => "One wallpaper spans the virtual desktop, cropped per monitor.",
    };
    p.text(
        pos2(disp.left() + 18.0, disp.top() + hint_y),
        Align2::LEFT_TOP,
        fit_text(p, hint, f_body(11.5), left_w - 36.0),
        f_body(11.5),
        MUTED,
    );

    // ---- Accent card ----
    let acc = Rect::from_min_size(pos2(content_x, 728.0), vec2(left_w, 180.0));
    card(p, acc, "Accent colour", "");
    let mut sx = acc.left() + 18.0;
    for (name, hex) in ACCENT_PRESETS {
        let color = accent_from_hex(hex);
        let sw = Rect::from_min_size(pos2(sx, acc.top() + 62.0), vec2(30.0, 30.0));
        let resp = ui
            .interact(sw, Id::new(("accent-swatch", name)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(format!("{name} {hex}"));
        let active = state.config.theme.accent.eq_ignore_ascii_case(hex);
        p.rect_filled(sw, 8.0, color);
        if active {
            p.rect_stroke(sw.expand(3.0), 10.0, Stroke::new(2.0, TEXT), StrokeKind::Outside);
        } else if resp.hovered() {
            p.rect_stroke(sw.expand(2.0), 9.5, Stroke::new(1.0, BORDER_STRONG), StrokeKind::Outside);
        }
        if resp.clicked() {
            state.pending_actions.push(Action::SetAccent(hex.to_string()));
        }
        sx += 38.0;
    }
    let hex_rect = Rect::from_min_size(pos2(acc.left() + 18.0, acc.top() + 116.0), vec2((left_w - 36.0 - 78.0).max(60.0), 34.0));
    text_field(ui, p, hex_rect, &mut state.accent_input, Id::new("accent-hex"), "#rrggbb", true);
    let apply_rect = Rect::from_min_size(pos2(hex_rect.right() + 8.0, acc.top() + 116.0), vec2(70.0, 34.0));
    if accent_button(ui, p, apply_rect, "Apply", accent, Id::new("accent-apply"), true) {
        state.pending_actions.push(Action::SetAccent(state.accent_input.clone()));
    }

    // ---- Time schedules card ----
    let sched = Rect::from_min_size(pos2(right_x, 104.0), vec2(right_w, 430.0));
    card(p, sched, "Time schedules", "Override the assignment at certain hours. Specific monitors beat wildcard rules.");
    section(p, sched, 76.0, &format!("SCHEDULES  ·  {}", state.config.rules.schedules.len()));
    let schedules: Vec<fe_core::ScheduleRule> = state.config.rules.schedules.iter().take(4).cloned().collect();
    let mut sy = sched.top() + 100.0;
    if schedules.is_empty() {
        p.text(pos2(sched.left() + 18.0, sy), Align2::LEFT_TOP, "No schedules yet. Add one below.", f_body(12.0), MUTED);
    }
    for (index, rule) in schedules.iter().enumerate() {
        let row = Rect::from_min_size(pos2(sched.left() + 12.0, sy), vec2(right_w - 24.0, 42.0));
        p.rect_filled(row, 10.0, Color32::from_rgb(19, 22, 28));
        let line1 = format!("{} · {}–{}", days_label(&rule.days), hhmm(rule.start_minute), hhmm(rule.end_minute));
        p.text(pos2(row.left() + 10.0, row.top() + 5.0), Align2::LEFT_TOP, fit_text(p, &line1, f_mono(10.5), row.width() - 80.0), f_mono(10.5), TEXT);
        let monitor = if rule.monitor.trim().is_empty() { "All monitors" } else { rule.monitor.trim() };
        let line2 = format!("{monitor} → {}", rule.wallpaper);
        p.text(pos2(row.left() + 10.0, row.top() + 22.0), Align2::LEFT_TOP, fit_text(p, &line2, f_body(11.0), row.width() - 80.0), f_body(11.0), TEXT_2);
        let rm = Rect::from_min_size(pos2(row.right() - 62.0, row.top() + 8.0), vec2(52.0, 26.0));
        if accent_button(ui, p, rm, "Del", accent, Id::new(("sched-del", index)), false) {
            state.pending_actions.push(Action::RemoveSchedule(index));
        }
        sy += 46.0;
    }
    let draft_y = sched.bottom() - 140.0;
    section(p, sched, draft_y - sched.top(), "NEW SCHEDULE");
    let mut flow = ChipFlow::new(sched.left() + 18.0, draft_y + 22.0, sched.right() - 18.0);
    // Wallpaper cycle
    let wall_ids: Vec<String> = state.wallpapers.iter().map(|w| w.id.clone()).collect();
    let current_wall = if state.draft_schedule.wallpaper.is_empty() {
        "Wallpaper: pick".to_string()
    } else {
        let title = state.wallpaper(&state.draft_schedule.wallpaper).map(|w| w.title.clone()).unwrap_or_else(|| state.draft_schedule.wallpaper.clone());
        format!("Wallpaper: {title}")
    };
    if flow.chip(ui, p, &current_wall, !state.draft_schedule.wallpaper.is_empty(), accent, Id::new("sched-draft-wall")) {
        let next = match wall_ids.iter().position(|id| id == &state.draft_schedule.wallpaper) {
            Some(i) if i + 1 < wall_ids.len() => wall_ids[i + 1].clone(),
            _ => wall_ids.first().cloned().unwrap_or_default(),
        };
        state.draft_schedule.wallpaper = next;
    }
    let days_text = if state.draft_schedule.days.is_empty() { "Days: every day".into() } else { format!("Days: {}", days_label(&state.draft_schedule.days)) };
    if flow.chip(ui, p, &days_text, !state.draft_schedule.days.is_empty(), accent, Id::new("sched-draft-days")) {
        state.draft_schedule.days = if state.draft_schedule.days.is_empty() { vec![1, 2, 3, 4, 5] } else { Vec::new() };
    }
    let start_text = format!("Start {}", hhmm(state.draft_schedule.start_minute));
    if flow.chip(ui, p, &start_text, false, accent, Id::new("sched-draft-start")) {
        let next = state.draft_schedule.start_minute + 30;
        state.draft_schedule.start_minute = if next >= 1440 { 0 } else { next };
    }
    let end_text = format!("End {}", hhmm(state.draft_schedule.end_minute));
    if flow.chip(ui, p, &end_text, false, accent, Id::new("sched-draft-end")) {
        let next = state.draft_schedule.end_minute + 30;
        state.draft_schedule.end_minute = if next > 1440 { 30 } else { next };
    }
    let add = Rect::from_min_size(pos2(sched.right() - 18.0 - 116.0, sched.bottom() - 48.0), vec2(116.0, 32.0));
    if accent_button(ui, p, add, "Add schedule", accent, Id::new("sched-add"), true) {
        state.pending_actions.push(Action::AddSchedule(state.draft_schedule.clone()));
    }
    p.text(
        pos2(sched.left() + 18.0, sched.bottom() - 38.0),
        Align2::LEFT_TOP,
        fit_text(p, "Chips cycle values; click to adjust.", f_body(11.0), right_w - 36.0 - 130.0),
        f_body(11.0),
        MUTED,
    );

    // ---- Weather card ----
    let weather = Rect::from_min_size(pos2(right_x, 554.0), vec2(right_w, 430.0));
    card(p, weather, "Weather (opt-in)", "Local only: RustPaper never calls the internet. Set the condition with the CLI or the chips below.");
    if toggle_row(ui, p, weather, 76.0, "Enable weather rule", "Map a local condition such as rain to a wallpaper or playlist.", state.config.rules.weather.enabled, accent, Id::new("weather-enabled")) {
        state.pending_actions.push(Action::SetWeatherEnabled(!state.config.rules.weather.enabled));
    }
    section(p, weather, 132.0, "CURRENT CONDITION");
    let mut flow = ChipFlow::new(weather.left() + 18.0, weather.top() + 152.0, weather.right() - 18.0);
    let current = state.config.rules.weather.current.clone().unwrap_or_default();
    for cond in ["clear", "clouds", "rain", "snow", "fog"] {
        let active = current.eq_ignore_ascii_case(cond);
        if flow.chip(ui, p, cond, active, accent, Id::new(("weather-cond", cond))) {
            state.pending_actions.push(Action::SetWeatherCurrent(if active { String::new() } else { cond.to_string() }));
        }
    }
    let mut wy = flow.end_y() - weather.top() + 14.0;
    section(p, weather, wy, &format!("MAPPINGS  ·  {}", state.config.rules.weather.conditions.len()));
    wy += 22.0;
    let mappings: Vec<(String, String)> = state.config.rules.weather.conditions.iter().take(3).map(|(k, v)| (k.clone(), v.clone())).collect();
    if mappings.is_empty() {
        p.text(pos2(weather.left() + 18.0, weather.top() + wy), Align2::LEFT_TOP, "No mappings yet.", f_body(12.0), MUTED);
        wy += 22.0;
    }
    for (cond, wall) in mappings {
        let row_y = weather.top() + wy;
        p.text(pos2(weather.left() + 18.0, row_y + 12.0), Align2::LEFT_CENTER, fit_text(p, &format!("{cond} → {wall}"), f_medium(12.3), right_w - 36.0 - 70.0), f_medium(12.3), TEXT);
        let rm = Rect::from_min_size(pos2(weather.right() - 18.0 - 56.0, row_y), vec2(56.0, 24.0));
        if accent_button(ui, p, rm, "Del", accent, Id::new(("weather-del", &cond)), false) {
            state.pending_actions.push(Action::RemoveWeatherMap(cond.clone()));
        }
        wy += 30.0;
    }
    wy += 10.0;
    section(p, weather, wy, "MAP A CONDITION TO A WALLPAPER");
    let cond_rect = Rect::from_min_size(pos2(weather.left() + 18.0, weather.top() + wy + 20.0), vec2((right_w - 36.0).min(220.0), 34.0));
    text_field(ui, p, cond_rect, &mut state.draft_weather_condition, Id::new("weather-draft-cond"), "Condition, e.g. rain", false);
    let map_flow_top = cond_rect.bottom() + 10.0;
    let mut flow = ChipFlow::new(weather.left() + 18.0, map_flow_top, weather.right() - 18.0);
    for w in state.wallpapers.clone().into_iter().take(6) {
        if flow.chip(ui, p, &format!("→ {}", w.title), false, accent, Id::new(("weather-map", &w.id))) {
            state.pending_actions.push(Action::SetWeatherMap {
                condition: state.draft_weather_condition.clone(),
                wallpaper: w.id.clone(),
            });
        }
    }
}

// ---------------------------------------------------------------------------
// Scene editor
// ---------------------------------------------------------------------------

pub fn editor_page(ui: &mut egui::Ui, p: &egui::Painter, screen: Rect, state: &mut UiState) {
    let (content_x, _, _, _, total_w) = columns(screen, 0.24);
    page_heading(
        p,
        content_x,
        "Scene editor",
        "Place layers, edit particles and effects, animate with the timeline and save the project as a scene wallpaper",
        total_w,
    );
    page_frame(ui, p, screen, state, 1330.0, editor_content);
}

fn editor_content(ui: &mut egui::Ui, p: &egui::Painter, screen: Rect, state: &mut UiState) {
    let w = screen.width();
    let sb_w = sidebar_width(w);
    let content_x = sb_w + 28.0;
    let right = w - 28.0;
    let accent = accent_for(&state.config);
    let left_w = 300.0f32.min((right - content_x - 340.0).max(220.0));
    let right_x = content_x + left_w + 20.0;
    let right_w = (right - right_x).max(260.0);

    // Advance the playhead while playing.
    if state.editor.playing {
        let dt = ui.input(|i| i.stable_dt).min(0.1);
        let next = state.editor.playhead + dt;
        let looped = if next > 10.0 { 0.0 } else { next };
        state.editor.set_playhead(looped);
        ui.ctx().request_repaint();
    }

    // ---- Toolbar row ----
    let tb_y = 88.0;
    let title_rect = Rect::from_min_size(pos2(content_x, tb_y), vec2(240.0, 32.0));
    text_field(ui, p, title_rect, &mut state.editor.project.title, Id::new("editor-title"), "Project title", false);
    let path_rect = Rect::from_min_size(pos2(title_rect.right() + 8.0, tb_y), vec2((right - title_rect.right() - 8.0 - 190.0).max(100.0), 32.0));
    text_field(ui, p, path_rect, &mut state.editor.path_input, Id::new("editor-path"), "Project folder path", true);
    let save_rect = Rect::from_min_size(pos2(right - 178.0, tb_y), vec2(92.0, 32.0));
    if accent_button(ui, p, save_rect, "Save project", accent, Id::new("editor-save"), true) {
        let path = state.editor.path_input.trim().trim_matches('"').to_string();
        if path.is_empty() {
            state.notify(false, "Enter a project folder path first.");
        } else {
            match state.editor.save_project(Path::new(&path)) {
                Ok(()) => state.notify(true, format!("Scene saved to {path}")),
                Err(err) => state.notify(false, format!("Save failed: {err}")),
            }
        }
    }
    let open_rect = Rect::from_min_size(pos2(right - 78.0, tb_y), vec2(78.0, 32.0));
    if accent_button(ui, p, open_rect, "Open project", accent, Id::new("editor-open"), false) {
        let path = state.editor.path_input.trim().trim_matches('"').to_string();
        if path.is_empty() {
            state.notify(false, "Enter a project folder path first.");
        } else {
            match EditorState::load_project(Path::new(&path)) {
                Ok(opened) => {
                    state.editor = opened;
                    state.notify(true, format!("Opened project from {path}"));
                }
                Err(err) => state.notify(false, format!("Open failed: {err}")),
            }
        }
    }

    // ---- Layers card ----
    let layers_card = Rect::from_min_size(pos2(content_x, 134.0), vec2(left_w, 470.0));
    card(p, layers_card, "Layers", "Earlier layers paint behind later ones.");
    let mut ly = layers_card.top() + 68.0;
    for (index, layer) in state.editor.project.layers.clone().iter().enumerate() {
        if ly + 36.0 > layers_card.bottom() - 130.0 {
            break;
        }
        let selected = state.editor.selected == Some(index);
        let row = Rect::from_min_size(pos2(layers_card.left() + 10.0, ly), vec2(left_w - 20.0, 32.0));
        let resp = ui
            .interact(row, Id::new(("editor-layer", index)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        if selected {
            p.rect_filled(row, 8.0, Color32::from_rgb(28, 32, 41));
            p.rect_stroke(row, 8.0, Stroke::new(1.0, with_alpha(accent, 100)), StrokeKind::Inside);
        } else if resp.hovered() {
            p.rect_filled(row, 8.0, Color32::from_rgb(24, 27, 35));
        }
        let kind_color = match layer.kind {
            EditorLayerKind::Image => SKY,
            EditorLayerKind::Text => AMBER,
            EditorLayerKind::Particle => EMBER,
        };
        p.circle_filled(pos2(row.left() + 12.0, row.center().y), 3.5, kind_color);
        p.text(
            pos2(row.left() + 24.0, row.center().y),
            Align2::LEFT_CENTER,
            fit_text(p, &layer.name, f_medium(12.5), row.width() - 78.0),
            f_medium(12.5),
            if layer.visible { TEXT } else { MUTED },
        );
        p.text(
            pos2(row.right() - 8.0, row.center().y),
            Align2::RIGHT_CENTER,
            layer.kind.label().to_uppercase(),
            f_mono(8.5),
            MUTED,
        );
        if resp.clicked() {
            state.editor.select(index);
        }
        ly += 36.0;
    }
    if state.editor.project.layers.is_empty() {
        p.text(pos2(layers_card.left() + 18.0, layers_card.top() + 74.0), Align2::LEFT_TOP, "No layers yet. Add one below.", f_body(12.0), MUTED);
    }
    let add_y = layers_card.bottom() - 116.0;
    let mut flow = ChipFlow::new(layers_card.left() + 18.0, add_y, layers_card.right() - 18.0);
    if flow.chip(ui, p, "+ Image", false, accent, Id::new("editor-add-image")) {
        state.editor.add_layer(EditorLayerKind::Image);
    }
    if flow.chip(ui, p, "+ Text", false, accent, Id::new("editor-add-text")) {
        state.editor.add_layer(EditorLayerKind::Text);
    }
    if flow.chip(ui, p, "+ Particles", false, accent, Id::new("editor-add-particle")) {
        state.editor.add_layer(EditorLayerKind::Particle);
    }
    let btn_y = layers_card.bottom() - 46.0;
    let up = Rect::from_min_size(pos2(layers_card.left() + 18.0, btn_y), vec2(78.0, 30.0));
    if accent_button(ui, p, up, "Up", accent, Id::new("editor-up"), false) {
        state.editor.move_selected(-1);
    }
    let down = Rect::from_min_size(pos2(up.right() + 6.0, btn_y), vec2(78.0, 30.0));
    if accent_button(ui, p, down, "Down", accent, Id::new("editor-down"), false) {
        state.editor.move_selected(1);
    }
    let del = Rect::from_min_size(pos2(down.right() + 6.0, btn_y), vec2((layers_card.right() - 18.0 - down.right() - 6.0).max(50.0), 30.0));
    if accent_button(ui, p, del, "Delete layer", accent, Id::new("editor-del"), false) {
        state.editor.remove_selected();
    }

    // ---- Preview card ----
    let preview_card = Rect::from_min_size(pos2(content_x, 620.0), vec2(left_w, 300.0));
    card(p, preview_card, "Preview", "");
    let canvas_area = Rect::from_min_size(pos2(preview_card.left() + 14.0, preview_card.top() + 50.0), vec2(left_w - 28.0, (left_w - 28.0) * 0.5625));
    let project = state.editor.project.clone();
    let aspect = (project.width / project.height.max(1.0)).max(0.2);
    let mut cw = canvas_area.width();
    let mut ch = cw / aspect;
    if ch > canvas_area.height() {
        ch = canvas_area.height();
        cw = ch * aspect;
    }
    let canvas = Rect::from_min_size(pos2(canvas_area.left(), canvas_area.top()), vec2(cw.max(40.0), ch.max(30.0)));
    let clear = project.clear_color;
    p.rect_filled(
        canvas,
        6.0,
        Color32::from_rgb(
            (clear[0].clamp(0.0, 1.0) * 255.0) as u8,
            (clear[1].clamp(0.0, 1.0) * 255.0) as u8,
            (clear[2].clamp(0.0, 1.0) * 255.0) as u8,
        ),
    );
    let cp = p.with_clip_rect(canvas);
    let playhead = state.editor.playhead;
    for (index, layer) in project.layers.iter().enumerate() {
        if !layer.visible {
            continue;
        }
        let cx = canvas.left() + (layer.origin[0] / project.width.max(1.0)) * canvas.width();
        let cy = canvas.top() + (layer.origin[1] / project.height.max(1.0)) * canvas.height();
        let scale = layer.base_value(TimelineProperty::Scale, playhead).clamp(0.05, 4.0);
        let alpha = layer.base_value(TimelineProperty::Alpha, playhead).clamp(0.0, 1.0);
        let rgb = (
            (layer.color[0].clamp(0.0, 1.0) * 255.0) as u8,
            (layer.color[1].clamp(0.0, 1.0) * 255.0) as u8,
            (layer.color[2].clamp(0.0, 1.0) * 255.0) as u8,
        );
        let selected = state.editor.selected == Some(index);
        match layer.kind {
            EditorLayerKind::Image => {
                let size = vec2(canvas.width() * 0.55 * scale, canvas.height() * 0.55 * scale);
                let rect = Rect::from_center_size(pos2(cx, cy), size);
                cp.rect_filled(rect, 4.0, rgba(rgb.0, rgb.1, rgb.2, (alpha * 170.0) as u8));
                cp.rect_stroke(rect, 4.0, Stroke::new(1.0, rgba(255, 255, 255, 40)), StrokeKind::Inside);
            }
            EditorLayerKind::Text => {
                let size = ((layer.font_size / project.width.max(1.0)) * canvas.width() * scale * 2.2).clamp(7.0, 30.0);
                cp.text(
                    pos2(cx, cy),
                    Align2::CENTER_CENTER,
                    &layer.text,
                    f_display(size),
                    rgba(rgb.0, rgb.1, rgb.2, (alpha * 255.0) as u8),
                );
            }
            EditorLayerKind::Particle => {
                let r = layer.particle.emit_radius.max(8.0) / project.width.max(1.0) * canvas.width();
                let dot = (layer.particle.size * 0.25).clamp(1.5, 5.0);
                for k in 0..14 {
                    let ang = k as f32 * 2.399 + playhead * 0.6;
                    let dist = r * (0.35 + 0.65 * ((k * 7 % 11) as f32 / 11.0));
                    let px = cx + ang.cos() * dist;
                    let py = cy + ang.sin() * dist * 0.6 - (k % 3) as f32 * 3.0;
                    cp.circle_filled(pos2(px, py), dot, rgba(rgb.0, rgb.1, rgb.2, (alpha * 190.0) as u8));
                }
            }
        }
        if selected {
            let box_rect = Rect::from_center_size(pos2(cx, cy), vec2(40.0 * scale, 26.0 * scale));
            cp.rect_stroke(box_rect, 3.0, Stroke::new(1.5, accent), StrokeKind::Outside);
        }
    }
    p.rect_stroke(canvas, 6.0, Stroke::new(1.0, BORDER_STRONG), StrokeKind::Inside);
    p.text(
        pos2(preview_card.left() + 18.0, preview_card.bottom() - 30.0),
        Align2::LEFT_TOP,
        format!(
            "{} × {} · {} layer(s) · playhead {:.2}s",
            project.width as u32,
            project.height as u32,
            project.layers.len(),
            playhead
        ),
        f_mono(9.0),
        MUTED,
    );

    // ---- Wallpaper overrides card ----
    let over_card = Rect::from_min_size(pos2(content_x, 936.0), vec2(left_w, 372.0));
    card(p, over_card, "Wallpaper overrides", "Per-wallpaper speed, volume, mute, fit and brightness saved in config.json.");
    let ox = over_card.left() + 18.0;
    let oinner = over_card.width() - 36.0;
    let id_rect = Rect::from_min_size(pos2(ox, over_card.top() + 68.0), vec2((oinner - 68.0).max(60.0), 32.0));
    text_field(ui, p, id_rect, &mut state.override_wallpaper_id, Id::new("override-id"), "Wallpaper id", true);
    let clear_rect = Rect::from_min_size(pos2(id_rect.right() + 6.0, over_card.top() + 68.0), vec2(62.0, 32.0));
    if accent_button(ui, p, clear_rect, "Clear", accent, Id::new("override-clear"), false) {
        state.pending_actions.push(Action::ClearOverride(state.override_wallpaper_id.clone()));
    }
    let override_id = state.override_wallpaper_id.trim().to_string();
    let current = if override_id.is_empty() {
        fe_core::WallpaperOverride::default()
    } else {
        state.config.overrides.get(&override_id).cloned().unwrap_or_default()
    };
    let mut oy: f32;
    {
        let mut flow = ChipFlow::new(ox, over_card.top() + 110.0, over_card.right() - 18.0);
        if flow.chip(ui, p, "Fit: default", current.fit.is_none(), accent, Id::new("override-fit-default")) && current.fit.is_some() {
            let mut next = current.clone();
            next.fit = None;
            state.pending_actions.push(Action::SetOverride { id: override_id.clone(), over: next });
        }
        for fit in [fe_core::Fit::Cover, fe_core::Fit::Contain, fe_core::Fit::Fill, fe_core::Fit::Tile] {
            let label = match fit {
                fe_core::Fit::Cover => "Cover",
                fe_core::Fit::Contain => "Contain",
                fe_core::Fit::Fill => "Fill",
                fe_core::Fit::Tile => "Tile",
            };
            if flow.chip(ui, p, label, current.fit == Some(fit), accent, Id::new(("override-fit", fit.as_str()))) && current.fit != Some(fit) {
                let mut next = current.clone();
                next.fit = Some(fit);
                state.pending_actions.push(Action::SetOverride { id: override_id.clone(), over: next });
            }
        }
        oy = flow.end_y() - over_card.top() + 10.0;
    }
    let muted_label = match current.muted {
        Some(true) => "Muted · on",
        Some(false) => "Muted · off",
        None => "Muted · default",
    };
    let muted_rect = Rect::from_min_size(pos2(ox, over_card.top() + oy), vec2(150.0, 26.0));
    if chip_button(ui, p, muted_rect, muted_label, current.muted == Some(true), accent, Id::new("override-muted")) {
        let mut next = current.clone();
        next.muted = match current.muted {
            None => Some(true),
            Some(true) => Some(false),
            Some(false) => None,
        };
        state.pending_actions.push(Action::SetOverride { id: override_id.clone(), over: next });
    }
    oy += 38.0;

    let speed = current.speed.unwrap_or(1.0);
    let speed_text = current.speed.map(|v| format!("{v:.2}×")).unwrap_or_else(|| "default".into());
    if let Some(t) = labelled_slider(ui, p, over_card, oy, "Speed", &speed_text, (speed - 0.25) / 3.75, accent, Id::new("override-speed")) {
        let mut next = current.clone();
        next.speed = Some((0.25 + t * 3.75).clamp(0.25, 4.0));
        state.pending_actions.push(Action::SetOverride { id: override_id.clone(), over: next });
    }
    oy += 52.0;
    let volume = current.volume.unwrap_or(1.0);
    let volume_text = current.volume.map(|v| format!("{:.0}%", v * 100.0)).unwrap_or_else(|| "default".into());
    if let Some(t) = labelled_slider(ui, p, over_card, oy, "Volume", &volume_text, volume, accent, Id::new("override-volume")) {
        let mut next = current.clone();
        next.volume = Some(t.clamp(0.0, 1.0));
        state.pending_actions.push(Action::SetOverride { id: override_id.clone(), over: next });
    }
    oy += 52.0;
    let brightness = current.brightness.unwrap_or(1.0);
    let brightness_text = current.brightness.map(|v| format!("{v:.2}×")).unwrap_or_else(|| "default".into());
    if let Some(t) = labelled_slider(ui, p, over_card, oy, "Brightness", &brightness_text, (brightness - 0.1) / 1.4, accent, Id::new("override-brightness")) {
        let mut next = current.clone();
        next.brightness = Some((0.1 + t * 1.4).clamp(0.1, 1.5));
        state.pending_actions.push(Action::SetOverride { id: override_id.clone(), over: next });
    }

    // ---- Properties card ----
    let props = Rect::from_min_size(pos2(right_x, 134.0), vec2(right_w, 740.0));
    card(p, props, "Layer properties", "Select a layer to edit its transform, content, effects and audio band.");
    let Some(selected) = state.editor.selected else {
        p.text(pos2(props.left() + 18.0, props.top() + 74.0), Align2::LEFT_TOP, "No layer selected.", f_body(12.0), MUTED);
        return;
    };
    if selected >= state.editor.project.layers.len() {
        return;
    }
    let layer_snapshot = state.editor.project.layers[selected].clone();
    let px = props.left() + 18.0;
    let inner_w = props.width() - 36.0;
    let mut rel = 70.0f32;

    // Name + content
    let name_rect = Rect::from_min_size(pos2(px, props.top() + rel), vec2(inner_w, 32.0));
    text_field(ui, p, name_rect, &mut state.editor.project.layers[selected].name, Id::new("editor-name"), "Layer name", false);
    rel += 40.0;
    match layer_snapshot.kind {
        EditorLayerKind::Image => {
            let img_rect = Rect::from_min_size(pos2(px, props.top() + rel), vec2(inner_w, 32.0));
            text_field(ui, p, img_rect, &mut state.editor.project.layers[selected].image, Id::new("editor-image"), "Texture path, e.g. textures/sky.png", true);
            rel += 40.0;
        }
        EditorLayerKind::Text => {
            let text_rect = Rect::from_min_size(pos2(px, props.top() + rel), vec2(inner_w - 8.0 - 120.0, 32.0));
            text_field(ui, p, text_rect, &mut state.editor.project.layers[selected].text, Id::new("editor-text"), "Text content", false);
            let minus = Rect::from_min_size(pos2(text_rect.right() + 8.0, props.top() + rel), vec2(30.0, 32.0));
            if accent_button(ui, p, minus, "-", accent, Id::new("editor-font-minus"), false) {
                let layer = &mut state.editor.project.layers[selected];
                layer.font_size = (layer.font_size - 4.0).clamp(8.0, 512.0);
            }
            let size_rect = Rect::from_min_size(pos2(minus.right() + 4.0, props.top() + rel), vec2(52.0, 32.0));
            p.rect_filled(size_rect, 8.0, INPUT);
            p.rect_stroke(size_rect, 8.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
            p.text(size_rect.center(), Align2::CENTER_CENTER, format!("{} px", layer_snapshot.font_size as u32), f_mono(10.0), TEXT_2);
            let plus = Rect::from_min_size(pos2(size_rect.right() + 4.0, props.top() + rel), vec2(30.0, 32.0));
            if accent_button(ui, p, plus, "+", accent, Id::new("editor-font-plus"), false) {
                let layer = &mut state.editor.project.layers[selected];
                layer.font_size = (layer.font_size + 4.0).clamp(8.0, 512.0);
            }
            rel += 40.0;
        }
        EditorLayerKind::Particle => {
            let band_text = if layer_snapshot.particle.audio_band.is_empty() {
                "Audio band: none".to_string()
            } else {
                format!("Audio band: {}", layer_snapshot.particle.audio_band)
            };
            let band_rect = Rect::from_min_size(pos2(px, props.top() + rel), vec2(170.0, 30.0));
            if accent_button(ui, p, band_rect, &band_text, accent, Id::new("editor-particle-band"), false) {
                state.editor.project.layers[selected].particle.cycle_audio_band();
            }
            rel += 38.0;
            let boost = layer_snapshot.particle.audio_boost;
            if let Some(t) = labelled_slider(ui, p, props, rel, "Audio boost", &format!("{boost:.2}×"), boost / 4.0, accent, Id::new("editor-particle-boost")) {
                state.editor.project.layers[selected].particle.audio_boost = t * 4.0;
            }
            rel += 54.0;
            let psettings = layer_snapshot.particle.clone();
            let track_rel_x = (inner_w * 0.45).min(300.0);
            let track_w = (inner_w - track_rel_x - 70.0).max(60.0);
            let rows: [(&str, f32, String, &str, f32, f32); 5] = [
                ("Rate", (psettings.rate / 200.0).clamp(0.0, 1.0), format!("{:.0}/s", psettings.rate), "rate", 0.1, 200.0),
                ("Lifetime", (psettings.lifetime / 10.0).clamp(0.0, 1.0), format!("{:.1}s", psettings.lifetime), "life", 0.05, 10.0),
                ("Size", (psettings.size / 64.0).clamp(0.0, 1.0), format!("{:.1} px", psettings.size), "size", 0.5, 64.0),
                ("Velocity Y", ((psettings.velocity[1] + 200.0) / 400.0).clamp(0.0, 1.0), format!("{:.0}", psettings.velocity[1]), "vy", -200.0, 200.0),
                ("Gravity Y", ((psettings.gravity[1] + 200.0) / 400.0).clamp(0.0, 1.0), format!("{:.0}", psettings.gravity[1]), "gy", -200.0, 200.0),
            ];
            for (label, fraction, value_text, key, min, max) in rows {
                let py = props.top() + rel;
                p.text(pos2(px, py), Align2::LEFT_TOP, label, f_medium(12.3), TEXT);
                p.text(pos2(props.right() - 18.0, py), Align2::RIGHT_TOP, value_text, f_mono(10.0), TEXT_2);
                let track = Rect::from_min_size(pos2(px + track_rel_x, py + 7.0), vec2(track_w, 5.0));
                if let Some(t) = fraction_slider(ui, p, track, fraction, accent, Id::new(("editor-particle", key))) {
                    let value = min + t * (max - min);
                    let layer = &mut state.editor.project.layers[selected];
                    match key {
                        "rate" => layer.particle.rate = value,
                        "life" => layer.particle.lifetime = value,
                        "size" => layer.particle.size = value,
                        "vy" => layer.particle.velocity[1] = value,
                        _ => layer.particle.gravity[1] = value,
                    }
                    layer.particle.sanitize();
                }
                rel += 30.0;
            }
            rel += 4.0;
        }
    }

    // Transform sliders
    let project_w = state.editor.project.width.max(1.0);
    let project_h = state.editor.project.height.max(1.0);
    let origin_x = layer_snapshot.origin[0];
    let origin_y = layer_snapshot.origin[1];
    let scale_avg = (layer_snapshot.scale[0] + layer_snapshot.scale[1]) * 0.5;
    let rotation = layer_snapshot.rotation_deg;
    let alpha = layer_snapshot.alpha;
    if let Some(t) = labelled_slider(ui, p, props, rel, "Origin X", &format!("{origin_x:.0} px"), origin_x / project_w, accent, Id::new("editor-ox")) {
        state.editor.project.layers[selected].origin[0] = t * project_w;
    }
    rel += 54.0;
    if let Some(t) = labelled_slider(ui, p, props, rel, "Origin Y", &format!("{origin_y:.0} px"), origin_y / project_h, accent, Id::new("editor-oy")) {
        state.editor.project.layers[selected].origin[1] = t * project_h;
    }
    rel += 54.0;
    if let Some(t) = labelled_slider(ui, p, props, rel, "Scale", &format!("{scale_avg:.2}×"), (scale_avg - 0.1) / 3.9, accent, Id::new("editor-scale")) {
        let s = (0.1 + t * 3.9).clamp(0.05, 8.0);
        state.editor.project.layers[selected].scale = [s, s];
    }
    rel += 54.0;
    if let Some(t) = labelled_slider(ui, p, props, rel, "Rotation", &format!("{rotation:.0}°"), (rotation + 180.0) / 360.0, accent, Id::new("editor-rot")) {
        state.editor.project.layers[selected].rotation_deg = t * 360.0 - 180.0;
    }
    rel += 54.0;
    if let Some(t) = labelled_slider(ui, p, props, rel, "Opacity", &format!("{alpha:.2}"), alpha, accent, Id::new("editor-alpha")) {
        state.editor.project.layers[selected].alpha = t;
    }
    rel += 60.0;

    // Effects
    section(p, props, rel, "EFFECTS");
    rel += 20.0;
    let mut flow = ChipFlow::new(px, props.top() + rel, props.right() - 18.0);
    let layer_fx = layer_snapshot.effects.clone();
    for name in EFFECT_NAMES {
        let active = layer_fx.iter().any(|e| e.name == name);
        if flow.chip(ui, p, name, active, accent, Id::new(("editor-fx", name))) {
            state.editor.toggle_effect(name);
        }
    }

    // Custom shader path (optional, validated by the scene renderer).
    rel = 552.0;
    section(p, props, rel, "CUSTOM SHADER (WGSL)");
    let shader_before = state.editor.project.layers[selected].shader.clone();
    let shader_rect = Rect::from_min_size(pos2(px, props.top() + rel + 22.0), vec2(inner_w, 32.0));
    text_field(
        ui,
        p,
        shader_rect,
        &mut state.editor.project.layers[selected].shader,
        Id::new("editor-shader"),
        "Optional .wgsl file in the wallpaper folder, e.g. shaders/glow.wgsl",
        true,
    );
    if state.editor.project.layers[selected].shader != shader_before {
        state.editor.dirty = true;
        state.editor.project.layers[selected].shader = state.editor.project.layers[selected]
            .shader
            .trim()
            .chars()
            .take(256)
            .collect();
    }
    p.text(
        pos2(px, props.top() + rel + 62.0),
        Align2::LEFT_TOP,
        fit_text(
            p,
            "Leave empty for none. The scene renderer validates the shader and falls back to the built-in pipeline on error.",
            f_body(11.0),
            inner_w,
        ),
        f_body(11.0),
        MUTED,
    );

    // ---- Timeline card ----
    let timeline = Rect::from_min_size(pos2(right_x, 894.0), vec2(right_w, 300.0));
    card(p, timeline, "Timeline", "Keyframes interpolate linearly between times; clamped before the first and after the last.");
    let tx = timeline.left() + 18.0;
    let twin = timeline.width() - 36.0;
    // Playhead slider
    p.text(
        pos2(tx, timeline.top() + 72.0),
        Align2::LEFT_TOP,
        format!("PLAYHEAD  ·  {:.2}s", state.editor.playhead),
        f_mono(9.0),
        MUTED,
    );
    let track = Rect::from_min_size(pos2(tx + 58.0, timeline.top() + 86.0), vec2((twin - 58.0 - 84.0).max(60.0), 6.0));
    if let Some(t) = fraction_slider(ui, p, track, state.editor.playhead / 10.0, accent, Id::new("editor-playhead")) {
        state.editor.set_playhead(t * 10.0);
    }
    let play_label = if state.editor.playing { "Pause" } else { "Play" };
    let play_btn = Rect::from_min_size(pos2(timeline.right() - 18.0 - 72.0, timeline.top() + 74.0), vec2(72.0, 30.0));
    if accent_button(ui, p, play_btn, play_label, accent, Id::new("editor-play"), state.editor.playing) {
        state.editor.playing = !state.editor.playing;
    }
    // Evaluated values at the playhead
    let eval = format!(
        "At {:.2}s: scale {:.2} · alpha {:.2} · rotation {:.1}°",
        state.editor.playhead,
        layer_snapshot.base_value(TimelineProperty::Scale, state.editor.playhead),
        layer_snapshot.base_value(TimelineProperty::Alpha, state.editor.playhead),
        layer_snapshot.base_value(TimelineProperty::Rotation, state.editor.playhead),
    );
    p.text(pos2(tx, timeline.top() + 112.0), Align2::LEFT_TOP, fit_text(p, &eval, f_mono(10.0), twin), f_mono(10.0), TEXT_2);
    // Add keyframe buttons
    let mut flow = ChipFlow::new(tx, timeline.top() + 140.0, timeline.right() - 18.0);
    for prop in TimelineProperty::ALL {
        let label = format!("+ {} key", prop.label());
        if flow.chip(ui, p, &label, false, accent, Id::new(("editor-key-add", prop.as_str()))) {
            state.editor.add_keyframe_at_playhead(prop);
        }
    }
    // Keyframe list
    let keys: Vec<(usize, crate::editor::Keyframe)> = layer_snapshot.timeline.iter().cloned().enumerate().collect();
    let mut ky = timeline.top() + 182.0;
    if keys.is_empty() {
        p.text(pos2(tx, ky), Align2::LEFT_TOP, "No keyframes. Move the playhead and add one above.", f_body(11.5), MUTED);
    }
    for (index, key) in keys.iter().take(3) {
        if ky + 30.0 > timeline.bottom() - 12.0 {
            break;
        }
        let row = Rect::from_min_size(pos2(timeline.left() + 12.0, ky), vec2(twin + 12.0, 28.0));
        p.rect_filled(row, 8.0, Color32::from_rgb(19, 22, 28));
        let text = format!("{:.2}s   {}   {:.2}", key.time, key.property.label(), key.value);
        p.text(pos2(row.left() + 10.0, row.center().y), Align2::LEFT_CENTER, text, f_mono(10.5), TEXT);
        let rm = Rect::from_min_size(pos2(row.right() - 58.0, row.top() + 3.0), vec2(52.0, 22.0));
        if accent_button(ui, p, rm, "Del", accent, Id::new(("editor-key-del", *index)), false) {
            state.editor.remove_keyframe(*index);
            break;
        }
        ky += 32.0;
    }
    if keys.len() > 3 {
        p.text(pos2(tx, timeline.bottom() - 22.0), Align2::LEFT_TOP, format!("+ {} more keyframes", keys.len() - 3), f_body(10.5), MUTED);
    }
}

// ---------------------------------------------------------------------------
// About
// ---------------------------------------------------------------------------

pub fn about_page(ui: &mut egui::Ui, p: &egui::Painter, screen: Rect, state: &mut UiState) {
    let (content_x, _, _, _, total_w) = columns(screen, 0.48);
    page_heading(
        p,
        content_x,
        "About",
        "Free, open-source live wallpapers for Windows 10 and 11 — in one small Rust executable",
        total_w,
    );
    page_frame(ui, p, screen, state, 860.0, about_content);
}

fn about_content(_ui: &mut egui::Ui, p: &egui::Painter, screen: Rect, _state: &mut UiState) {
    let (content_x, left_w, right_x, right_w, total_w) = columns(screen, 0.48);

    // ---- Identity card ----
    let ident = Rect::from_min_size(pos2(content_x, 104.0), vec2(left_w, 500.0));
    card(p, ident, "RustPaper", "No account, no telemetry, no Steam, no WebView2. Everything is local.");
    widgets::logo(p, Rect::from_min_size(pos2(ident.left() + 18.0, ident.top() + 76.0), vec2(56.0, 56.0)));
    widgets::brand_wordmark(p, ident.left() + 88.0, ident.top() + 80.0, 28.0);
    p.text(pos2(ident.left() + 90.0, ident.top() + 116.0), Align2::LEFT_TOP, format!("v{} · MIT License", crate::VERSION), f_mono(10.0), MUTED);
    let blurb = "RustPaper runs video, web, scene, image and application wallpapers behind your desktop icons on Windows 10/11. One engine runs per monitor, the web engine is built in pure Rust (Boa JS, tiny-skia canvas, WebGL subset), and every setting lives in a documented JSON file.";
    let galley = fit_lines(p, blurb, f_body(12.5), TEXT_2, left_w - 36.0, 76.0);
    p.galley(pos2(ident.left() + 18.0, ident.top() + 156.0), galley, TEXT_2);
    let facts = [
        ("Executable", "One rustpaper.exe: window, CLI and host"),
        ("Web engine", "Built-in · no WebView2 or system browser"),
        ("Formats", "project.json · PKGV .pkg / .rpkg · scene.json · config v2"),
        ("Account / Steam", "Not required"),
        ("Telemetry / network", "None"),
        ("Scene editor", "Layers, particles, effects, timeline · saves to a scene folder"),
    ];
    let mut fy = ident.top() + 250.0;
    for (i, (k, v)) in facts.iter().enumerate() {
        if i > 0 {
            p.line_segment([pos2(ident.left() + 18.0, fy - 8.0), pos2(ident.right() - 18.0, fy - 8.0)], Stroke::new(1.0, rgba(255, 255, 255, 7)));
        }
        p.text(pos2(ident.left() + 18.0, fy), Align2::LEFT_TOP, k, f_medium(12.3), TEXT_2);
        p.text(pos2(ident.right() - 18.0, fy), Align2::RIGHT_TOP, fit_text(p, v, f_medium(12.3), (left_w - 36.0) * 0.66), f_medium(12.3), TEXT);
        fy += 40.0;
    }

    // ---- Feature checklist card ----
    let list = Rect::from_min_size(pos2(right_x, 104.0), vec2(right_w, 620.0));
    card(p, list, "What is inside", "Status of the Wallpaper Engine feature checklist.");
    let items = [
        ("Video", "mp4/webm via Media Foundation, loop, speed, seek, pause, volume, animated GIF"),
        ("Web", "HTML/CSS/Canvas 2D/JS, CSS animations, WebGL 1 subset, audio bridge, sandboxed"),
        ("Scene", "image, text, particle and effect layers, parallax, audio bands, custom WGSL"),
        ("Application", "a running window captured live as the wallpaper (Windows)"),
        ("Multi-monitor", "per-display wallpapers, clone, span crop, DPI-per-monitor, hot-plug"),
        ("Playlists", "timers, deterministic shuffle, per-monitor, tag and type filters"),
        ("Library", "local library, .pkg and .rpkg share bundles, folder and file import"),
        ("Scene editor", "layers, particle editor, effects, keyframe timeline, save and reopen"),
        ("Audio", "WASAPI loopback and microphone, 128-bin spectrum, gain"),
        ("Performance", "fullscreen/lock/battery/covered/app rules, FPS cap, GPU pick, reduced motion"),
        ("Customise", "fit, alignment, brightness, colour, accent, schedules, opt-in weather"),
        ("Desktop extras", "tray, autostart, global hotkeys, crash log, profiles, settings export"),
    ];
    let mut iy = list.top() + 70.0;
    for (i, (name, desc)) in items.iter().enumerate() {
        if i > 0 {
            p.line_segment([pos2(list.left() + 18.0, iy - 6.0), pos2(list.right() - 18.0, iy - 6.0)], Stroke::new(1.0, rgba(255, 255, 255, 6)));
        }
        p.text(pos2(list.left() + 18.0, iy), Align2::LEFT_TOP, *name, f_semibold(12.3), TEXT);
        p.text(pos2(list.left() + 124.0, iy), Align2::LEFT_TOP, fit_text(p, desc, f_body(11.5), right_w - 142.0), f_body(11.5), TEXT_2);
        iy += 44.0;
    }

    // ---- Credits card ----
    let credits = Rect::from_min_size(pos2(content_x, 624.0), vec2(total_w, 200.0));
    card(p, credits, "Credits & licenses", "");
    let lines = [
        "RustPaper is MIT licensed. Bundled fonts (Space Grotesk, JetBrains Mono) are under the SIL Open Font License 1.1.",
        "Built with Rust, egui/eframe, wgpu, Media Foundation, WASAPI and a built-in pure-Rust web engine (Boa, tiny-skia, fontdue).",
        "Windows-only features (host, capture, tray, hotkeys, WASAPI, Media Foundation) are compile-checked; run them on a real desktop to verify.",
    ];
    let mut ly = credits.top() + 56.0;
    for line in lines {
        let galley = fit_lines(p, line, f_body(12.0), TEXT_2, total_w - 36.0, 24.0);
        p.galley(pos2(credits.left() + 18.0, ly), galley, TEXT_2);
        ly += 40.0;
    }
}

// Keep imports used by tests or future tweaks visible to clippy.
#[allow(dead_code)]
fn _unused_helpers() {
    let _ = (BtnKind::Primary, EditorLayerKind::Image);
}
