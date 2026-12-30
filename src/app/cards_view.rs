//! Live cards floating on the board, linked to their session, and the thread that keeps them current.

use super::cards_draw::{chart, compare, Pictures};
use super::room_view::is_session;
use super::NukeApp;
use crate::theme::{self, LINK, OK, SEPARATOR, SURFACE, TEXT, TEXT_2, TEXT_3, WAIT};
use chrono::{Local, TimeZone};
use egui::emath::TSTransform;
use egui::{Align, Layout, Margin, Painter, Pos2, Rect, Rounding, Sense, Stroke, Ui, Vec2};
use nuke_desktop::cards::{self, Body, Card, Level, StepState};
use nuke_desktop::inbox;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

const CARD_WIDTH: f32 = 260.0;
/// Room for two images side by side.
const COMPARE_WIDTH: f32 = 460.0;
/// A progress card silent for this long is marked as possibly stuck.
const STALE_SECS: i64 = 600;

#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub card: Card,
    /// False when the card has a source that cannot be read.
    pub reachable: bool,
    /// The last click on a choice card could not be delivered.
    pub failed: bool,
    /// Clicked and not yet confirmed, so the buttons cannot send twice.
    pub sending: bool,
}

pub enum Command {
    Dismiss(String),
    /// The person clicked `choice` on this choice card.
    Answer { card: Box<Card>, choice: String },
}

/// The message a click sends to the session that asked.
fn answer_text(card: &Card, choice: &str) -> String {
    ["[card] \"", &card.title, "\" (key ", &card.key, "): ", choice].concat()
}

/// Sends the answer to the exact session that asked, then records it on the card. A card
/// whose session is gone stays unanswered.
fn deliver(dir: &Path, card: &Card, choice: &str) -> bool {
    let asked = cards::list_in(dir).contains(card);
    // A killed session leaves its inbox folder behind, so check the process too.
    let alive = |p: &u32| Path::new("/proc").join(p.to_string()).exists();
    let Some(pid) = card.pid.filter(|p| asked && alive(p)) else { return false };
    inbox::post_in(dir, pid, &answer_text(card, choice)).is_ok() && cards::answer_in(dir, card, choice)
}

