//! Claude Code's own slash commands for the message box: the list comes from `claude`
//! itself, and the menu over the box works like the one in the terminal.

use crate::theme::{TEXT, TEXT_2, TEXT_3};
use egui::{Key, Modifiers, Rounding, Sense, Ui, Vec2};
use serde_json::Value;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

/// Marks the short-lived `claude` that is only asked for its command list, so the process
/// scan can leave it out.
pub const PROBE_SETTINGS: &str = r#"{"disableAllHooks":true}"#;
const REFRESH: Duration = Duration::from_secs(300);
/// Plugins and MCP servers add commands after the first answer.
const SETTLE: Duration = Duration::from_secs(3);
const GIVE_UP: Duration = Duration::from_secs(20);
const LIST_HEIGHT: f32 = 264.0;
const ROW: f32 = 26.0;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cmd {
    pub name: String,
    pub hint: String,
    pub about: String,
    pub aliases: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct List {
    pub commands: Vec<Cmd>,
    /// What `/model` accepts.
    pub models: Vec<String>,
}

/// Commands that only exist in the terminal, so the list Claude gives leaves them out.
const TERMINAL_ONLY: [(&str, &str, &str); 20] = [
    ("add-dir", "<path>", "Add a working directory"),
    ("copy", "", "Copy the last reply"),
    ("diff", "", "View uncommitted changes"),
    ("export", "[file]", "Export the conversation"),
    ("help", "", "Show help and available commands"),
    ("hooks", "", "View hook settings"),
    ("login", "", "Sign in"),
    ("logout", "", "Sign out"),
    ("memory", "", "Edit memory files"),
    ("permissions", "", "Allow and deny tool rules"),
    ("plan", "[description]", "Enter plan mode"),
    ("plugin", "", "Manage plugins"),
    ("resume", "[conversation]", "Resume a conversation"),
    ("rewind", "", "Go back to an earlier point"),
    ("skills", "", "List available skills"),
    ("status", "", "Show version, model and account"),
    ("statusline", "", "Set up the status line"),
    ("tasks", "", "Background tasks"),
    ("theme", "", "Change the colour theme"),
    ("exit", "", "End the session"),
];

/// Shown first when nothing has been typed yet.
const COMMON: [&str; 9] = ["model", "clear", "compact", "context", "resume", "usage", "plan", "effort", "help"];

fn builtin() -> Vec<Cmd> {
    TERMINAL_ONLY
        .iter()
        .map(|(name, hint, about)| Cmd {
            name: name.to_string(),
            hint: hint.to_string(),
            about: about.to_string(),
            aliases: Vec::new(),
        })
        .collect()
}

fn text(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or("").to_string()
}

fn command(v: &Value) -> Option<Cmd> {
    let name = v["name"].as_str()?.trim_end_matches(" (MCP)").to_string();
    // Internal ones, which the terminal does not list either.
    if name.starts_with('_') {
        return None;
    }
    let aliases = v["aliases"].as_array().into_iter().flatten();
    Some(Cmd {
        name,
        hint: text(v, "argumentHint"),
        about: text(v, "description").split_whitespace().collect::<Vec<_>>().join(" "),
        aliases: aliases.filter_map(|a| a.as_str().map(str::to_string)).collect(),
    })
}

/// Folds one line of `claude`'s stream output into `list`. True if it changed.
pub fn read_line(list: &mut List, line: &str) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return false };
    let answer = &v["response"]["response"];
    let commands = match (v["type"].as_str(), v["subtype"].as_str()) {
        (Some("control_response"), _) => &answer["commands"],
        (Some("system"), Some("commands_changed")) => &v["commands"],
        _ => return false,
    };
    let Some(commands) = commands.as_array() else { return false };
    list.commands = commands.iter().filter_map(command).collect();
    for extra in builtin() {
        if !list.commands.iter().any(|c| c.name == extra.name) {
            list.commands.push(extra);
        }
    }
    if let Some(models) = answer["models"].as_array() {
        list.models = models.iter().filter_map(|m| m["value"].as_str().map(str::to_string)).collect();
        list.models.push("opusplan".to_string());
    }
    true
}

