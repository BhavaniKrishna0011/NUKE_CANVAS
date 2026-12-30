//! The centre column for one session: messages, live status, waiting banner, message box.

use super::hub;
use super::PasteTrigger;
use super::icons::{self, Icon};
use super::room_view::Direct;
use super::{board_io, launch, short_name, steps, term_view, NukeApp};
use crate::board::BoardItem;
use crate::chat::{self, Part, Turn};
use crate::proc_scan::{AgentStatus, ClaudeInfo};
use crate::theme::{self, ACCENT, BG_CHAT, BORDER, SEPARATOR, SURFACE, TEXT, TEXT_2, TEXT_3, WAIT, LINK};
use chrono::{Local, TimeZone};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use egui::text::{LayoutJob, TextFormat};
use egui::{Align, Align2, FontId, Key, Layout, Margin, Modifiers, Rect, Rounding, Sense, Stroke, Ui, Vec2};

const COLUMN: f32 = 640.0;
const BODY: f32 = 15.0;
const BODY_COLOR: egui::Color32 = egui::Color32::from_rgb(0xe6, 0xe6, 0xea);

/// A message handed to a session that its transcript does not show yet.
pub struct Pending {
    pub pid: i32,
    pub text: String,
    pub sent: Instant,
}

/// After this long without appearing in the transcript a message counts as lost.
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(45);
/// Marks an attached board image inside a message.
const ATTACH: &str = "[From the board] ";

/// Splits a sent message into its attachment lines and the rest.
pub fn split_attachments(text: &str) -> (Vec<&str>, String) {
    let attached = text.lines().filter_map(|l| l.strip_prefix(ATTACH)).collect();
    let body = text.lines().filter(|l| !l.starts_with(ATTACH)).collect::<Vec<_>>().join("\n");
    (attached, body.trim().to_string())
}

