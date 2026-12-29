//! Board pane header: board menu, the compact tool row, the overflow menu and expand.

use super::icons::{self, Icon};
use super::*;

/// How narrow and wide the board pane may be beside the chat: the chat keeps 360 px,
/// even if that leaves the board less than its usual minimum.
fn board_width_range(available: f32, screen: f32) -> (f32, f32) {
    let max = (available - 360.0).min((screen * 0.6).max(380.0)).max(280.0);
    (max.min(380.0), max)
}

impl NukeApp {
    /// The board, either as the right-hand pane or filling the content area.
    pub(super) fn draw_board(&mut self, ctx: &egui::Context) {
        let frame = egui::Frame::none().fill(BG_BOARD);
        if self.board_full {
            egui::CentralPanel::default().frame(frame).show(ctx, |ui| self.board_contents(ui));
        } else {
            let (min, max) = board_width_range(ctx.available_rect().width(), ctx.screen_rect().width());
            egui::SidePanel::right("board")
                .resizable(true)
                .default_width(560.0)
                .width_range(min..=max)
                .frame(frame)
                .show(ctx, |ui| self.board_contents(ui));
        }
    }

    fn board_contents(&mut self, ui: &mut Ui) {
        if self.draw_docs(ui) {
            return;
        }
        // Beside the chat in a half-width window the header does not fit one row.
        let narrow = ui.available_width() < 520.0;
        egui::TopBottomPanel::top("board_header")
            .exact_height(if narrow { 84.0 } else { 48.0 })
            .frame(egui::Frame::none().fill(BG_BOARD).inner_margin(egui::Margin { left: 18.0, right: 12.0, top: 0.0, bottom: 0.0 }))
            .show_inside(ui, |ui| {
                if narrow {
                    ui.add_space(6.0);
                }
                ui.horizontal(|ui| {
                    ui.set_height(if narrow { 36.0 } else { 48.0 });
                    if !narrow {
                        ui.label(egui::RichText::new("Board").font(theme::semibold(13.0)).color(TEXT));
                    }
                    self.board_menu(ui);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (icon, label) = if self.board_full {
                            (Icon::Collapse, "Back to chat (Esc)")
                        } else {
                            (Icon::Expand, "Expand board")
                        };
                        if icons::button(ui, icon, label, Vec2::splat(32.0), false).clicked() {
                            self.board_full = !self.board_full;
                        }
                        self.tool_overflow(ui);
                        ui.allocate_ui(Vec2::new(124.0, 32.0), |ui| self.tool_row(ui));
                        if !narrow {
                            ui.add_space(4.0);
                            self.line_mode(ui);
                        }
                    });
                });
                if narrow {
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| self.line_mode(ui));
                    });
                }
            });
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(BG_BOARD))
            .show_inside(ui, |ui| self.draw_canvas(ui));
    }

    /// **Messages** / **Processes**: which lines the board draws. Last added is leftmost.
    fn line_mode(&mut self, ui: &mut Ui) {
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.spacing_mut().interact_size.y = 26.0;
            for (label, on) in [("Processes", false), ("Messages", true)] {
                let picked = self.message_lines == on;
                let fill = if picked { theme::SEGMENT_ON } else { theme::FILL_CONTROL };
                let text = egui::RichText::new(label).size(12.0).color(if picked { TEXT } else { TEXT_2 });
                let resp = ui.add(egui::Button::new(text).fill(fill).stroke(egui::Stroke::NONE));
                resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, picked, label));
                if resp.clicked() {
                    self.message_lines = on;
                }
            }
        });
    }

    fn board_menu(&mut self, ui: &mut Ui) {
        // Renaming replaces the menu button with a text field.
        if let Some((old, draft, just_opened)) = &mut self.renaming_board {
            let resp = ui.add(egui::TextEdit::singleline(draft).desired_width(120.0));
            if *just_opened {
                resp.request_focus();
                *just_opened = false;
            } else if ui.input(|i| i.key_pressed(Key::Escape)) {
                self.renaming_board = None;
            } else if resp.lost_focus() {
                let (old_n, new_n) = (old.clone(), draft.clone());
                self.renaming_board = None;
                self.flush_board();
                if let Ok(final_name) = board::rename_board(&old_n, &new_n) {
                    if self.active_board == old_n {
                        self.active_board = final_name;
                        self.adopt_board(self.items.clone());
                    }
                    self.boards = board::list_boards();
                }
            }
            return;
        }

        let title = egui::RichText::new(format!("{} ⏷", self.active_board)).color(TEXT_2);
        ui.menu_button(title, |ui| {
            ui.set_min_width(180.0);
            for name in self.boards.clone() {
                if ui.selectable_label(self.active_board == name, &name).clicked() {
                    self.switch_board(&name);
                    ui.close_menu();
                }
            }
            ui.separator();
            if ui.button("New board").clicked() {
                self.create_new_board();
                ui.close_menu();
            }
            let name = self.active_board.clone();
            if name == "Main" {
                return;
            }
            if ui.button("Rename board").clicked() {
                self.renaming_board = Some((name.clone(), name.clone(), true));
                ui.close_menu();
            }
            let armed = self
                .confirm_del_board
                .as_ref()
                .is_some_and(|(bn, until)| bn == &name && Instant::now() < *until);
            let lbl = if armed { "Click again to delete" } else { "Delete board" };
            if ui.button(egui::RichText::new(lbl).color(ACCENT)).clicked() {
                if armed {
                    self.confirm_del_board = None;
                    match board::delete_board(&name) {
                        Ok(()) => {
                            self.boards = board::list_boards();
                            self.switch_board_inner("Main", false);
                        }
                        Err(e) => self.toast(format!("Delete failed: {e}")),
                    }
                    ui.close_menu();
                } else {
                    self.confirm_del_board = Some((name, Instant::now() + Duration::from_secs(4)));
                }
            }
        });
    }

    /// Segmented control: Select, Note, Shape, Pen. Laid out right to left.
    fn tool_row(&mut self, ui: &mut Ui) {
        egui::Frame::none()
            .fill(theme::FILL_CONTROL)
            .rounding(Rounding::same(8.0))
            .inner_margin(egui::Margin::same(2.0))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for (tool, icon, label) in [
                    (Tool::Pen, Icon::Pen, "Pen (5)"),
                    (Tool::Rect, Icon::Shape, "Rectangle (3)"),
                    (Tool::Note, Icon::Note, "Note (8)"),
                    (Tool::Select, Icon::Select, "Select / Move (1)"),
                ] {
                    let on = self.tool == tool;
                    let (r, resp) = ui.allocate_exact_size(Vec2::new(30.0, 28.0), Sense::click());
                    if on {
                        ui.painter().rect_filled(r, Rounding::same(6.0), theme::SEGMENT_ON);
                    }
                    let glyph = Rect::from_center_size(r.center(), Vec2::splat(14.0));
                    icons::paint(ui.painter(), glyph, icon, if on { TEXT } else { theme::ICON });
                    if icons::finish(ui, resp, label, 6.0).on_hover_text(label).clicked() {
                        self.tool = tool;
                    }
                }
            });
    }

    /// Everything that has no slot in the header.
    fn tool_overflow(&mut self, ui: &mut Ui) {
        let more = icons::button(ui, Icon::More, "More board tools", Vec2::splat(32.0), false);
        let id = ui.make_persistent_id("board_tools_menu");
        if more.clicked() {
            ui.memory_mut(|m| m.toggle_popup(id));
        }
        egui::popup_below_widget(ui, id, &more, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
            ui.set_min_width(200.0);
            for (tool, label) in [
                (Tool::Hand, "Pan    2"),
                (Tool::Arrow, "Arrow    4"),
                (Tool::Text, "Text    6"),
                (Tool::Eraser, "Eraser    7"),
            ] {
                if ui.selectable_label(self.tool == tool, label).clicked() {
                    self.tool = tool;
                    ui.memory_mut(|m| m.close_popup());
                }
            }
            ui.separator();
            ui.horizontal(|ui| {
                for hex in theme::SWATCHES {
                    let active = self.color_hex.eq_ignore_ascii_case(hex);
                    let (sr, resp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
                    ui.painter().circle_filled(sr.center(), 7.0, parse_hex(hex));
                    if active {
                        ui.painter().circle_stroke(sr.center(), 9.5, Stroke::new(1.5_f32, TEXT));
                    }
                    let label = format!("Draw colour {hex}");
                    if icons::finish(ui, resp, &label, 8.0).on_hover_text(label.clone()).clicked() {
                        self.color_hex = hex.to_string();
                        if let Some(Selection::Item(sid)) = self.selection.clone() {
                            if let Some(idx) = self.items.iter().position(|it| it.id() == sid) {
                                self.push_undo();
                                self.items[idx].set_color(hex);
                                self.save_board();
                            }
                        }
                    }
                }
            });
            ui.checkbox(&mut self.snap_to_grid, "Snap to 20 px grid");
            ui.checkbox(&mut self.show_item_props, "Item properties");
            ui.separator();
            if ui.add_enabled(!self.undo_stack.is_empty(), egui::Button::new("Undo    Ctrl+Z")).clicked() {
                self.undo();
            }
            if ui.add_enabled(!self.redo_stack.is_empty(), egui::Button::new("Redo    Ctrl+Shift+Z")).clicked() {
                self.redo();
            }
            if ui.button("Paste clipboard").clicked() {
                self.item_clipboard.clear();
                self.clipboard_marker = None;
                self.paste_from_clipboard(self.last_canvas_rect, None);
            }
            if ui.add_enabled(!self.items.is_empty(), egui::Button::new("Clear board")).clicked() {
                self.push_undo();
                self.items.clear();
                self.selection = None;
                self.save_board();
            }
            ui.separator();
            if ui.button("Fit view    0").clicked() {
                self.fit_view(self.last_canvas_rect);
            }
            if ui.button("Auto-arrange processes").clicked() {
                self.layout.clear();
                self.card_rects.clear();
                self.auto_layout(true);
                self.fit_view(self.last_canvas_rect);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_half_width_window_still_leaves_room_to_read_the_chat() {
        // 944 px window, 264 px sidebar.
        assert_eq!(board_width_range(680.0, 944.0), (320.0, 320.0));
        assert_eq!(board_width_range(1656.0, 1920.0), (380.0, 1152.0));
    }
}
