//! The centre column for one session: messages, live status, waiting banner, message box.

use super::icons::{self, Icon};
use super::{short_name, NukeApp};
use crate::chat::{Tool, Turn};
use crate::proc_scan::{AgentStatus, ClaudeInfo};
use crate::theme::{self, ACCENT, BG_CHAT, BORDER, SEPARATOR, SURFACE, TEXT, TEXT_2, TEXT_3, WAIT};
use chrono::{Local, TimeZone};
use egui::text::{LayoutJob, TextFormat};
use egui::{Align, Align2, FontId, Layout, Margin, Rect, Rounding, Sense, Stroke, Ui, Vec2};

const COLUMN: f32 = 640.0;
const BODY: f32 = 15.0;
const BODY_COLOR: egui::Color32 = egui::Color32::from_rgb(0xe6, 0xe6, 0xea);

/// Whether the message box can send, and what it says when it cannot.
#[derive(Debug, PartialEq, Eq)]
pub enum Composer {
    ReadOnly,
    Live { waiting: bool },
}

pub fn composer_state(live: bool, status: AgentStatus) -> Composer {
    if live {
        Composer::Live { waiting: status == AgentStatus::Waiting }
    } else {
        Composer::ReadOnly
    }
}

/// `Today 7:41 PM`, `Yesterday 9:02 AM`, `Dec 3, 4:10 PM`.
fn stamp(ts: i64) -> String {
    let Some(t) = Local.timestamp_opt(ts, 0).single().filter(|_| ts > 0) else {
        return String::new();
    };
    let days = (Local::now().date_naive() - t.date_naive()).num_days();
    match days {
        0 => t.format("Today %-I:%M %p").to_string(),
        1 => t.format("Yesterday %-I:%M %p").to_string(),
        _ => t.format("%b %-d, %-I:%M %p").to_string(),
    }
}

/// Centres a column of at most `COLUMN` px with `pad` either side.
fn column<R>(ui: &mut Ui, pad: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let width = (ui.available_width() - pad * 2.0).clamp(120.0, COLUMN);
    let side = ((ui.available_width() - width) * 0.5).max(0.0);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(side);
        ui.vertical(|ui| {
            ui.set_width(width);
            add(ui)
        })
        .inner
    })
    .inner
}

pub fn avatar(ui: &mut Ui, letter: char, size: f32) {
    let (r, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    ui.painter().rect_filled(r, Rounding::same(size * 0.3), theme::AVATAR_BG);
    ui.painter().text(r.center(), Align2::CENTER_CENTER, letter, theme::semibold(12.0), theme::AVATAR_TEXT);
}

fn text_style(font: FontId, color: egui::Color32) -> TextFormat {
    TextFormat { font_id: font, color, line_height: Some(BODY * 1.55), valign: Align::Center, ..Default::default() }
}

/// Appends one line with `` `code` `` and `**bold**` spans.
fn inline(job: &mut LayoutJob, line: &str, base: &TextFormat) {
    for (i, chunk) in line.split('`').enumerate() {
        if i % 2 == 1 {
            let mut code = text_style(FontId::monospace(13.0), TEXT);
            code.background = SURFACE;
            job.append(chunk, 0.0, code);
            continue;
        }
        for (j, part) in chunk.split("**").enumerate() {
            let mut style = base.clone();
            if j % 2 == 1 {
                style.font_id = theme::semibold(base.font_id.size);
            }
            job.append(part, 0.0, style);
        }
    }
}

/// A fenced block or a run of prose.
#[derive(Debug, PartialEq, Eq)]
pub enum Block<'a> {
    Prose(Vec<&'a str>),
    Code(Vec<&'a str>),
}

pub fn blocks(text: &str) -> Vec<Block<'_>> {
    let mut out = Vec::new();
    let mut lines = Vec::new();
    let mut code = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            if code {
                out.push(Block::Code(std::mem::take(&mut lines)));
            } else if !lines.is_empty() {
                out.push(Block::Prose(std::mem::take(&mut lines)));
            }
            code = !code;
        } else if !code && line.trim().is_empty() {
            if !lines.is_empty() {
                out.push(Block::Prose(std::mem::take(&mut lines)));
            }
        } else {
            lines.push(line);
        }
    }
    if !lines.is_empty() {
        out.push(if code { Block::Code(lines) } else { Block::Prose(lines) });
    }
    out
}