/// The message to send, or `None` if there is nothing in it.
fn compose(draft: &str, attached: &[BoardItem]) -> Option<String> {
    let mut text = draft.trim().to_string();
    for item in attached {
        if let Some(path) = item.resolved_image_path() {
            text.push('\n');
            text.push_str(ATTACH);
            text.push_str(&path.to_string_lossy());
            text.push_str(" (item ");
            text.push_str(item.id());
            text.push(')');
        }
    }
    let text = text.trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// Whether a message sent at `sent` would by now be older than every turn still kept.
fn scrolled_away(turns: &[Turn], truncated: bool, sent: i64) -> bool {
    let oldest = turns.first().map(|t| match t {
        Turn::User { ts, .. } | Turn::Assistant { ts, .. } | Turn::Command { ts, .. } | Turn::Compacted { ts, .. } => *ts,
    });
    truncated && oldest.is_some_and(|ts| ts > sent + DELIVERY_TIMEOUT.as_secs() as i64)
}

/// Puts an undelivered message back, ahead of anything typed since.
pub(super) fn restore_draft(drafts: &mut HashMap<i32, String>, pid: i32, text: String) {
    let draft = drafts.entry(pid).or_default();
    *draft = match draft.is_empty() {
        true => text,
        false => [&text, "\n", draft.as_str()].concat(),
    };
}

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

/// Messages, replies and calls so far; it grows when something new is said.
fn spoken(turns: &[Turn]) -> usize {
    turns.iter().map(|t| if let Turn::Assistant { parts, .. } = t { parts.len() } else { 1 }).sum()
}

/// egui places the message box by its height in the frame before, and the chat scrolls a
/// frame after that, so a new line made both jump. A change is drawn twice more, unshown,
/// before anything reaches the screen.
pub(super) fn keep_still(ui: &Ui, height: f32) {
    const PASSES: usize = 3;
    ui.ctx().options_mut(|o| o.max_passes = std::num::NonZeroUsize::new(PASSES).unwrap_or(o.max_passes));
    let id = egui::Id::new("composer_height");
    let (last, mut again) = ui.data(|d| d.get_temp::<(f32, usize)>(id)).unwrap_or((height, 0));
    if (height - last).abs() > 0.5 {
        again = PASSES - 1;
    }
    if again > 0 {
        ui.ctx().request_discard("the message box changed height");
        again -= 1;
    }
    ui.data_mut(|d| d.insert_temp(id, (height, again)));
}

/// Centres a column of at most `COLUMN` px with `pad` either side.
pub(super) fn column<R>(ui: &mut Ui, pad: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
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

/// A link in a laid-out paragraph: its character range and the path it points to.
type Link = (std::ops::Range<usize>, String);

/// The markdown file a word points at: `notes.md`, `[label](dir/notes.md)`, `a.md:12`.
pub fn doc_path(word: &str) -> Option<&str> {
    let word = match word.split_once("](") {
        Some((_, target)) => target.split(')').next()?,
        None => word.trim_matches(|c: char| "()[]<>\"'.,;:!?*".contains(c)),
    };
    let word = word.split_once(".md:").map_or(word, |(stem, _)| &word[..stem.len() + 3]);
    let web = word.contains("://");
    (!web && word.len() > 3 && word.to_ascii_lowercase().ends_with(".md")).then_some(word)
}

/// Appends `text`, turning paths of markdown files into links.
fn linked(job: &mut LayoutJob, text: &str, style: &TextFormat, links: &mut Vec<Link>) {
    for piece in text.split_inclusive(char::is_whitespace) {
        let word = piece.trim_end();
        match doc_path(word) {
            Some(path) => {
                let start = job.text.chars().count();
                let mut link = style.clone();
                link.color = LINK;
                link.underline = Stroke::new(1.0_f32, LINK);
                job.append(word, 0.0, link);
                links.push((start..job.text.chars().count(), path.to_string()));
                job.append(&piece[word.len()..], 0.0, style.clone());
            }
            None => job.append(piece, 0.0, style.clone()),
        }
    }
}

/// Appends one line with `` `code` `` and `**bold**` spans.
fn inline(job: &mut LayoutJob, line: &str, base: &TextFormat, links: &mut Vec<Link>) {
    for (i, chunk) in line.split('`').enumerate() {
        if i % 2 == 1 {
            let mut code = text_style(FontId::monospace(13.0), TEXT);
            code.background = SURFACE;
            linked(job, chunk, &code, links);
            continue;
        }
        for (j, part) in chunk.split("**").enumerate() {
            let mut style = base.clone();
            if j % 2 == 1 {
                style.font_id = theme::semibold(base.font_id.size);
            }
            linked(job, part, &style, links);
        }
    }
}

/// A selectable paragraph. Returns the link clicked, if any.
fn paragraph(ui: &mut Ui, job: LayoutJob, links: &[Link]) -> Option<String> {
    let (at, galley, response) = egui::Label::new(job).sense(Sense::click_and_drag()).layout_in_ui(ui);
    let over = response.hover_pos().and_then(|p| {
        let cursor = galley.cursor_from_pos(p - at);
        // The nearest character is found even from far away, so check the pointer is on it.
        let near = galley.pos_from_cursor(&cursor).expand2(Vec2::new(10.0, 0.0)).contains((p - at).to_pos2());
        links.iter().find(|(range, _)| near && range.contains(&cursor.ccursor.index))
    });
    egui::text_selection::LabelSelectionState::label_text_selection(
        ui, &response, at, galley.clone(), TEXT, Stroke::NONE,
    );
    let (_, path) = over?;
    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    response.clicked().then(|| path.clone())
}

/// A fenced block or a run of prose.
#[derive(Debug, PartialEq, Eq)]
pub enum Block<'a> {
    Prose(Vec<&'a str>),
    Table(Vec<&'a str>),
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
    out.into_iter().flat_map(split_tables).collect()
}

/// Lifts runs of `|` lines out of prose.
fn split_tables(block: Block<'_>) -> Vec<Block<'_>> {
    let Block::Prose(lines) = block else { return vec![block] };
    let mut out: Vec<Block<'_>> = Vec::new();
    for line in lines {
        let row = line.trim_start().starts_with('|');
        match out.last_mut() {
            Some(Block::Table(rows)) if row => rows.push(line),
            Some(Block::Prose(prose)) if !row => prose.push(line),
            _ if row => out.push(Block::Table(vec![line])),
            _ => out.push(Block::Prose(vec![line])),
        }
    }
    out
}

/// The cells of each table row, without the `|---|` line.
fn cells(rows: &[&str]) -> Vec<Vec<String>> {
    rows.iter()
        .filter(|r| !r.chars().all(|c| "|-: ".contains(c)))
        .map(|r| r.trim().trim_matches('|').split('|').map(|c| c.trim().to_string()).collect())
        .collect()
}

/// Basic markdown: paragraphs, headings, bullets, tables, inline code, bold and fenced code.
/// Returns the markdown link clicked, if any.
pub fn markdown(ui: &mut Ui, text: &str, color: egui::Color32) -> Option<String> {
    let mut clicked = None;
    for block in blocks(text) {
        match block {
            Block::Table(rows) => {
                let rows = cells(&rows);
                let columns = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
                let width = (ui.available_width() / columns as f32 - 16.0).max(60.0);
                egui::ScrollArea::horizontal().id_salt(("table", ui.next_auto_id())).show(ui, |ui| {
                    egui::Grid::new(ui.next_auto_id()).striped(true).spacing(Vec2::new(16.0, 6.0)).show(ui, |ui| {
                        for (i, row) in rows.iter().enumerate() {
                            for cell in row {
                                let font = if i == 0 { theme::semibold(13.0) } else { FontId::proportional(13.0) };
                                let mut job = LayoutJob::default();
                                let mut links = Vec::new();
                                inline(&mut job, cell, &text_style(font, color), &mut links);
                                job.wrap.max_width = width;
                                ui.vertical(|ui| {
                                    ui.set_max_width(width);
                                    clicked = clicked.take().or(paragraph(ui, job, &links));
                                });
                            }
                            ui.end_row();
                        }
                    });
                });
            }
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
                let mut links = Vec::new();
                for (i, line) in lines.iter().enumerate() {
                    let body = text_style(FontId::proportional(BODY), color);
                    if i > 0 {
                        job.append("\n", 0.0, body.clone());
                    }
                    let trimmed = line.trim_start();
                    if let Some(head) = trimmed.strip_prefix('#') {
                        let head = head.trim_start_matches('#').trim();
                        inline(&mut job, head, &text_style(theme::semibold(BODY), TEXT), &mut links);
                    } else if let Some(item) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
                        job.append("•  ", (line.len() - trimmed.len()) as f32 * 4.0, body.clone());
                        inline(&mut job, item, &body, &mut links);
                    } else {
                        inline(&mut job, line, &body, &mut links);
                    }
                }
                job.wrap.max_width = ui.available_width();
                clicked = clicked.take().or(paragraph(ui, job, &links));
            }
        }
    }
    clicked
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

/// A slash command echoed right-aligned, with its terminal output below in a frame.
fn command_turn(ui: &mut Ui, id: egui::Id, name: &str, args: &str, output: &str) {
    let name = name.trim_start_matches('/');
    let cmd = if args.is_empty() { ["/", name].concat() } else { ["/", name, " ", args].concat() };
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.with_layout(Layout::top_down(Align::Max), |ui| {
            ui.label(egui::RichText::new(cmd).monospace().size(12.0).color(TEXT_2));
        });
        if output.is_empty() {
            return;
        }
        output_block(ui, id, output, TEXT_2);
    });
}

/// Terminal output in a frame; a long one shows its first lines until asked for more.
pub(super) fn output_block(ui: &mut Ui, id: egui::Id, output: &str, color: egui::Color32) {
    const PREVIEW_LINES: usize = 12;
        let lines: Vec<&str> = output.lines().collect();
        let long = lines.len() > PREVIEW_LINES;
        let mut show_all = long && ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
        let shown: std::borrow::Cow<'_, str> =
            if !long || show_all { output.into() } else { lines[..PREVIEW_LINES].join("\n").into() };
        egui::Frame::none()
            .fill(SURFACE)
            .stroke(Stroke::new(1.0_f32, SEPARATOR))
            .rounding(Rounding::same(8.0))
            .inner_margin(Margin::symmetric(12.0, 10.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 6.0;
                // Columns stay lined up: long lines scroll instead of wrapping.
                egui::ScrollArea::horizontal().id_salt(id).show(ui, |ui| {
                    let text = egui::RichText::new(term_view::drawable(&shown)).monospace().size(12.0).color(color);
                    ui.add(egui::Label::new(text).extend());
                });
                if long {
                    let toggle = if show_all { "Show less" } else { "Show all" };
                    let btn = egui::Button::new(
                        egui::RichText::new(toggle).size(12.0).color(theme::LINK_TEXT_ACCENT),
                    )
                    .frame(false);
                    if ui.add(btn).clicked() {
                        show_all = !show_all;
                        ui.data_mut(|d| d.insert_temp(id, show_all));
                    }
                }
            });
}

impl NukeApp {
    /// Points the reader at the open session and takes any new snapshot.
    pub(super) fn sync_chat(&mut self) {
        let want = self.current_claude().and_then(|c| c.transcript.clone());
        if want != self.chat_path {
            self.chat_path = want.clone();
            self.chat_turns = Default::default();
            self.chat_truncated = false;
            let _ = self.chat_tx.send(chat::Command::Open(want));
        }
        let follow: Vec<_> = self.state.claudes.iter().filter_map(|c| c.transcript.clone()).collect();
        if follow != self.followed {
            self.followed = follow.clone();
            self.relays.retain(|p, _| follow.contains(p));
            let _ = self.chat_tx.send(chat::Command::Follow(follow));
        }
        while let Ok(update) = self.chat_rx.try_recv() {
            match update {
                chat::Update::Chat(snap) => {
                    if Some(&snap.path) == self.chat_path.as_ref() {
                        self.chat_turns = snap.turns;
                        self.chat_truncated = snap.truncated;
                        self.confirm_delivered();
                    }
                }
                chat::Update::Relays(path, relays) => {
                    let from = self.state.claudes.iter().find(|c| c.transcript.as_ref() == Some(&path));
                    if let Some(from) = from.map(|c| c.agent_name.clone()) {
                        let list = relays
                            .into_iter()
                            .map(|r| Direct { ts: r.ts, from: from.clone(), to: r.to, text: r.text })
                            .collect();
                        self.relays.insert(path, list);
                    }
                }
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
        let composer = egui::TopBottomPanel::bottom("composer")
            .show_separator_line(false)
            .frame(egui::Frame::none().fill(BG_CHAT).inner_margin(Margin { left: 0.0, right: 0.0, top: 16.0, bottom: 24.0 }))
            .show_inside(ui, |ui| column(ui, 32.0, |ui| self.composer(ui, &c)));
        keep_still(ui, composer.response.rect.height());
        // How much had been said when the newest was last on screen.
        let seen = egui::Id::new(("seen", c.pid));
        let jump = seen.with("jump");
        let go = ui.data_mut(|d| d.remove_temp::<bool>(jump)).unwrap_or(false);
        let said = spoken(&self.chat_turns);
        let area = egui::ScrollArea::vertical()
            .id_salt(("chat", c.pid))
            .auto_shrink(false)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                ui.add_space(28.0);
                column(ui, 32.0, |ui| self.messages(ui, &c));
                ui.add_space(8.0);
                if go {
                    ui.scroll_to_cursor(Some(Align::BOTTOM));
                }
            });
        let below = area.content_size.y - area.state.offset.y - area.inner_rect.height();
        if below < 40.0 {
            ui.data_mut(|d| d.insert_temp(seen, said));
            return;
        }
        let new = ui.data(|d| d.get_temp::<usize>(seen)).is_some_and(|before| said > before);
        let label = if new { "New messages  ⏷" } else { "Latest  ⏷" };
        let text = egui::RichText::new(label).size(12.5).color(if new { theme::ON_ACCENT } else { TEXT });
        let size = Vec2::new(if new { 140.0 } else { 90.0 }, 30.0);
        let at = egui::pos2(area.inner_rect.center().x, area.inner_rect.bottom() - 24.0);
        let button = egui::Button::new(text)
            .fill(if new { ACCENT } else { SURFACE })
            .stroke(Stroke::new(1.0_f32, BORDER))
            .rounding(Rounding::same(15.0));
        if ui.put(Rect::from_center_size(at, size), button).clicked() {
            ui.data_mut(|d| d.insert_temp(jump, true));
            ui.ctx().request_repaint();
        }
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
            Some(
                Turn::User { ts, .. } | Turn::Assistant { ts, .. } | Turn::Command { ts, .. } | Turn::Compacted { ts, .. },
            ) => centred(ui, stamp(*ts)),
            None => centred(ui, "No messages yet.".to_string()),
        }
        let mut show: Option<String> = None;
        for (i, item) in hub::session_view(&turns).iter().enumerate() {
            let turn = match item {
                hub::Item::Turn(turn) => turn,
                hub::Item::Replied => {
                    centred(ui, "Replied in # hub".to_string());
                    continue;
                }
            };
            match turn {
                Turn::User { text, images, from_nuke, .. } => {
                    let (attached, body) = split_attachments(text);
                    for line in attached {
                        self.attachment_card(ui, line);
                    }
                    match from_nuke {
                        // An image can be sent with no words.
                        true if !body.is_empty() => steps::nuke_message(ui, &body),
                        _ => user_bubble(ui, &body, *images),
                    }
                }
                Turn::Compacted { tokens, .. } => centred(ui, steps::compacted(*tokens)),
                Turn::Assistant { parts, board, files, .. } => {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 10.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            avatar(ui, 'C', 20.0);
                            ui.label(egui::RichText::new(&name).font(theme::medium(13.0)).color(TEXT));
                        });
                        for run in parts.chunk_by(|a, b| matches!((a, b), (Part::Tool(_), Part::Tool(_)))) {
                            match run {
                                [Part::Text(t)] => {
                                    if let Some(link) = markdown(ui, t, BODY_COLOR) {
                                        self.open_doc(ui.ctx(), &c.cwd, &link);
                                    }
                                }
                                calls => self.steps(ui, &c.cwd, calls),
                            }
                        }
                        for file in files {
                            self.file_card(ui, &c.cwd, file);
                        }
                        for action in board {
                            if self.board_card(ui, action.is_image, action.item_id.as_deref()) {
                                show = action.item_id.clone();
                            }
                        }
                    });
                }
                Turn::Command { name, args, output, .. } => {
                    command_turn(ui, egui::Id::new(("cmd_output", c.pid, i)), name, args, output);
                }
            }
        }
        if let Some(id) = show {
            self.show_on_board(&id);
        }
        self.pending_messages(ui, c);
        self.live_status(ui, c);
    }

    fn confirm_delivered(&mut self) {
        let Some(pid) = self.current_claude().map(|c| c.pid) else { return };
        // Each transcript turn confirms at most one pending message.
        let mut seen: Vec<bool> = vec![false; self.chat_turns.len()];
        let turns = self.chat_turns.clone();
        let truncated = self.chat_truncated;
        self.pending.retain(|p| {
            if p.pid != pid {
                return true;
            }
            let sent = Local::now().timestamp() - p.sent.elapsed().as_secs() as i64;
            if scrolled_away(&turns, truncated, sent) {
                return false;
            }
            let after = sent - 5;
            let hit = turns.iter().enumerate().find(|(i, t)| {
                !seen[*i] && matches!(t, Turn::User { ts, text, .. } if *text == p.text && (*ts == 0 || *ts >= after))
            });
            match hit {
                Some((i, _)) => {
                    seen[i] = true;
                    false
                }
                None => true,
            }
        });
    }

    fn pending_messages(&mut self, ui: &mut Ui, c: &ClaudeInfo) {
        let mut retry = None;
        let mine: Vec<(usize, String, bool)> = self
            .pending
            .iter()
            .enumerate()
            .filter(|(_, p)| p.pid == c.pid)
            .map(|(i, p)| (i, p.text.clone(), p.sent.elapsed() > DELIVERY_TIMEOUT))
            .collect();
        for (i, text, late) in mine {
            let (attached, body) = split_attachments(&text);
            for line in attached {
                self.attachment_card(ui, line);
            }
            ui.scope(|ui| {
                ui.set_opacity(0.6);
                user_bubble(ui, &body, 0);
            });
            ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                if !late {
                    ui.label(egui::RichText::new("Sending…").size(12.0).color(TEXT_3));
                } else if ui.button("Put back in the box").clicked() {
                    retry = Some(i);
                } else {
                    ui.label(egui::RichText::new("Not seen by the session yet.").size(12.0).color(theme::WAIT_TEXT));
                }
            });
        }
        if let Some(i) = retry {
            let p = self.pending.remove(i);
            restore_draft(&mut self.drafts, p.pid, p.text);
        }
    }

    /// A small card above the bubble for an attached board image: `<path> (item <id>)`.
    fn attachment_card(&mut self, ui: &mut Ui, line: &str) {
        let (path, id) = line.rsplit_once(" (item ").map_or((line, ""), |(p, i)| (p, i.trim_end_matches(')')));
        let name = path.rsplit('/').next().unwrap_or(path).to_string();
        let item = self.items.iter().find(|it| it.id() == id).cloned();
        let tex = item.and_then(|it| self.ensure_image_texture(ui.ctx(), &it));
        ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
            egui::Frame::none()
                .fill(SURFACE)
                .stroke(Stroke::new(1.0_f32, SEPARATOR))
                .rounding(Rounding::same(12.0))
                .inner_margin(Margin::same(8.0))
                .show(ui, |ui| {
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        if let Some(tex) = tex {
                            let size = tex.size_vec2();
                            let size = size * (40.0 / size.max_elem()).min(1.0);
                            ui.add(egui::Image::new((tex.id(), size)).rounding(Rounding::same(8.0)));
                        }
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.label(egui::RichText::new(name).size(13.0).color(TEXT));
                            ui.label(egui::RichText::new("From the board").size(12.0).color(TEXT_2));
                        });
                    });
                });
        });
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
        self.show_board();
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
            .filter(|a| !a.is_empty() && !hub::is_quiet(a))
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
        let mut here = false;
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
                        ui.set_max_width((ui.available_width() - 260.0).max(100.0));
                        ui.spacing_mut().item_spacing.y = 0.0;
                        let mut head = short_name(&c.display_name);
                        head.push_str(" is waiting for you");
                        ui.label(egui::RichText::new(head).font(theme::medium(13.5)).color(TEXT));
                        ui.label(egui::RichText::new(what).size(12.0).color(theme::WAIT_TEXT));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let lbl = egui::RichText::new("Open in Terminal").font(theme::semibold(13.0)).color(theme::ON_ACCENT);
                        open = ui.add(egui::Button::new(lbl).fill(WAIT)).clicked();
                        if c.live {
                            here = ui.button("Answer here").clicked();
                        }
                    });
                });
            });
        ui.add_space(12.0);
        if here && !self.term.open(ui.ctx(), c.pid) {
            self.toast("This session is not in a terminal NUKE started.");
        }
        if open {
            self.open_in_kitty(c.pid, &c.cwd, true);
        }
    }

    fn composer(&mut self, ui: &mut Ui, c: &ClaudeInfo) {
        if self.term.shows(ui.ctx(), c.pid) {
            if self.term.draw(ui) {
                self.open_in_kitty(c.pid, &c.cwd, true);
            }
            return;
        }
        self.waiting_banner(ui, c);
        let state = composer_state(c.live, c.session.status);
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
                } else {
                    self.message_box(ui, c);
                }
            });
    }
}

