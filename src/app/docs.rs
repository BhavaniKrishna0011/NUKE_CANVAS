//! Markdown files opened from a link, each in its own tab beside the board.

use super::chat_view::markdown;
use super::player::Place;
use super::{NukeApp, Tab};
use crate::theme::{self, BG_BOARD, TEXT, TEXT_2, TEXT_3};
use egui::{Margin, Ui, Vec2};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::thread;

const MAX_BYTES: u64 = 1024 * 1024;

pub struct Doc {
    path: PathBuf,
    /// `None` until the first read finishes.
    text: Option<Result<String, String>>,
    reading: Option<Receiver<Result<String, String>>>,
}

#[derive(Default)]
pub struct Docs {
    open: Vec<Doc>,
    active: Showing,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Showing {
    #[default]
    Board,
    Doc(usize),
    Video,
}

impl Docs {
    pub(super) fn show_board(&mut self) {
        self.active = Showing::Board;
    }

    pub(super) fn show_video(&mut self) {
        self.active = Showing::Video;
    }
}

fn read(path: &Path) -> Result<String, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err("Not a file.".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Reads off the UI thread; the old text stays up until the new one arrives.
fn load(doc: &mut Doc, ctx: &egui::Context) {
    let (tx, rx) = mpsc::channel();
    doc.reading = Some(rx);
    let (path, ctx) = (doc.path.clone(), ctx.clone());
    thread::spawn(move || {
        let _ = tx.send(read(&path));
        ctx.request_repaint();
    });
}

fn name(path: &Path) -> String {
    path.file_name().map_or_else(Default::default, |n| n.to_string_lossy().into_owned())
}

impl NukeApp {
    /// Opens `written`, relative to the session's directory, in a tab (again: rereads it).
    pub(super) fn open_doc(&mut self, ctx: &egui::Context, cwd: &str, written: &str) {
        let path = match written.strip_prefix("~/").zip(dirs::home_dir()) {
            Some((rest, home)) => home.join(rest),
            None => Path::new(cwd).join(written),
        };
        let docs = &mut self.docs;
        let i = docs.open.iter().position(|d| d.path == path).unwrap_or_else(|| {
            docs.open.push(Doc { path, text: None, reading: None });
            docs.open.len() - 1
        });
        load(&mut docs.open[i], ctx);
        docs.active = Showing::Doc(i);
        self.tab = Tab::Canvas;
        self.board_open = true;
    }

    /// The tab strip, and the reader when a document tab is showing.
    /// Returns false when the board itself should be drawn.
    pub(super) fn draw_docs(&mut self, ui: &mut Ui) -> bool {
        for doc in &mut self.docs.open {
            if let Some(text) = doc.reading.as_ref().and_then(|rx| rx.try_recv().ok()) {
                doc.text = Some(text);
                doc.reading = None;
            }
        }
        let video = self.player.as_ref().filter(|p| p.place == Place::Tab).map(|p| p.name());
        if video.is_none() && self.docs.active == Showing::Video {
            self.docs.active = Showing::Board;
        }
        if self.docs.open.is_empty() && video.is_none() {
            return false;
        }
        let (mut pick, mut close, mut stop) = (None, None, false);
        egui::TopBottomPanel::top("doc_tabs")
            .frame(egui::Frame::none().fill(BG_BOARD).inner_margin(Margin::symmetric(12.0, 6.0)))
            .show_inside(ui, |ui| {
                egui::ScrollArea::horizontal().id_salt("doc_tabs").show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let tab = |ui: &mut Ui, label: &str, on: bool| {
                            let text = egui::RichText::new(label).size(12.0).color(if on { TEXT } else { TEXT_2 });
                            let fill = if on { theme::SEGMENT_ON } else { theme::FILL_CONTROL };
                            ui.add(egui::Button::new(text).fill(fill).min_size(Vec2::new(0.0, 28.0)))
                        };
                        if tab(ui, "Board", self.docs.active == Showing::Board).clicked() {
                            pick = Some(Showing::Board);
                        }
                        let cross = || {
                            egui::Button::new(egui::RichText::new("×").size(16.0).color(TEXT_3))
                                .frame(false)
                                .min_size(Vec2::splat(28.0))
                        };
                        if let Some(video) = &video {
                            ui.add_space(8.0);
                            if tab(ui, video, self.docs.active == Showing::Video).clicked() {
                                pick = Some(Showing::Video);
                            }
                            stop = ui.add(cross()).on_hover_text("Close video").clicked();
                        }
                        for (i, doc) in self.docs.open.iter().enumerate() {
                            ui.add_space(8.0);
                            let resp = tab(ui, &name(&doc.path), self.docs.active == Showing::Doc(i));
                            if resp.on_hover_text(doc.path.to_string_lossy()).clicked() {
                                pick = Some(Showing::Doc(i));
                            }
                            if ui.add(cross()).on_hover_text("Close tab").clicked() {
                                close = Some(i);
                            }
                        }
                    });
                });
            });
        if stop {
            self.player = None;
            self.docs.active = Showing::Board;
        } else if let Some(i) = close {
            self.docs.open.remove(i);
            self.docs.active = match self.docs.active {
                Showing::Doc(a) if a == i => Showing::Board,
                Showing::Doc(a) if a > i => Showing::Doc(a - 1),
                other => other,
            };
        } else if let Some(active) = pick {
            self.docs.active = active;
            if let Showing::Doc(i) = active {
                if let Some(doc) = self.docs.open.get_mut(i) {
                    load(doc, ui.ctx());
                }
            }
        }
        let i = match self.docs.active {
            Showing::Board => return false,
            Showing::Video => {
                egui::CentralPanel::default()
                    .frame(egui::Frame::none().fill(BG_BOARD).inner_margin(Margin::symmetric(24.0, 16.0)))
                    .show_inside(ui, |ui| self.draw_tab_player(ui));
                return true;
            }
            Showing::Doc(i) => i,
        };
        let Some(doc) = self.docs.open.get(i) else { return false };
        // Links inside a document are relative to its folder.
        let folder = doc.path.parent().map_or_else(Default::default, |p| p.to_string_lossy().into_owned());
        let mut follow = None;
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(BG_BOARD).inner_margin(Margin::symmetric(24.0, 16.0)))
            .show_inside(ui, |ui| {
                egui::ScrollArea::vertical().id_salt(&doc.path).auto_shrink(false).show(ui, |ui| {
                    ui.set_max_width(ui.available_width().min(760.0));
                    ui.spacing_mut().item_spacing.y = 14.0;
                    match &doc.text {
                        None => {
                            ui.label(egui::RichText::new("Reading…").color(TEXT_3));
                        }
                        Some(Err(e)) => {
                            ui.label(egui::RichText::new(["Could not open this file: ", e].concat()).color(TEXT_2));
                        }
                        Some(Ok(text)) => follow = markdown(ui, text, TEXT),
                    }
                });
            });
        if let Some(link) = follow {
            let ctx = ui.ctx().clone();
            self.open_doc(&ctx, &folder, &link);
        }
        true
    }
}