/// Reads cards and their sources off the UI thread, and carries out what is clicked on them.
pub fn spawn(wake: impl Fn() + Send + 'static) -> (Sender<Command>, Receiver<Vec<Shown>>) {
    let (command_tx, command_rx) = mpsc::channel::<Command>();
    let (out_tx, out_rx) = mpsc::channel();
    thread::spawn(move || {
        let dir = crate::board::hub_dir();
        // Last thing each source said, and when it changed, so a countdown is not reset.
        let mut heard: HashMap<String, (String, i64)> = HashMap::new();
        // `None` until the first read, so that one is sent even when there are no cards.
        let mut last: Option<Vec<Shown>> = None;
        let mut wait = Duration::ZERO;
        // Cards whose last click did not get through.
        let mut undelivered: HashSet<String> = HashSet::new();
        loop {
            match command_rx.recv_timeout(std::mem::replace(&mut wait, Duration::from_secs(2))) {
                Ok(Command::Dismiss(id)) => {
                    cards::remove_in(&dir, &id);
                    heard.remove(&id);
                    undelivered.remove(&id);
                }
                Ok(Command::Answer { card, choice }) => {
                    if deliver(&dir, &card, &choice) {
                        undelivered.remove(&card.id());
                    } else {
                        undelivered.insert(card.id());
                    }
                    // Send the list even if unchanged: the app disabled the buttons on click.
                    last = None;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
            let shown: Vec<Shown> = cards::list_in(&dir)
                .into_iter()
                .map(|mut card| {
                    let mut reachable = true;
                    if let Some(source) = card.source.clone() {
                        let id = card.id();
                        match cards::read_source(&source) {
                            Some(said) => {
                                let now = Local::now().timestamp();
                                let entry = heard.entry(id).or_insert_with(|| (said.clone(), now));
                                if entry.0 != said {
                                    *entry = (said.clone(), now);
                                }
                                card.updated = entry.1;
                                cards::apply_source(&mut card.body, &said);
                            }
                            None => {
                                reachable = false;
                                // Keep showing the last thing it said.
                                if let Some((said, at)) = heard.get(&id) {
                                    card.updated = *at;
                                    cards::apply_source(&mut card.body, said);
                                }
                            }
                        }
                    }
                    let failed = undelivered.contains(&card.id());
                    Shown { card, reachable, failed, sending: false }
                })
                .collect();
            if last.as_ref() != Some(&shown) {
                last = Some(shown.clone());
                if out_tx.send(shown).is_err() {
                    return;
                }
                wake();
            }
        }
    });
    (command_tx, out_rx)
}

fn width_of(card: &Card) -> f32 {
    if matches!(card.body, Body::Compare { .. }) { COMPARE_WIDTH } else { CARD_WIDTH }
}

/// A guess used only to keep new cards apart, before they have been drawn once.
fn height_of(card: &Card) -> f32 {
    match card.body {
        Body::Chart { .. } => 230.0,
        Body::Compare { .. } => 260.0,
        _ => 150.0,
    }
}

fn span(secs: i64) -> String {
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    let two = |n: i64| [if n < 10 { "0" } else { "" }, &n.to_string()].concat();
    match (h, m) {
        (0, 0) => [&s.to_string(), "s"].concat(),
        (0, _) => [&m.to_string(), "m ", &two(s), "s"].concat(),
        _ => [&h.to_string(), "h ", &two(m), "m"].concat(),
    }
}

fn label(ui: &mut Ui, text: impl Into<String>, size: f32, color: egui::Color32) {
    ui.add(egui::Label::new(egui::RichText::new(text).size(size).color(color)).wrap());
}

fn progress(ui: &mut Ui, updated: i64, done: Option<f64>, total: Option<f64>, eta: Option<u64>) {
    let fraction = match (done, total) {
        (Some(d), Some(t)) if t > 0.0 => Some((d / t).clamp(0.0, 1.0) as f32),
        _ => None,
    };
    if let Some(f) = fraction {
        let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 8.0), Sense::hover());
        ui.painter().rect_filled(r, Rounding::same(4.0), theme::FILL_CONTROL);
        let fill = Rect::from_min_size(r.min, Vec2::new(r.width() * f, r.height()));
        ui.painter().rect_filled(fill, Rounding::same(4.0), if f >= 1.0 { OK } else { LINK });
    }
    let mut parts = Vec::new();
    if let (Some(f), Some(d), Some(t)) = (fraction, done, total) {
        parts.push([&d.to_string(), " of ", &t.to_string(), " · ", &((f * 100.0).floor()).to_string(), "%"].concat());
    }
    if let Some(eta) = eta.filter(|_| fraction != Some(1.0)) {
        let finish = updated + eta.min(1_000_000_000) as i64;
        let left = finish - Local::now().timestamp();
        let clock = Local.timestamp_opt(finish, 0).single().map(|t| t.format("%-I:%M %p").to_string());
        if left > 0 {
            parts.push([&span(left), " left, about ", &clock.unwrap_or_default()].concat());
        } else {
            parts.push("due now".into());
        }
    }
    if !parts.is_empty() {
        label(ui, parts.join(" · "), 13.0, TEXT);
    }
}

/// The question and its buttons. Returns the option clicked.
fn choice(ui: &mut Ui, shown: &Shown) -> Option<String> {
    let Body::Choice { question, options, answer } = &shown.card.body else { return None };
    let mut clicked = None;
    label(ui, question.clone(), 13.0, TEXT);
    if let Some(answer) = answer {
        label(ui, ["✔ You chose ", answer].concat(), 13.0, theme::OK_TEXT);
        return None;
    }
    ui.horizontal_wrapped(|ui| {
        for option in options {
            if ui.add_enabled(!shown.sending, egui::Button::new(option)).clicked() {
                clicked = Some(option.clone());
            }
        }
    });
    if shown.failed {
        label(ui, "Not delivered: that session is not listening.", 12.0, theme::WAIT_TEXT);
    }
    clicked
}

