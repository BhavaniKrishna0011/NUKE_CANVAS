//! Files an agent sent with `SendUserFile`: a card per file, with a preview made off the UI thread.

use super::player::Place;
use super::NukeApp;
use crate::theme::{self, SEPARATOR, SURFACE, TEXT, TEXT_2};
use egui::{Margin, Rounding, Stroke, TextureHandle, Ui};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::SystemTime;

const THUMB: u32 = 640;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Image,
    Video,
    Pdf,
    Document,
    /// Anything else: its folder is opened, never the file itself.
    Other,
}

fn kind(path: &Path) -> Kind {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "gif" => Kind::Image,
        "mp4" | "mkv" | "webm" | "mov" => Kind::Video,
        "pdf" => Kind::Pdf,
        "docx" | "doc" | "odt" | "xlsx" | "pptx" | "csv" | "txt" | "md" | "mp3" | "wav" => Kind::Document,
        _ => Kind::Other,
    }
}

pub struct Made {
    path: PathBuf,
    bytes: Option<u64>,
    image: Option<egui::ColorImage>,
}

pub enum Preview {
    Loading,
    Ready { bytes: Option<u64>, texture: Option<TextureHandle> },
}

pub struct Previews {
    seen: HashMap<PathBuf, Preview>,
    /// When each file had last changed as it was read, so a rewritten one is read again.
    read_at: HashMap<PathBuf, Option<SystemTime>>,
    tx: Sender<Made>,
    rx: Receiver<Made>,
}

impl Default for Previews {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self { seen: HashMap::new(), read_at: HashMap::new(), tx, rx }
    }
}

/// A PNG of the video frame or first page, from the tool that reads that format.
fn render(path: &Path) -> Option<Vec<u8>> {
    let scale = THUMB.to_string();
    let mut cmd = match kind(path) {
        Kind::Image => return std::fs::read(path).ok(),
        Kind::Video => {
            let mut c = Command::new("ffmpeg");
            c.args(["-v", "error", "-ss", "1", "-i"]).arg(path);
            c.args(["-frames:v", "1", "-vf", &["scale=", &scale, ":-2"].concat(), "-f", "image2pipe", "-vcodec", "png", "-"]);
            c
        }
        Kind::Pdf => {
            let mut c = Command::new("pdftoppm");
            c.args(["-png", "-f", "1", "-singlefile", "-scale-to", &scale]).arg(path);
            c
        }
        _ => return None,
    };
    let out = cmd.stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    (out.status.success() && !out.stdout.is_empty()).then_some(out.stdout)
}

fn make(path: PathBuf) -> Made {
    let meta = std::fs::metadata(&path).ok().filter(|m| m.is_file());
    let image = meta.as_ref().and_then(|_| render(&path)).and_then(|png| image::load_from_memory(&png).ok()).map(|i| {
        let rgba = i.thumbnail(THUMB, THUMB).to_rgba8();
        egui::ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw())
    });
    Made { bytes: meta.map(|m| m.len()), path, image }
}

fn size_label(bytes: u64) -> String {
    match bytes {
        0..=999 => [&bytes.to_string(), " B"].concat(),
        1_000..=999_999 => [&(bytes / 1_000).to_string(), " KB"].concat(),
        _ => [&(bytes / 1_000_000).to_string(), ".", &(bytes / 100_000 % 10).to_string(), " MB"].concat(),
    }
}