/// Asks a `claude` started in `cwd` for its commands. No model is called.
fn probe(claude: &Path, cwd: &Path, found: impl Fn(&List)) {
    let mut cmd = Command::new(claude);
    cmd.args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"])
        .args(["--no-session-persistence", "--settings", PROBE_SETTINGS])
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // NUKE may itself have been started from inside a Claude session.
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("CLAUDE") {
            cmd.env_remove(key);
        }
    }
    let Ok(mut child) = cmd.spawn() else { return };
    let mut stdin = child.stdin.take();
    if let Some(pipe) = &mut stdin {
        let _ = writeln!(pipe, r#"{{"type":"control_request","request_id":"1","request":{{"subtype":"initialize"}}}}"#);
    }
    let (tx, rx) = mpsc::channel();
    if let Some(out) = child.stdout.take() {
        thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
    }
    let mut list = List::default();
    let started = Instant::now();
    let mut quiet = Instant::now();
    while started.elapsed() < GIVE_UP && (list.commands.is_empty() || quiet.elapsed() < SETTLE) {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(line) => {
                if read_line(&mut list, &line) {
                    quiet = Instant::now();
                    found(&list);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    // Closing its input lets it, and the servers it started, exit by themselves.
    drop(stdin);
    let closing = Instant::now();
    while closing.elapsed() < Duration::from_secs(3) {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Whether `typed` is the beginnings of some of the words, in order: `seqa` for `senior-qa`.
fn begins_words(typed: &str, words: &[&str]) -> bool {
    typed.is_empty()
        || words.iter().enumerate().any(|(i, word)| {
            let shared = typed.chars().zip(word.chars()).take_while(|(a, b)| a == b).count();
            (1..=shared).rev().any(|n| begins_words(&typed[n..], &words[i + 1..]))
        })
}

/// How well `name` answers `typed`; lower is better.
fn score(typed: &str, name: &str) -> Option<u8> {
    let (typed, name) = (typed.to_ascii_lowercase(), name.to_ascii_lowercase());
    let mut left = name.chars();
    if name == typed {
        Some(0)
    } else if name.starts_with(&typed) {
        Some(1)
    } else if name.split([':', '-', '_', '.']).any(|part| part.starts_with(&typed)) {
        Some(2)
    } else if name.contains(&typed) {
        Some(3)
    } else if typed.is_ascii() && begins_words(&typed, &name.split([':', '-', '_', '.']).collect::<Vec<_>>()) {
        Some(4)
    } else if typed.chars().all(|c| left.any(|n| n == c)) {
        Some(5)
    } else {
        None
    }
}

/// The commands that answer `typed` (without the `/`), best first.
pub fn rank<'a>(commands: &'a [Cmd], typed: &str) -> Vec<&'a Cmd> {
    let common = |c: &Cmd| COMMON.iter().position(|n| *n == c.name).unwrap_or(COMMON.len());
    let mut hits: Vec<(u8, usize, usize, &str, &Cmd)> = commands
        .iter()
        .filter_map(|c| {
            // A match on the name itself beats the same match on an alias.
            let own = score(typed, &c.name).map(|s| s * 2);
            let other = c.aliases.iter().filter_map(|n| score(typed, n)).min().map(|s| s * 2 + 1);
            let best = if typed.is_empty() { Some(0) } else { own.into_iter().chain(other).min() }?;
            let length = if typed.is_empty() { 0 } else { c.name.len() };
            Some((best, common(c), length, c.name.as_str(), c))
        })
        .collect();
    hits.sort_by(|a, b| (a.0, a.1, a.2, a.3).cmp(&(b.0, b.1, b.2, b.3)));
    hits.into_iter().map(|h| h.4).collect()
}

/// A row of the menu: what the box becomes if it is chosen.
struct Row {
    fill: String,
    label: String,
    hint: String,
    about: String,
    /// Nothing more is needed, so choosing it with Enter runs it.
    complete: bool,
    /// Whether Enter chooses it. Inside a sentence Enter sends, so only Tab or a click does.
    takes_enter: bool,
    /// Where the cursor goes, in characters.
    cursor: usize,
}

/// The `/word` that ends at the cursor, when it is not the start of the box: where it
/// begins, and whether only commands come before it.
fn later_token(list: &List, draft: &str, cursor: usize) -> Option<(usize, bool)> {
    let end = draft.char_indices().nth(cursor).map_or(draft.len(), |(i, _)| i);
    if draft[end..].starts_with(|c: char| !c.is_whitespace()) {
        return None;
    }
    let start = draft[..end].rfind(char::is_whitespace).map(|i| i + draft[i..].chars().next().map_or(1, char::len_utf8))?;
    let word = draft[start..end].strip_prefix('/')?;
    if word.contains('/') {
        return None;
    }
    let stacked = draft[..start]
        .split_whitespace()
        .all(|w| w.strip_prefix('/').is_some_and(|n| list.commands.iter().any(|c| c.name == n && stacks(c))));
    Some((start, stacked))
}

/// Whether a command means something after another one, or inside a sentence. The
/// terminal's own commands do not.
fn stacks(c: &Cmd) -> bool {
    !COMMON.contains(&c.name.as_str()) && !TERMINAL_ONLY.iter().any(|(name, ..)| *name == c.name)
}

/// Skills to offer for a `/word` further into the box. Choosing one only fills it in, so
/// that arguments or another skill can follow.
fn later_rows(list: &List, draft: &str, cursor: usize, start: usize, stacked: bool) -> Vec<Row> {
    let end = draft.char_indices().nth(cursor).map_or(draft.len(), |(i, _)| i);
    let typed = &draft[start + 1..end];
    let after = draft[end..].strip_prefix(' ').unwrap_or(&draft[end..]);
    rank(&list.commands, typed)
        .into_iter()
        .filter(|c| stacks(c))
        // Inside a sentence a loose match would open the list for any path.
        .filter(|c| stacked || std::iter::once(&c.name).chain(&c.aliases).any(|n| score(typed, n).is_some_and(|s| s <= 2)))
        // A name typed in full needs no list.
        .take_while(|c| c.name != typed)
        .map(|c| Row {
            fill: [&draft[..start], "/", &c.name, " ", after].concat(),
            label: ["/", &c.name].concat(),
            hint: c.hint.clone(),
            about: c.about.clone(),
            complete: false,
            takes_enter: stacked,
            cursor: draft[..start].chars().count() + c.name.chars().count() + 2,
        })
        .collect()
}

fn rows(list: &List, draft: &str, cursor: usize) -> Vec<Row> {
    if let Some((start, stacked)) = later_token(list, draft, cursor) {
        return later_rows(list, draft, cursor, start, stacked);
    }
    let Some(rest) = draft.strip_prefix('/') else { return Vec::new() };
    if let Some(typed) = rest.strip_prefix("model ") {
        // First while no name is typed, so that a second Enter cannot switch models.
        let picker = typed.is_empty().then(|| Row {
            fill: "/model".to_string(),
            label: "Choose in the picker".to_string(),
            hint: String::new(),
            about: String::new(),
            complete: true,
            takes_enter: true,
            cursor: "/model".len(),
        });
        let models = list
            .models
            .iter()
            .filter(|m| m.starts_with(typed) && *m != typed)
            .map(|m| Row {
                fill: ["/model ", m].concat(),
                label: m.clone(),
                hint: String::new(),
                about: "Also the default for new sessions".to_string(),
                complete: true,
                takes_enter: true,
                cursor: "/model ".len() + m.chars().count(),
            });
        return picker.into_iter().chain(models).collect();
    }
    if rest.contains(char::is_whitespace) || rest.contains('/') {
        return Vec::new();
    }
    rank(&list.commands, rest)
        .into_iter()
        .map(|c| Row {
            fill: ["/", &c.name].concat(),
            label: ["/", &c.name].concat(),
            hint: c.hint.clone(),
            about: c.about.clone(),
            complete: c.hint.is_empty(),
            takes_enter: true,
            cursor: c.name.chars().count() + 1 + usize::from(!c.hint.is_empty()),
        })
        .collect()
}

/// The argument hint of the command already named in the box.
fn argument_hint<'a>(list: &'a List, draft: &str) -> Option<&'a Cmd> {
    let (name, rest) = draft.strip_prefix('/')?.split_once(' ')?;
    list.commands.iter().find(|c| c.name == name && !c.hint.is_empty() && rest.is_empty())
}

pub struct Menu {
    /// Per working folder, since a project has its own commands.
    lists: HashMap<PathBuf, (Instant, Arc<List>)>,
    tx: Sender<(PathBuf, List)>,
    rx: Receiver<(PathBuf, List)>,
    selected: usize,
    /// The box as it was when last drawn, to start from the top when it changes.
    seen: String,
    /// The box as it was when Esc closed the list.
    dismissed: Option<String>,
    scroll: bool,
    pub open: bool,
    /// Commands that were not run, to put back in the box, by session pid.
    pub back: Sender<(i32, String)>,
    pub returned: Receiver<(i32, String)>,
}

impl Default for Menu {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        let (lists, seen) = (HashMap::new(), String::new());
        let (back, returned) = mpsc::channel();
        Self { lists, tx, rx, selected: 0, seen, dismissed: None, scroll: false, open: false, back, returned }
    }
}