impl NukeApp {
    fn message_box(&mut self, ui: &mut Ui, c: &ClaudeInfo) {
        let id = egui::Id::new(("message", c.pid));
        while let Ok((pid, command)) = self.commands.returned.try_recv() {
            restore_draft(&mut self.drafts, pid, command);
        }
        let mut draft = self.drafts.remove(&c.pid).unwrap_or_default();
        let attached = self.attached.entry(c.pid).or_default().clone();
        for item in &attached {
            let BoardItem::Image { filename, .. } = item else { continue };
            let chip = egui::RichText::new([filename.as_str(), "  ×"].concat()).size(12.0);
            let thumb = self.ensure_image_texture(ui.ctx(), item);
            ui.horizontal(|ui| {
                if let Some(tex) = thumb {
                    let size = tex.size_vec2() * (48.0 / tex.size_vec2().max_elem()).min(1.0);
                    ui.add(egui::Image::new((tex.id(), size)).rounding(Rounding::same(8.0)));
                }
                if ui.button(chip).on_hover_text("Remove attachment").clicked() {
                    self.attached.entry(c.pid).or_default().retain(|i| i.id() != item.id());
                }
            });
        }
        // winit keeps Ctrl+V to itself when the clipboard holds no text, so an image
        // paste shows up only as the V key being released.
        if ui.memory(|m| m.has_focus(id)) {
            let events = ui.input(|i| i.events.clone());
            if self.composer_paste.process_events(&events, true) == PasteTrigger::SwallowedSystem {
                self.attach_clipboard_image(c.pid);
            }
        } else {
            self.composer_paste.reset();
        }
        let cwd = std::path::Path::new(&c.cwd);
        let menu = self.commands.show(ui, id, &mut draft, cwd, super::find_claude_bin);
        // Enter sends; Shift+Enter is left to the text field for a new line.
        let focused = ui.memory(|m| m.has_focus(id));
        let enter = focused && ui.input_mut(|i| !i.modifiers.shift && i.consume_key(Modifiers::NONE, Key::Enter));
        let hint = ["Message ", &short_name(&c.display_name)].concat();
        ui.add(
            egui::TextEdit::multiline(&mut draft)
                .id(id)
                .frame(false)
                .font(FontId::proportional(BODY))
                .hint_text(hint)
                .desired_rows(1)
                .desired_width(f32::INFINITY),
        );
        // While the list is open these keys belong to it, not to egui's focus movement.
        let open = self.commands.open;
        let filter = egui::EventFilter { tab: open, horizontal_arrows: true, vertical_arrows: true, escape: open };
        ui.memory_mut(|m| m.set_focus_lock_filter(id, filter));
        let mut send = enter || menu.run;
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            self.attach_menu(ui, c.pid);
            self.mention_menu(ui, c.pid, &mut draft);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let (r, resp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
                ui.painter().circle_filled(r.center(), 16.0, ACCENT);
                icons::paint(ui.painter(), Rect::from_center_size(r.center(), Vec2::splat(16.0)), Icon::Send, theme::ON_ACCENT);
                send |= icons::finish(ui, resp, "Send", 16.0).on_hover_text("Send (Enter)").clicked();
                ui.label(egui::RichText::new("Arrives while it works").size(12.0).color(TEXT_3));
            });
        });
        let attached = self.attached.get(&c.pid).map_or(&[][..], Vec::as_slice);
        if let Some(command) = send.then(|| launch::command_of(&draft)).flatten() {
            // A command only works typed into the session's terminal.
            if self.send_command(c, command.to_string()) {
                draft.clear();
            }
        } else if let Some(text) = send.then(|| compose(&draft, attached)).flatten() {
            let _ = self.board_tx.send(board_io::Command::Send { pid: c.pid as u32, text: text.clone() });
            self.pending.push(Pending { pid: c.pid, text, sent: Instant::now() });
            self.attached.remove(&c.pid);
            draft.clear();
        }
        // A failed send may have put text back while this frame ran.
        self.drafts.entry(c.pid).or_insert(draft);
    }

    /// Types a slash command into the session's terminal. False keeps it in the box.
    fn send_command(&mut self, c: &ClaudeInfo, command: String) -> bool {
        let Some((session, _)) = launch::session_of(launch::SOCKET, c.pid) else {
            self.toast("Not sent: commands work only in sessions NUKE started.");
            return false;
        };
        if c.session.status == AgentStatus::Waiting || !launch::ready_for_command(launch::SOCKET, &session) {
            self.toast("Not sent: the terminal is asking something or has text typed in it.");
            self.term.open(&self.egui_ctx, c.pid);
            return false;
        }
        let (tx, ctx) = (self.notices.0.clone(), self.egui_ctx.clone());
        let (pid, ask, back) = (c.pid, self.term.ask.clone(), self.commands.back.clone());
        std::thread::spawn(move || {
            let said = match launch::type_command(launch::SOCKET, &session, &command) {
                Ok(launch::Typed::Done(Some(reply))) => reply,
                Ok(launch::Typed::Done(None)) => ["Typed ", &command, " into the session."].concat(),
                Ok(launch::Typed::Menu) => {
                    let _ = ask.send(pid);
                    ctx.request_repaint();
                    return;
                }
                Ok(launch::Typed::Suggests(other)) => {
                    let _ = back.send((pid, command.clone()));
                    ["Not run: ", &command, " is not a whole command. Claude suggests ", &other, "."].concat()
                }
                Err(e) => {
                    let _ = back.send((pid, command));
                    e
                }
            };
            let _ = tx.send(said);
            ctx.request_repaint();
        });
        true
    }

    fn attach_clipboard_image(&mut self, pid: i32) {
        if let Some(id) = self.paste_image_from_clipboard(self.last_canvas_rect) {
            if let Some(item) = self.items.iter().find(|i| i.id() == id).cloned() {
                self.attached.entry(pid).or_default().push(item);
            }
            // Pasting into a message should not open the board's inspector.
            self.selection = None;
        }
    }

    /// `+`: attach an image that is on the board, or the one on the clipboard.
    fn attach_menu(&mut self, ui: &mut Ui, pid: i32) {
        let images: Vec<BoardItem> =
            self.items.iter().filter(|i| matches!(i, BoardItem::Image { .. })).cloned().collect();
        let resp = ui.menu_button(egui::RichText::new("+").size(18.0).color(TEXT_2), |ui| {
            ui.set_min_width(220.0);
            if ui.button("Paste image from clipboard").clicked() {
                self.attach_clipboard_image(pid);
                ui.close_menu();
            }
            ui.separator();
            if images.is_empty() {
                ui.label(egui::RichText::new("No images on this board").color(TEXT_3));
            }
            for item in images.iter().rev().take(12) {
                let BoardItem::Image { filename, .. } = item else { continue };
                if ui.button(filename).clicked() {
                    let list = self.attached.entry(pid).or_default();
                    if !list.iter().any(|i| i.id() == item.id()) {
                        list.push(item.clone());
                    }
                    ui.close_menu();
                }
            }
        });
        resp.response.on_hover_text("Attach an image");
    }

    /// `@`: mention another agent.
    fn mention_menu(&mut self, ui: &mut Ui, pid: i32, draft: &mut String) {
        let others: Vec<String> = self
            .state
            .claudes
            .iter()
            .filter(|c| c.pid != pid)
            .map(|c| short_name(&c.display_name))
            .collect();
        let resp = ui.menu_button(egui::RichText::new("@").size(16.0).color(TEXT_2), |ui| {
            if others.is_empty() {
                ui.label(egui::RichText::new("No other sessions").color(TEXT_3));
            }
            for name in &others {
                if ui.button(name).clicked() {
                    if !draft.is_empty() && !draft.ends_with(' ') {
                        draft.push(' ');
                    }
                    draft.push('@');
                    draft.push_str(name);
                    draft.push(' ');
                    ui.close_menu();
                }
            }
        });
        resp.response.on_hover_text("Mention an agent");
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
    fn markdown_paths_become_links() {
        assert_eq!(doc_path("docs/a.md,"), Some("docs/a.md"));
        assert_eq!(doc_path("(README.MD)."), Some("README.MD"));
        assert_eq!(doc_path("[the plan](docs/plan.md)"), Some("docs/plan.md"));
        assert_eq!(doc_path("a.md:12"), Some("a.md"));
        assert_eq!(doc_path("https://x.io/a.md"), None);
        assert_eq!(doc_path(".md"), None);
        assert_eq!(cells(&["| a | b |", "|---|:-:|", "| 1 | 2 |"]), [["a", "b"], ["1", "2"]]);
    }

    #[test]
    fn attachments_are_split_from_the_message() {
        let (a, body) = split_attachments("look\n[From the board] /h/images/a.png (item img-1)");
        assert_eq!(a, ["/h/images/a.png (item img-1)"]);
        assert_eq!(body, "look");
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

    #[test]
    fn attachments_survive_a_board_switch_and_blank_messages_are_not_sent() {
        let image = BoardItem::Image {
            id: "img-1".into(), url: "/hub/images/a.png".into(), filename: "a.png".into(),
            x: 0.0, y: 0.0, w: 1.0, h: 1.0, author: None, used_by: Vec::new(),
        };
        let text = compose("", std::slice::from_ref(&image)).unwrap();
        assert!(text.starts_with(ATTACH) && text.ends_with("a.png (item img-1)"), "{text}");
        assert_eq!(compose("  ", &[]), None);
        assert_eq!(compose(" hi ", &[]).as_deref(), Some("hi"));
    }

    #[test]
    fn a_returned_message_keeps_what_was_typed_since() {
        let mut drafts = std::collections::HashMap::from([(1, "new words".to_string())]);
        restore_draft(&mut drafts, 1, "lost one".into());
        restore_draft(&mut drafts, 2, "only".into());
        assert_eq!(drafts[&1], "lost one\nnew words");
        assert_eq!(drafts[&2], "only");
    }

    #[test]
    fn a_message_older_than_the_kept_history_is_not_called_lost() {
        let turns = [Turn::User { ts: 1000, text: "later".into(), images: 0, from_nuke: false }];
        assert!(scrolled_away(&turns, true, 500));
        assert!(!scrolled_away(&turns, false, 500), "nothing was dropped");
        assert!(!scrolled_away(&turns, true, 990), "sent about when the oldest kept turn was");
    }

    #[test]
    fn the_chat_stays_against_the_box_in_the_first_frame_it_grows() {
        let ctx = egui::Context::default();
        // The space between the chat's last line and the box under it, in the frame shown.
        let gap = |lines: f32| {
            let mut seen = (0.0, 0.0);
            let screen = Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(400.0, 300.0));
            let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let boxed = egui::TopBottomPanel::bottom("composer")
                        .show_separator_line(false)
                        .show_inside(ui, |ui| ui.allocate_space(Vec2::new(100.0, 20.0 * lines)));
                    keep_still(ui, boxed.response.rect.height());
                    egui::ScrollArea::vertical().auto_shrink(false).stick_to_bottom(true).show(ui, |ui| {
                        let chat = ui.allocate_space(Vec2::new(100.0, 1000.0)).1;
                        seen = (boxed.response.rect.top() - chat.bottom(), boxed.response.rect.bottom());
                    });
                });
            });
            seen
        };
        for _ in 0..4 {
            gap(1.0);
        }
        let settled = gap(1.0);
        assert_eq!(gap(3.0), settled, "grew");
        assert_eq!(gap(2.0), settled, "shrank");
    }
}
