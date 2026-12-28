//! The video player: floating on the board, or filling its own tab.

use super::mpv::{self, Cmd, Engine};
use super::{NukeApp, Tab};
use crate::theme::{self, SEPARATOR, SURFACE, TEXT, TEXT_2, TEXT_3};
use egui::emath::TSTransform;
use egui::{Margin, Pos2, Rect, Rounding, Sense, Stroke, TextureHandle, Ui, Vec2};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Width of the board player, in canvas units.
const BOARD_WIDTH: f32 = 480.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    Board,
    Tab,
}

pub struct Player {
    pub path: PathBuf,
    pub place: Place,
    engine: Engine,
    /// Repaints are only asked for while NUKE is focused; sound carries on regardless.
    focused: Arc<AtomicBool>,
    texture: Option<TextureHandle>,
    volume: f64,
    /// Top left on the canvas; `None` until it has been placed in view.
    spot: Option<Pos2>,
}

impl Player {
    pub fn name(&self) -> String {
        self.path.file_name().map_or_else(Default::default, |n| n.to_string_lossy().into_owned())
    }
}

pub fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    let two = |n: u64| [if n < 10 { "0" } else { "" }, &n.to_string()].concat();
    let (h, m, s) = (s / 3600, s / 60 % 60, two(s % 60));
    match h {
        0 => [&m.to_string(), ":", &s].concat(),
        _ => [&h.to_string(), ":", &two(m), ":", &s].concat(),
    }
}

/// Picture, then controls, `width` wide.
/// Returns true when the board player's close button is clicked.
fn body(ui: &mut Ui, player: &mut Player, width: f32, max_height: f32, scale: f32) -> bool {
    if let Some(frame) = player.engine.take_frame() {
        match &mut player.texture {
            Some(t) => t.set(frame, egui::TextureOptions::LINEAR),
            None => player.texture = Some(ui.ctx().load_texture("video", frame, egui::TextureOptions::LINEAR)),
        }
    }
    let state = player.engine.state();
    let mut close = false;
    ui.set_width(width);
    ui.spacing_mut().item_spacing.y = 8.0;
    // In a tab, the tab itself has the name and the close button.
    if player.place == Place::Board {
        ui.horizontal(|ui| {
            let title = egui::RichText::new(player.name()).font(theme::semibold(13.0)).color(TEXT);
            ui.allocate_ui(Vec2::new(width - 36.0, 28.0), |ui| {
                ui.set_min_width(width - 36.0);
                ui.add(egui::Label::new(title).truncate());
            });
            let x = egui::Button::new(egui::RichText::new("×").size(16.0).color(TEXT_3)).frame(false).min_size(Vec2::splat(28.0));
            close = ui.add(x).on_hover_text("Close video").clicked();
        });
    }
    // Sixteen by nine until the first frame says otherwise.
    let shape = player.texture.as_ref().map_or(Vec2::new(16.0, 9.0), |t| t.size_vec2());
    let mut size = shape * (width / shape.x);
    if size.y > max_height {
        size *= max_height / size.y;
    }
    player.engine.set_width((size.x * scale * ui.ctx().pixels_per_point()) as u32);
    let (area, _) = ui.allocate_exact_size(Vec2::new(width, size.y), Sense::hover());
    ui.painter().rect_filled(area, Rounding::same(8.0), egui::Color32::BLACK);
    let picture = Rect::from_center_size(area.center(), size);
    if let Some(error) = &state.error {
        ui.put(area.shrink(12.0), |ui: &mut Ui| {
            ui.vertical_centered(|ui| {
                ui.label(egui::RichText::new(error).color(TEXT_2));
                if ui.button("Open in external player").clicked() {
                    super::files::open(&player.path);
                }
            })
            .response
        });
        return close;
    }
    match &player.texture {
        Some(t) => {
            let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
            ui.painter().image(t.id(), picture, uv, egui::Color32::WHITE);
        }
        None => {
            ui.painter().text(area.center(), egui::Align2::CENTER_CENTER, "Loading…", egui::FontId::proportional(13.0), TEXT_2);
        }
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let label = if state.paused { "Play" } else { "Pause" };
        if ui.add(egui::Button::new(label).min_size(Vec2::new(56.0, 28.0))).clicked() {
            player.engine.send(Cmd::Pause(!state.paused));
        }
        let time = [clock(state.pos), clock(state.duration)].join(" / ");
        ui.label(egui::RichText::new(time).size(12.0).color(TEXT_2));
        let mut at = state.pos;
        ui.spacing_mut().slider_width = (width - 300.0).max(80.0);
        let seek = egui::Slider::new(&mut at, 0.0..=state.duration.max(0.1)).show_value(false);
        if ui.add(seek).on_hover_text("Seek").changed() {
            player.engine.send(Cmd::Seek(at));
        }
        ui.spacing_mut().slider_width = 60.0;
        ui.label(egui::RichText::new("Vol").size(12.0).color(TEXT_3));
        let volume = egui::Slider::new(&mut player.volume, 0.0..=100.0).show_value(false);
        if ui.add(volume).on_hover_text("Volume").changed() {
            player.engine.send(Cmd::Volume(player.volume));
        }
    });
    close
}