/// What the menu did with this frame's keys or clicks.
#[derive(Default, PartialEq)]
pub struct Outcome {
    /// Send the box now.
    pub run: bool,
}

impl Menu {
    fn list(&mut self, ctx: &egui::Context, cwd: &Path, claude: impl FnOnce() -> PathBuf) -> Arc<List> {
        while let Ok((cwd, list)) = self.rx.try_recv() {
            let at = self.lists.get(&cwd).map_or_else(Instant::now, |l| l.0);
            self.lists.insert(cwd, (at, Arc::new(list)));
        }
        let stale = self.lists.get(cwd).is_none_or(|l| l.0.elapsed() > REFRESH);
        if stale {
            let old = self.lists.get(cwd).map(|l| l.1.clone());
            // Until the answer comes the terminal-only commands can already be picked.
            let old = old.unwrap_or_else(|| Arc::new(List { commands: builtin(), models: Vec::new() }));
            self.lists.insert(cwd.to_path_buf(), (Instant::now(), old));
            let (tx, ctx, cwd, claude) = (self.tx.clone(), ctx.clone(), cwd.to_path_buf(), claude());
            thread::spawn(move || {
                probe(&claude, &cwd, |list| {
                    let _ = tx.send((cwd.clone(), list.clone()));
                    ctx.request_repaint();
                })
            });
        }
        self.lists.get(cwd).map(|l| l.1.clone()).unwrap_or_default()
    }

