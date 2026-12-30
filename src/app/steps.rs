//! The tool calls in a reply: a summary line that opens into one row per call.

use super::chat_view::output_block;
use super::{files, NukeApp};
use crate::chat::{Part, State, Tool};
use crate::theme::{self, BUBBLE_USER, SEPARATOR, TEXT, TEXT_2, TEXT_3, WAIT_TEXT};
use egui::text::{LayoutJob, TextFormat};
use egui::{Align, Color32, FontId, Layout, Margin, Rounding, Sense, Stroke, Ui, Vec2};
use std::path::Path;

const PLAIN: Color32 = Color32::from_rgb(0xd6, 0xd6, 0xdc);
const PROGRAM: Color32 = Color32::from_rgb(0x6c, 0xb6, 0xff);
const KEYWORD: Color32 = Color32::from_rgb(0xc5, 0x8a, 0xf9);
const STRING: Color32 = Color32::from_rgb(0x98, 0xd9, 0x8a);
const VARIABLE: Color32 = Color32::from_rgb(0xf0, 0xa9, 0x5a);
const NUMBER: Color32 = Color32::from_rgb(0x6f, 0xd8, 0xe0);
const GONE: Color32 = Color32::from_rgb(0xff, 0x9d, 0x94);
const GONE_BG: Color32 = Color32::from_rgb(0x3a, 0x20, 0x22);
const ADDED_BG: Color32 = Color32::from_rgb(0x1c, 0x33, 0x24);

/// "Ran 2 commands, read 5 files".
fn summary(tools: &[&Tool]) -> String {
    let count = |names: &[&str]| tools.iter().filter(|t| names.contains(&t.name.as_str())).count();
    let commands = count(&["Bash"]);
    let reads = count(&["Read"]);
    let edits = count(&["Edit", "Write", "NotebookEdit"]);
    let searches = count(&["Grep", "Glob", "WebSearch"]);
    let other = tools.len() - commands - reads - edits - searches;
    let mut said: Vec<String> = [
        (commands, "ran", "command", "commands"),
        (reads, "read", "file", "files"),
        (edits, "edited", "file", "files"),
        (searches, "ran", "search", "searches"),
        (other, "used", "tool", "tools"),
    ]
    .iter()
    .filter(|(n, ..)| *n > 0)
    .map(|(n, verb, one, many)| format!("{verb} {n} {}", if *n == 1 { one } else { many }))
    .collect();
    if let Some(first) = said.first_mut() {
        first[..1].make_ascii_uppercase();
    }
    said.join(", ")
}

/// Splits a shell command into coloured pieces. Enough to read by, not a parser.
fn highlight(command: &str) -> Vec<(&str, Color32)> {
    const WORDS: [&str; 12] = ["if", "then", "else", "elif", "fi", "for", "in", "while", "do", "done", "case", "esac"];
    let ends = |c: char| c.is_whitespace() || "|;&()<>\"'$".contains(c);
    let mut out = Vec::new();
    let mut rest = command;
    // Whether the next word names a program.
    let mut program = true;
    while let Some(c) = rest.chars().next() {
        let (len, color) = match c {
            '"' | '\'' => (rest[1..].find(c).map_or(rest.len(), |i| i + 2), STRING),
            '$' => {
                let name = rest[1..].find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(rest.len() - 1);
                (name + 1, VARIABLE)
            }
            c if ends(c) => {
                program |= matches!(c, '|' | ';' | '&' | '(' | '\n');
                (c.len_utf8(), PLAIN)
            }
            _ => {
                let len = rest.find(ends).unwrap_or(rest.len());
                let word = &rest[..len];
                let color = if WORDS.contains(&word) {
                    program = !matches!(word, "for" | "case" | "in");
                    KEYWORD
                } else if word.chars().all(|c| c.is_ascii_digit()) {
                    NUMBER
                } else if program {
                    program = word.contains('=');
                    PROGRAM
                } else {
                    PLAIN
                };
                (len, color)
            }
        };
        out.push((&rest[..len], color));
        rest = &rest[len..];
    }
    out
}

/// What became of a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Line {
    Kept,
    Removed,
    Added,
}

