//! Toolbar over the content area: title (opens the Inspector), status, terminal, board, `⋯` menu.

use super::icons::{self, Icon};
use super::sidebar::status_word;
use super::*;

impl NukeApp {
    pub(super) fn draw_toolbar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("toolbar")
            .exact_height(56.0)
            .frame(egui::Frame::none().fill(BG_CHAT).inner_margin(egui::Margin { left: 24.0, right: 16.0, top: 0.0, bottom: 0.0 }))
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    // Right side first so the title gets whatever width is left.
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        self.toolbar_actions(ui);
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| self.toolbar_title(ui));
                    });
                });
            });
    }

    fn toolbar_title(&mut self, ui: &mut Ui) {
        let (title, sub) = match self.view {
            View::Room => {
                let n = self.state.claudes.len();
                ("# hub".to_string(), format!("You and {n} agent{} on this machine", if n == 1 { "" } else { "s" }))
            }
            View::Session => match self.current_claude() {
                Some(c) => (short_name(&c.display_name), session_subtitle(c)),
                None => ("No session".to_string(), "Start one with New session (Ctrl+N)".to_string()),
            },
        };
        let (title, sub) = if self.tab == Tab::Table {
            ("Processes".to_string(), format!("{} running on {}", self.state.total_procs, self.state.hostname))
        } else {
            (title, sub)
        };
        ui.vertical(|ui| {
            ui.add_space(9.0);
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.spacing_mut().interact_size.y = 18.0;
            let btn = egui::Button::new(egui::RichText::new(title).font(theme::semibold(15.0)).color(TEXT))
                .frame(false)
                .wrap_mode(egui::TextWrapMode::Truncate);
            if ui.add(btn).on_hover_text("Session details (Ctrl+I)").clicked() {
                self.toggle_inspector();
            }
            ui.add(egui::Label::new(egui::RichText::new(sub).size(12.0).color(TEXT_2)).truncate());
        });
    }

    /// Laid out right to left.
    fn toolbar_actions(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.x = 12.0;
        let square = Vec2::splat(32.0);

        let more = icons::button(ui, Icon::More, "More", square, false);
        let menu = ui.make_persistent_id("more_menu");
        if more.clicked() {
            ui.memory_mut(|m| m.toggle_popup(menu));
        }
        egui::popup_below_widget(ui, menu, &more, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
            ui.set_min_width(280.0);
            self.more_menu(ui);
        });

        if self.tab != Tab::Table {
            let shown = self.board_visible();
            let label = if shown { "Hide board (Ctrl+\\)" } else { "Show board (Ctrl+\\)" };
            if icons::button(ui, Icon::Panel, label, square, shown).clicked() {
                self.toggle_board();
            }
        }

        if self.view == View::Session && self.tab != Tab::Table {
            if let Some((pid, cwd, status, secs)) = self
                .current_claude()
                .map(|c| (c.pid, c.cwd.clone(), c.session.status, c.session.status_duration_secs))
            {
                if icons::button(ui, Icon::Terminal, "Open in Terminal", square, false).clicked() {
                    self.open_in_kitty(pid, &cwd, true);
                }
                if status != AgentStatus::Unknown {
                    status_pill(ui, status, &status_word(status, secs));
                }
            }
        }
        if self.view == View::Room && self.tab != Tab::Table {
            self.member_avatars(ui);
        }
        self.toolbar_alerts(ui);
    }

    /// "N need you" (click to cycle) and the shared-folder warning.
    fn toolbar_alerts(&mut self, ui: &mut Ui) {
        let waiting = waiting_claudes_sorted(&self.state.claudes);
        if !waiting.is_empty() {
            let btn = egui::Button::new(
                egui::RichText::new(format!("{} need you", waiting.len())).font(theme::semibold(12.0)).color(theme::WAIT_TEXT),
            )
            .fill(theme::tint(WAIT, 24));
            if ui.add(btn).on_hover_text("Open the longest-waiting session (click again to cycle)").clicked() {
                let pids: Vec<i32> = waiting.iter().map(|w| w.0).collect();
                let sel = self.selected_node_id();
                if let Some(pid) = pick_next_waiting_pid(&pids, sel.as_deref(), self.last_need_you_pid) {
                    if let Some((_, cwd)) = waiting.iter().find(|w| w.0 == pid) {
                        let cwd = cwd.clone();
                        self.last_need_you_pid = Some(pid);
                        self.tab = Tab::Canvas;
                        self.select_node(&format!("claude-{pid}"));
                        self.open_in_kitty(pid, &cwd, true);
                    }
                }
            }
        }

        let folders = self.state.shared_folders.len();
        if folders > 0 {
            let lbl = if folders == 1 { "Shared folder".to_string() } else { format!("{folders} shared folders") };
            let tip = self
                .state
                .shared_folders
                .iter()
                .map(|sf| format!("{}: {}", sf.toplevel, sf.session_names.join(", ")))
                .collect::<Vec<_>>()
                .join("\n");
            let btn = egui::Button::new(egui::RichText::new(lbl).size(12.0).color(theme::WAIT_TEXT)).frame(false);
            if ui.add(btn).on_hover_text(tip).clicked() {
                let ids: Vec<String> = self
                    .graph_nodes
                    .iter()
                    .filter(|n| n.meta_git.as_ref().is_some_and(|(_, _, col)| *col))
                    .map(|n| n.id.clone())
                    .collect();
                if !ids.is_empty() {
                    let next = self
                        .last_shared_node_id
                        .as_ref()
                        .and_then(|prev| ids.iter().position(|id| id == prev))
                        .map_or(0, |i| (i + 1) % ids.len());
                    let id = ids[next].clone();
                    self.last_shared_node_id = Some(id.clone());
                    self.tab = Tab::Canvas;
                    self.show_board();
                    self.select_node(&id);
                }
            }
        }
    }

    fn more_menu(&mut self, ui: &mut Ui) {
        let close = |ui: &mut Ui| ui.memory_mut(|m| m.close_popup());
        if ui.selectable_label(self.tab == Tab::Table, "Table view    Ctrl+3").clicked() {
            self.toggle_table();
            close(ui);
        }
        if ui.button("Session details    Ctrl+I").clicked() {
            self.toggle_inspector();
            close(ui);
        }
        if ui.button("History").on_hover_text("Resume old Claude conversations in Kitty").clicked() {
            self.history_open = !self.history_open;
            if self.history_open {
                self.load_history();
            }
            close(ui);
        }
        ui.separator();
        ui.horizontal(|ui| {
            let size = ui.ctx().zoom_factor();
            ui.label(egui::RichText::new("Text size").color(TEXT_2));
            let mut chosen = None;
            if ui.button("-").on_hover_text("Smaller (Ctrl+-)").clicked() {
                chosen = Some(size - 0.1);
            }
            if ui.button(format!("{:.0}%", size * 100.0)).on_hover_text("Reset (Ctrl+0)").clicked() {
                chosen = Some(1.0);
            }
            if ui.button("+").on_hover_text("Larger (Ctrl++)").clicked() {
                chosen = Some(size + 0.1);
            }
            if let Some(size) = chosen {
                let ctx = ui.ctx().clone();
                self.set_text_size(&ctx, size);
            }
        });
        ui.checkbox(&mut self.notify_enabled, "Notify when a session needs you");
        if ui.button("Refresh now").clicked() {
            self.refresh();
        }
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Every").color(TEXT_2));
            for s in [2u64, 5, 10, 0] {
                let lbl = if s == 0 { "Off".to_string() } else { format!("{s}s") };
                ui.selectable_value(&mut self.refresh_secs, s, lbl);
            }
        });
        ui.separator();
        let s = &self.state;
        ui.label(
            egui::RichText::new(format!("{} Claude · {} AGY · {} processes", s.claude_count, s.agy_count, s.total_procs))
                .size(12.0)
                .color(TEXT_3),
        );
    }
}

