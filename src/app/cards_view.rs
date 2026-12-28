//! The **Live** strip above the board, and the thread that keeps it current.

use super::NukeApp;
use crate::theme::{self, BG_BOARD, LINK, OK, SEPARATOR, SURFACE, TEXT, TEXT_2, TEXT_3, WAIT};
use chrono::{Local, TimeZone};
use egui::{Align, Layout, Margin, Rect, Rounding, Sense, Stroke, Ui, Vec2};
use nuke_desktop::cards::{self, Body, Card, Level, StepState};
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

/// A progress card silent for this long is marked as possibly stuck.
const STALE_SECS: i64 = 600;

#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub card: Card,
    /// False when the card has a source that cannot be read.
    pub reachable: bool,
}

/// Reads cards and their sources off the UI thread. Send a card id to dismiss it.
pub fn spawn(wake: impl Fn() + Send + 'static) -> (Sender<String>, Receiver<Vec<Shown>>) {
    let (dismiss_tx, dismiss_rx) = mpsc::channel::<String>();
    let (out_tx, out_rx) = mpsc::channel();
    thread::spawn(move || {
        let dir = crate::board::hub_dir();
        // Last thing each source said, and when it changed, so a countdown is not reset.
        let mut heard: HashMap<String, (String, i64)> = HashMap::new();
        let mut last = Vec::new();
        loop {
            match dismiss_rx.recv_timeout(Duration::from_secs(2)) {
                Ok(id) => {
                    cards::remove_in(&dir, &id);
                    heard.remove(&id);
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
                    Shown { card, reachable }
                })
                .collect();
            if shown != last {
                last = shown.clone();
                if out_tx.send(shown).is_err() {
                    return;
                }
                wake();
            }
        }
    });
    (dismiss_tx, out_rx)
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

fn body(ui: &mut Ui, card: &Card) {
    match &card.body {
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
        }
    }

    /// Pinned above the canvas, so it stays put while the board pans and zooms.
    pub(super) fn draw_cards(&mut self, ui: &mut Ui) {
        if self.cards.is_empty() {
            return;
        }
        let max = (ui.available_height() * 0.5).max(160.0);
        let mut dismiss = None;
        // A plain frame, not a panel: a panel would keep its first, too small height.
        egui::Frame::none()
            .fill(BG_BOARD)
            .inner_margin(Margin::symmetric(12.0, 10.0))
            .show(ui, |ui| {
                egui::ScrollArea::vertical().id_salt("live_cards").max_height(max).auto_shrink([false, true]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    for shown in &self.cards {
                        let card = &shown.card;
                        egui::Frame::none()
                            .fill(SURFACE)
                            .stroke(Stroke::new(1.0_f32, SEPARATOR))
                            .rounding(Rounding::same(12.0))
                            .inner_margin(Margin::symmetric(14.0, 10.0))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.spacing_mut().item_spacing.y = 4.0;
                                ui.horizontal(|ui| {
                                    ui.label(egui::RichText::new(&card.title).font(theme::semibold(13.0)).color(TEXT));
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        let x = egui::Button::new(egui::RichText::new("×").size(16.0).color(TEXT_3))
                                            .frame(false)
                                            .min_size(Vec2::splat(28.0));
                                        if ui.add(x).on_hover_text("Dismiss").clicked() {
                                            dismiss = Some(card.id());
                                        }
                                    });
                                });
                                body(ui, card);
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
                            });
                    }
                });
            });
        if let Some(id) = dismiss {
            self.cards.retain(|s| s.card.id() != id);
            let _ = self.cards_tx.send(id);
        }
    }
}