/// Basic markdown: paragraphs, headings, bullets, inline code, bold and fenced code.
pub fn markdown(ui: &mut Ui, text: &str, color: egui::Color32) {
    for block in blocks(text) {
        match block {
            Block::Code(lines) => {
                egui::Frame::none()
                    .fill(SURFACE)
                    .rounding(Rounding::same(8.0))
                    .inner_margin(Margin::symmetric(12.0, 10.0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::horizontal().id_salt(lines.as_ptr()).show(ui, |ui| {
                            let code = egui::RichText::new(lines.join("\n")).monospace().size(13.0).color(TEXT);
                            ui.add(egui::Label::new(code).extend());
                        });
                    });
            }
            Block::Prose(lines) => {
                let mut job = LayoutJob::default();
                for (i, line) in lines.iter().enumerate() {
                    let body = text_style(FontId::proportional(BODY), color);
                    if i > 0 {
                        job.append("\n", 0.0, body.clone());
                    }
                    let trimmed = line.trim_start();
                    if let Some(head) = trimmed.strip_prefix('#') {
                        let head = head.trim_start_matches('#').trim();
                        inline(&mut job, head, &text_style(theme::semibold(BODY), TEXT));
                    } else if let Some(item) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
                        job.append("•  ", (line.len() - trimmed.len()) as f32 * 4.0, body.clone());
                        inline(&mut job, item, &body);
                    } else {
                        inline(&mut job, line, &body);
                    }
                }
                job.wrap.max_width = ui.available_width();
                ui.label(job);
            }
        }
    }
}

fn user_bubble(ui: &mut Ui, text: &str, images: usize) {
    let max = 460.0_f32.min(ui.available_width());
    ui.with_layout(Layout::top_down(Align::Max), |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        if images > 0 {
            let plural = if images == 1 { "" } else { "s" };
            let label = [images.to_string().as_str(), " image", plural, " attached"].concat();
            egui::Frame::none()
                .fill(SURFACE)
                .stroke(Stroke::new(1.0_f32, SEPARATOR))
                .rounding(Rounding::same(12.0))
                .inner_margin(Margin::symmetric(12.0, 8.0))
                .show(ui, |ui| ui.label(egui::RichText::new(label).color(TEXT_2)));
        }
        if text.is_empty() {
            return;
        }
        let mut job = LayoutJob::default();
        let style = TextFormat { line_height: Some(BODY * 1.5), ..text_style(FontId::proportional(BODY), TEXT) };
        job.append(text, 0.0, style);
        job.wrap.max_width = max - 28.0;
        let galley = ui.fonts(|f| f.layout_job(job));
        let (r, _) = ui.allocate_exact_size(galley.size() + Vec2::new(28.0, 20.0), Sense::hover());
        ui.painter().rect_filled(r, Rounding::same(18.0), theme::BUBBLE_USER);
        // A label, not a painted galley, so the text can be selected and read aloud.
        ui.put(r.shrink2(Vec2::new(14.0, 10.0)), egui::Label::new(galley));
    });
}

/// The `Used N tools` row, expanding to the list on click.
fn tool_row(ui: &mut Ui, id: egui::Id, tools: &[Tool]) {
    let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    let mut label = String::from(if open { "⏷  " } else { "⏵  " });
    label.push_str("Used ");
    label.push_str(&tools.len().to_string());
    label.push_str(if tools.len() == 1 { " tool" } else { " tools" });
    let btn = egui::Button::new(egui::RichText::new(label).size(12.5).color(TEXT_2))
        .fill(egui::Color32::TRANSPARENT)
        .stroke(Stroke::new(1.0_f32, SEPARATOR));
    if ui.add(btn).clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_temp(id, open));
    }
    if open {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 2.0);
            ui.spacing_mut().interact_size.y = 20.0;
            for t in tools {
                ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    ui.label(egui::RichText::new(&t.name).size(12.0).color(TEXT_2));
                    let detail = egui::RichText::new(&t.detail).monospace().size(12.0).color(TEXT_3);
                    ui.add(egui::Label::new(detail).truncate());
                });
            }
        });
    }
}

impl NukeApp {
    /// Points the reader at the open session and takes any new snapshot.
    pub(super) fn sync_chat(&mut self) {
        let want = self.current_claude().and_then(|c| c.transcript.clone());
        if want != self.chat_path {
            self.chat_path = want.clone();
            self.chat_turns = Default::default();
            self.chat_truncated = false;
            let _ = self.chat_tx.send(want);
        }
        while let Ok(snap) = self.chat_rx.try_recv() {
            if Some(&snap.path) == self.chat_path.as_ref() {
                self.chat_turns = snap.turns;
                self.chat_truncated = snap.truncated;
            }
        }
    }

