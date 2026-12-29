//! A session's terminal inside the chat column, for the menus and questions that only
//! exist there.

use super::launch;
use crate::theme::{self, BG_CHAT, BORDER, TEXT, TEXT_2, TEXT_3};
use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, Event, FontId, Key, Rounding, Sense, Stroke, Ui};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

const FONT: f32 = 12.0;
const ROWS: usize = 30;
const REFRESH: Duration = Duration::from_millis(200);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Style {
    pub fg: Option<Color32>,
    pub bg: Option<Color32>,
    pub dim: bool,
    pub inverse: bool,
}

pub type Line = Vec<(String, Style)>;

/// One of the 256 terminal colours.
fn colour(n: u8) -> Color32 {
    const BASE: [u32; 16] = [
        0x1e1e22, 0xe5534b, 0x57ab5a, 0xc69026, 0x539bf5, 0xb083f0, 0x39c5cf, 0xc8c8ce,
        0x6e6e78, 0xff7b72, 0x7ee787, 0xe3b341, 0x79c0ff, 0xd2a8ff, 0x56d4dd, 0xf0f0f4,
    ];
    let rgb = |v: u32| Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8);
    match n {
        0..=15 => rgb(BASE[n as usize]),
        16..=231 => {
            let n = n - 16;
            let step = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            Color32::from_rgb(step(n / 36), step(n / 6 % 6), step(n % 6))
        }
        _ => Color32::from_gray(8 + (n - 232) * 10),
    }
}

/// Swaps the symbols Claude draws that the app's fonts lack.
pub fn drawable(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '⛁' | '⛀' => '■',
            '⛶' => '·',
            c => c,
        })
        .collect()
}

/// Splits a line of `capture-pane -e` output into runs of one style.
pub fn spans(line: &str) -> Line {
    let mut out: Line = Vec::new();
    let mut style = Style::default();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            match out.last_mut() {
                Some((text, s)) if *s == style => text.push(c),
                _ => out.push((c.to_string(), style)),
            }
            continue;
        }
        match chars.next() {
            Some('[') => {}
            // A link: skip to the end of it.
            Some(']') => {
                for c in chars.by_ref() {
                    if c == '\x07' || c == '\\' {
                        break;
                    }
                }
                continue;
            }
            _ => continue,
        }
        let mut params = String::new();
        let end = chars.by_ref().find(|c| {
            let last = c.is_ascii_alphabetic();
            if !last {
                params.push(*c);
            }
            last
        });
        if end != Some('m') {
            continue;
        }
        let mut params = params.split(';').map(|p| p.parse::<u8>().unwrap_or(0));
        while let Some(p) = params.next() {
            match p {
                0 => style = Style::default(),
                2 => style.dim = true,
                22 => style.dim = false,
                7 => style.inverse = true,
                27 => style.inverse = false,
                30..=37 => style.fg = Some(colour(p - 30)),
                90..=97 => style.fg = Some(colour(p - 90 + 8)),
                40..=47 => style.bg = Some(colour(p - 40)),
                100..=107 => style.bg = Some(colour(p - 100 + 8)),
                39 => style.fg = None,
                49 => style.bg = None,
                38 | 48 => {
                    let chosen = match params.next() {
                        Some(5) => params.next().map(colour),
                        Some(2) => match (params.next(), params.next(), params.next()) {
                            (Some(r), Some(g), Some(b)) => Some(Color32::from_rgb(r, g, b)),
                            _ => None,
                        },
                        _ => None,
                    };
                    *(if p == 38 { &mut style.fg } else { &mut style.bg }) = chosen;
                }
                _ => {}
            }
        }
    }
    out
}

/// The lines to show: without the blank rows at the bottom.
fn lines_of(screen: &str) -> Vec<Line> {
    let mut lines: Vec<Line> = screen.lines().map(spans).collect();
    while lines.last().is_some_and(|l| l.iter().all(|(t, _)| t.trim().is_empty())) {
        lines.pop();
    }
    lines
}

/// The Ctrl keys passed on, by letter. Left out: C and D can end the session and Z suspends
/// it. V arrives as a paste.
fn ctrl(key: Key) -> Option<&'static str> {
    const PASSED: [&str; 22] = [
        "C-a", "C-b", "C-e", "C-f", "C-g", "C-h", "C-i", "C-j", "C-k", "C-l", "C-m", "C-n", "C-o", "C-p", "C-q",
        "C-r", "C-s", "C-t", "C-u", "C-w", "C-x", "C-y",
    ];
    let name = key.name().to_ascii_lowercase();
    PASSED.iter().copied().find(|k| k[2..] == name)
}

