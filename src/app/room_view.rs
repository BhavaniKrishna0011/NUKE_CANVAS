//! `#hub`: the shared room, agent-to-agent rows, and the message lines on the board.

use super::hub;
use super::chat_view::{avatar, column, keep_still, markdown};
use super::icons::{self, Icon};
use super::{board_io, short_name, NukeApp};
use crate::proc_scan::ClaudeInfo;
use nuke_desktop::room::{Kind, Record};
use crate::theme::{self, ACCENT, BG_CHAT, BORDER, LINK, SURFACE, TEXT, TEXT_2, TEXT_3};
use chrono::{Local, TimeZone};
use egui::{Align, FontId, Key, Layout, Margin, Modifiers, Painter, Pos2, Rect, Rounding, Sense, Stroke, Ui, Vec2};

/// Board lines show direct messages this recent.
const LINE_AGE_SECS: i64 = 600;

/// One message from an agent to another, from the room or from a transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Direct {
    pub ts: i64,
    pub from: String,
    pub to: String,
    pub text: String,
}

pub enum Entry<'a> {
    Said(&'a Record),
    Direct(Direct),
}

/// Room messages and transcript relays in time order. Messages one agent addressed to
/// another are folded into compact rows.
pub fn entries<'a>(room: &'a [Record], relays: &[Direct]) -> Vec<(i64, Entry<'a>)> {
    let mut out: Vec<(i64, Entry<'a>)> = room
        .iter()
        .map(|r| match &r.to {
            Some(to) if r.from != "you" => {
                let d = Direct { ts: r.ts, from: r.from.clone(), to: to.clone(), text: r.text.clone() };
                (r.ts, Entry::Direct(d))
            }
            _ => (r.ts, Entry::Said(r)),
        })
        .chain(relays.iter().map(|d| (d.ts, Entry::Direct(d.clone()))))
        .collect();
    out.sort_by_key(|(ts, _)| *ts);
    out
}

/// Whether `label`, as written in a message, means this session.
pub fn is_session(c: &ClaudeInfo, label: &str) -> bool {
    let label = label.trim().trim_start_matches('@');
    c.agent_name.eq_ignore_ascii_case(label) || short_name(&c.display_name).eq_ignore_ascii_case(label)
}

fn clock(ts: i64) -> String {
    Local.timestamp_opt(ts, 0).single().map_or_else(String::new, |t| t.format("%-I:%M %p").to_string())
}

fn initial(name: &str) -> char {
    name.chars().find(|c| c.is_alphanumeric()).unwrap_or('?').to_ascii_uppercase()
}

impl NukeApp {
    /// Every agent-to-agent message known, oldest first.
    fn directs(&self) -> Vec<Direct> {
        let mut out: Vec<Direct> = self.relays.values().flatten().cloned().collect();
        // A transcript can address things that are not sessions, such as subagents.
        out.retain(|d| self.state.claudes.iter().any(|c| is_session(c, &d.to)));
        out.sort_by_key(|d| d.ts);
        out
    }

    pub(super) fn unread_room(&self) -> usize {
        self.room.iter().skip(self.room_seen).filter(|r| r.from != "you").count()
    }

    pub(super) fn draw_room(&mut self, ui: &mut Ui) {
        self.room_seen = self.room.len();
        let composer = egui::TopBottomPanel::bottom("room_composer")
            .show_separator_line(false)
            .frame(egui::Frame::none().fill(BG_CHAT).inner_margin(Margin { left: 0.0, right: 0.0, top: 16.0, bottom: 24.0 }))
            .show_inside(ui, |ui| column(ui, 32.0, |ui| self.room_box(ui)));
        keep_still(ui, composer.response.rect.height());
        egui::ScrollArea::vertical()
            .id_salt("room")
            .auto_shrink(false)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                ui.add_space(28.0);
                column(ui, 32.0, |ui| self.room_messages(ui));
                ui.add_space(8.0);
            });
    }

    fn room_messages(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 20.0;
        let room = self.room.clone();
        let relays = self.directs();
        let list = entries(&room, &relays);
        if list.is_empty() {
            ui.vertical_centered(|ui| {
                ui.label(egui::RichText::new("Nothing said in the room yet.").color(TEXT_3));
            });
        }
        let mut show = None;
        // (who wrote it, the path), since a path is relative to the writer's directory.
        let mut follow: Option<(String, String)> = None;
        for (i, (ts, entry)) in list.iter().enumerate() {
            match entry {
                Entry::Said(r) => {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        avatar(ui, initial(&r.from), 28.0);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 4.0;
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                let who = if r.from == "you" { "You" } else { &r.from };
                                ui.label(egui::RichText::new(who).font(theme::semibold(13.0)).color(TEXT));
                                ui.label(egui::RichText::new(clock(*ts)).size(12.0).color(TEXT_3));
                            });
                            if let Some(link) = markdown(ui, &r.text, TEXT) {
                                follow = Some((r.from.clone(), link));
                            }
                            let sent = self.hub_sent.iter().rev().find(|(t, _)| r.from == "you" && *t == r.text);
                            if let Some((_, note)) = sent {
                                ui.label(egui::RichText::new(note).size(12.0).color(TEXT_3));
                            }
                            if r.kind == Kind::BoardRef {
                                if let Some(id) = &r.item_id {
                                    if ui.link("Show").clicked() {
                                        show = Some(id.clone());
                                    }
                                }
                            }
                        });
                    });
                }
                Entry::Direct(d) => {
                    if let Some(link) = self.direct_row(ui, i, d) {
                        follow = Some((d.from.clone(), link));
                    }
                }
            }
        }
        if let Some(id) = show {
            self.show_on_board(&id);
        }
        if let Some((from, link)) = follow {
            let writer = self.state.claudes.iter().find(|c| is_session(c, &from));
            let cwd = writer.map(|c| c.cwd.clone()).unwrap_or_default();
            self.open_doc(ui.ctx(), &cwd, &link);
        }
    }

    /// `api-worker sent Docs review a direct message` with **View**.
    fn direct_row(&mut self, ui: &mut Ui, i: usize, d: &Direct) -> Option<String> {
        let mut follow = None;
        let id = egui::Id::new(("direct", i, d.ts));
        let mut open = ui.data(|x| x.get_temp::<bool>(id)).unwrap_or(false);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                ui.add_space(40.0);
                let (r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                icons::paint(ui.painter(), r, Icon::Arrow, LINK);
                let text = [&d.from, " sent ", &d.to, " a direct message"].concat();
                ui.label(egui::RichText::new(text).size(13.0).color(TEXT_2));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button(if open { "Hide" } else { "View" }).clicked() {
                        open = !open;
                        ui.data_mut(|x| x.insert_temp(id, open));
                    }
                });
            });
            if open {
                ui.horizontal_top(|ui| {
                    ui.add_space(64.0);
                    ui.vertical(|ui| {
                        if let Some(link) = markdown(ui, &d.text, TEXT_2) {
                            follow = Some(link);
                        }
                    });
                });
            }
        });
        follow
    }

    fn room_box(&mut self, ui: &mut Ui) {
        let id = egui::Id::new("room_message");
        egui::Frame::none()
            .fill(SURFACE)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .rounding(Rounding::same(20.0))
            .inner_margin(Margin { left: 18.0, right: 14.0, top: 14.0, bottom: 10.0 })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let focused = ui.memory(|m| m.has_focus(id));
                let enter = focused && ui.input_mut(|i| !i.modifiers.shift && i.consume_key(Modifiers::NONE, Key::Enter));
                ui.add(
                    egui::TextEdit::multiline(&mut self.room_draft)
                        .id(id)
                        .frame(false)
                        .font(FontId::proportional(15.0))
                        .hint_text("Message #hub")
                        .desired_rows(1)
                        .desired_width(f32::INFINITY),
                );
                let mut send = enter;
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.menu_button(egui::RichText::new("@").size(16.0).color(TEXT_2), |ui| {
                        for c in &self.state.claudes {
                            if ui.button(&c.agent_name).clicked() {
                                self.room_draft.push('@');
                                self.room_draft.push_str(&c.agent_name);
                                self.room_draft.push(' ');
                                ui.close_menu();
                            }
                        }
                    })
                    .response
                    .on_hover_text("Mention an agent");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        let (r, resp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
                        ui.painter().circle_filled(r.center(), 16.0, ACCENT);
                        let glyph = Rect::from_center_size(r.center(), Vec2::splat(16.0));
                        icons::paint(ui.painter(), glyph, Icon::Send, theme::ON_ACCENT);
                        send |= icons::finish(ui, resp, "Send", 16.0).on_hover_text("Send (Enter)").clicked();
                        let hint = "Goes to working and waiting sessions";
                        ui.label(egui::RichText::new(hint).size(12.0).color(TEXT_3));
                    });
                });
                if send && !self.room_draft.trim().is_empty() {
                    let text = std::mem::take(&mut self.room_draft).trim().to_string();
                    let (live, note) = hub::recipients(&self.state.claudes, &text);
                    self.hub_sent.push((text.clone(), note));
                    let _ = self.board_tx.send(board_io::Command::Say { text, live });
                }
            });
    }

    /// Stacked initials of everyone in the room.
    pub(super) fn member_avatars(&self, ui: &mut Ui) {
        let members: Vec<&ClaudeInfo> = self.state.claudes.iter().take(5).collect();
        if members.is_empty() {
            return;
        }
        let width = 26.0 + (members.len() - 1) as f32 * 18.0;
        let (r, resp) = ui.allocate_exact_size(Vec2::new(width, 28.0), Sense::hover());
        for (i, c) in members.iter().enumerate() {
            let centre = Pos2::new(r.left() + 13.0 + i as f32 * 18.0, r.center().y);
            ui.painter().circle(centre, 13.0, theme::AVATAR_BG, Stroke::new(2.0_f32, BG_CHAT));
            let letter = initial(&short_name(&c.display_name));
            ui.painter().text(centre, egui::Align2::CENTER_CENTER, letter, theme::semibold(12.0), theme::AVATAR_TEXT);
        }
        let names: Vec<String> = members.iter().map(|c| short_name(&c.display_name)).collect();
        resp.on_hover_text(names.join(", "));
    }

    /// Blue lines between sessions that messaged each other in the last ten minutes.
    pub(super) fn paint_message_lines(&self, painter: &Painter, canvas_rect: Rect) {
        let now = Local::now().timestamp();
        let from_room = self.room.iter().filter_map(|r| {
            let to = r.to.clone()?;
            Some(Direct { ts: r.ts, from: r.from.clone(), to, text: String::new() })
        });
        let mut drawn: Vec<(i32, i32)> = Vec::new();
        for d in from_room.chain(self.directs()) {
            if now - d.ts > LINE_AGE_SECS {
                continue;
            }
            let find = |label: &str| self.state.claudes.iter().find(|c| is_session(c, label));
            let (Some(a), Some(b)) = (find(&d.from), find(&d.to)) else { continue };
            let pair = (a.pid.min(b.pid), a.pid.max(b.pid));
            if a.pid == b.pid || drawn.contains(&pair) {
                continue;
            }
            drawn.push(pair);
            let centre = |pid: i32| {
                let id = ["claude-", &pid.to_string()].concat();
                let node = self.graph_nodes.iter().find(|n| n.id == id)?;
                let pos = self.node_positions.get(&id)?;
                Some(self.world_to_screen(canvas_rect, *pos + node.size * 0.5))
            };
            let (Some(p0), Some(p3)) = (centre(a.pid), centre(b.pid)) else { continue };
            // Bowed to the side so lines between stacked nodes stay visible.
            let bow = Vec2::new(-90.0 * self.zoom, 0.0);
            painter.add(egui::epaint::CubicBezierShape::from_points_stroke(
                [p0, p0 + bow, p3 + bow, p3],
                false,
                egui::Color32::TRANSPARENT,
                Stroke::new(1.8_f32, LINK),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_to_agent_messages_become_compact_rows() {
        let rec = |from: &str, to: Option<&str>, ts| Record {
            id: "m".into(),
            ts,
            from: from.into(),
            to: to.map(Into::into),
            kind: Kind::Text,
            text: "x".into(),
            item_id: None,
        };
        let room = [rec("you", Some("api"), 1), rec("api", Some("docs"), 3), rec("docs", None, 4)];
        let relays = [Direct { ts: 2, from: "docs".into(), to: "api".into(), text: "hi".into() }];
        let got: Vec<(i64, bool)> =
            entries(&room, &relays).iter().map(|(ts, e)| (*ts, matches!(e, Entry::Direct(_)))).collect();
        assert_eq!(got, [(1, false), (2, true), (3, true), (4, false)]);
    }
}