    /// Draws the list above the text box `id` and takes its keys. Call before the box is
    /// added, so the keys never reach it.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        id: egui::Id,
        draft: &mut String,
        cwd: &Path,
        claude: impl FnOnce() -> PathBuf,
    ) -> Outcome {
        let mut outcome = Outcome::default();
        self.open = false;
        if !draft.contains('/') {
            self.dismissed = None;
            return outcome;
        }
        let list = self.list(ui.ctx(), cwd, claude);
        if self.seen != *draft {
            self.seen.clone_from(draft);
            self.selected = 0;
            self.scroll = true;
        }
        if self.dismissed.as_deref() == Some(draft) {
            return outcome;
        }
        let cursor = egui::TextEdit::load_state(ui.ctx(), id)
            .and_then(|s| s.cursor.char_range())
            .map_or_else(|| draft.chars().count(), |r| r.primary.index);
        let rows = rows(&list, draft, cursor);
        if rows.is_empty() {
            if let Some(c) = argument_hint(&list, draft) {
                ui.label(egui::RichText::new([&c.hint, "  ", &c.about].concat()).size(12.0).color(TEXT_3));
            }
            return outcome;
        }
        self.open = true;
        self.selected = self.selected.min(rows.len() - 1);
        let mut chosen = None;
        if ui.memory(|m| m.has_focus(id)) {
            let pressed = |ui: &mut Ui, key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
            if pressed(ui, Key::ArrowDown) {
                self.selected = (self.selected + 1) % rows.len();
                self.scroll = true;
            }
            if pressed(ui, Key::ArrowUp) {
                self.selected = (self.selected + rows.len() - 1) % rows.len();
                self.scroll = true;
            }
            if pressed(ui, Key::Escape) {
                self.dismissed = Some(draft.clone());
                self.open = false;
                return outcome;
            }
            if pressed(ui, Key::Tab) {
                chosen = Some((self.selected, false));
            }
            // Enter on a box that already says the selected command is left to send it.
            let enter = |i: &egui::InputState| i.key_pressed(Key::Enter) && !i.modifiers.shift;
            let row = &rows[self.selected];
            if row.takes_enter && row.fill != *draft && ui.input(enter) && pressed(ui, Key::Enter) {
                chosen = Some((self.selected, true));
            }
        }
        egui::ScrollArea::vertical().id_salt("commands").max_height(LIST_HEIGHT).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (i, row) in rows.iter().enumerate() {
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW), Sense::click());
                if i == self.selected {
                    ui.painter().rect_filled(rect, Rounding::same(6.0), egui::Color32::from_white_alpha(22));
                    if self.scroll {
                        resp.scroll_to_me(None);
                    }
                }
                if ui.is_rect_visible(rect) {
                    let mut line = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(rect.shrink2(Vec2::new(8.0, 0.0)))
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    );
                    line.spacing_mut().item_spacing.x = 10.0;
                    let label = |t: &str, size: f32, color| egui::Label::new(egui::RichText::new(t).size(size).color(color)).selectable(false);
                    line.add(egui::Label::new(egui::RichText::new(&row.label).monospace().size(13.0).color(TEXT)).selectable(false));
                    if !row.hint.is_empty() {
                        line.add(label(&row.hint, 12.0, TEXT_2));
                    }
                    line.add(label(&row.about, 12.0, TEXT_3).truncate());
                }
                if resp.on_hover_text(&row.about).clicked() {
                    chosen = Some((i, false));
                }
            }
        });
        self.scroll = false;
        if let Some((i, entered)) = chosen {
            let row = &rows[i];
            draft.clone_from(&row.fill);
            if entered && row.complete {
                outcome.run = true;
            } else if !row.complete && row.cursor > draft.chars().count() {
                draft.push(' ');
            }
            move_cursor(ui, id, row.cursor);
        }
        outcome
    }
}