/// Past this many lines on either side the two are shown whole, one after the other.
const DIFF_LINES: usize = 600;
/// Unchanged lines shown either side of a change.
const CONTEXT: usize = 3;

/// The lines of `old` turning into `new`, by their longest common run of lines.
fn diff<'a>(old: &'a str, new: &'a str) -> Vec<(Line, &'a str)> {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    if a.len() > DIFF_LINES || b.len() > DIFF_LINES {
        let removed = a.into_iter().map(|l| (Line::Removed, l));
        return removed.chain(b.into_iter().map(|l| (Line::Added, l))).collect();
    }
    // common[i][j]: how many lines a[i..] and b[j..] share, in order.
    let mut common = vec![vec![0u16; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            common[i][j] = if a[i] == b[j] { common[i + 1][j + 1] + 1 } else { common[i + 1][j].max(common[i][j + 1]) };
        }
    }
    let (mut i, mut j, mut out) = (0, 0, Vec::new());
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            out.push((Line::Kept, a[i]));
            (i, j) = (i + 1, j + 1);
        } else if i < a.len() && (j == b.len() || common[i + 1][j] >= common[i][j + 1]) {
            out.push((Line::Removed, a[i]));
            i += 1;
        } else {
            out.push((Line::Added, b[j]));
            j += 1;
        }
    }
    out
}

/// Red for what went, green for what came; long unchanged stretches are folded away.
fn change_box(ui: &mut Ui, id: egui::Id, old: &str, new: &str) {
    const PREVIEW: usize = 40;
    let lines = diff(old, new);
    let near = |i: usize| {
        let around = i.saturating_sub(CONTEXT)..(i + CONTEXT + 1).min(lines.len());
        lines[around].iter().any(|(kind, _)| *kind != Line::Kept)
    };
    let mut shown: Vec<Option<(Line, &str)>> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if near(i) {
            shown.push(Some(*line));
        } else if shown.last() != Some(&None) {
            shown.push(None);
        }
    }
    let all = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    let count = if all { shown.len() } else { shown.len().min(PREVIEW) };
    let mut job = LayoutJob::default();
    for (n, line) in shown[..count].iter().enumerate() {
        let (mark, text, color, background) = match line {
            None => (" ", "⋯", TEXT_3, Color32::TRANSPARENT),
            Some((Line::Kept, t)) => (" ", *t, TEXT_2, Color32::TRANSPARENT),
            Some((Line::Removed, t)) => ("-", *t, GONE, GONE_BG),
            Some((Line::Added, t)) => ("+", *t, STRING, ADDED_BG),
        };
        let style = TextFormat { font_id: FontId::monospace(12.0), color, background, ..Default::default() };
        let end = if n + 1 < count { "\n" } else { "" };
        job.append(&format!("{mark} {text}{end}"), 0.0, style);
    }
    card().inner_margin(Margin::symmetric(12.0, 10.0)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        // Wrapped, so a change at the end of a long line is not off to the side.
        job.wrap.max_width = ui.available_width();
        ui.add(egui::Label::new(job));
        if shown.len() > PREVIEW {
            let label = if all { "Show less" } else { "Show all" };
            let text = egui::RichText::new(label).size(12.0).color(theme::LINK_TEXT_ACCENT);
            if ui.add(egui::Button::new(text).frame(false)).clicked() {
                ui.data_mut(|d| d.insert_temp(id, !all));
            }
        }
    });
}

fn is_picture(path: &str) -> bool {
    let ext = Path::new(path).extension().map(|e| e.to_string_lossy().to_lowercase());
    matches!(ext.as_deref(), Some("png" | "jpg" | "jpeg" | "webp" | "gif"))
}

/// The row's words: the agent's description, else the tool and what it was given.
fn title(tool: &Tool) -> (String, String) {
    if !tool.description.is_empty() {
        return (tool.description.clone(), String::new());
    }
    let name = tool.name.rsplit("__").next().unwrap_or(&tool.name).to_string();
    let target = match tool.name.as_str() {
        "Read" | "Edit" | "Write" => tool.input.rsplit('/').next().unwrap_or(&tool.input).to_string(),
        _ => tool.detail.clone(),
    };
    (name, target)
}