fn body(ui: &mut Ui, card: &Card, pictures: &mut Pictures) {
    match &card.body {
        Body::Choice { .. } => {}
        Body::Chart { style, labels, series } => chart(ui, *style, labels, series),
        Body::Compare { before, after, captions } => compare(ui, pictures, before, after, captions),
        Body::Progress { done, total, eta_seconds, note } => {
            progress(ui, card.updated, *done, *total, *eta_seconds);
            if !note.is_empty() {
                label(ui, note.clone(), 12.0, TEXT_2);
            }
        }
        Body::Stats { items } => {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(24.0, 8.0);
                for item in items {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.label(egui::RichText::new(&item.value).font(theme::semibold(18.0)).color(TEXT));
                        ui.label(egui::RichText::new(&item.label).size(12.0).color(TEXT_2));
                    });
                }
            });
        }
        Body::Checklist { steps } => {
            for step in steps {
                let (mark, color, text) = match step.state {
                    StepState::Pending => ("○", TEXT_3, TEXT_2),
                    StepState::Running => ("●", LINK, TEXT),
                    StepState::Done => ("✔", OK, TEXT_2),
                    StepState::Failed => ("✖", theme::ACCENT, TEXT),
                };
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(mark).size(12.0).color(color));
                    label(ui, step.text.clone(), 13.0, text);
                });
            }
        }
        Body::Table { columns, rows } => {
            egui::ScrollArea::horizontal().id_salt(card.id()).show(ui, |ui| {
                egui::Grid::new(card.id()).striped(true).spacing(Vec2::new(16.0, 4.0)).show(ui, |ui| {
                    for c in columns {
                        ui.label(egui::RichText::new(c).size(12.0).color(TEXT_2));
                    }
                    ui.end_row();
                    for row in rows {
                        for cell in row {
                            ui.label(egui::RichText::new(cell).size(13.0).color(TEXT));
                        }
                        ui.end_row();
                    }
                });
            });
        }
        Body::Message { level, text } => {
            let color = match level {
                Level::Info => LINK,
                Level::Ok => OK,
                Level::Warn => WAIT,
                Level::Error => theme::ACCENT,
            };
            let word = match level {
                Level::Info => "Note",
                Level::Ok => "Done",
                Level::Warn => "Warning",
                Level::Error => "Problem",
            };
            ui.label(egui::RichText::new(word).font(theme::semibold(12.0)).color(color));
            label(ui, text.clone(), 13.0, TEXT);
        }
    }
}

impl NukeApp {
    pub(super) fn poll_cards(&mut self) {
        while let Ok(shown) = self.cards_rx.try_recv() {
            self.cards = shown;
            self.cards_loaded = true;
            let paths: Vec<&str> = self
                .cards
                .iter()
                .filter_map(|s| match &s.card.body {
                    Body::Compare { before, after, .. } => Some([before.as_str(), after.as_str()]),
                    _ => None,
                })
                .flatten()
                .collect();
            self.card_pictures.keep(&paths);
        }
    }

    /// The session node a card hangs from.
    fn card_owner(&self, card: &Card) -> Option<String> {
        let claudes = &self.state.claudes;
        let by_pid = card.pid.and_then(|p| claudes.iter().find(|c| c.pid as u32 == p));
        let owner = by_pid.or_else(|| claudes.iter().find(|c| is_session(c, &card.from)))?;
        Some(["claude-", &owner.pid.to_string()].concat())
    }

    fn node_rect(&self, id: &str) -> Option<Rect> {
        let node = self.graph_nodes.iter().find(|n| n.id == id)?;
        Some(Rect::from_min_size(*self.node_positions.get(id)?, node.size))
    }