fn status_pill(ui: &mut Ui, status: AgentStatus, word: &str) {
    let (dot, fg) = match status {
        AgentStatus::Working => (theme::OK, theme::OK_TEXT),
        AgentStatus::Waiting => (WAIT, theme::WAIT_TEXT),
        _ => (TEXT_3, TEXT_2),
    };
    let word = if status == AgentStatus::Idle && word != "Idle" { format!("Idle {word}") } else { word.to_string() };
    let g = ui.painter().layout_no_wrap(word, theme::medium(12.0), fg);
    let (r, _) = ui.allocate_exact_size(Vec2::new(g.size().x + 32.0, 26.0), Sense::hover());
    ui.painter().rect_filled(r, Rounding::same(13.0), theme::tint(dot, 31));
    ui.painter().circle_filled(Pos2::new(r.left() + 13.0, r.center().y), 3.0, dot);
    ui.painter().galley(Pos2::new(r.left() + 22.0, r.center().y - g.size().y * 0.5), g, fg);
}

/// `branch · Model · 223k context`, falling back to the folder.
fn session_subtitle(c: &ClaudeInfo) -> String {
    let mut parts = Vec::new();
    match &c.git {
        Some(g) => parts.push(g.branch.clone()),
        None => parts.push(c.cwd.clone()),
    }
    if let Some(u) = &c.session.usage {
        if !u.model.is_empty() {
            parts.push(model_label(&u.model));
        }
        parts.push(fmt_ctx_tokens(u.context_tokens()).replace("ctx", "context"));
    }
    parts.join(" · ")
}

/// `claude-sonnet-5-6` → `Sonnet`.
fn model_label(model: &str) -> String {
    for name in ["Fable", "Opus", "Sonnet", "Haiku"] {
        if model.to_lowercase().contains(&name.to_lowercase()) {
            return name.to_string();
        }
    }
    model.to_string()
}