pub(super) fn compacted(tokens: u64) -> String {
    match tokens {
        0 => "Compacted session".to_string(),
        n => format!("Compacted session · from {}.{}K tokens", n / 1000, n % 1000 / 100),
    }
}

/// A message typed into NUKE, marked as such.
pub(super) fn nuke_message(ui: &mut Ui, text: &str) {
    card().fill(BUBBLE_USER).inner_margin(Margin::symmetric(14.0, 10.0)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.label(egui::RichText::new("Message from nuke").size(12.5).color(TEXT_2));
        ui.add(egui::Label::new(egui::RichText::new(text).size(15.0).color(TEXT)).wrap());
    });
}

fn card() -> egui::Frame {
    egui::Frame::none().stroke(Stroke::new(1.0_f32, SEPARATOR)).rounding(Rounding::same(10.0))
}

/// Whether `id` is open, flipping it if `clicked`.
fn open_state(ui: &Ui, id: egui::Id, clicked: bool) -> bool {
    let open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false) != clicked;
    ui.data_mut(|d| d.insert_temp(id, open));
    open
}

fn command_box(ui: &mut Ui, command: &str) {
    let style = |color| TextFormat { font_id: FontId::monospace(12.0), color, ..Default::default() };
    let mut job = LayoutJob::default();
    job.append("$ ", 0.0, style(TEXT_3));
    for (piece, color) in highlight(command) {
        job.append(piece, 0.0, style(color));
    }
    card().inner_margin(Margin::symmetric(12.0, 10.0)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        job.wrap.max_width = ui.available_width();
        ui.add(egui::Label::new(job));
    });
}