    /// Gives each new card a free spot under the graph, near its session.
    pub(super) fn place_cards(&mut self, width: f32) {
        let ids: Vec<String> = self.cards.iter().map(|s| s.card.id()).collect();
        self.card_rects.retain(|id, _| ids.contains(id));
        let nodes: Vec<Rect> = self.graph_nodes.iter().filter_map(|n| self.node_rect(&n.id)).collect();
        let left = nodes.iter().map(|r| r.left()).fold(f32::INFINITY, f32::min);
        let left = if left.is_finite() { left } else { 40.0 };
        let bottom = nodes.iter().fold(0.0_f32, |low, r| low.max(r.bottom()));
        let size_of = |card: &Card| Vec2::new(width_of(card) + 28.0, height_of(card));
        // Cards with a saved place first, so new ones are put clear of them.
        for shown in &self.cards {
            let id = shown.card.id();
            if let Some(at) = self.layout.get(&["card:", &id].concat()) {
                let size = self.card_sizes.get(&id).copied().unwrap_or_else(|| size_of(&shown.card));
                self.card_rects.entry(id).or_insert(Rect::from_min_size(at, size));
            }
        }
        for i in 0..self.cards.len() {
            let id = self.cards[i].card.id();
            if self.card_rects.contains_key(&id) {
                continue;
            }
            let size = self.card_sizes.get(&id).copied().unwrap_or_else(|| size_of(&self.cards[i].card));
            let owner = self.card_owner(&self.cards[i].card).and_then(|o| self.node_rect(&o));
            let mut spot = Rect::from_min_size(Pos2::new(owner.map_or(left, |r| r.left()), bottom + 56.0), size);
            // Side by side, so lines do not run through cards; wrap at the board's width.
            let items = self.solid_items();
            while let Some(hit) = self.card_rects.values().chain(&items).find(|r| r.intersects(spot)).copied() {
                let mut next = Pos2::new(hit.right() + 24.0, spot.top());
                if next.x + size.x > left + width {
                    next = Pos2::new(left, hit.bottom() + 24.0);
                }
                spot = Rect::from_min_size(next, size);
            }
            // Saved even if never dragged, so cards do not swap places after a restart.
            self.layout.set(["card:", &id].concat(), spot.min);
            self.card_rects.insert(id, spot);
        }
    }

    /// Lines from each session to the cards it showed.
    pub(super) fn paint_card_edges(&self, painter: &Painter, canvas_rect: Rect) {
        let selected = self.selected_node_id();
        for shown in &self.cards {
            let Some(owner) = self.card_owner(&shown.card) else { continue };
            let (Some(from), Some(to)) = (self.node_rect(&owner), self.card_rects.get(&shown.card.id())) else {
                continue;
            };
            let p0 = self.world_to_screen(canvas_rect, from.center_bottom());
            let p3 = self.world_to_screen(canvas_rect, to.center_top());
            let bend = Vec2::new(0.0, ((p3.y - p0.y) * 0.5).clamp(-80.0, 80.0));
            let color = if selected.as_deref() == Some(owner.as_str()) { theme::ACCENT } else { theme::EDGE };
            painter.add(egui::epaint::CubicBezierShape::from_points_stroke(
                [p0, p0 + bend, p3 - bend, p3],
                false,
                egui::Color32::TRANSPARENT,
                Stroke::new(1.5_f32, color),
            ));
        }
    }