impl NukeApp {
    /// Plays `path` in `place`. The same file just moves there, keeping its position.
    pub(super) fn play_video(&mut self, ctx: &egui::Context, path: &Path, place: Place) {
        match &mut self.player {
            Some(p) if p.path == path => p.place = place,
            _ => {
                // Dropped first, so two files are never heard at once.
                self.player = None;
                let focused = Arc::new(AtomicBool::new(true));
                let (ctx, flag) = (ctx.clone(), focused.clone());
                let engine = Engine::open(path, true, move || {
                    if flag.load(Ordering::Relaxed) {
                        ctx.request_repaint();
                    }
                });
                self.player = Some(Player {
                    path: path.to_path_buf(),
                    place,
                    engine,
                    focused,
                    texture: None,
                    volume: 100.0,
                    spot: None,
                });
            }
        }
        self.tab = Tab::Canvas;
        self.board_open = true;
        match place {
            Place::Board => self.docs.show_board(),
            Place::Tab => self.docs.show_video(),
        }
    }

    pub(super) fn can_play() -> bool {
        mpv::available()
    }

    pub(super) fn watch_focus(&self, ctx: &egui::Context) {
        if let Some(p) = &self.player {
            p.focused.store(ctx.input(|i| i.focused), Ordering::Relaxed);
        }
    }

    /// The player floating on the canvas. Returns whether the pointer is over it.
    pub(super) fn draw_board_player(&mut self, ui: &mut Ui, canvas_rect: Rect) -> bool {
        let zoom = self.zoom;
        let pan = self.pan;
        let Some(player) = self.player.as_mut().filter(|p| p.place == Place::Board) else { return false };
        // Placed in the middle of what is on screen.
        let spot = *player.spot.get_or_insert_with(|| {
            let middle = (canvas_rect.size() * 0.5 - pan) / zoom;
            (middle - Vec2::new(BOARD_WIDTH * 0.5 + 14.0, 190.0)).to_pos2()
        });
        let ctx = ui.ctx().clone();
        let to_screen = TSTransform::new(canvas_rect.min.to_vec2() + pan, zoom);
        let area = egui::Area::new(egui::Id::new("video_player"))
            .order(egui::Order::Background)
            .current_pos(spot)
            .movable(true)
            .constrain(false);
        let layer = area.layer();
        ctx.set_sublayer(ui.layer_id(), layer);
        ctx.set_transform_layer(layer, to_screen);
        let mut close = false;
        let response = area
            .show(&ctx, |ui| {
                ui.set_clip_rect(to_screen.inverse() * canvas_rect);
                ui.style_mut().interaction.selectable_labels = false;
                egui::Frame::none()
                    .fill(SURFACE)
                    .stroke(Stroke::new(1.0_f32, SEPARATOR))
                    .rounding(Rounding::same(12.0))
                    .inner_margin(Margin::symmetric(14.0, 10.0))
                    .show(ui, |ui| close = body(ui, player, BOARD_WIDTH, BOARD_WIDTH, zoom));
            })
            .response;
        player.spot = Some(response.rect.min);
        let over = response.contains_pointer();
        if close {
            self.player = None;
        }
        over
    }

    /// The player filling its tab.
    pub(super) fn draw_tab_player(&mut self, ui: &mut Ui) {
        let Some(player) = self.player.as_mut() else { return };
        let width = ui.available_width();
        let max_height = (ui.available_height() - 48.0).max(120.0);
        body(ui, player, width, max_height, 1.0);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn clock_formats_minutes_and_hours() {
        assert_eq!(super::clock(3.9), "0:03");
        assert_eq!(super::clock(605.0), "10:05");
        assert_eq!(super::clock(3661.0), "1:01:01");
    }
}