/// Hands `path` to the desktop's default app.
pub(super) fn open(path: &Path) {
    let (program, target) = match kind(path) {
        // The system's PDF handler may be a notes app that cannot open outside its vault.
        Kind::Pdf if Path::new("/usr/bin/evince").exists() => ("evince", path),
        Kind::Other => ("xdg-open", path.parent().unwrap_or(path)),
        _ => ("xdg-open", path),
    };
    let child = Command::new(program).arg(target).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    if let Ok(mut child) = child {
        thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

impl NukeApp {
    /// What is known about `path` so far; starts reading it the first time it is asked for.
    pub(super) fn preview(&mut self, ctx: &egui::Context, path: &Path) -> &Preview {
        while let Ok(made) = self.previews.rx.try_recv() {
            let name = made.path.to_string_lossy().into_owned();
            let texture = made.image.map(|i| ctx.load_texture(name, i, Default::default()));
            self.previews.seen.insert(made.path, Preview::Ready { bytes: made.bytes, texture });
        }
        let changed = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        if self.previews.read_at.get(path) != Some(&changed) {
            self.previews.read_at.insert(path.to_path_buf(), changed);
            // The old picture stays up while the new one is read.
            self.previews.seen.entry(path.to_path_buf()).or_insert(Preview::Loading);
            let (tx, path, ctx) = (self.previews.tx.clone(), path.to_path_buf(), ctx.clone());
            thread::spawn(move || {
                let _ = tx.send(make(path));
                ctx.request_repaint();
            });
        }
        &self.previews.seen[path]
    }

    pub(super) fn file_card(&mut self, ui: &mut Ui, cwd: &str, sent: &str) {
        let path = Path::new(cwd).join(sent);
        let name = path.file_name().map_or_else(|| sent.to_string(), |n| n.to_string_lossy().into_owned());
        let (detail, texture, there) = match self.preview(ui.ctx(), &path) {
            Preview::Loading => ("Reading…".to_string(), None, true),
            Preview::Ready { bytes: Some(b), texture } => (size_label(*b), texture.clone(), true),
            Preview::Ready { bytes: None, .. } => ("File not found".to_string(), None, false),
        };
        // Videos play inside NUKE when libmpv is there.
        let plays = there && kind(&path) == Kind::Video && NukeApp::can_play();
        let picture = there && kind(&path) == Kind::Image;
        let (mut place, mut external, mut add) = (None, false, false);
        egui::Frame::none()
            .fill(SURFACE)
            .stroke(Stroke::new(1.0_f32, SEPARATOR))
            .rounding(Rounding::same(12.0))
            .inner_margin(Margin::same(10.0))
            .show(ui, |ui| {
                ui.set_width(340.0_f32.min(ui.available_width()));
                ui.spacing_mut().item_spacing.y = 8.0;
                if let Some(tex) = texture {
                    let size = tex.size_vec2();
                    let size = size * (ui.available_width() / size.x).min(220.0 / size.y).min(1.0);
                    let image = egui::Image::new((tex.id(), size)).rounding(Rounding::same(8.0)).sense(egui::Sense::click());
                    if ui.add(image).on_hover_text("Open").clicked() {
                        match plays {
                            true => place = Some(Place::Board),
                            false => external = true,
                        }
                    }
                }
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        let buttons = if plays { 130.0 } else if picture { 200.0 } else { 110.0 };
                        ui.set_width(ui.available_width() - buttons);
                        ui.add(egui::Label::new(egui::RichText::new(name).font(theme::medium(13.0)).color(TEXT)).truncate());
                        ui.label(egui::RichText::new(detail).size(12.0).color(TEXT_2));
                    });
                    if plays {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        if ui.button("Open").clicked() {
                            place = Some(Place::Board);
                        }
                        ui.menu_button("More", |ui| {
                            ui.set_min_width(200.0);
                            if ui.button("Open in new tab").clicked() {
                                place = Some(Place::Tab);
                                ui.close_menu();
                            }
                            if ui.button("Open in external player").clicked() {
                                external = true;
                                ui.close_menu();
                            }
                        })
                        .response
                        .on_hover_text("More ways to open");
                    } else {
                        let label = if kind(&path) == Kind::Other { "Show folder" } else { "Open" };
                        if there && ui.button(label).clicked() {
                            external = true;
                        }
                        if picture && ui.button("Add to board").clicked() {
                            add = true;
                        }
                    }
                });
            });
        if add {
            self.add_image_to_board(&path);
        }
        if let Some(place) = place {
            self.play_video(ui.ctx(), &path, place);
        } else if external {
            open(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_formats_are_opened_directly() {
        assert_eq!(kind(Path::new("a/B.MP4")), Kind::Video);
        assert_eq!(kind(Path::new("x.desktop")), Kind::Other);
        assert_eq!(kind(Path::new("run.sh")), Kind::Other);
        assert_eq!(size_label(4_250_000), "4.2 MB");
    }
}