fn move_cursor(ui: &mut Ui, id: egui::Id, to: usize) {
    let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
    let end = egui::text::CCursor::new(to);
    state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
    state.store(ui.ctx(), id);
    ui.memory_mut(|m| m.request_focus(id));
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = r#"{"type":"control_response","response":{"response":{"commands":[{"name":"compact","description":"Free up\n context","argumentHint":"<instructions>"},{"name":"context","description":"Show usage","argumentHint":""},{"name":"engineering-skills:senior-qa","description":"QA","argumentHint":"","aliases":["senior-qa"]},{"name":"plugin:v:quick (MCP)","description":"q","argumentHint":""}],"models":[{"value":"opus"}]}}}"#;

    fn list() -> List {
        let mut list = List::default();
        assert!(read_line(&mut list, ANSWER));
        list
    }

    #[test]
    fn the_list_is_read_and_gains_the_terminal_commands() {
        let list = list();
        assert_eq!(list.commands[0].about, "Free up context");
        assert_eq!(list.commands[3].name, "plugin:v:quick");
        assert!(list.commands.iter().any(|c| c.name == "resume"));
        assert_eq!(list.models, ["opus", "opusplan"]);
        let mut same = list.clone();
        assert!(!read_line(&mut same, r#"{"type":"system","subtype":"hook_started"}"#));
        assert!(!read_line(&mut same, "not json"));
    }

    #[test]
    fn better_matches_come_first() {
        let list = list();
        let names = |typed| rank(&list.commands, typed).iter().map(|c| c.name.as_str()).collect::<Vec<_>>();
        assert_eq!(names("context")[0], "context");
        assert_eq!(names("co")[..3], ["compact", "context", "copy"]);
        assert_eq!(names("senior")[0], "engineering-skills:senior-qa");
        assert_eq!(names("seqa"), ["engineering-skills:senior-qa"]);
        assert!(begins_words("seqa", &["engineering", "skills", "senior", "qa"]));
        assert!(!begins_words("seqa", &["postgresql", "table", "design"]));
        assert_eq!(names("")[..3], ["compact", "context", "resume"]);
        assert!(names("zzzz").is_empty());
    }

    fn at_end(list: &List, draft: &str) -> Vec<Row> {
        rows(list, draft, draft.chars().count())
    }

    fn fills(rows: Vec<Row>) -> Vec<String> {
        rows.into_iter().map(|r| r.fill).collect()
    }

    #[test]
    fn another_skill_can_follow_or_sit_inside_a_sentence() {
        let list = list();
        let second = at_end(&list, "/plugin:v:quick /seqa");
        assert_eq!(second[0].fill, "/plugin:v:quick /engineering-skills:senior-qa ");
        assert!(!second[0].complete, "Enter must not send");
        assert!(second[0].takes_enter);
        for sentence in ["look in /dev", "check /api", "é use /sen", "/compact then /sen"] {
            let offered = at_end(&list, sentence);
            assert!(offered.iter().all(|r| !r.takes_enter), "Enter must send: {sentence}");
        }
        assert_eq!(fills(at_end(&list, "é use /sen")), ["é use /engineering-skills:senior-qa "]);
        assert_eq!(rows(&list, "a /sen b", 6)[0].fill, "a /engineering-skills:senior-qa b");
        assert_eq!(rows(&list, "a /sen b", 6)[0].cursor, "a /engineering-skills:senior-qa ".len());
        // The terminal's own commands mean nothing here, and ordinary text still sends.
        assert!(at_end(&list, "please /compact").is_empty());
        assert!(at_end(&list, "please /cont").is_empty());
        assert!(at_end(&list, "look in /seqa").is_empty());
        assert!(at_end(&list, "see /home/x").is_empty());
        assert!(at_end(&list, "use /plugin:v:quick").is_empty());
        assert!(rows(&list, "a /sen b", 4).is_empty(), "cursor inside the word");
    }

    #[test]
    fn rows_follow_what_is_in_the_box() {
        let list = list();
        assert_eq!(at_end(&list, "/model op").iter().map(|r| r.fill.clone()).collect::<Vec<_>>(), ["/model opus", "/model opusplan"]);
        let bare = at_end(&list, "/model ");
        assert_eq!(bare[0].fill, "/model", "Enter on a bare name opens the picker");
        assert_eq!(bare[1].fill, "/model opus");
        assert!(at_end(&list, "/context ").is_empty());
        assert!(at_end(&list, "/home/x").is_empty());
        assert!(at_end(&list, "hello").is_empty());
        assert!(!at_end(&list, "/compact")[0].complete);
        assert_eq!(argument_hint(&list, "/compact ").map(|c| c.hint.as_str()), Some("<instructions>"));
        assert_eq!(argument_hint(&list, "/compact now"), None);
    }
}