impl NukeApp {
    /// A run of calls made one after another.
    pub(super) fn steps(&mut self, ui: &mut Ui, cwd: &str, run: &[Part]) {
        let tools: Vec<&Tool> = run.iter().filter_map(|p| if let Part::Tool(t) = p { Some(t.as_ref()) } else { None }).collect();
        let Some(first) = tools.first() else { return };
        // Keyed by the call, which stays put when old turns are dropped.
        let id = egui::Id::new(("steps", &first.id));
        let failed = tools.iter().filter(|t| t.state == State::Failed).count();
        let mut label = summary(&tools);
        if failed > 0 {
            label.push_str(&format!(" · {failed} failed"));
        }
        let was = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
        label.push_str(if was { "  ⏷" } else { "  ⏵" });
        let button = egui::Button::new(egui::RichText::new(label).size(13.5).color(TEXT_2)).frame(false);
        let clicked = ui.add(button).clicked();
        if !open_state(ui, id, clicked) {
            return;
        }
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            for (i, tool) in tools.iter().enumerate() {
                if i > 0 {
                    let (line, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
                    ui.painter().rect_filled(line, 0.0, SEPARATOR);
                }
                egui::Frame::none().inner_margin(Margin::symmetric(14.0, 9.0)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 8.0;
                    self.step(ui, cwd, tool);
                });
            }
        });
    }

    fn step(&mut self, ui: &mut Ui, cwd: &str, tool: &Tool) {
        let id = egui::Id::new(("step", &tool.id));
        let picture = (tool.name == "Read" && is_picture(&tool.input)).then(|| Path::new(cwd).join(&tool.input));
        let thumb = picture.as_deref().and_then(|p| self.thumbnail(ui.ctx(), p));
        let (words, target) = title(tool);
        let was = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
        let mut clicked = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let mut job = LayoutJob::default();
            let style = |color| TextFormat { font_id: FontId::proportional(13.5), color, ..Default::default() };
            job.append(&words, 0.0, style(TEXT_2));
            if !target.is_empty() {
                job.append(&target, 10.0, style(TEXT));
            }
            match tool.state {
                State::Running => job.append("running…", 10.0, style(TEXT_3)),
                State::Failed => job.append("failed", 10.0, style(WAIT_TEXT)),
                State::Done => {}
            }
            job.append(if was { "⏷" } else { "⏵" }, 10.0, style(TEXT_3));
            job.wrap.max_rows = 1;
            job.wrap.break_anywhere = true;
            job.wrap.max_width = ui.available_width() - if thumb.is_some() { 56.0 } else { 0.0 };
            clicked = ui.add(egui::Label::new(job).sense(Sense::click())).clicked();
            if let Some((texture, size)) = thumb {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let size = size * (48.0 / size.x).min(30.0 / size.y);
                    let image = egui::Image::new((texture, size)).rounding(Rounding::same(4.0)).sense(Sense::click());
                    clicked |= ui.add(image).clicked();
                });
            }
        });
        if !open_state(ui, id, clicked) {
            return;
        }
        if let Some(path) = picture {
            self.opened_picture(ui, &path);
        } else if tool.name == "Bash" {
            command_box(ui, &tool.input);
        } else if let Some((old, new)) = &tool.change {
            ui.add(egui::Label::new(egui::RichText::new(&tool.input).monospace().size(12.0).color(TEXT)).wrap());
            change_box(ui, id.with("change"), old, new);
        } else {
            ui.add(egui::Label::new(egui::RichText::new(&tool.input).monospace().size(12.0).color(TEXT)).wrap());
        }
        let color = if tool.state == State::Failed { WAIT_TEXT } else { TEXT_2 };
        match (tool.output.is_empty(), tool.state) {
            // A finished edit's output only says that it worked, which the change shows.
            _ if tool.change.is_some() && tool.state == State::Done => {}
            (false, _) => output_block(ui, id.with("output"), &tool.output, color),
            (true, State::Running) => {}
            (true, _) if tool.name == "Read" => {}
            (true, _) => {
                ui.label(egui::RichText::new("No output").size(12.5).color(TEXT_3));
            }
        }
    }

    fn thumbnail(&mut self, ctx: &egui::Context, path: &Path) -> Option<(egui::TextureId, Vec2)> {
        match self.preview(ctx, path) {
            files::Preview::Ready { texture: Some(t), .. } => Some((t.id(), t.size_vec2())),
            _ => None,
        }
    }

    /// The full path, then the picture, which opens on a click.
    fn opened_picture(&mut self, ui: &mut Ui, path: &Path) {
        ui.add(egui::Label::new(egui::RichText::new(path.to_string_lossy()).font(theme::medium(13.0)).color(TEXT)).wrap());
        let Some((texture, size)) = self.thumbnail(ui.ctx(), path) else { return };
        let size = size * (ui.available_width() / size.x).min(360.0 / size.y).min(1.0);
        let image = egui::Image::new((texture, size)).rounding(Rounding::same(8.0)).sense(Sense::click());
        if ui.add(image).on_hover_text("Open").clicked() {
            files::open(path);
        }
        if ui.button("Add to board").clicked() {
            self.add_image_to_board(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_group_says_what_it_did() {
        let tool = |name: &str| Tool { name: name.into(), ..Default::default() };
        let (a, b, c) = (tool("Bash"), tool("Read"), tool("mcp__nuke__show"));
        assert_eq!(summary(&[&a, &a, &b]), "Ran 2 commands, read 1 file");
        assert_eq!(summary(&[&b, &c]), "Read 1 file, used 1 tool");
        assert_eq!(compacted(96_400), "Compacted session · from 96.4K tokens");
    }

    #[test]
    fn a_change_shows_only_the_lines_that_differ() {
        use Line::{Added, Kept, Removed};
        let got = diff("a\nb\nc\nd", "a\nB\nc\nd\ne");
        assert_eq!(got, [(Kept, "a"), (Removed, "b"), (Added, "B"), (Kept, "c"), (Kept, "d"), (Added, "e")]);
        assert_eq!(diff("", "new"), [(Added, "new")]);
    }

    #[test]
    fn highlighting_keeps_every_character() {
        let command = "find /tmp -maxdepth 4 | while read -r d; do echo \"$d\"; done # é '";
        let pieces = highlight(command);
        assert_eq!(pieces.iter().map(|p| p.0).collect::<String>(), command);
        let color = |w: &str| pieces.iter().find(|p| p.0 == w).map(|p| p.1);
        assert_eq!((color("find"), color("while"), color("4")), (Some(PROGRAM), Some(KEYWORD), Some(NUMBER)));
        assert_eq!((color("\"$d\""), color("-maxdepth")), (Some(STRING), Some(PLAIN)));
    }
}