    pub(super) fn draw_session(&mut self, ui: &mut Ui) {
        let Some(c) = self.current_claude().cloned() else {
            ui.centered_and_justified(|ui| {
                ui.label(egui::RichText::new("No Claude session is running. Ctrl+N starts one.").color(TEXT_3));
            });
            return;
        };
        egui::TopBottomPanel::bottom("composer")
            .show_separator_line(false)
            .frame(egui::Frame::none().fill(BG_CHAT).inner_margin(Margin { left: 0.0, right: 0.0, top: 16.0, bottom: 24.0 }))
            .show_inside(ui, |ui| column(ui, 32.0, |ui| self.composer(ui, &c)));
        egui::ScrollArea::vertical()
            .id_salt(("chat", c.pid))
            .auto_shrink(false)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                ui.add_space(28.0);
                column(ui, 32.0, |ui| self.messages(ui, &c));
                ui.add_space(8.0);
            });
    }

    fn messages(&mut self, ui: &mut Ui, c: &ClaudeInfo) {
        ui.spacing_mut().item_spacing.y = 22.0;
        let name = short_name(&c.display_name);
        let turns = self.chat_turns.clone();
        let centred = |ui: &mut Ui, text: String| {
            ui.vertical_centered(|ui| {
                ui.label(egui::RichText::new(text).size(12.0).color(TEXT_3));
            });
        };
        if self.chat_truncated {
            centred(ui, "Earlier messages are in the terminal.".to_string());
        }
        match turns.first() {
            Some(Turn::User { ts, .. }) | Some(Turn::Assistant { ts, .. }) => centred(ui, stamp(*ts)),
            None => centred(ui, "No messages yet.".to_string()),
        }
        let mut show: Option<String> = None;
        for (i, turn) in turns.iter().enumerate() {
            match turn {
                Turn::User { text, images, .. } => user_bubble(ui, text, *images),
                Turn::Assistant { text, tools, board, .. } => {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 10.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            avatar(ui, 'C', 20.0);
                            ui.label(egui::RichText::new(&name).font(theme::medium(13.0)).color(TEXT));
                        });
                        if !tools.is_empty() {
                            tool_row(ui, egui::Id::new(("tools", c.pid, i)), tools);
                        }
                        for t in text {
                            markdown(ui, t, BODY_COLOR);
                        }
                        for action in board {
                            if self.board_card(ui, action.is_image, action.item_id.as_deref()) {
                                show = action.item_id.clone();
                            }
                        }
                    });
                }
            }
        }
        if let Some(id) = show {
            self.show_on_board(&id);
        }
        self.live_status(ui, c);
    }

    /// The card for something this agent posted. Returns true when **Show** is clicked.
    fn board_card(&self, ui: &mut Ui, is_image: bool, item_id: Option<&str>) -> bool {
        let here = item_id.is_some_and(|id| self.items.iter().any(|it| it.id() == id));
        let mut clicked = false;
        egui::Frame::none()
            .fill(theme::SURFACE)
            .stroke(Stroke::new(1.0_f32, SEPARATOR))
            .rounding(Rounding::same(12.0))
            .inner_margin(Margin::symmetric(14.0, 12.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::hover());
                    ui.painter().rect_filled(r, Rounding::same(8.0), theme::NOTE_BG);
                    let glyph = Rect::from_center_size(r.center(), Vec2::splat(16.0));
                    icons::paint(ui.painter(), glyph, Icon::Note, theme::NOTE_HEADING);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        let title = if is_image { "Image" } else { "Handoff note" };
                        ui.label(egui::RichText::new(title).font(theme::medium(13.5)).color(TEXT));
                        let sub = if here { "On this board" } else { "Not on this board" };
                        ui.label(egui::RichText::new(sub).size(12.0).color(TEXT_2));
                    });
                    if here {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let show = egui::RichText::new("Show").font(theme::medium(13.0)).color(theme::LINK_TEXT_ACCENT);
                            clicked = ui.add(egui::Button::new(show).frame(false)).clicked();
                        });
                    }
                });
            });
        clicked
    }

    /// Selects a board item and centres it in the board pane.
    pub(super) fn show_on_board(&mut self, id: &str) {
        self.board_open = true;
        self.selected_items.clear();
        self.selected_items.insert(id.to_string());
        self.selection = Some(super::Selection::Item(id.to_string()));
        if let Some(item) = self.items.iter().find(|it| it.id() == id) {
            let centre = self.item_bbox(item).center();
            let view = self.last_canvas_rect.size() * 0.5;
            self.pan = view - Vec2::new(centre.x, centre.y) * self.zoom;
        }
    }

    fn live_status(&self, ui: &mut Ui, c: &ClaudeInfo) {
        if c.session.status != AgentStatus::Working {
            return;
        }
        // The agent's own last action reads better than a child process command line.
        let doing = Some(c.session.latest_action.clone())
            .filter(|a| !a.is_empty())
            .or_else(|| c.running_cmd.clone())
            .unwrap_or_else(|| "Working".to_string());
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let (r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 8.0, theme::tint(theme::OK, 38));
            ui.painter().circle_filled(r.center(), 4.0, theme::OK);
            ui.add(egui::Label::new(egui::RichText::new(doing).size(13.5).color(TEXT_2)).truncate());
        });
    }

    fn waiting_banner(&mut self, ui: &mut Ui, c: &ClaudeInfo) {
        if c.session.status != AgentStatus::Waiting {
            return;
        }
        let what = if c.session.waiting_for.is_empty() { "It is waiting for input" } else { &c.session.waiting_for };
        let mut open = false;
        egui::Frame::none()
            .fill(theme::tint(WAIT, 20))
            .stroke(Stroke::new(1.0_f32, theme::tint(WAIT, 71)))
            .rounding(Rounding::same(12.0))
            .inner_margin(Margin::symmetric(14.0, 12.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 4.0, WAIT);
                    ui.vertical(|ui| {
                        ui.set_max_width((ui.available_width() - 150.0).max(100.0));
                        ui.spacing_mut().item_spacing.y = 0.0;
                        let mut head = short_name(&c.display_name);
                        head.push_str(" is waiting for you");
                        ui.label(egui::RichText::new(head).font(theme::medium(13.5)).color(TEXT));
                        ui.label(egui::RichText::new(what).size(12.0).color(theme::WAIT_TEXT));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let lbl = egui::RichText::new("Open in Terminal").font(theme::semibold(13.0)).color(theme::ON_ACCENT);
                        open = ui.add(egui::Button::new(lbl).fill(WAIT)).clicked();
                    });
                });
            });
        ui.add_space(12.0);
        if open {
            self.open_in_kitty(c.pid, &c.cwd, true);
        }
    }

    fn composer(&mut self, ui: &mut Ui, c: &ClaudeInfo) {
        self.waiting_banner(ui, c);
        let state = composer_state(false, c.session.status);
        egui::Frame::none()
            .fill(SURFACE)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .rounding(Rounding::same(20.0))
            .shadow(egui::epaint::Shadow {
                offset: Vec2::new(0.0, 8.0),
                blur: 28.0,
                spread: 0.0,
                color: egui::Color32::from_black_alpha(89),
            })
            .inner_margin(Margin { left: 18.0, right: 14.0, top: 14.0, bottom: 10.0 })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if state == Composer::ReadOnly {
                    ui.add_space(2.0);
                    ui.label(
                        egui::RichText::new("Read-only. This session wasn't started from NUKE.")
                            .size(BODY)
                            .color(TEXT_2),
                    );
                    ui.add_space(8.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let lbl = egui::RichText::new("Open in Terminal").font(theme::medium(13.0)).color(theme::ON_ACCENT);
                        if ui.add(egui::Button::new(lbl).fill(ACCENT)).clicked() {
                            self.open_in_kitty(c.pid, &c.cwd, true);
                        }
                    });
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unstarted_sessions_are_read_only_and_live_ones_report_waiting() {
        assert_eq!(composer_state(false, AgentStatus::Waiting), Composer::ReadOnly);
        assert_eq!(composer_state(true, AgentStatus::Waiting), Composer::Live { waiting: true });
        assert_eq!(composer_state(true, AgentStatus::Working), Composer::Live { waiting: false });
    }

    #[test]
    fn markdown_splits_prose_and_fences() {
        let got = blocks("a\nb\n\nc\n```rust\nlet x;\n\nlet y;\n```\nd");
        assert_eq!(
            got,
            [
                Block::Prose(vec!["a", "b"]),
                Block::Prose(vec!["c"]),
                Block::Code(vec!["let x;", "", "let y;"]),
                Block::Prose(vec!["d"]),
            ]
        );
    }
}