    /// The cards themselves: widgets in a layer that pans and zooms with the canvas.
    /// Returns whether the pointer is over one.
    pub(super) fn draw_cards(&mut self, ui: &mut Ui, canvas_rect: Rect) -> bool {
        let ctx = ui.ctx().clone();
        let to_screen = TSTransform::new(canvas_rect.min.to_vec2() + self.pan, self.zoom);
        let mut dismiss = None;
        let mut answered = None;
        let mut hovered = false;
        for shown in &self.cards {
            let card = &shown.card;
            let id = card.id();
            let Some(at) = self.card_rects.get(&id).map(|r| r.min) else { continue };
            let area = egui::Area::new(egui::Id::new(("card", &id)))
                .order(egui::Order::Background)
                .current_pos(at)
                .movable(true)
                .constrain(false);
            let layer = area.layer();
            ctx.set_sublayer(ui.layer_id(), layer);
            ctx.set_transform_layer(layer, to_screen);
            let response = area
                .show(&ctx, |ui| {
                    ui.set_clip_rect(to_screen.inverse() * canvas_rect);
                    // Selectable text would swallow drags that start on it.
                    ui.style_mut().interaction.selectable_labels = false;
                    egui::Frame::none()
                        .fill(SURFACE)
                        .stroke(Stroke::new(1.0_f32, SEPARATOR))
                        .rounding(Rounding::same(12.0))
                        .inner_margin(Margin::symmetric(14.0, 10.0))
                        .show(ui, |ui| {
                            ui.set_width(width_of(card));
                            ui.spacing_mut().item_spacing.y = 4.0;
                            let clicked = card_contents(ui, shown, &mut self.card_pictures);
                            if clicked.dismissed {
                                dismiss = Some(id.clone());
                            }
                            if let Some(choice) = clicked.choice {
                                answered = Some((id.clone(), choice));
                            }
                        });
                })
                .response;
            hovered |= response.contains_pointer();
            if response.dragged() {
                self.layout.set(["card:", &id].concat(), response.rect.min);
            }
            self.card_sizes.insert(id.clone(), response.rect.size());
            self.card_rects.insert(id, response.rect);
        }
        if let Some(id) = dismiss {
            self.cards.retain(|s| s.card.id() != id);
            let _ = self.cards_tx.send(Command::Dismiss(id));
        }
        if let Some((id, choice)) = answered {
            if let Some(shown) = self.cards.iter_mut().find(|s| s.card.id() == id) {
                shown.sending = true;
                let _ = self.cards_tx.send(Command::Answer { card: Box::new(shown.card.clone()), choice });
            }
        }
        hovered
    }
}

#[derive(Default)]
struct Clicked {
    dismissed: bool,
    choice: Option<String>,
}

/// Title, body and footer, and what was clicked on them.
fn card_contents(ui: &mut Ui, shown: &Shown, pictures: &mut Pictures) -> Clicked {
    let card = &shown.card;
    let mut dismissed = false;
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(&card.title).font(theme::semibold(13.0)).color(TEXT));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let x = egui::Button::new(egui::RichText::new("×").size(16.0).color(TEXT_3))
                .frame(false)
                .min_size(Vec2::splat(28.0));
            dismissed = ui.add(x).on_hover_text("Dismiss").clicked();
        });
    });
    body(ui, card, pictures);
    let picked = choice(ui, shown);
    let age = (Local::now().timestamp() - card.updated).max(0);
    let stale = matches!(card.body, Body::Progress { .. }) && age > STALE_SECS;
    let mut foot = [&card.from, " · ", &span(age), " ago"].concat();
    if !shown.reachable {
        foot.push_str(" · source not reachable");
    } else if stale {
        foot.push_str(" · no change for a while");
    }
    let warn = !shown.reachable || stale;
    label(ui, foot, 12.0, if warn { theme::WAIT_TEXT } else { TEXT_3 });
    Clicked { dismissed, choice: picked }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_sends_one_message_to_the_session_that_asked() {
        let dir = std::env::temp_dir().join(nuke_desktop::board::new_id("nuke-choice"));
        let card = Card {
            from: "s".into(),
            pid: Some(std::process::id()),
            slot: None,
            key: "merge".into(),
            title: "Merge?".into(),
            updated: 1,
            source: None,
            body: Body::Choice { question: "Now?".into(), options: vec!["Yes".into(), "No".into()], answer: None },
        };
        cards::put_in(&dir, &card).unwrap();
        // No inbox: nobody is listening, so the card stays unanswered.
        assert!(!deliver(&dir, &card, "Yes"));
        assert_eq!(cards::list_in(&dir), [card.clone()]);
        std::fs::create_dir_all(inbox::dir_in(&dir, std::process::id())).unwrap();
        assert!(deliver(&dir, &card, "Yes"));
        assert!(!deliver(&dir, &card, "Yes"));
        let sent: Vec<String> = inbox::take_in(&dir, std::process::id()).into_iter().map(|m| m.text).collect();
        assert_eq!(sent, ["[card] \"Merge?\" (key merge): Yes"]);
        // A session that was killed: its folder is still there, its process is not.
        let dead = Card { key: "old".into(), pid: Some(u32::MAX), ..card };
        cards::put_in(&dir, &dead).unwrap();
        std::fs::create_dir_all(inbox::dir_in(&dir, u32::MAX)).unwrap();
        assert!(!deliver(&dir, &dead, "Yes"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