/// What a key does in the session.
#[derive(Debug, PartialEq)]
pub enum Press {
    Key(&'static str),
    Text(String),
}

pub fn press(event: &Event) -> Option<Press> {
    match event {
        Event::Text(t) | Event::Paste(t) => Some(Press::Text(t.clone())),
        // egui reports Ctrl+X as a cut, not as a key.
        Event::Cut => Some(Press::Key("C-x")),
        Event::Key { key, pressed: true, modifiers, .. } if modifiers.ctrl && !modifiers.alt => ctrl(*key).map(Press::Key),
        Event::Key { key, pressed: true, modifiers, .. } if !modifiers.ctrl && !modifiers.alt => {
            let name = match key {
                Key::ArrowUp => "Up",
                Key::ArrowDown => "Down",
                Key::ArrowLeft => "Left",
                Key::ArrowRight => "Right",
                Key::Enter => "Enter",
                Key::Escape => "Escape",
                Key::Tab if modifiers.shift => "BTab",
                Key::Tab => "Tab",
                Key::Backspace => "BSpace",
                _ => return None,
            };
            Some(Press::Key(name))
        }
        _ => None,
    }
}

enum Ask {
    Press(Press),
    Width(usize),
}

struct Screen {
    lines: Vec<Line>,
    /// The message box is back, or the session is gone.
    over: bool,
}

struct Panel {
    pid: i32,
    tx: Sender<Ask>,
    rx: Receiver<Screen>,
    lines: Vec<Line>,
    cols: usize,
    fresh: bool,
}

/// Runs until the panel is closed (its sender is dropped).
fn watch(session: String, rx: Receiver<Ask>, tx: Sender<Screen>, ctx: egui::Context) {
    let socket = launch::SOCKET;
    let mut resized = false;
    let opened = Instant::now();
    let mut was_busy = false;
    loop {
        match rx.recv_timeout(REFRESH) {
            Ok(Ask::Press(Press::Key(key))) => launch::send_key(socket, &session, key),
            Ok(Ask::Press(Press::Text(text))) => launch::send_text(socket, &session, &text),
            // A terminal that is attached keeps its own size.
            Ok(Ask::Width(cols)) if !launch::attached(socket, &session) => {
                launch::resize(socket, &session, cols, ROWS);
                resized = true;
            }
            Ok(Ask::Width(_)) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        let screen = launch::screen(socket, &session);
        let gone = screen.is_none();
        let (text, cursor) = screen.unwrap_or_default();
        let empty = launch::box_is_empty(&text, cursor);
        was_busy |= !empty;
        // Closes once the menu has been left; a box that never gave way closes too.
        let over = gone || (empty && (was_busy || opened.elapsed() > Duration::from_secs(3)));
        if tx.send(Screen { lines: lines_of(&text), over }).is_err() {
            break;
        }
        ctx.request_repaint();
        if over {
            break;
        }
    }
    if resized {
        launch::restore_size(socket, &session);
    }
}

fn panel_id(pid: i32) -> egui::Id {
    egui::Id::new(("terminal", pid))
}

pub struct State {
    panel: Option<Panel>,
    /// Threads ask here for the panel of a session, by pid.
    pub ask: Sender<i32>,
    asked: Receiver<i32>,
}

impl Default for State {
    fn default() -> Self {
        let (ask, asked) = mpsc::channel();
        Self { panel: None, ask, asked }
    }
}

impl State {
    /// False if the session is not in a terminal NUKE started.
    pub fn open(&mut self, ctx: &egui::Context, pid: i32) -> bool {
        let Some((session, _)) = launch::session_of(launch::SOCKET, pid) else { return false };
        let (tx, ask_rx) = mpsc::channel();
        let (screen_tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        thread::spawn(move || watch(session, ask_rx, screen_tx, ctx));
        self.panel = Some(Panel { pid, tx, rx, lines: Vec::new(), cols: 0, fresh: true });
        true
    }

    /// Whether the panel for `pid` is up, after taking in what arrived.
    pub fn shows(&mut self, ctx: &egui::Context, pid: i32) -> bool {
        while let Ok(asked) = self.asked.try_recv() {
            self.open(ctx, asked);
        }
        if let Some(panel) = &mut self.panel {
            let mut over = false;
            while let Ok(screen) = panel.rx.try_recv() {
                over = screen.over;
                panel.lines = screen.lines;
            }
            // Leaving the session closes it, and puts the terminal back to its size.
            if over || panel.pid != pid {
                self.panel = None;
            }
        }
        self.panel.is_some()
    }

    /// Whether keys are going to the session.
    pub fn focused(&self, ctx: &egui::Context) -> bool {
        self.panel.as_ref().is_some_and(|p| ctx.memory(|m| m.has_focus(panel_id(p.pid))))
    }

    /// Draws the open panel. True asks for a real terminal instead.
    pub fn draw(&mut self, ui: &mut Ui) -> bool {
        let Some(panel) = &mut self.panel else { return false };
        let font = FontId::monospace(FONT);
        let (mut close, mut terminal) = (false, false);
        let id = panel_id(panel.pid);
        egui::Frame::none()
            .fill(BG_CHAT)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .rounding(Rounding::same(12.0))
            .inner_margin(10.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Terminal").font(theme::medium(13.0)).color(TEXT));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        close = ui.small_button("Close").clicked();
                        terminal = ui.small_button("Open in Terminal").clicked();
                    });
                });
                let how = "Arrows, Enter, Esc, typing and Ctrl shortcuts go to the session, except Ctrl+C, D and Z.";
                ui.label(egui::RichText::new(how).size(12.0).color(TEXT_3));
                let glyph = ui.fonts(|f| f.glyph_width(&font, 'M'));
                let cols = ((ui.available_width() / glyph) as usize).clamp(40, 200);
                if cols != panel.cols {
                    panel.cols = cols;
                    let _ = panel.tx.send(Ask::Width(cols));
                }
                let mut job = LayoutJob::default();
                job.wrap.max_width = f32::INFINITY;
                for (i, line) in panel.lines.iter().enumerate() {
                    let plain = TextFormat { font_id: font.clone(), color: TEXT_2, ..Default::default() };
                    if i > 0 {
                        job.append("\n", 0.0, plain.clone());
                    }
                    for (text, style) in line {
                        let mut fg = style.fg.unwrap_or(TEXT_2);
                        let mut bg = style.bg.unwrap_or(Color32::TRANSPARENT);
                        if style.inverse {
                            (fg, bg) = (style.bg.unwrap_or(BG_CHAT), style.fg.unwrap_or(TEXT_2));
                        }
                        if style.dim {
                            fg = fg.gamma_multiply(0.6);
                        }
                        let format = TextFormat { color: fg, background: bg, ..plain.clone() };
                        job.append(&drawable(text), 0.0, format);
                    }
                }
                let most = (ui.ctx().screen_rect().height() * 0.55).max(160.0);
                let wanted = (ui.fonts(|f| f.row_height(&font)) * panel.lines.len() as f32 + 4.0).min(most);
                // The bottom panel is as tall as last frame's content, so ask for the height.
                let shown = egui::ScrollArea::both()
                    .id_salt(id)
                    .max_height(most)
                    .min_scrolled_height(wanted)
                    .stick_to_bottom(true)
                    .show(ui, |ui| ui.add(egui::Label::new(job).selectable(false).extend()));
                let resp = ui.interact(shown.inner_rect, id, Sense::click());
                if resp.clicked() || std::mem::take(&mut panel.fresh) {
                    resp.request_focus();
                }
                if ui.memory(|m| m.has_focus(id)) {
                    let all = egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true };
                    ui.memory_mut(|m| m.set_focus_lock_filter(id, all));
                    let mut pressed = Vec::new();
                    ui.input_mut(|i| {
                        i.events.retain(|e| match press(e) {
                            Some(p) => {
                                pressed.push(p);
                                false
                            }
                            None => true,
                        })
                    });
                    for p in pressed {
                        let _ = panel.tx.send(Ask::Press(p));
                    }
                } else {
                    ui.label(egui::RichText::new("Click the terminal to type in it.").size(12.0).color(theme::WAIT_TEXT));
                }
            });
        // Closed first, so it does not resize the session under the real window.
        if close || terminal {
            self.panel = None;
        }
        terminal
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Modifiers;

    #[test]
    fn colours_and_styles_are_read() {
        let line = spans("a\x1b[1;38;5;2mb\x1b[0m\x1b[2mc\x1b[7;48;2;1;2;3md");
        assert_eq!(line.len(), 4);
        assert_eq!(line[0], ("a".to_string(), Style::default()));
        assert_eq!(line[1].1.fg, Some(colour(2)));
        assert!(line[2].1.dim && line[2].1.fg.is_none(), "a 2 inside a colour is not dim");
        assert_eq!(line[3].1.bg, Some(Color32::from_rgb(1, 2, 3)));
        assert!(line[3].1.inverse);
    }

    #[test]
    fn blank_rows_under_the_screen_are_dropped() {
        assert_eq!(lines_of("a\n\n   \n\n").len(), 1);
    }

    #[test]
    fn keys_that_could_end_the_session_are_not_sent() {
        let key = |key, modifiers| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
        assert_eq!(press(&key(Key::ArrowUp, Modifiers::NONE)), Some(Press::Key("Up")));
        assert_eq!(press(&key(Key::C, Modifiers::CTRL)), None);
        assert_eq!(press(&key(Key::D, Modifiers::CTRL)), None);
        assert_eq!(press(&key(Key::Z, Modifiers::CTRL)), None);
        assert_eq!(press(&key(Key::Backslash, Modifiers::CTRL)), None);
        assert_eq!(press(&key(Key::R, Modifiers::CTRL)), Some(Press::Key("C-r")));
        assert_eq!(press(&Event::Copy), None);
        assert_eq!(press(&Event::Text("s".into())), Some(Press::Text("s".into())));
    }
}
