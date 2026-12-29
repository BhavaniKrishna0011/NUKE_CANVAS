//! Left sidebar: New session, search, the room, sessions with their subagents, machine summary.

use super::icons::{self, Icon};
use super::{fmt_short_duration, short_name, NukeApp, View};
use crate::proc_scan::{AgentStatus, AgyInfo};
use crate::theme::{self, ACCENT, BG_SIDEBAR, ICON, ON_ACCENT, SEPARATOR, TEXT, TEXT_2, TEXT_3, WAIT, WAIT_TEXT};
use egui::{Align2, Color32, FontId, Pos2, Rect, Response, Rounding, Sense, Stroke, Ui, Vec2};

/// Status dot: solid while working or waiting, hollow when idle.
pub fn status_dot(ui: &Ui, center: Pos2, status: AgentStatus) {
    match status {
        AgentStatus::Working => {
            ui.painter().circle_filled(center, 4.0, theme::OK);
        }
        AgentStatus::Waiting => {
            ui.painter().circle_filled(center, 4.0, WAIT);
        }
        AgentStatus::Idle | AgentStatus::Unknown => {
            ui.painter().circle_stroke(center, 3.25, Stroke::new(1.5_f32, TEXT_3));
        }
    }
}

/// The word shown next to a status dot. Working rows carry it only in their tooltip.
pub fn status_word(status: AgentStatus, secs: Option<f64>) -> String {
    match status {
        AgentStatus::Working => "Working".to_string(),
        AgentStatus::Waiting => "Needs you".to_string(),
        AgentStatus::Idle => secs.map(fmt_short_duration).unwrap_or_else(|| "Idle".to_string()),
        AgentStatus::Unknown => "Unknown".to_string(),
    }
}

/// One clickable row; `paint` draws its content.
fn row(ui: &mut Ui, label: &str, height: f32, selected: bool, paint: impl FnOnce(&Ui, Rect)) -> Response {
    let (outer, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::click());
    let r = outer.shrink2(Vec2::new(8.0, 0.0));
    let bg = if selected {
        theme::SELECTED_ROW
    } else if resp.hovered() {
        theme::FILL_CONTROL
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(r, Rounding::same(8.0), bg);
    paint(ui, r);
    icons::finish(ui, resp, label, 8.0)
}

/// Text clipped to `max_w`, left-centred at `at`.
fn text_at(ui: &Ui, at: Pos2, max_w: f32, text: &str, font: FontId, color: Color32) {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font, color);
    job.wrap.max_width = max_w.max(0.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let g = ui.painter().layout_job(job);
    ui.painter().galley(Pos2::new(at.x, at.y - g.size().y * 0.5), g, color);
}

fn right_text(ui: &Ui, r: Rect, text: &str, color: Color32) -> f32 {
    let drawn = ui.painter().text(
        Pos2::new(r.right() - 10.0, r.center().y),
        Align2::RIGHT_CENTER,
        text,
        FontId::proportional(12.0),
        color,
    );
    drawn.width()
}

fn heading(ui: &mut Ui, text: &str, top: f32) {
    ui.add_space(top);
    ui.horizontal(|ui| {
        ui.add_space(18.0);
        ui.label(egui::RichText::new(text).font(theme::semibold(12.0)).color(TEXT_3));
    });
    ui.add_space(2.0);
}

impl NukeApp {
    pub(super) fn draw_sidebar(&mut self, ctx: &egui::Context) {
        let cramped = ctx.screen_rect().width() < 800.0;
        if cramped || self.sidebar_collapsed() {
            egui::SidePanel::left("sidebar_rail")
                .resizable(false)
                .exact_width(56.0)
                .frame(egui::Frame::none().fill(BG_SIDEBAR))
                .show(ctx, |ui| self.sidebar_rail(ui, cramped));
            return;
        }
        egui::SidePanel::left("sidebar")
            .resizable(true)
            .default_width(264.0)
            .width_range(220.0..=360.0)
            .frame(egui::Frame::none().fill(BG_SIDEBAR))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 1.0);
                self.sidebar_header(ui);
                egui::TopBottomPanel::bottom("sidebar_machine")
                    .show_separator_line(false)
                    .frame(egui::Frame::none().inner_margin(egui::Margin::same(24.0)))
                    .show_inside(ui, |ui| self.sidebar_machine(ui));
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| self.sidebar_sessions(ui));
            });
    }

    fn sidebar_header(&mut self, ui: &mut Ui) {
        let (head, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 56.0), Sense::hover());
        let mark = Rect::from_min_size(Pos2::new(head.left() + 18.0, head.center().y - 11.0), Vec2::splat(22.0));
        ui.painter().rect_filled(mark, Rounding::same(6.0), ACCENT);
        ui.painter().text(mark.center(), Align2::CENTER_CENTER, "N", theme::semibold(12.0), ON_ACCENT);
        ui.painter().text(
            Pos2::new(mark.right() + 10.0, head.center().y),
            Align2::LEFT_CENTER,
            "NUKE",
            theme::semibold(14.0),
            TEXT,
        );
        let hide = Rect::from_min_size(Pos2::new(head.right() - 80.0, head.center().y - 16.0), Vec2::splat(32.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(hide));
        if icons::button(&mut child, Icon::Sidebar, "Collapse sidebar (Ctrl+B)", Vec2::splat(32.0), false).clicked() {
            self.toggle_sidebar();
        }
        let slot = Rect::from_min_size(Pos2::new(head.right() - 44.0, head.center().y - 16.0), Vec2::splat(32.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(slot));
        if icons::button(&mut child, Icon::Compose, "New session (Ctrl+N)", Vec2::splat(32.0), self.launcher.open).clicked() {
            self.toggle_launcher();
        }

        egui::Frame::none()
            .outer_margin(egui::Margin { left: 12.0, right: 12.0, top: 0.0, bottom: 12.0 })
            .inner_margin(egui::Margin::symmetric(10.0, 6.0))
            .fill(theme::FILL_CONTROL)
            .rounding(Rounding::same(8.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                    icons::paint(ui.painter(), r, Icon::Search, TEXT_2);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.sidebar_search)
                            .hint_text("Search")
                            .frame(false)
                            .desired_width(f32::INFINITY),
                    );
                });
            });
    }

    /// The collapsed sidebar: expand, new session, the room and one dot per session.
    fn sidebar_rail(&mut self, ui: &mut Ui, cramped: bool) {
        ui.spacing_mut().item_spacing = Vec2::new(0.0, 4.0);
        ui.add_space(12.0);
        ui.vertical_centered(|ui| {
            // Too narrow to expand: the button would do nothing.
            if !cramped && icons::button(ui, Icon::Sidebar, "Expand sidebar (Ctrl+B)", Vec2::splat(32.0), false).clicked() {
                self.toggle_sidebar();
            }
            if icons::button(ui, Icon::Compose, "New session (Ctrl+N)", Vec2::splat(32.0), self.launcher.open).clicked() {
                self.toggle_launcher();
            }
        });
        ui.add_space(12.0);
        let unread = self.unread_room();
        if row(ui, "Room: hub", 36.0, self.view == View::Room, |ui, r| {
            ui.painter().text(r.center(), Align2::CENTER_CENTER, "#", FontId::proportional(15.0), TEXT_2);
            if unread > 0 {
                ui.painter().circle_filled(r.center() + Vec2::new(10.0, -8.0), 4.0, ACCENT);
            }
        })
        .on_hover_text("Room: hub")
        .clicked()
        {
            self.open_room();
        }
        let mut clicked = None;
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for c in &self.state.claudes {
                let name = short_name(&c.display_name);
                let word = status_word(c.session.status, c.session.status_duration_secs);
                let on = self.view == View::Session && self.session_pid == Some(c.pid);
                let resp = row(ui, &format!("{name}, {word}"), 36.0, on, |ui, r| {
                    status_dot(ui, r.center(), c.session.status);
                });
                if resp.on_hover_text(format!("{name}\n{word}")).clicked() {
                    clicked = Some(format!("claude-{}", c.pid));
                }
            }
        });
        if let Some(id) = clicked {
            self.select_node(&id);
        }
    }

    fn sidebar_sessions(&mut self, ui: &mut Ui) {
        let q = self.sidebar_search.trim().to_lowercase();
        let hit = |name: &str| q.is_empty() || name.to_lowercase().contains(&q);

        heading(ui, "Room", 10.0);
        let room_on = self.view == View::Room;
        let unread = self.unread_room();
        if row(ui, "Room: hub", 36.0, room_on, |ui, r| {
            let hash = Pos2::new(r.left() + 20.0, r.center().y);
            ui.painter().text(hash, Align2::CENTER_CENTER, "#", FontId::proportional(15.0), if room_on { ICON } else { TEXT_2 });
            let font = if room_on { theme::medium(13.0) } else { FontId::proportional(13.0) };
            text_at(ui, Pos2::new(r.left() + 40.0, r.center().y), r.width() - 70.0, "hub", font, TEXT);
            if unread > 0 {
                let badge = Rect::from_center_size(Pos2::new(r.right() - 20.0, r.center().y), Vec2::new(22.0, 18.0));
                ui.painter().rect_filled(badge, Rounding::same(9.0), ACCENT);
                let n = unread.min(99).to_string();
                ui.painter().text(badge.center(), Align2::CENTER_CENTER, n, theme::semibold(12.0), theme::ON_ACCENT);
            }
        })
        .clicked()
        {
            self.open_room();
        }

        heading(ui, "Sessions", 18.0);
        let mut clicked: Option<String> = None;
        let selected = self.selected_node_id();
        for c in &self.state.claudes {
            let name = short_name(&c.display_name);
            let subs: Vec<&AgyInfo> = c.agys.iter().filter(|a| hit(&a.display_name)).collect();
            if !hit(&name) && subs.is_empty() {
                continue;
            }
            let id = format!("claude-{}", c.pid);
            let on = self.view == View::Session && self.session_pid == Some(c.pid);
            let st = c.session.status;
            let word = status_word(st, c.session.status_duration_secs);
            let shared = !c.collisions.is_empty();
            let tip = if shared {
                format!("{name}\n{word}\nShares a folder with {}", c.collisions.join(", "))
            } else {
                format!("{name}\n{word}")
            };
            let resp = row(ui, &format!("{name}, {word}"), 36.0, on, |ui, r| {
                status_dot(ui, Pos2::new(r.left() + 20.0, r.center().y), st);
                let mut used = 0.0;
                match st {
                    AgentStatus::Waiting => used = right_text(ui, r, &word, WAIT_TEXT),
                    AgentStatus::Idle => used = right_text(ui, r, &word, TEXT_3),
                    _ if shared => used = right_text(ui, r, "Shared folder", WAIT_TEXT),
                    _ => {}
                }
                let font = if on { theme::medium(13.0) } else { FontId::proportional(13.0) };
                let col = if st == AgentStatus::Idle && !on { ICON } else { TEXT };
                text_at(ui, Pos2::new(r.left() + 40.0, r.center().y), r.width() - 58.0 - used, &name, font, col);
            });
            if resp.on_hover_text(tip).clicked() {
                clicked = Some(id);
            }
            for a in subs {
                let aid = format!("agy-{}", a.pid);
                if agy_row(ui, a, selected.as_deref() == Some(aid.as_str()), true) {
                    clicked = Some(aid);
                }
            }
        }
        if self.state.claudes.is_empty() {
            heading(ui, "No Claude sessions running", 4.0);
        }

        let others: Vec<&AgyInfo> = self.state.orphan_agys.iter().filter(|a| hit(&a.display_name)).collect();
        if !others.is_empty() {
            heading(ui, "Other", 18.0);
            for a in others {
                let aid = format!("agy-{}", a.pid);
                if agy_row(ui, a, selected.as_deref() == Some(aid.as_str()), false) {
                    clicked = Some(aid);
                }
            }
        }
        if let Some(id) = clicked {
            self.select_node(&id);
        }
    }

    fn sidebar_machine(&mut self, ui: &mut Ui) {
        let s = &self.state;
        let small = |t: String| egui::RichText::new(t).size(12.0).color(TEXT_2);
        ui.horizontal(|ui| {
            ui.label(small(s.hostname.clone()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(small(format!("load {:.1}", s.loadavg[0])));
            });
        });
        ui.add_space(6.0);
        let (bar, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 4.0), Sense::hover());
        ui.painter().rect_filled(bar, Rounding::same(2.0), SEPARATOR);
        let used = Rect::from_min_size(bar.min, Vec2::new(bar.width() * (s.memory.pct / 100.0).clamp(0.0, 1.0), 4.0));
        ui.painter().rect_filled(used, Rounding::same(2.0), TEXT_3);
        ui.add_space(6.0);
        ui.label(small(format!("{:.1} of {:.1} GB memory", s.memory.used_gb, s.memory.total_gb)));
    }
}

/// A subagent (indented, under its session) or a standalone/IDE AGY under "Other".
fn agy_row(ui: &mut Ui, a: &AgyInfo, on: bool, nested: bool) -> bool {
    let word = status_word(a.status, a.status_duration_secs);
    let label = format!("{}, agent, {word}", a.display_name);
    let resp = row(ui, &label, 32.0, on, |ui, r| {
        let x = if nested {
            let glyph = Rect::from_min_size(Pos2::new(r.left() + 30.0, r.center().y - 6.0), Vec2::splat(12.0));
            icons::paint(ui.painter(), glyph, Icon::Branch, TEXT_2);
            r.left() + 52.0
        } else {
            status_dot(ui, Pos2::new(r.left() + 20.0, r.center().y), a.status);
            r.left() + 40.0
        };
        let tag = if nested { "agent".to_string() } else { word.clone() };
        let used = right_text(ui, r, &tag, TEXT_2);
        text_at(ui, Pos2::new(x, r.center().y), r.right() - x - used - 18.0, &a.display_name, FontId::proportional(12.5), TEXT_2);
    });
    resp.on_hover_text(format!("{}\n{word}", a.display_name)).clicked()
}
